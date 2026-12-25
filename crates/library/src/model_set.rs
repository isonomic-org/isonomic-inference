// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Ensuring every file of a model, for a model whose weights are split.
//!
//! The files are checked and fetched one after the other, each with every
//! guarantee of [`crate::ensure_model_using`]. The model is present only
//! when the call returns: every file verified. Progress covers the set: one
//! `Started` with the size of all files, `Received` counting from the first
//! byte of the first file (again with `Started` when a file starts over
//! from zero), and one `Cached` or `Done` at the end. A file of unknown
//! size adds nothing to the total, which is then a lower bound.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::download::{
    download_limit, ensure_model_from_any, DownloadProgress, ModelError, ModelSpec,
};
use crate::file_name::file_name_problem;
use crate::options::DownloadOptions;
use crate::source::{PublishedSource, WeightSource};

/// Ensure every file in `specs` is present and verified under `cache_dir`,
/// downloading what is missing. Returns their paths in the same order; the
/// first is the one the model server loads. Every name and size is checked
/// before anything touches the disk or the network; no file, or a name
/// listed twice (in any case), is refused.
pub async fn ensure_model_files(
    client: &reqwest::Client,
    specs: &[ModelSpec],
    cache_dir: &Path,
    options: &DownloadOptions,
    progress: impl FnMut(DownloadProgress),
) -> Result<Vec<PathBuf>, ModelError> {
    let source = PublishedSource { client };
    ensure_model_files_from(&[&source], specs, cache_dir, options, progress).await
}

/// Refuse a set that could not be fetched whatever is on the disk.
pub(crate) fn check_specs(specs: &[ModelSpec]) -> Result<(), ModelError> {
    if specs.is_empty() {
        return Err(ModelError::InvalidFileName {
            name: String::new(),
            reason: "the model lists no file",
        });
    }
    let mut names = HashSet::new();
    for spec in specs {
        let invalid = |reason| ModelError::InvalidFileName {
            name: spec.file_name.clone(),
            reason,
        };
        if let Some(reason) = file_name_problem(&spec.file_name) {
            return Err(invalid(reason));
        }
        // Some file systems do not tell names apart by case.
        if !names.insert(spec.file_name.to_lowercase()) {
            return Err(invalid("the file name is listed twice"));
        }
        download_limit(spec)?;
    }
    Ok(())
}

/// [`ensure_model_files`] reading each file from the sources in order, as
/// [`crate::ensure_model_from_any`] does.
pub async fn ensure_model_files_from(
    sources: &[&dyn WeightSource],
    specs: &[ModelSpec],
    cache_dir: &Path,
    options: &DownloadOptions,
    mut progress: impl FnMut(DownloadProgress),
) -> Result<Vec<PathBuf>, ModelError> {
    check_specs(specs)?;
    let total_bytes = specs
        .iter()
        .fold(0u64, |sum, spec| sum.saturating_add(spec.size_bytes));

    let mut paths = Vec::with_capacity(specs.len());
    let mut before: u64 = 0;
    // The file whose transfer was last announced.
    let mut started: Option<usize> = None;
    let mut fetched = false;
    for (index, spec) in specs.iter().enumerate() {
        let path = ensure_model_from_any(sources, spec, cache_dir, options, |event| match event {
            DownloadProgress::Started { .. } => {
                fetched = true;
                // The set starts once; a file that starts again from zero
                // is announced again, since its count goes back.
                if started.is_none_or(|last| last == index) {
                    progress(DownloadProgress::Started { total_bytes });
                }
                started = Some(index);
            }
            DownloadProgress::Received { bytes, .. } => progress(DownloadProgress::Received {
                bytes: before.saturating_add(bytes),
                total_bytes,
            }),
            DownloadProgress::Verifying => progress(DownloadProgress::Verifying),
            DownloadProgress::Done => fetched = true,
            DownloadProgress::Cached => {}
        })
        .await?;
        let size = match spec.size_bytes {
            0 => tokio::fs::metadata(&path).await?.len(),
            size => size,
        };
        before = before.saturating_add(size);
        paths.push(path);
    }
    progress(if fetched {
        DownloadProgress::Done
    } else {
        DownloadProgress::Cached
    });
    Ok(paths)
}
