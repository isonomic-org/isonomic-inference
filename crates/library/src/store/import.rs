// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Importing a model file the person already has.
//!
//! The file is read for what it says about itself, hashed, and copied into
//! the store through the one downloader, with the person's own file as the
//! source; the original is left as it is. An import is never offered to
//! another device: only the catalogue's files are served.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use isonomic_estimate::{GgufError, GgufHeader, Value};

use super::header::{clean, describe, title, Imported};
use super::{record, spec_part, ModelStore, StoreError, StoreUse, StoredModel};
use crate::describe::weights_id;
use crate::download::{DownloadProgress, ModelError, ModelSpec};
use crate::manifest::Manifest;
use crate::model_files::{split_name, split_part, split_stem};
use crate::options::DownloadOptions;
use crate::serve::{frame_stream, WEIGHTS_FRAME_BYTES};
use crate::source::{SourceReply, WeightSource};
use crate::writer::file_sha256;

/// The most files one split model may have.
const MAX_PARTS: usize = 1000;

/// Why a file was not imported. Nothing was changed.
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    /// The file is not a model that can be loaded.
    #[error("not a model that can be imported: {0}")]
    NotAModel(String),
    /// A split model's other file is not next to the one given.
    #[error("the model is split into several files and {0:?} is missing")]
    MissingPart(String),
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl From<std::io::Error> for ImportError {
    fn from(error: std::io::Error) -> Self {
        ImportError::Store(error.into())
    }
}

impl From<GgufError> for ImportError {
    fn from(error: GgufError) -> Self {
        match error {
            GgufError::Io(e) => e.into(),
            other => ImportError::NotAModel(other.to_string()),
        }
    }
}

impl ModelStore {
    /// Import the model in the file at `path`; for a split model, any one
    /// of its files, with the others next to it. Room is made as for a
    /// fetch. A file that is one of `manifest`'s models is listed as that
    /// model, not as an import. Progress starts with `Verifying` while the
    /// original is hashed.
    pub async fn import(
        &self,
        path: &Path,
        manifest: &Manifest,
        options: &DownloadOptions,
        in_use: &StoreUse,
        mut progress: impl FnMut(DownloadProgress),
    ) -> Result<StoredModel, ImportError> {
        let originals = originals(path).await?;
        let (name, imported) = {
            let originals = originals.clone();
            tokio::task::spawn_blocking(move || read_headers(&originals))
                .await
                .map_err(std::io::Error::other)??
        };
        progress(DownloadProgress::Verifying);
        let mut specs = Vec::with_capacity(originals.len());
        let mut source = LocalFiles::default();
        for original in originals {
            let sha256_hex = file_sha256(&original).await?;
            specs.push(ModelSpec {
                file_name: String::new(),
                url: String::new(),
                size_bytes: tokio::fs::metadata(&original).await?.len(),
                sha256_hex: sha256_hex.clone(),
            });
            source.by_hash.insert(sha256_hex, original);
        }
        let hashes: Vec<&str> = specs.iter().map(|s| s.sha256_hex.as_str()).collect();
        let id = weights_id(&hashes).expect("one or more SHA-256 hashes");
        let model = match manifest.by_weights(&id) {
            Some(entry) => record(entry, id.clone()),
            None => StoredModel {
                id: id.clone(),
                name,
                catalogue_id: None,
                imported: Some(imported),
                files: specs.iter().map(spec_part).collect(),
                pinned: false,
                last_used: 0,
            },
        };
        tokio::fs::create_dir_all(self.dir())
            .await
            .map_err(StoreError::from)?;
        self.fetch(model, &specs, &[&source], options, in_use, progress)
            .await?;
        let mut models = self.models().await?;
        let at = models.iter().position(|m| m.id == id);
        Ok(models.swap_remove(at.ok_or(StoreError::NotStored)?))
    }
}

/// Every file of the model at `path`, in order. The name given counts
/// first: the file may be a link to one that is called something else, with
/// links to the other parts next to it. Where that does not give a whole
/// split model, the file the link leads to may.
async fn originals(path: &Path) -> Result<Vec<PathBuf>, ImportError> {
    let resolved = tokio::fs::canonicalize(path).await?;
    let given = parts_beside(path);
    let complete = check(&given).await;
    if complete.is_err() || given.len() == 1 {
        let beside = parts_beside(&resolved);
        if beside.len() > 1 && check(&beside).await.is_ok() {
            return Ok(beside);
        }
    }
    complete.map(|()| given)
}

/// `path`, or every part of the split model whose part its name says it is.
fn parts_beside(path: &Path) -> Vec<PathBuf> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    match (split_part(name), split_stem(name)) {
        (Some((_, count)), Some(stem)) if (2..=MAX_PARTS).contains(&count) => (1..=count)
            .map(|part| path.with_file_name(split_name(stem, part, count)))
            .collect(),
        _ => vec![path.to_path_buf()],
    }
}

async fn check(files: &[PathBuf]) -> Result<(), ImportError> {
    for file in files {
        match tokio::fs::metadata(file).await {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => return Err(ImportError::NotAModel("not a regular file".into())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && files.len() > 1 => {
                return Err(ImportError::MissingPart(shown_name(file)))
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

fn shown_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    clean(&name.to_string_lossy())
}

/// Check every file's header against the file, and read the model's name
/// and description from the first.
fn read_headers(files: &[PathBuf]) -> Result<(String, Imported), ImportError> {
    let mut first: Option<GgufHeader> = None;
    for path in files {
        let file = std::fs::File::open(path)?;
        let len = file.metadata()?.len();
        let mut reader = Counted {
            inner: std::io::BufReader::new(file),
            read: 0,
        };
        let header = GgufHeader::read(&mut reader)?;
        let whole = header
            .tensors
            .iter()
            .fold(reader.read, |sum, t| sum.saturating_add(t.bytes));
        if whole > len {
            let name = shown_name(path);
            return Err(ImportError::NotAModel(format!("{name:?} is cut short")));
        }
        let parts = header.get("split.count").and_then(Value::as_u64);
        if parts.is_some_and(|n| n > 1 && n != files.len() as u64) {
            return Err(ImportError::NotAModel(
                "the file is one part of a split model and does not have its original name".into(),
            ));
        }
        match &mut first {
            None => first = Some(header),
            // The first file may hold only the description.
            Some(first) => first.tensors.extend(header.tensors),
        }
    }
    let first = first.expect("a model has a first file");
    let file_name = shown_name(&files[0]);
    let imported = describe(&first, &file_name).map_err(ImportError::NotAModel)?;
    let name = title(&first).unwrap_or_else(|| {
        let stem = split_stem(&file_name).or_else(|| file_name.strip_suffix(".gguf"));
        stem.unwrap_or(&file_name).to_string()
    });
    Ok((name, imported))
}

/// Counts the bytes read through it: the length of a header.
struct Counted<R> {
    inner: R,
    read: u64,
}

impl<R: std::io::Read> std::io::Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read += n as u64;
        Ok(n)
    }
}

/// The person's own files as a source, by hash.
#[derive(Default)]
struct LocalFiles {
    by_hash: HashMap<String, PathBuf>,
}

#[async_trait]
impl WeightSource for LocalFiles {
    async fn open(&self, spec: &ModelSpec, offset: u64) -> Result<SourceReply, ModelError> {
        let failed = |reason: String| ModelError::Source {
            name: spec.file_name.clone(),
            reason,
        };
        let path = self.by_hash.get(&spec.sha256_hex);
        let path = path.ok_or_else(|| failed("not one of the files given".into()))?;
        let opened = async {
            let mut file = tokio::fs::File::open(path).await?;
            let total = file.metadata().await?.len();
            let start = if offset > total { 0 } else { offset };
            tokio::io::AsyncSeekExt::seek(&mut file, std::io::SeekFrom::Start(start)).await?;
            Ok::<_, std::io::Error>((file, start, total))
        };
        let (file, start, total) = opened.await.map_err(|e| failed(e.to_string()))?;
        let name = spec.file_name.clone();
        Ok(SourceReply {
            start,
            total,
            body: frame_stream(file, total - start, name, WEIGHTS_FRAME_BYTES),
        })
    }
}
