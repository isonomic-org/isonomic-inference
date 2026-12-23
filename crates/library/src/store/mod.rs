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

mod header;
mod import;
mod index;
mod layout;
mod room;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use isonomic_inference_core::WeightsId;

use crate::download::{DownloadProgress, ModelError, ModelSpec};
use crate::manifest::{Manifest, ModelEntry};
use crate::model_set::ensure_model_files_from;
use crate::options::DownloadOptions;
use crate::serve::{ServeError, WeightStore};
use crate::source::WeightSource;
use crate::store_limit::{NoRoom, StoreLimit};
use index::OpenIndex;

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

/// The models directory of one engine. Clones share what is being fetched.
#[derive(Debug, Clone)]
pub struct ModelStore {
    dir: PathBuf,
    /// Files being fetched by this process, one list per call.
    fetching: Arc<Mutex<Vec<Arc<Vec<ModelSpec>>>>>,
}

impl ModelStore {
    /// The store in `dir`, which is made when the first model is.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            fetching: Arc::default(),
        }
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
        let mut open = OpenIndex::open(&self.dir).await?;
        let mut added = 0;
        for entry in manifest.entries() {
            let id = entry.weights_id();
            if open.index.get_mut(&id).is_some() {
                continue;
            }
            for spec in entry.specs() {
                layout::adopt(&self.dir, &spec).await?;
            }
            let model = record(entry, id);
            if index::all_present(&self.dir, &model.files).await {
                let id = model.id.clone();
                open.index.upsert(model);
                open.index.touch(&id);
                added += 1;
            }
        }
        if added > 0 {
            open.save().await?;
        }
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
        let fetching = Fetching::start(self, specs.clone());
        self.make_room(&model, &fetching, options, in_use).await?;
        let files = ensure_model_files_from(sources, &specs, &self.dir, options, progress).await?;
        for (part, path) in model.files.iter_mut().zip(&files) {
            // A catalogue entry may not know its size.
            part.size_bytes = tokio::fs::metadata(path).await?.len();
        }
        let id = model.id.clone();
        let paths = layout::paths(&self.dir, &id, &model.files).await?;
        let mut open = OpenIndex::open(&self.dir).await?;
        open.index.upsert(model);
        open.index.touch(&id);
        open.save().await?;
        Ok(paths)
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

    /// Remove a model because the person asked, pinned or not. A file
    /// another model also uses stays.
    pub async fn remove(&self, id: &WeightsId) -> Result<(), StoreError> {
        if !tokio::fs::try_exists(&self.dir).await? {
            return Err(StoreError::NotStored);
        }
        let mut open = OpenIndex::open(&self.dir).await?;
        if open.index.get_mut(id).is_none() {
            return Err(StoreError::NotStored);
        }
        self.drop_models(&mut open, &HashSet::from([id.clone()]))
            .await
    }

    /// Remove `ids` from the disk and the index, keeping files that a
    /// remaining model or a fetch in this process uses.
    async fn drop_models(
        &self,
        open: &mut OpenIndex,
        ids: &HashSet<WeightsId>,
    ) -> Result<(), StoreError> {
        let models = std::mem::take(&mut open.index.models);
        let (gone, kept): (Vec<_>, Vec<_>) = models.into_iter().partition(|m| ids.contains(&m.id));
        open.index.models = kept;
        let mut needed: HashSet<String> = open
            .index
            .models
            .iter()
            .flat_map(|m| m.files.iter().map(|f| f.sha256.clone()))
            .collect();
        let fetching = self.fetching.lock().expect("fetching lock").clone();
        needed.extend(fetching.iter().flat_map(|f| hashes(f)));
        // The index first: a file left behind by a failure is found again,
        // a listed model without its files would not be one.
        open.save().await?;
        for model in &gone {
            layout::remove_links(&self.dir, &model.id).await?;
            let unused = model.files.iter().filter(|f| !needed.contains(&f.sha256));
            let unused: Vec<ModelSpec> = unused.map(part_spec).collect();
            let blobs = WeightStore::new(&self.dir, unused.iter().cloned());
            for spec in &unused {
                blobs.remove(&spec.sha256_hex).await.map_err(|e| match e {
                    ServeError::Io(e) => StoreError::Io(e),
                    ServeError::NotHeld => StoreError::NotStored,
                })?;
            }
        }
        Ok(())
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
        files: entry.specs().iter().map(spec_part).collect(),
        pinned: false,
        last_used: 0,
    }
}

fn spec_part(spec: &ModelSpec) -> StoredPart {
    StoredPart {
        sha256: spec.sha256_hex.to_ascii_lowercase(),
        size_bytes: spec.size_bytes,
    }
}

fn part_spec(part: &StoredPart) -> ModelSpec {
    ModelSpec {
        file_name: blob_name(&part.sha256),
        url: String::new(),
        sha256_hex: part.sha256.clone(),
        size_bytes: part.size_bytes,
    }
}

fn hashes(specs: &[ModelSpec]) -> impl Iterator<Item = String> + '_ {
    specs.iter().map(|s| s.sha256_hex.to_ascii_lowercase())
}

/// Files being fetched, listed in the store until dropped.
struct Fetching {
    store: ModelStore,
    specs: Arc<Vec<ModelSpec>>,
}

impl Fetching {
    fn start(store: &ModelStore, specs: Vec<ModelSpec>) -> Self {
        let specs = Arc::new(specs);
        let mut list = store.fetching.lock().expect("fetching lock");
        list.push(Arc::clone(&specs));
        Self {
            store: store.clone(),
            specs,
        }
    }

    /// The files other calls in this process are fetching.
    fn others(&self) -> Vec<ModelSpec> {
        let list = self.store.fetching.lock().expect("fetching lock");
        list.iter()
            .filter(|other| !Arc::ptr_eq(other, &self.specs))
            .flat_map(|other| other.iter().cloned())
            .collect()
    }
}

impl Drop for Fetching {
    fn drop(&mut self) {
        let mut list = self.store.fetching.lock().expect("fetching lock");
        list.retain(|other| !Arc::ptr_eq(other, &self.specs));
    }
}
