// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Which models are being fetched, by this process or another one.
//!
//! A fetch holds a lock of its own from beginning to end and notes the
//! files it wants in the index. A note whose lock is free was left by a
//! fetch that ended without its model.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use isonomic_inference_core::{timeout, WeightsId};
use serde::{Deserialize, Serialize};

use super::index::{OpenIndex, StoredPart};
use crate::download::{ModelError, ModelSpec};
use crate::lock::{lock_file, try_lock_file, FileGuard};
use crate::options::DownloadOptions;
use crate::source::WeightSource;

/// The files one fetch wants, as the index notes them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct FetchNote {
    pub(super) id: WeightsId,
    pub(super) files: Vec<StoredPart>,
}

impl FetchNote {
    pub(super) fn wants(&self, sha256: &str) -> bool {
        self.files.iter().any(|f| f.sha256 == sha256)
    }
}

/// `dir` is the canonical one, as for every lock.
fn lock_path(dir: &Path, id: &WeightsId) -> PathBuf {
    dir.join(format!("{id}.fetch"))
}

/// Wait for any other fetch of `id` to end, and hold its place.
pub(super) async fn begin(dir: &Path, id: &WeightsId) -> std::io::Result<FileGuard> {
    let dir = tokio::fs::canonicalize(dir).await?;
    Ok(lock_file(&lock_path(&dir, id)).await)
}

/// Drop the notes of fetches that ended. Called under the index's lock.
/// Where locks do not reach other processes, none is known to have ended.
pub(super) fn keep_running(open: &mut OpenIndex) {
    let dir = open.dir().to_path_buf();
    let runs = |note: &FetchNote| {
        !try_lock_file(&lock_path(&dir, &note.id)).is_some_and(|guard| guard.across_processes())
    };
    open.index.fetching.retain(runs);
}

/// Check that some source has each of `specs`, by opening it and reading
/// nothing: no model is removed for one that cannot be had. Those that can
/// are added to `checked`.
pub(super) async fn can_be_had(
    sources: &[&dyn WeightSource],
    specs: &[ModelSpec],
    options: &DownloadOptions,
    checked: &mut HashSet<String>,
) -> Result<(), ModelError> {
    for spec in specs {
        let name = &spec.file_name;
        let mut failed = Some(ModelError::Source {
            name: name.clone(),
            reason: "no source was given".into(),
        });
        for source in sources {
            let limit = options.stall_limit;
            let open = source.open(spec, 0);
            // Zero is no limit, as for the download itself.
            let reply = if limit.is_zero() {
                Some(open.await)
            } else {
                timeout(&*options.clock, limit, open).await
            };
            failed = match reply {
                Some(Ok(_)) => None,
                Some(Err(e)) => Some(e),
                None => Some(ModelError::Stalled {
                    name: name.clone(),
                    limit,
                }),
            };
            if failed.is_none() {
                break;
            }
        }
        if let Some(error) = failed {
            return Err(error);
        }
        checked.insert(spec.sha256_hex.to_ascii_lowercase());
    }
    Ok(())
}
