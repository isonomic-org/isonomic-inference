// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Making room in the store before a fetch.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use isonomic_inference_core::WeightsId;

use super::index::{is_present, OpenIndex, StoredModel};
use super::{spec_part, Fetching, ModelStore, StoreError, StoreUse};
use crate::download::ModelSpec;
use crate::options::DownloadOptions;
use crate::part_file::part_bytes;
use crate::store_limit::{plan_eviction, StoredFile};

impl ModelStore {
    /// Remove the models used longest ago until what is missing of `wanted`
    /// fits the limit and the disk. Nothing is removed when it already fits
    /// or cannot be made to.
    ///
    /// Bytes already in a part file are on the disk but count for the
    /// limit; files other calls are fetching count as if they were here.
    pub(super) async fn make_room(
        &self,
        wanted: &StoredModel,
        fetching: &Fetching,
        options: &DownloadOptions,
        in_use: &StoreUse,
    ) -> Result<(), StoreError> {
        // Under the index's lock, so two fetches never count on the same
        // room.
        let mut open = OpenIndex::open(&self.dir).await?;
        let mut need = 0u64;
        let mut started = 0u64;
        for spec in fetching.specs.iter() {
            if !is_present(&self.dir, &spec_part(spec)).await {
                need = need.saturating_add(spec.size_bytes);
                started = started.saturating_add(self.part_bytes(spec).await);
            }
        }
        if need == 0 {
            return Ok(());
        }
        let mut files: Vec<StoredFile> = Vec::new();
        for model in &open.index.models {
            let loaded = in_use.loaded.contains(&model.id) || model.id == wanted.id;
            // Nothing published has an import, so it cannot be fetched again.
            let last_copy = model.imported.is_some() && !in_use.elsewhere.contains(&model.id);
            files.extend(model.files.iter().map(|f| StoredFile {
                sha256: f.sha256.clone(),
                bytes: f.size_bytes,
                last_used: model.last_used,
                pinned: model.pinned,
                loaded,
                last_copy,
            }));
        }
        let mut coming = 0u64;
        for spec in fetching.others() {
            if !is_present(&self.dir, &spec_part(&spec)).await {
                let rest = spec.size_bytes.saturating_sub(self.part_bytes(&spec).await);
                coming = coming.saturating_add(rest);
            }
            files.push(StoredFile {
                sha256: spec.sha256_hex.to_ascii_lowercase(),
                bytes: spec.size_bytes,
                last_used: u64::MAX,
                pinned: false,
                loaded: true,
                last_copy: false,
            });
        }
        // Space the system does not report is not a reason to remove
        // anything; the person's limit still holds.
        let free = match free_bytes(options, &self.dir).await {
            Some(free) => free.saturating_add(started).saturating_sub(coming),
            None => u64::MAX,
        };
        let plan = plan_eviction(&files, &in_use.limit, free, need)?;
        if plan.remove.is_empty() {
            return Ok(());
        }
        // A model without one of its files is no model: it goes whole.
        let gone: HashSet<WeightsId> = open
            .index
            .models
            .iter()
            .filter(|m| m.files.iter().any(|f| plan.remove.contains(&f.sha256)))
            .map(|m| m.id.clone())
            .collect();
        self.drop_models(&mut open, &gone).await
    }

    /// What an interrupted fetch of `spec` left to resume.
    async fn part_bytes(&self, spec: &ModelSpec) -> u64 {
        part_bytes(&self.dir, &spec.file_name)
            .await
            .min(spec.size_bytes)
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
