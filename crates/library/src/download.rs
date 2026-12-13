// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Model download: checksum-verified fetch with progress reporting, cached
//! under a models directory chosen by the caller, from the published
//! address or any other [`WeightSource`].
//!
//! The file a caller receives has always been hashed in full: a download is
//! written to its own `.part` file and renamed into place only after the
//! SHA-256 of the whole file matches, and a cached file is hashed again
//! before it is reused. The file name must be one plain name, so the file
//! stays inside the models directory. A download may not be longer than the
//! size the spec expects. One call at a time works on a given file, within
//! a process and across processes that share the models directory (see
//! `lock.rs`); the others wait and then reuse what it verified.
//!
//! While that lock is held across processes, the part file of an
//! interrupted download (a dropped connection, a stalled server, a caller
//! that gave up, a killed process) is resumed with a range request, and its
//! bytes are hashed again with the rest; other part files of the model are
//! removed. Free space is checked before the first byte, a server that
//! sends nothing for the stall limit is given up on, and writing and
//! hashing run on a blocking thread (see `transfer.rs` and `writer.rs`).

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::file_name::file_name_problem;
use crate::lock::lock_file;
use crate::options::DownloadOptions;
use crate::part_file::take_stale_part;
use crate::source::{PublishedSource, WeightSource};
use crate::transfer::{download, Job};
use crate::writer::file_sha256;

/// The most any one download may be, in bytes, whatever its spec says.
pub const MAX_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024 * 1024;

/// A downloadable model file with its integrity metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSpec {
    /// File name under the cache directory: one plain name, see
    /// [`crate::file_name_problem`].
    pub file_name: String,
    /// Direct download URL.
    pub url: String,
    /// Expected SHA-256 of the file, lowercase hex.
    pub sha256_hex: String,
    /// Expected size in bytes: the progress total when the server omits
    /// Content-Length, and the most the download may be. Zero means unknown;
    /// then only [`MAX_DOWNLOAD_BYTES`] applies.
    pub size_bytes: u64,
}

/// Progress events reported during `ensure_model`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadProgress {
    Started {
        total_bytes: u64,
    },
    Received {
        bytes: u64,
        total_bytes: u64,
    },
    Verifying,
    /// A cached, checksum-verified copy was reused; no download happened.
    Cached,
    Done,
}

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("download failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("checksum mismatch for {name}: expected {expected}, got {actual}")]
    ChecksumMismatch {
        name: String,
        expected: String,
        actual: String,
    },
    /// The spec's file name is not one plain name; nothing was touched.
    #[error("model file name {name:?} is not accepted: {reason}")]
    InvalidFileName { name: String, reason: &'static str },
    /// The download is, or would be, longer than allowed; it was stopped and
    /// its partial file removed.
    #[error("download of {name} is larger than the {limit_bytes} bytes allowed")]
    TooLarge { name: String, limit_bytes: u64 },
    /// Something other than a regular file is at the model's path; it was
    /// left as it is.
    #[error("{} is not a regular file", path.display())]
    NotAFile { path: PathBuf },
    /// The models directory has less free space than the rest of the
    /// download needs; nothing was written.
    #[error(
        "not enough free space for {name}: {required_bytes} bytes needed, {available_bytes} available"
    )]
    NotEnoughSpace {
        name: String,
        required_bytes: u64,
        available_bytes: u64,
    },
    /// The server sent nothing for the stall limit. What arrived is kept
    /// for the next call to resume, where the models directory allows it.
    #[error("download of {name} stalled: nothing arrived for {limit:?}")]
    Stalled { name: String, limit: Duration },
    /// The source could not send the file, or sent something other than
    /// what was asked for. Another source may still have it.
    #[error("the source of {name} failed: {reason}")]
    Source { name: String, reason: String },
}

impl ModelError {
    /// Whether another source might succeed where this one failed: true
    /// for what a source sent or did not send, false for what is wrong
    /// here (the name, the path, the disk, the space).
    pub fn is_source_failure(&self) -> bool {
        matches!(
            self,
            ModelError::Http(_)
                | ModelError::ChecksumMismatch { .. }
                | ModelError::TooLarge { .. }
                | ModelError::Stalled { .. }
                | ModelError::Source { .. }
        )
    }
}

/// Ensure `spec` is present and checksum-verified under `cache_dir`, downloading if absent.
/// Returns the path to the verified model file.
pub async fn ensure_model(
    spec: &ModelSpec,
    cache_dir: &Path,
    progress: impl FnMut(DownloadProgress),
) -> Result<PathBuf, ModelError> {
    ensure_model_with(&reqwest::Client::new(), spec, cache_dir, progress).await
}

/// [`ensure_model`] with a caller-supplied HTTP client (proxy and timeout
/// policy belong to the caller).
pub async fn ensure_model_with(
    client: &reqwest::Client,
    spec: &ModelSpec,
    cache_dir: &Path,
    progress: impl FnMut(DownloadProgress),
) -> Result<PathBuf, ModelError> {
    ensure_model_using(
        client,
        spec,
        cache_dir,
        &DownloadOptions::default(),
        progress,
    )
    .await
}

/// [`ensure_model_with`] with the clock, free-space probe, stall limit and
/// progress interval set by the caller.
pub async fn ensure_model_using(
    client: &reqwest::Client,
    spec: &ModelSpec,
    cache_dir: &Path,
    options: &DownloadOptions,
    progress: impl FnMut(DownloadProgress),
) -> Result<PathBuf, ModelError> {
    let source = PublishedSource { client };
    ensure_model_from(&source, spec, cache_dir, options, progress).await
}

/// [`ensure_model_using`] reading from the sources in order: the first
/// that delivers a file with the right hash wins. A source that fails
/// (see [`ModelError::is_source_failure`]) hands over to the next, which
/// resumes what the failed one left where the file may be resumed; bytes
/// with a wrong hash are never kept. The last failure is returned when all
/// fail. No source is an error.
pub async fn ensure_model_from_any(
    sources: &[&dyn WeightSource],
    spec: &ModelSpec,
    cache_dir: &Path,
    options: &DownloadOptions,
    mut progress: impl FnMut(DownloadProgress),
) -> Result<PathBuf, ModelError> {
    let mut last = ModelError::Source {
        name: spec.file_name.clone(),
        reason: "no source was given".into(),
    };
    for source in sources {
        match ensure_model_from(*source, spec, cache_dir, options, &mut progress).await {
            Ok(path) => return Ok(path),
            Err(e) if e.is_source_failure() => last = e,
            Err(e) => return Err(e),
        }
    }
    Err(last)
}

/// [`ensure_model_using`] reading from `source`.
pub async fn ensure_model_from(
    source: &dyn WeightSource,
    spec: &ModelSpec,
    cache_dir: &Path,
    options: &DownloadOptions,
    mut progress: impl FnMut(DownloadProgress),
) -> Result<PathBuf, ModelError> {
    // Both checks come before anything touches the disk or the network.
    if let Some(reason) = file_name_problem(&spec.file_name) {
        return Err(ModelError::InvalidFileName {
            name: spec.file_name.clone(),
            reason,
        });
    }
    let limit_bytes = download_limit(spec)?;

    tokio::fs::create_dir_all(cache_dir).await?;
    let dest = cache_dir.join(&spec.file_name);
    let canonical = tokio::fs::canonicalize(cache_dir).await?;
    let held = lock_file(&canonical.join(&spec.file_name)).await;
    // Nobody else works on this file now, in any process: its part files
    // are left over from downloads that were interrupted, and the longest
    // is resumed. Without the lock across processes, another process may be
    // writing one, so they stay, and a download keeps no part file.
    let resumable = held.across_processes();
    let stale = if resumable {
        take_stale_part(cache_dir, &spec.file_name, limit_bytes).await
    } else {
        None
    };

    match tokio::fs::symlink_metadata(&dest).await {
        Ok(meta) if meta.is_file() => {
            progress(DownloadProgress::Verifying);
            if file_sha256(&dest).await? == spec.sha256_hex {
                if let Some(part) = stale {
                    part.discard();
                }
                progress(DownloadProgress::Cached);
                return Ok(dest);
            }
            // Corrupt or truncated cache entry: discard and re-download.
            tokio::fs::remove_file(&dest).await?;
        }
        Ok(_) => return Err(ModelError::NotAFile { path: dest }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }

    let job = Job {
        source,
        spec,
        options,
        dir: cache_dir,
        dest: &dest,
        limit_bytes,
        resumable,
    };
    download(&job, stale, held, &mut progress).await?;
    progress(DownloadProgress::Done);
    Ok(dest)
}

/// The most bytes `spec` may download: its own size, if it states one.
pub(crate) fn download_limit(spec: &ModelSpec) -> Result<u64, ModelError> {
    if spec.size_bytes > MAX_DOWNLOAD_BYTES {
        return Err(ModelError::TooLarge {
            name: spec.file_name.clone(),
            limit_bytes: MAX_DOWNLOAD_BYTES,
        });
    }
    Ok(match spec.size_bytes {
        0 => MAX_DOWNLOAD_BYTES,
        size => size,
    })
}
