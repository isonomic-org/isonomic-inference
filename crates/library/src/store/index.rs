// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The store's index: which models are here, which files each one is made
//! of, what the person pinned, and the order they were last used in.
//!
//! One JSON file, `index.json`, next to the weight files. It is read and
//! written under a lock across processes, and replaced whole by a rename.
//! Files are the truth: a model whose files are gone is not listed, and
//! only its pin is remembered. "Last used" is a counter, not a time, so a clock set
//! back never makes a model look unused.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use isonomic_inference_core::{ModelRef, WeightsId};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

use super::fetching::FetchNote;
use super::header::Imported;
use super::layout::{self, blob_name};
use super::StoreError;
use crate::file_name::file_name_problem;
use crate::lock::{lock_file, FileGuard};
use crate::model_files::is_sha256_hex;

pub(super) const INDEX_NAME: &str = "index.json";
/// The version written while no model has parts; read too.
const VERSION: u32 = 1;
/// The version written once a model of parts is listed, so that a build
/// that does not know parts refuses the index rather than drop their link
/// names when it saves.
const VERSION_WITH_PARTS: u32 = 2;
/// The largest index read: far more models than a disk holds.
const MAX_INDEX_BYTES: u64 = 16 << 20;

/// One file of a stored model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredPart {
    pub sha256: String,
    pub size_bytes: u64,
    /// For a model of parts, the name its engine is given this part under
    /// (`decoder.safetensors`); see [`crate::model_parts`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

/// One model in the store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredModel {
    /// The model's id on every device.
    pub id: WeightsId,
    /// Name shown to a person.
    pub name: String,
    /// The catalogue entry these weights are, if they are one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalogue_id: Option<ModelRef>,
    /// What the file says about itself, for a model the person imported
    /// that is not in the catalogue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported: Option<Imported>,
    /// The model's files, in order.
    pub files: Vec<StoredPart>,
    /// Never removed to make room.
    #[serde(default)]
    pub pinned: bool,
    /// Higher is more recent; counted, not timed.
    #[serde(default)]
    pub last_used: u64,
}

impl StoredModel {
    /// How the model is named in a request: its catalogue id, or for an
    /// import its id.
    pub fn model_ref(&self) -> ModelRef {
        match &self.catalogue_id {
            Some(id) => id.clone(),
            None => ModelRef::new(self.id.as_str()),
        }
    }

    /// What the model takes on disk.
    pub fn size_bytes(&self) -> u64 {
        self.files
            .iter()
            .fold(0, |sum, f| sum.saturating_add(f.size_bytes))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Index {
    version: u32,
    /// The highest `last_used` given out.
    uses: u64,
    pub(super) models: Vec<StoredModel>,
    /// Pinned models that lack a file, such as a damaged one that is being
    /// fetched again. They are not listed, but stay pinned once whole.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    incomplete: Vec<StoredModel>,
    /// Fetches under way, and those that ended without their model.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) fetching: Vec<FetchNote>,
    /// Hashes of the weight files that were here when there was no index.
    /// One may be an import, so none is removed to make room. Any other
    /// file that no model lists is what a failed fetch left.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(super) unknown: BTreeSet<String>,
}

impl Default for Index {
    fn default() -> Self {
        Self {
            version: VERSION,
            uses: 0,
            models: Vec::new(),
            incomplete: Vec::new(),
            fetching: Vec::new(),
            unknown: BTreeSet::new(),
        }
    }
}

impl Index {
    /// The oldest version that holds everything in this index.
    fn version_needed(&self) -> u32 {
        let models = self.models.iter().chain(&self.incomplete);
        if models.flat_map(|m| &m.files).any(|f| f.link.is_some()) {
            VERSION_WITH_PARTS
        } else {
            VERSION
        }
    }

    pub(super) fn get_mut(&mut self, id: &WeightsId) -> Option<&mut StoredModel> {
        self.models.iter_mut().find(|m| &m.id == id)
    }

    /// List `id` though it lacks a file, if it is known at all.
    pub(super) fn list_incomplete(&mut self, id: &WeightsId) {
        if let Some(at) = self.incomplete.iter().position(|m| &m.id == id) {
            self.models.push(self.incomplete.swap_remove(at));
        }
    }

    /// Mark `id` as the most recently used.
    pub(super) fn touch(&mut self, id: &WeightsId) -> bool {
        let next = self.uses.saturating_add(1);
        let Some(model) = self.get_mut(id) else {
            return false;
        };
        model.last_used = next;
        self.uses = next;
        true
    }

    /// Add a model, or bring what is recorded about it up to date, keeping
    /// its pin and its place in the order of use.
    pub(super) fn upsert(&mut self, model: StoredModel) {
        match self.get_mut(&model.id) {
            Some(known) => {
                *known = StoredModel {
                    pinned: known.pinned,
                    last_used: known.last_used,
                    ..model
                }
            }
            None => self.models.push(model),
        }
    }
}

/// The index, held under its lock until dropped.
pub(super) struct OpenIndex {
    dir: PathBuf,
    pub(super) index: Index,
    _guard: FileGuard,
}

impl OpenIndex {
    /// Wait for the lock and read the index of the store in `dir`, which
    /// must exist. No index file is an empty index, and is made one at
    /// once, with the files that are here before it.
    pub(super) async fn open(dir: &Path) -> Result<Self, StoreError> {
        let dir = tokio::fs::canonicalize(dir).await?;
        let guard = lock_file(&dir.join(INDEX_NAME)).await;
        let index = read(&dir).await?;
        let is_new = !tokio::fs::try_exists(dir.join(INDEX_NAME)).await?;
        let mut open = Self {
            dir,
            index,
            _guard: guard,
        };
        if is_new {
            let here = layout::scan(&open.dir).await?;
            let whole = here.into_iter().filter(|(_, f)| f.whole > 0);
            open.index.unknown = whole.map(|(hash, _)| hash).collect();
            open.save().await?;
        }
        Ok(open)
    }

    /// The store's directory, in the one spelling locks are taken by.
    pub(super) fn dir(&self) -> &Path {
        &self.dir
    }

    /// Replace the index file with this index.
    pub(super) async fn save(&mut self) -> Result<(), StoreError> {
        self.index.version = self.index.version_needed();
        let text = serde_json::to_vec_pretty(&self.index).map_err(std::io::Error::other)?;
        // Only the holder of the lock writes, so one name is enough; what
        // an interrupted write left is overwritten.
        let temporary = self.dir.join("index.json.new");
        let mut file = tokio::fs::File::create(&temporary).await?;
        file.write_all(&text).await?;
        // A failed write is reported here and nowhere else.
        file.flush().await?;
        file.sync_all().await?;
        tokio::fs::rename(&temporary, self.dir.join(INDEX_NAME)).await?;
        Ok(())
    }
}

/// Read the index without waiting for the lock: the file is always whole.
pub(super) async fn read(dir: &Path) -> Result<Index, StoreError> {
    let path = dir.join(INDEX_NAME);
    let damaged = |reason: String| StoreError::Index {
        path: path.clone(),
        reason,
    };
    match tokio::fs::symlink_metadata(&path).await {
        Ok(meta) if !meta.is_file() => return Err(damaged("not a regular file".into())),
        Ok(meta) if meta.len() > MAX_INDEX_BYTES => return Err(damaged("too large".into())),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Index::default()),
        Err(e) => return Err(e.into()),
    }
    let bytes = tokio::fs::read(&path).await?;
    let mut index: Index = serde_json::from_slice(&bytes).map_err(|e| damaged(e.to_string()))?;
    if index.version != VERSION && index.version != VERSION_WITH_PARTS {
        return Err(damaged(format!("version {} is not known", index.version)));
    }
    // Hashes become file names, so nothing else may stand in their place.
    let known = index.models.iter().chain(&index.incomplete);
    let hashes = known.flat_map(|m| &m.files);
    let fetched = index.fetching.iter().flat_map(|f| &f.files);
    let mut hashes = hashes
        .chain(fetched)
        .map(|f| &f.sha256)
        .chain(&index.unknown);
    if hashes.any(|hash| !is_sha256_hex(hash)) {
        return Err(damaged("a file's hash is not a SHA-256".into()));
    }
    // So do link names, inside the model's own directory.
    let listed = index.models.iter().chain(&index.incomplete);
    let mut links = listed
        .flat_map(|m| &m.files)
        .filter_map(|f| f.link.as_deref());
    if links.any(|name| file_name_problem(name).is_some()) {
        return Err(damaged(
            "a part's link name is not a plain file name".into(),
        ));
    }
    let known = std::mem::take(&mut index.models).into_iter();
    for model in known.chain(std::mem::take(&mut index.incomplete)) {
        let mut here = !model.files.is_empty();
        for file in &model.files {
            here &= !is_gone(dir, file).await;
        }
        if here {
            index.models.push(model);
        } else if model.pinned {
            index.incomplete.push(model);
        }
    }
    Ok(index)
}

/// Whether every file is in `dir` under its hash, with its size.
pub(super) async fn all_present(dir: &Path, files: &[StoredPart]) -> bool {
    for file in files {
        if !is_present(dir, file).await {
            return false;
        }
    }
    true
}

/// Whether the file is known not to be there. One that is there but
/// damaged keeps its model listed: the next use fetches it again.
async fn is_gone(dir: &Path, file: &StoredPart) -> bool {
    let path = dir.join(blob_name(&file.sha256));
    let meta = tokio::fs::symlink_metadata(path).await;
    meta.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

/// Whether the file is there with its size.
pub(super) async fn is_present(dir: &Path, file: &StoredPart) -> bool {
    match tokio::fs::symlink_metadata(dir.join(blob_name(&file.sha256))).await {
        Ok(meta) => meta.is_file() && (file.size_bytes == 0 || meta.len() == file.size_bytes),
        Err(_) => false,
    }
}
