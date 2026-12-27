// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Where the store keeps what.
//!
//! `<sha256>.gguf` is a weight file, whatever its format: the name is the
//! store's own. A model of one file is loaded from there. The model server
//! finds the other files of a split model by their names, which must follow
//! its pattern, so a split model also gets a directory `split/<id>/` with
//! one link per file, named the way the server expects. A model of parts
//! gets the same directory, each link named for its part's role and format
//! (`decoder.safetensors`). The links hold no bytes of their own.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use isonomic_inference_core::WeightsId;

use super::index::{StoredPart, INDEX_NAME};
use crate::download::ModelSpec;
use crate::file_name::file_name_problem;
use crate::lock::lock_file;
use crate::model_files::{is_sha256_hex, split_name};
use crate::part_file::is_part_of;

/// The name of the weight file with SHA-256 `sha256` in a store.
pub fn blob_name(sha256: &str) -> String {
    format!("{}.gguf", sha256.to_ascii_lowercase())
}

/// `spec` under its name in a store.
pub(super) fn by_hash(spec: &ModelSpec) -> ModelSpec {
    ModelSpec {
        file_name: blob_name(&spec.sha256_hex),
        ..spec.clone()
    }
}

fn split_dir(dir: &Path, id: &WeightsId) -> PathBuf {
    dir.join("split").join(id.as_str())
}

/// The paths to start the model server with, first file first. For a split
/// model or a model of parts this makes the links that are missing.
pub(super) async fn paths(
    dir: &Path,
    id: &WeightsId,
    files: &[StoredPart],
) -> std::io::Result<Vec<PathBuf>> {
    if let [only] = files {
        return Ok(vec![dir.join(blob_name(&only.sha256))]);
    }
    let links = split_dir(dir, id);
    tokio::fs::create_dir_all(&links).await?;
    let count = files.len();
    let mut paths = Vec::with_capacity(count);
    for (i, file) in files.iter().enumerate() {
        let name = match &file.link {
            Some(name) => name.clone(),
            None => split_name("model", i + 1, count),
        };
        let path = links.join(name);
        link(dir, &blob_name(&file.sha256), &path).await?;
        paths.push(path);
    }
    Ok(paths)
}

/// Make `path` a link to `blob` in the store, unless it is one already. The
/// link is relative, so a store that is moved keeps working.
#[cfg(unix)]
async fn link(_dir: &Path, blob: &str, path: &Path) -> std::io::Result<()> {
    let target = Path::new("../..").join(blob);
    match tokio::fs::read_link(path).await {
        Ok(existing) if existing == target => return Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        _ => tokio::fs::remove_file(path).await?,
    }
    match tokio::fs::symlink(&target, path).await {
        // Another caller for the same model made it first.
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        other => other,
    }
}

/// Where links need rights an ordinary program lacks: a second name for the
/// same file, made anew each time so it never names an older one.
#[cfg(not(unix))]
async fn link(dir: &Path, blob: &str, path: &Path) -> std::io::Result<()> {
    match tokio::fs::remove_file(path).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    tokio::fs::hard_link(dir.join(blob), path).await
}

/// Make sure that links can be made for the split model `id`: some drives
/// have none. The index is there to link to.
pub(super) async fn check_links(dir: &Path, id: &WeightsId) -> std::io::Result<()> {
    let links = split_dir(dir, id);
    let probe = links.join("probe");
    let made = async {
        tokio::fs::create_dir_all(&links).await?;
        link(dir, INDEX_NAME, &probe).await?;
        tokio::fs::remove_file(&probe).await
    };
    let made = made.await;
    // Only if it is empty: the links may be there already.
    let _ = tokio::fs::remove_dir(&links).await;
    match made {
        // Room for the link may still be made.
        Err(e) if !is_full(&e) => Err(std::io::Error::new(
            e.kind(),
            format!("a model of several files needs a drive that can hold links: {e}"),
        )),
        _ => Ok(()),
    }
}

/// Whether the disk, or the person's share of it, has no space left.
pub(super) fn is_full(error: &std::io::Error) -> bool {
    use std::io::ErrorKind::{QuotaExceeded, StorageFull};
    matches!(error.kind(), StorageFull | QuotaExceeded)
}

/// Remove a split model's links, if it has any.
pub(super) async fn remove_links(dir: &Path, id: &WeightsId) -> std::io::Result<()> {
    match tokio::fs::remove_dir_all(split_dir(dir, id)).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The bytes on the disk under one hash.
#[derive(Debug, Default)]
pub(super) struct OnDisk {
    /// The weight file.
    pub(super) whole: u64,
    /// Its unfinished downloads, all of them.
    pub(super) parts: u64,
    /// The longest of those, which the next fetch goes on with.
    pub(super) longest_part: u64,
}

/// Every weight file and unfinished download in the store, by hash.
pub(super) async fn scan(dir: &Path) -> std::io::Result<HashMap<String, OnDisk>> {
    let mut found: HashMap<String, OnDisk> = HashMap::new();
    let mut entries = tokio::fs::read_dir(dir).await?;
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(hash) = name.get(..64).filter(|h| is_sha256_hex(h)) else {
            continue;
        };
        let blob = blob_name(hash);
        let is_part = is_part_of(name, &blob);
        if name != blob && !is_part {
            continue;
        }
        // It may be gone by now: a download that just finished.
        let Ok(meta) = tokio::fs::symlink_metadata(entry.path()).await else {
            continue;
        };
        if meta.is_file() {
            let file = found.entry(hash.to_string()).or_default();
            if is_part {
                file.parts = file.parts.saturating_add(meta.len());
                file.longest_part = file.longest_part.max(meta.len());
            } else {
                file.whole = meta.len();
            }
        }
    }
    Ok(found)
}

/// Remove the weight file with this hash and its unfinished downloads. The
/// caller holds the file's lock.
pub(super) async fn remove_weights(dir: &Path, sha256: &str) -> std::io::Result<()> {
    let blob = blob_name(sha256);
    let mut entries = tokio::fs::read_dir(dir).await?;
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if (name == blob || is_part_of(name, &blob)) && entry.file_type().await?.is_file() {
            match tokio::fs::remove_file(entry.path()).await {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
    }
    Ok(())
}

/// Take over a file that an earlier version kept under its published name:
/// rename it, and any part of an interrupted download, to the name by hash.
/// Nothing is hashed here; a file is hashed before every use, as always.
pub(super) async fn adopt(dir: &Path, spec: &ModelSpec) -> std::io::Result<()> {
    let old = &spec.file_name;
    let new = blob_name(&spec.sha256_hex);
    if file_name_problem(old).is_some() || *old == new {
        return Ok(());
    }
    let mut found = Vec::new();
    let mut entries = tokio::fs::read_dir(dir).await?;
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if (name == old || is_part_of(name, old)) && entry.file_type().await?.is_file() {
            found.push(name.to_string());
        }
    }
    if found.is_empty() {
        return Ok(());
    }
    let canonical = tokio::fs::canonicalize(dir).await?;
    let old_lock = lock_file(&canonical.join(old)).await;
    let _new_lock = lock_file(&canonical.join(&new)).await;
    if !old_lock.across_processes() {
        // Another process may be writing them.
        return Ok(());
    }
    for name in found {
        let rest = &name[old.len()..];
        if rest.is_empty() {
            let meta = match tokio::fs::symlink_metadata(dir.join(&name)).await {
                Ok(meta) => meta,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            // Another file under that name is not this model.
            if spec.size_bytes != 0 && meta.len() != spec.size_bytes {
                continue;
            }
        }
        let to = dir.join(format!("{new}{rest}"));
        if tokio::fs::try_exists(&to).await? {
            continue;
        }
        match tokio::fs::rename(dir.join(&name), &to).await {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}
