// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Model download: checksum-verified fetch with progress reporting, cached
//! under a models directory chosen by the caller.
//!
//! The file a caller receives has always been hashed in full: a download is
//! written to its own `.part` file and renamed into place only after its
//! SHA-256 matches, and a cached file is hashed again before it is reused.
//! The file name must be one plain name, so the file stays inside the models
//! directory. A download may not be longer than the size the spec expects.
//! One call at a time works on a given file, within a process and across
//! processes that share the models directory (see `lock.rs`); the others
//! wait and then reuse what it verified. While that lock is held across
//! processes, part files of the file left by a killed download are removed.

use std::path::{Path, PathBuf};

use futures_util::StreamExt;
use sha2::{Digest, Sha256};

use crate::file_name::file_name_problem;
use crate::lock::lock_file;
use crate::part_file::remove_stale_parts;
use crate::part_file::PartFile;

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
    // Nobody else works on this file now, in any process: part files of it
    // are left over from a download that was killed. Without the lock
    // across processes, another process may be writing one, so they stay.
    if held.across_processes() {
        remove_stale_parts(cache_dir, &spec.file_name).await;
    }

    match tokio::fs::symlink_metadata(&dest).await {
        Ok(meta) if meta.is_file() => {
            progress(DownloadProgress::Verifying);
            if file_sha256(&dest).await? == spec.sha256_hex {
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

    download(client, spec, cache_dir, &dest, limit_bytes, &mut progress).await?;
    progress(DownloadProgress::Done);
    Ok(dest)
}

/// The most bytes `spec` may download: its own size, if it states one.
fn download_limit(spec: &ModelSpec) -> Result<u64, ModelError> {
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

/// Fetch `spec` into a part file of its own, verify it and rename it to
/// `dest`. On any error the part file is removed.
async fn download(
    client: &reqwest::Client,
    spec: &ModelSpec,
    cache_dir: &Path,
    dest: &Path,
    limit_bytes: u64,
    progress: &mut impl FnMut(DownloadProgress),
) -> Result<(), ModelError> {
    let too_large = || ModelError::TooLarge {
        name: spec.file_name.clone(),
        limit_bytes,
    };
    let response = client.get(&spec.url).send().await?.error_for_status()?;
    if response
        .content_length()
        .is_some_and(|len| len > limit_bytes)
    {
        return Err(too_large());
    }
    let total_bytes = response.content_length().unwrap_or(spec.size_bytes);
    progress(DownloadProgress::Started { total_bytes });

    let (part, mut file) = PartFile::create(cache_dir, &spec.file_name).await?;
    let mut hasher = Sha256::new();
    let mut stream = response.bytes_stream();
    let mut received: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        received += chunk.len() as u64;
        if received > limit_bytes {
            // Dropping the stream closes the connection: nothing more is read.
            return Err(too_large());
        }
        hasher.update(&chunk);
        tokio::io::AsyncWriteExt::write_all(&mut file, &chunk).await?;
        progress(DownloadProgress::Received {
            bytes: received,
            total_bytes,
        });
    }
    tokio::io::AsyncWriteExt::flush(&mut file).await?;
    file.sync_all().await?;
    drop(file);

    progress(DownloadProgress::Verifying);
    let actual = hex::encode(hasher.finalize());
    if actual != spec.sha256_hex {
        return Err(ModelError::ChecksumMismatch {
            name: spec.file_name.clone(),
            expected: spec.sha256_hex.clone(),
            actual,
        });
    }
    part.persist(dest).await?;
    Ok(())
}

async fn file_sha256(path: &Path) -> std::io::Result<String> {
    use tokio::io::AsyncReadExt;
    let mut file = tokio::fs::File::open(path).await?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}
