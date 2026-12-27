// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The model store: weight files named by their hash, with an index.
//!
//! The same weights are stored once, whatever they are called, and another
//! device can ask for them by hash. Files come through the one downloader,
//! with every guarantee it gives; what the store adds is the name, the
//! index ([`StoredModel`]), and room: a fetch that would pass the person's
//! limit first removes the models used longest ago, never one that is
//! pinned or loaded, or the last copy of one the person imported.
//!
//! Spec: docs/spec-store.md.

mod fetching;
mod header;
mod import;
mod index;
mod layout;
mod room;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use isonomic_inference_core::WeightsId;

use crate::download::{DownloadProgress, ModelError, ModelSpec};
use crate::manifest::{Manifest, ModelEntry};
use crate::model_set::{check_specs, ensure_model_files_from};
use crate::options::DownloadOptions;
use crate::serve::WeightStore;
use crate::source::WeightSource;
use crate::store_limit::{NoRoom, StoreLimit};
use fetching::can_be_had;
use index::OpenIndex;
use room::Room;

pub use header::Imported;
pub use import::ImportError;
pub use index::{StoredModel, StoredPart};
pub use layout::blob_name;

/// Why the store could not do what was asked.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Model(#[from] ModelError),
    /// The limit, the pins and the loaded models leave too little room;
    /// nothing was removed.
    #[error("the model store is full: {0}")]
    NoRoom(#[from] NoRoom),
    /// The index cannot be read. The weight files are untouched; with the
    /// index file moved away, [`ModelStore::adopt`] lists the catalogue's
    /// models again.
    #[error("the model index {} cannot be read: {reason}", path.display())]
    Index { path: PathBuf, reason: String },
    #[error("no such model in the store")]
    NotStored,
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// What only the engine knows when room has to be made.
#[derive(Debug, Clone, Default)]
pub struct StoreUse {
    pub limit: StoreLimit,
    /// Models loaded now or about to be: never removed.
    pub loaded: HashSet<WeightsId>,
    /// Models known to be on another of the person's devices. An import
    /// that is not among them is the last copy, and is never removed.
    pub elsewhere: HashSet<WeightsId>,
}

/// The models directory of one engine.
#[derive(Debug, Clone)]
pub struct ModelStore {
    dir: PathBuf,
}

impl ModelStore {
    /// The store in `dir`, which is made when the first model is.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Every model whose files are all here.
    pub async fn models(&self) -> Result<Vec<StoredModel>, StoreError> {
        Ok(index::read(&self.dir).await?.models)
    }

    /// The paths to start the model server with, first file first.
    pub async fn paths(&self, id: &WeightsId) -> Result<Vec<PathBuf>, StoreError> {
        let models = self.models().await?;
        let model = models.iter().find(|m| &m.id == id);
        let model = model.ok_or(StoreError::NotStored)?;
        Ok(layout::paths(&self.dir, id, &model.files).await?)
    }

    /// List the catalogue's models that are already in the directory: under
    /// the names earlier versions gave them, which are changed to names by
    /// hash, or by hash but missing from the index. Returns how many were
    /// added. Nothing is hashed here; every use hashes first, as always.
    pub async fn adopt(&self, manifest: &Manifest) -> Result<usize, StoreError> {
        if !tokio::fs::try_exists(&self.dir).await? {
            return Ok(0);
        }
        // The names first, without the index's lock: a file that is still
        // being downloaded is waited for, and nobody else should be.
        let listed = self.models().await?;
        for entry in manifest.entries() {
            let id = entry.weights_id();
            if !listed.iter().any(|m| m.id == id) {
                for spec in entry.specs() {
                    layout::adopt(&self.dir, &spec).await?;
                }
            }
        }
        let mut open = OpenIndex::open(&self.dir).await?;
        let mut added = 0;
        for entry in manifest.entries() {
            let id = entry.weights_id();
            if open.index.get_mut(&id).is_some() {
                continue;
            }
            let model = record(entry, id);
            if index::all_present(&self.dir, &model.files).await {
                let id = model.id.clone();
                open.index.upsert(model);
                open.index.touch(&id);
                added += 1;
            }
        }
        // One file of a model that is not whole can be fetched again.
        let known = manifest.entries().iter().flat_map(|e| e.specs());
        for spec in known {
            open.index.unknown.remove(&spec_part(&spec).sha256);
        }
        open.save().await?;
        Ok(added)
    }

    /// Ensure every file of `entry` is here and verified, making room first
    /// when it has to be fetched. The files are read from `sources` in
    /// order, as [`crate::ensure_model_from_any`] does. Returns the paths
    /// to start the model server with, and marks the model as used.
    ///
    /// Until the caller lists the model under [`StoreUse::loaded`], another
    /// fetch may remove it again when nothing older can go.
    pub async fn ensure(
        &self,
        entry: &ModelEntry,
        sources: &[&dyn WeightSource],
        options: &DownloadOptions,
        in_use: &StoreUse,
        progress: impl FnMut(DownloadProgress),
    ) -> Result<Vec<PathBuf>, StoreError> {
        tokio::fs::create_dir_all(&self.dir).await?;
        for spec in entry.specs() {
            layout::adopt(&self.dir, &spec).await?;
        }
        let model = record(entry, entry.weights_id());
        self.fetch(model, &entry.specs(), sources, options, in_use, progress)
            .await
    }

    /// Make room for `model`, fetch what is missing of it and list it.
    async fn fetch(
        &self,
        mut model: StoredModel,
        specs: &[ModelSpec],
        sources: &[&dyn WeightSource],
        options: &DownloadOptions,
        in_use: &StoreUse,
        progress: impl FnMut(DownloadProgress),
    ) -> Result<Vec<PathBuf>, StoreError> {
        let specs: Vec<ModelSpec> = specs.iter().map(layout::by_hash).collect();
        // Before anything goes for a model that is refused.
        check_specs(&specs)?;
        // Held to the end, so other fetches see this one.
        let _place = fetching::begin(&self.dir, &model.id).await?;
        let mut checked = HashSet::new();
        let was_here = loop {
            let room = self.make_room(&model, &specs, options, in_use, &checked);
            match room.await? {
                Room::Made => break false,
                Room::AllHere => break true,
                Room::WouldRemove(missing) => {
                    can_be_had(sources, &missing, options, &mut checked).await?;
                }
            }
        };
        let fetched = ensure_model_files_from(sources, &specs, &self.dir, options, progress).await;
        if fetched.is_err() {
            // Others see that it ended by its lock; without locks across
            // processes, only by the note.
            self.forget_fetch(&model.id).await;
        }
        let files = fetched?;
        for (part, path) in model.files.iter_mut().zip(&files) {
            // A catalogue entry may not know its size.
            part.size_bytes = tokio::fs::metadata(path).await?.len();
        }
        let id = model.id.clone();
        let mut open = OpenIndex::open(&self.dir).await?;
        // Under the index's lock: removing the model removes its links.
        let paths = layout::paths(&self.dir, &id, &model.files).await?;
        for part in &model.files {
            open.index.unknown.remove(&part.sha256);
        }
        open.index.fetching.retain(|note| note.id != id);
        open.index.upsert(model);
        open.index.touch(&id);
        match open.save().await {
            // It is listed already; only the order of use is not noted.
            Err(StoreError::Io(_)) if was_here => {}
            other => other?,
        }
        Ok(paths)
    }

    /// Drop the note of a fetch that failed, if that can be written.
    async fn forget_fetch(&self, id: &WeightsId) {
        if let Ok(mut open) = OpenIndex::open(&self.dir).await {
            open.index.fetching.retain(|note| note.id != *id);
            let _ = open.save().await;
        }
    }

    /// Mark a model as used now, as each load of it should.
    pub async fn touch(&self, id: &WeightsId) -> Result<(), StoreError> {
        self.change(|index| index.touch(id)).await
    }

    /// Keep a model whatever room is needed, or stop keeping it.
    pub async fn set_pinned(&self, id: &WeightsId, pinned: bool) -> Result<(), StoreError> {
        self.change(|index| match index.get_mut(id) {
            Some(model) => {
                model.pinned = pinned;
                true
            }
            None => false,
        })
        .await
    }

    async fn change(&self, f: impl FnOnce(&mut index::Index) -> bool) -> Result<(), StoreError> {
        if !tokio::fs::try_exists(&self.dir).await? {
            return Err(StoreError::NotStored);
        }
        let mut open = OpenIndex::open(&self.dir).await?;
        if !f(&mut open.index) {
            return Err(StoreError::NotStored);
        }
        open.save().await
    }

    /// What this store serves to the person's other devices: the
    /// catalogue's files, by hash, and nothing else in the directory.
    pub fn weight_store(&self, manifest: &Manifest) -> WeightStore {
        let specs = manifest.entries().iter().flat_map(|e| e.specs());
        WeightStore::new(&self.dir, specs.map(|s| layout::by_hash(&s)))
    }
}

/// A catalogue entry as the index lists it.
fn record(entry: &ModelEntry, id: WeightsId) -> StoredModel {
    StoredModel {
        id,
        name: entry.meta.name.clone(),
        catalogue_id: Some(entry.meta.id.clone()),
        imported: None,
        files: parts(entry),
        pinned: false,
        last_used: 0,
    }
}

/// The files of a catalogue entry as the index lists them, each with its
/// link name where the entry is a model of parts.
fn parts(entry: &ModelEntry) -> Vec<StoredPart> {
    let mut files: Vec<StoredPart> = entry.specs().iter().map(spec_part).collect();
    if let Some(links) = entry.link_names() {
        for (file, link) in files.iter_mut().zip(links) {
            file.link = Some(link);
        }
    }
    files
}

fn spec_part(spec: &ModelSpec) -> StoredPart {
    StoredPart {
        sha256: spec.sha256_hex.to_ascii_lowercase(),
        size_bytes: spec.size_bytes,
        link: None,
    }
}
