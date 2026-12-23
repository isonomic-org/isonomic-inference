// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Making room in the store before a fetch.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use isonomic_inference_core::WeightsId;

use super::fetching::Fetching;
use super::index::{is_present, OpenIndex, StoredModel};
use super::{layout, spec_part, ModelStore, StoreError, StoreUse};
use crate::download::ModelSpec;
use crate::options::DownloadOptions;
use crate::store_limit::{plan_eviction, StoredFile};

/// What came of asking for room.
pub(super) enum Room {
    Made,
    /// Something has to go for these files, and nothing went yet: first
    /// make sure that they can be had.
    WouldRemove(Vec<ModelSpec>),
}

impl ModelStore {
    /// Remove the models used longest ago until what is missing of `wanted`
    /// fits the limit and the disk. Nothing is removed when it already fits
    /// or cannot be made to, or before the caller says that the missing
    /// files `can_be_had`.
    ///
    /// Bytes already in a part file are on the disk but count for the
    /// limit; files other calls are fetching count as if they were here.
    /// Files no model lists count too: what a failed fetch left can go,
    /// anything else stays.
    pub(super) async fn make_room(
        &self,
        wanted: &StoredModel,
        fetching: &Fetching,
        options: &DownloadOptions,
        in_use: &StoreUse,
        can_be_had: bool,
    ) -> Result<Room, StoreError> {
        // Under the index's lock, so two fetches never count on the same
        // room.
        let mut open = OpenIndex::open(&self.dir).await?;
        let on_disk = layout::scan(&self.dir).await?;
        let bytes_on_disk = |hash: &str| on_disk.get(hash).map_or(0, |f| f.whole + f.parts);
        let others = fetching.others();

        // What is missing and not on its way through another call; and what
        // is there of it, an unfinished or damaged file, which the fetch
        // goes on with or replaces.
        let mut missing: Vec<ModelSpec> = Vec::new();
        let mut files: Vec<StoredFile> = Vec::new();
        let mut need = 0u64;
        let mut started = 0u64;
        for spec in fetching.specs() {
            let part = spec_part(spec);
            if is_present(&self.dir, &part).await {
                files.push(in_use_now(part.sha256, spec.size_bytes));
            } else if !others.iter().any(|f| f.wants(&part.sha256))
                && !is_among(&missing, &part.sha256)
            {
                need = need.saturating_add(spec.size_bytes);
                started = started.saturating_add(bytes_on_disk(&part.sha256));
                missing.push(spec.clone());
            }
        }
        if need == 0 {
            fetching.has_room();
            return Ok(Room::Made);
        }
        let is_missing = |hash: &str| is_among(&missing, hash);

        let mut coming = 0u64;
        for spec in others.iter().flat_map(|f| &f.specs) {
            let part = spec_part(spec);
            if !is_present(&self.dir, &part).await {
                let rest = spec.size_bytes.saturating_sub(bytes_on_disk(&part.sha256));
                coming = coming.saturating_add(rest);
            }
            files.push(in_use_now(part.sha256, spec.size_bytes));
        }
        for model in &open.index.models {
            let loaded = in_use.loaded.contains(&model.id) || model.id == wanted.id;
            // Nothing published has an import, so it cannot be fetched again.
            let last_copy = model.imported.is_some() && !in_use.elsewhere.contains(&model.id);
            let here = model.files.iter().filter(|f| !is_missing(&f.sha256));
            files.extend(here.map(|f| StoredFile {
                sha256: f.sha256.clone(),
                bytes: f.size_bytes,
                last_used: model.last_used,
                pinned: model.pinned,
                loaded,
                last_copy,
            }));
        }
        let known: HashSet<String> = files.iter().map(|f| f.sha256.clone()).collect();
        for (hash, file) in &on_disk {
            if known.contains(hash) || is_missing(hash) {
                continue;
            }
            files.push(StoredFile {
                sha256: hash.clone(),
                bytes: file.whole + file.parts,
                last_used: 0,
                pinned: false,
                loaded: self.is_fetching(hash),
                // A whole file the index knows nothing of may be an import
                // whose index was lost.
                last_copy: file.whole > 0 && !open.index.unfinished.contains(hash),
            });
        }

        // Space the system does not report is not a reason to remove
        // anything; the person's limit still holds.
        let free = match free_bytes(options, &self.dir).await {
            Some(free) => free.saturating_add(started).saturating_sub(coming),
            None => u64::MAX,
        };
        let plan = plan_eviction(&files, &in_use.limit, free, need)?;
        if !plan.remove.is_empty() && !can_be_had {
            return Ok(Room::WouldRemove(missing));
        }
        // From here on, what the fetch leaves behind if it fails is known.
        let unfinished = &mut open.index.unfinished;
        unfinished.retain(|hash| on_disk.contains_key(hash));
        unfinished.extend(missing.iter().map(|m| spec_part(m).sha256));
        fetching.has_room();
        // A model without one of its files is no model: it goes whole.
        let gone: HashSet<WeightsId> = open
            .index
            .models
            .iter()
            .filter(|m| m.files.iter().any(|f| plan.remove.contains(&f.sha256)))
            .map(|m| m.id.clone())
            .collect();
        self.drop_models(&mut open, &gone, plan.remove).await?;
        Ok(Room::Made)
    }
}

fn is_among(specs: &[ModelSpec], sha256: &str) -> bool {
    specs
        .iter()
        .any(|s| s.sha256_hex.eq_ignore_ascii_case(sha256))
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
