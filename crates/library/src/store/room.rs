// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Making room in the store before a fetch, and removing what goes.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use isonomic_inference_core::WeightsId;

use super::fetching::{keep_running, FetchNote};
use super::index::{is_present, OpenIndex, StoredModel};
use super::layout::{self, OnDisk};
use super::{spec_part, ModelStore, StoreError, StoreUse};
use crate::download::ModelSpec;
use crate::lock::{try_lock_file, FileGuard};
use crate::options::DownloadOptions;
use crate::store_limit::{plan_eviction, StoredFile};

/// What came of asking for room.
pub(super) enum Room {
    Made,
    /// The model is listed with all its files: nothing was changed.
    AllHere,
    /// Something has to go, and nothing went yet: first make sure that
    /// these files can be had.
    WouldRemove(Vec<ModelSpec>),
}

/// What a fetch lacks and what the store holds, for the plan.
struct Count {
    missing: Vec<ModelSpec>,
    /// Bytes to come for `missing`, and what is on the disk of them: an
    /// unfinished or damaged file, which the fetch goes on with or replaces.
    need: u64,
    started: u64,
    /// Bytes still to come for other fetches.
    coming: u64,
    files: Vec<StoredFile>,
}

impl ModelStore {
    /// Remove the models used longest ago until what is missing of `wanted`
    /// fits the limit and the disk. Nothing is removed when it already fits
    /// or cannot be made to, or while a missing file is not in `can_be_had`.
    /// The caller holds the fetch's place ([`super::fetching::begin`]).
    ///
    /// Bytes already in a part file are on the disk but count for the
    /// limit; files other fetches are bringing count as if they were here.
    /// Files no model lists count too: what a failed fetch left goes first,
    /// what an index that was lost may have listed stays.
    pub(super) async fn make_room(
        &self,
        wanted: &StoredModel,
        specs: &[ModelSpec],
        options: &DownloadOptions,
        in_use: &StoreUse,
        can_be_had: &HashSet<String>,
    ) -> Result<Room, StoreError> {
        // Under the index's lock, so two fetches never count on the same
        // room.
        let mut open = OpenIndex::open(&self.dir).await?;
        keep_running(&mut open);
        open.index.fetching.retain(|note| note.id != wanted.id);
        let on_disk = layout::scan(&self.dir).await?;
        let mut count = self.count(wanted, specs, &open, &on_disk, in_use).await;
        let mut all_here = true;
        for spec in specs {
            all_here &= is_present(&self.dir, &spec_part(spec)).await;
        }
        if !all_here && specs.len() > 1 {
            // Before anything goes or is fetched for a model that could
            // not be started.
            layout::check_links(&self.dir, &wanted.id).await?;
        }

        let mut gone = HashSet::new();
        let mut held = Vec::new();
        if count.need > 0 {
            // Space the system does not report is not a reason to remove
            // anything; the person's limit still holds.
            let free = match free_bytes(options, &self.dir).await {
                Some(free) => free
                    .saturating_add(count.started)
                    .saturating_sub(count.coming),
                None => u64::MAX,
            };
            loop {
                let plan = plan_eviction(&count.files, &in_use.limit, free, count.need)?;
                if plan.remove.is_empty() {
                    break;
                }
                let unsure = |spec: &&ModelSpec| {
                    let hash = spec.sha256_hex.to_ascii_lowercase();
                    let here = on_disk.get(&hash).map_or(0, |f| f.longest_part);
                    let whole = spec.size_bytes > 0 && here == spec.size_bytes;
                    !whole && !can_be_had.contains(&hash)
                };
                let unsure: Vec<ModelSpec> = count.missing.iter().filter(unsure).cloned().collect();
                if !unsure.is_empty() {
                    return Ok(Room::WouldRemove(unsure));
                }
                // A model without one of its files is no model: it goes whole.
                let models = open.index.models.iter();
                gone = models
                    .filter(|m| m.files.iter().any(|f| plan.remove.contains(&f.sha256)))
                    .map(|m| m.id.clone())
                    .collect();
                // A file somebody works on is no room: plan without it.
                let (free, busy) = hold(&open, unused(&open, &gone, plan.remove), true);
                if busy.is_empty() {
                    held = free;
                    break;
                }
                // The model stays whole then, or the same plan comes again.
                let models = open.index.models.iter();
                let stay: HashSet<&String> = models
                    .map(|m| &m.files)
                    .filter(|files| files.iter().any(|f| busy.contains(&f.sha256)))
                    .flat_map(|files| files.iter().map(|f| &f.sha256))
                    .chain(&busy)
                    .collect();
                for file in &mut count.files {
                    file.loaded |= stay.contains(&file.sha256);
                }
            }
        }
        open.index.fetching.push(FetchNote {
            id: wanted.id.clone(),
            files: specs.iter().map(spec_part).collect(),
        });
        // What it is about to bring is still its own if it is also one of
        // a model that goes.
        held.retain(|(hash, _)| !specs.iter().any(|s| spec_part(s).sha256 == *hash));
        if all_here && open.index.get_mut(&wanted.id).is_some() {
            // The note only keeps the files here while they are checked. A
            // model that is here starts even where nothing can be written.
            let _ = open.save().await;
            return Ok(Room::AllHere);
        }
        self.drop_models(&mut open, &gone, held).await?;
        Ok(Room::Made)
    }

    async fn count(
        &self,
        wanted: &StoredModel,
        specs: &[ModelSpec],
        open: &OpenIndex,
        on_disk: &HashMap<String, OnDisk>,
        in_use: &StoreUse,
    ) -> Count {
        let bytes_on_disk = |hash: &str| on_disk.get(hash).map_or(0, |f| f.whole + f.parts);
        let others = &open.index.fetching;
        let mut count = Count {
            missing: Vec::new(),
            need: 0,
            started: 0,
            coming: 0,
            files: Vec::new(),
        };
        let mut lacking: HashSet<String> = HashSet::new();
        for spec in specs {
            let part = spec_part(spec);
            if is_present(&self.dir, &part).await {
                count.files.push(in_use_now(part.sha256, spec.size_bytes));
            } else if !others.iter().any(|f| f.wants(&part.sha256))
                && lacking.insert(part.sha256.clone())
            {
                count.need = count.need.saturating_add(spec.size_bytes);
                count.started = count.started.saturating_add(bytes_on_disk(&part.sha256));
                count.missing.push(spec.clone());
            }
        }
        let mut coming = HashSet::new();
        for part in others.iter().flat_map(|f| &f.files) {
            if coming.insert(&part.sha256) && !is_present(&self.dir, part).await {
                let rest = part.size_bytes.saturating_sub(bytes_on_disk(&part.sha256));
                count.coming = count.coming.saturating_add(rest);
            }
            let file = in_use_now(part.sha256.clone(), part.size_bytes);
            count.files.push(file);
        }
        for model in &open.index.models {
            let loaded = in_use.loaded.contains(&model.id) || model.id == wanted.id;
            // Nothing published has an import, so it cannot be fetched again.
            let last_copy = model.imported.is_some() && !in_use.elsewhere.contains(&model.id);
            let here = model.files.iter().filter(|f| !lacking.contains(&f.sha256));
            count.files.extend(here.map(|f| StoredFile {
                sha256: f.sha256.clone(),
                bytes: f.size_bytes,
                last_used: model.last_used,
                pinned: model.pinned,
                loaded,
                last_copy,
            }));
        }
        let listed: HashSet<String> = count.files.iter().map(|f| f.sha256.clone()).collect();
        let unlisted = on_disk
            .iter()
            .filter(|(hash, _)| !listed.contains(*hash) && !lacking.contains(*hash));
        count.files.extend(unlisted.map(|(hash, file)| StoredFile {
            sha256: hash.clone(),
            bytes: file.whole + file.parts,
            last_used: 0,
            pinned: false,
            loaded: false,
            last_copy: open.index.unknown.contains(hash),
        }));
        count
    }

    /// Remove a model because the person asked, pinned or not. A file
    /// another model also uses stays; one that somebody works on now stays
    /// until room is needed.
    pub async fn remove(&self, id: &WeightsId) -> Result<(), StoreError> {
        if !tokio::fs::try_exists(&self.dir).await? {
            return Err(StoreError::NotStored);
        }
        let mut open = OpenIndex::open(&self.dir).await?;
        open.index.list_incomplete(id);
        if open.index.get_mut(id).is_none() {
            return Err(StoreError::NotStored);
        }
        keep_running(&mut open);
        let gone = HashSet::from([id.clone()]);
        let (held, _busy) = hold(&open, unused(&open, &gone, Vec::new()), false);
        self.drop_models(&mut open, &gone, held).await
    }

    /// Remove the models `gone` from the index and the `held` files from
    /// the disk.
    async fn drop_models(
        &self,
        open: &mut OpenIndex,
        gone: &HashSet<WeightsId>,
        held: Vec<(String, FileGuard)>,
    ) -> Result<(), StoreError> {
        // The index first: a file left behind by a failure is one that no
        // model lists, a listed model without its files would not be one.
        open.index.models.retain(|m| !gone.contains(&m.id));
        let saved = open.save().await;
        // On a full disk the index has no room until the files are gone.
        let retry = match saved {
            Err(StoreError::Io(e)) if layout::is_full(&e) && !held.is_empty() => true,
            other => other.map(|()| false)?,
        };
        for id in gone {
            layout::remove_links(&self.dir, id).await?;
        }
        for (hash, _guard) in &held {
            layout::remove_weights(&self.dir, hash).await?;
        }
        if retry {
            open.save().await?;
        }
        Ok(())
    }
}

/// `files` and those of the models `gone` that no other model and no
/// running fetch uses.
fn unused(open: &OpenIndex, gone: &HashSet<WeightsId>, files: Vec<String>) -> HashSet<String> {
    let index = &open.index;
    let (gone, kept): (Vec<_>, Vec<_>) = index.models.iter().partition(|m| gone.contains(&m.id));
    let of_gone = gone.iter().flat_map(|m| &m.files).map(|f| f.sha256.clone());
    let is_used = |hash: &String| {
        kept.iter()
            .any(|m| m.files.iter().any(|f| f.sha256 == *hash))
            || index.fetching.iter().any(|f| f.wants(hash))
    };
    files
        .into_iter()
        .chain(of_gone)
        .filter(|hash| !is_used(hash))
        .collect()
}

/// The locks of `files` that are free, and the files whose lock is not.
/// With `sure`, a file is busy too where locks do not reach other
/// processes: one of them may be working on it.
fn hold(
    open: &OpenIndex,
    files: HashSet<String>,
    sure: bool,
) -> (Vec<(String, FileGuard)>, HashSet<String>) {
    let mut held = Vec::new();
    let mut busy = HashSet::new();
    for hash in files {
        match try_lock_file(&open.dir().join(layout::blob_name(&hash))) {
            Some(guard) if guard.across_processes() || !sure => held.push((hash, guard)),
            _ => {
                busy.insert(hash);
            }
        }
    }
    (held, busy)
}

/// A file that must stay for a fetch under way.
fn in_use_now(sha256: String, bytes: u64) -> StoredFile {
    StoredFile {
        sha256,
        bytes,
        last_used: u64::MAX,
        pinned: false,
        loaded: true,
        last_copy: false,
    }
}

async fn free_bytes(options: &DownloadOptions, dir: &Path) -> Option<u64> {
    let probe = Arc::clone(&options.free_space);
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || probe.available_bytes(&dir))
        .await
        .ok()
        .flatten()
}
