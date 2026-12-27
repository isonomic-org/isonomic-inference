// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The holder's side of a transfer between devices: which weight files
//! this store has, and their bytes from some offset on.
//!
//! Only files the catalogue names are ever served, found by their SHA-256,
//! never by a path a caller gives. A file is served from its final name,
//! which exists only after its whole hash matched, so a download still in
//! progress is never sent. The receiver checks the hash again; the holder
//! does not re-hash before serving, so a request costs no read of the
//! whole file. Who may ask is the engine's rule (the `compute` role).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use futures_util::StreamExt;
use tokio::io::AsyncReadExt;

use crate::download::{ModelError, ModelSpec};
use crate::file_name::file_name_problem;
use crate::lock::lock_file;
use crate::manifest::Manifest;
use crate::source::{ByteStream, SourceReply, WeightSource};

/// The largest frame of file bytes sent at once.
pub const WEIGHTS_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Why a file is not served.
#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    /// No weight file with that hash is in this store.
    #[error("no weight file with that hash is held here")]
    NotHeld,
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// The weight files one models directory may serve to another device.
#[derive(Debug, Clone)]
pub struct WeightStore {
    dir: PathBuf,
    /// Every name a file goes by in the catalogue, by its hash: two
    /// models may share a file under names of their own.
    by_hash: HashMap<String, Vec<ModelSpec>>,
}

impl WeightStore {
    /// A store over `dir` that knows the files in `specs`. A spec whose
    /// name is not one plain name is left out.
    pub fn new(dir: impl Into<PathBuf>, specs: impl IntoIterator<Item = ModelSpec>) -> Self {
        let mut by_hash: HashMap<String, Vec<ModelSpec>> = HashMap::new();
        for spec in specs {
            if file_name_problem(&spec.file_name).is_none() {
                let names = by_hash
                    .entry(spec.sha256_hex.to_ascii_lowercase())
                    .or_default();
                if !names.iter().any(|s| s.file_name == spec.file_name) {
                    names.push(spec);
                }
            }
        }
        Self {
            dir: dir.into(),
            by_hash,
        }
    }

    /// A store over `dir` that knows every file of every catalogue entry.
    pub fn for_manifest(dir: impl Into<PathBuf>, manifest: &Manifest) -> Self {
        Self::new(dir, manifest.entries().iter().flat_map(|e| e.specs()))
    }

    /// The directory served from.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Of `hashes`, those this store holds: a regular file at the name the
    /// catalogue gives, of the size it gives. In the order asked.
    pub async fn held(&self, hashes: &[String]) -> Vec<String> {
        let mut found = Vec::new();
        for hash in hashes {
            if self.present(hash).await.is_some() {
                found.push(hash.clone());
            }
        }
        found
    }

    /// The spec and the size of a held file, under the first of its names
    /// that is here.
    async fn present(&self, hash: &str) -> Option<(&ModelSpec, u64)> {
        for spec in self.by_hash.get(&hash.to_ascii_lowercase())? {
            let Ok(meta) = tokio::fs::symlink_metadata(self.dir.join(&spec.file_name)).await else {
                continue;
            };
            let len = meta.len();
            if meta.is_file() && (spec.size_bytes == 0 || spec.size_bytes == len) {
                return Some((spec, len));
            }
        }
        None
    }

    /// The bytes of the file with SHA-256 `hash` from `offset` to its end;
    /// from its start when `offset` is past the end (the receiver's part
    /// file is longer than the file, so it starts again).
    pub async fn open_range(&self, hash: &str, offset: u64) -> Result<RangeRead, ServeError> {
        let (spec, _) = self.present(hash).await.ok_or(ServeError::NotHeld)?;
        let mut file = open_no_follow(&self.dir.join(&spec.file_name)).await?;
        let total = file.metadata().await?.len();
        let offset = if offset > total { 0 } else { offset };
        tokio::io::AsyncSeekExt::seek(&mut file, std::io::SeekFrom::Start(offset)).await?;
        Ok(RangeRead {
            start: offset,
            total,
            name: spec.file_name.clone(),
            file,
        })
    }

    /// Remove the held file with SHA-256 `hash`, under every name it has,
    /// as the store's limit asks (see [`crate::plan_eviction`]); `false`
    /// when it was not held. It
    /// waits for any download of that file in this store to finish first.
    pub async fn remove(&self, hash: &str) -> Result<bool, ServeError> {
        let Some(specs) = self.by_hash.get(&hash.to_ascii_lowercase()) else {
            return Ok(false);
        };
        let canonical = tokio::fs::canonicalize(&self.dir).await?;
        let mut removed = false;
        for spec in specs {
            let _held = lock_file(&canonical.join(&spec.file_name)).await;
            let path = self.dir.join(&spec.file_name);
            match tokio::fs::symlink_metadata(&path).await {
                Ok(meta) if meta.is_file() => {
                    tokio::fs::remove_file(&path).await?;
                    removed = true;
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(removed)
    }
}

async fn open_no_follow(path: &Path) -> std::io::Result<tokio::fs::File> {
    let mut options = tokio::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW);
    options.open(path).await
}

/// An open file, positioned at the first byte to send.
#[derive(Debug)]
pub struct RangeRead {
    /// The first byte sent.
    pub start: u64,
    /// The size of the whole file.
    pub total: u64,
    /// The file's name in the catalogue, for errors.
    name: String,
    file: tokio::fs::File,
}

impl RangeRead {
    /// The rest of the file, in frames of at most `frame_bytes` (at least
    /// one byte). A read that fails partway is the source's failure
    /// ([`ModelError::Source`]), so a receiver goes on to its next source.
    pub fn frames(self, frame_bytes: usize) -> ByteStream {
        frame_stream(self.file, self.total - self.start, self.name, frame_bytes)
    }
}

/// `remaining` bytes of `reader` in frames of at most `frame_bytes`. A
/// read error ends the stream with [`ModelError::Source`] for `name`; a
/// reader that ends early ends the stream, and the receiver's size check
/// catches the short file.
pub(crate) fn frame_stream<R>(
    reader: R,
    remaining: u64,
    name: String,
    frame_bytes: usize,
) -> ByteStream
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    let frame = frame_bytes.max(1);
    futures_util::stream::unfold((reader, remaining), move |(mut reader, remaining)| {
        let name = name.clone();
        async move {
            if remaining == 0 {
                return None;
            }
            let want = remaining.min(frame as u64) as usize;
            let mut buf = BytesMut::zeroed(want);
            let mut filled = 0;
            while filled < want {
                match reader.read(&mut buf[filled..]).await {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(e) => {
                        let error = ModelError::Source {
                            name,
                            reason: format!("reading the held file failed: {e}"),
                        };
                        return Some((Err(error), (reader, 0)));
                    }
                }
            }
            if filled == 0 {
                // The file got shorter while it was read.
                return None;
            }
            buf.truncate(filled);
            let bytes: Bytes = buf.freeze();
            Some((Ok(bytes), (reader, remaining - filled as u64)))
        }
    })
    .boxed()
}

/// Another store on this machine as a source: a second models directory,
/// or, in tests, the far end of a transfer between devices.
#[derive(Debug, Clone, Copy)]
pub struct StoreSource<'a> {
    pub store: &'a WeightStore,
}

#[async_trait]
impl WeightSource for StoreSource<'_> {
    async fn open(&self, spec: &ModelSpec, offset: u64) -> Result<SourceReply, ModelError> {
        let range = self
            .store
            .open_range(&spec.sha256_hex, offset)
            .await
            .map_err(|e| ModelError::Source {
                name: spec.file_name.clone(),
                reason: e.to_string(),
            })?;
        Ok(SourceReply {
            start: range.start,
            total: range.total,
            body: range.frames(WEIGHTS_FRAME_BYTES),
        })
    }
}
