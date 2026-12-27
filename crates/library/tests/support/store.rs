// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! A model store in a temporary directory, a catalogue of small models and
//! sources that send them from memory.
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bytes::Bytes;
use isonomic_model_library::{
    DownloadOptions, FreeSpace, Manifest, ModelEntry, ModelError, ModelSpec, ModelStore,
    SourceReply, StoreError, StoreLimit, StoreUse, WeightSource, WeightsId,
};
use sha2::{Digest, Sha256};

pub fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// A manifest of models, each made of the given file contents.
pub fn manifest(models: &[(&str, &[&[u8]])]) -> Manifest {
    let entries: Vec<serde_json::Value> = models
        .iter()
        .map(|(id, files)| {
            let name = |i: usize| match files.len() {
                1 => format!("{id}.gguf"),
                n => format!("{id}-{:05}-of-{n:05}.gguf", i + 1),
            };
            let file = |i: usize| {
                serde_json::json!({
                    "file_name": name(i),
                    "source_url": format!("https://example.invalid/{}", name(i)),
                    "sha256": sha(files[i]),
                    "size_bytes": files[i].len(),
                })
            };
            let mut entry = file(0);
            entry["id"] = (*id).into();
            entry["name"] = format!("Model {id}").into();
            entry["capabilities"] = serde_json::json!(["chat"]);
            entry["license"] = serde_json::json!({
                "name": "MIT", "commercial_use": true, "url": "https://example.invalid/l"
            });
            entry["size_bytes"] = files.iter().map(|f| f.len()).sum::<usize>().into();
            if files.len() > 1 {
                entry["files"] = (0..files.len()).map(file).collect();
            }
            entry
        })
        .collect();
    let json = serde_json::json!({ "default_chat": models[0].0, "models": entries });
    Manifest::from_json(&json.to_string()).unwrap()
}

/// Sends files from memory, and counts how often each is asked for.
#[derive(Default)]
pub struct Memory {
    files: HashMap<String, Vec<u8>>,
    asked: Mutex<Vec<String>>,
}

impl Memory {
    pub fn new(files: &[&[u8]]) -> Self {
        Self {
            files: files.iter().map(|f| (sha(f), f.to_vec())).collect(),
            asked: Mutex::default(),
        }
    }

    pub fn asked(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
}

#[async_trait]
impl WeightSource for Memory {
    async fn open(&self, spec: &ModelSpec, offset: u64) -> Result<SourceReply, ModelError> {
        self.asked.lock().unwrap().push(spec.sha256_hex.clone());
        let bytes = self.files.get(&spec.sha256_hex).cloned();
        let bytes = bytes.ok_or_else(|| ModelError::Source {
            name: spec.file_name.clone(),
            reason: "not here".into(),
        })?;
        let rest = Bytes::from(bytes[offset as usize..].to_vec());
        Ok(SourceReply {
            start: offset,
            total: bytes.len() as u64,
            body: Box::pin(futures_util::stream::iter([Ok(rest)])),
        })
    }
}

pub struct Free(u64);

impl FreeSpace for Free {
    fn available_bytes(&self, _dir: &Path) -> Option<u64> {
        Some(self.0)
    }
}

pub fn options(free: u64) -> DownloadOptions {
    DownloadOptions {
        free_space: Arc::new(Free(free)),
        ..DownloadOptions::default()
    }
}

pub fn limit(bytes: u64) -> StoreUse {
    StoreUse {
        limit: StoreLimit {
            limit_bytes: Some(bytes),
            keep_free_bytes: 0,
        },
        ..StoreUse::default()
    }
}

pub struct Fixture {
    _dir: tempfile::TempDir,
    pub store: ModelStore,
    pub manifest: Manifest,
    pub source: Memory,
}

/// One part of a model of parts: its role, its format and its bytes.
pub type Part<'a> = (&'a str, &'a str, &'a [u8]);

/// A manifest of models of parts, each part named `<id>-<role>.<format>`.
pub fn parts_manifest(models: &[(&str, &[Part])]) -> Manifest {
    let entries: Vec<serde_json::Value> = models
        .iter()
        .map(|(id, parts)| {
            let parts: Vec<serde_json::Value> = parts
                .iter()
                .map(|(role, format, bytes)| {
                    let name = format!("{id}-{role}.{format}");
                    serde_json::json!({
                        "role": role, "format": format, "file_name": name,
                        "source_url": format!("https://example.invalid/{name}"),
                        "sha256": sha(bytes), "size_bytes": bytes.len(),
                    })
                })
                .collect();
            let mut entry = parts[0].clone();
            let entry_map = entry.as_object_mut().unwrap();
            entry_map.remove("role");
            entry_map.remove("size_bytes");
            entry["id"] = (*id).into();
            entry["name"] = format!("Model {id}").into();
            entry["capabilities"] = serde_json::json!(["chat"]);
            entry["license"] = serde_json::json!({
                "name": "MIT", "commercial_use": true, "url": "https://example.invalid/l"
            });
            let size: u64 = parts
                .iter()
                .map(|p| p["size_bytes"].as_u64().unwrap())
                .sum();
            entry["size_bytes"] = size.into();
            entry["parts"] = parts.into();
            entry
        })
        .collect();
    let json = serde_json::json!({ "default_chat": models[0].0, "models": entries });
    Manifest::from_json(&json.to_string()).unwrap()
}

impl Fixture {
    pub fn new(models: &[(&str, &[&[u8]])]) -> Self {
        let files: Vec<&[u8]> = models.iter().flat_map(|(_, f)| f.iter().copied()).collect();
        Self::with(manifest(models), &files)
    }

    /// A store for models of parts.
    pub fn of_parts(models: &[(&str, &[Part])]) -> Self {
        let files: Vec<&[u8]> = models
            .iter()
            .flat_map(|(_, parts)| parts.iter().map(|p| p.2))
            .collect();
        Self::with(parts_manifest(models), &files)
    }

    fn with(manifest: Manifest, files: &[&[u8]]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            store: ModelStore::new(dir.path().join("models")),
            _dir: dir,
            manifest,
            source: Memory::new(files),
        }
    }

    pub fn entry(&self, id: &str) -> &ModelEntry {
        let id = isonomic_inference_core::ModelRef::new(id);
        self.manifest.get(&id).unwrap()
    }

    pub fn id(&self, id: &str) -> WeightsId {
        self.entry(id).weights_id()
    }

    pub async fn ensure(&self, id: &str, in_use: &StoreUse) -> Result<Vec<PathBuf>, StoreError> {
        self.ensure_with(id, in_use, 1 << 40).await
    }

    pub async fn ensure_with(
        &self,
        id: &str,
        in_use: &StoreUse,
        free: u64,
    ) -> Result<Vec<PathBuf>, StoreError> {
        let entry = self.entry(id);
        self.store
            .ensure(entry, &[&self.source], &options(free), in_use, |_| {})
            .await
    }

    /// The catalogue ids listed, sorted.
    pub async fn listed(&self) -> Vec<String> {
        let models = self.store.models().await.unwrap();
        let ids = models.into_iter().map(|m| m.catalogue_id.unwrap());
        let mut ids: Vec<String> = ids.map(|id| id.to_string()).collect();
        ids.sort();
        ids
    }

    /// The weight files on the disk, sorted.
    pub fn blobs(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.store.dir())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.ends_with(".gguf"))
            .collect();
        names.sort();
        names
    }
}

/// A source that waits to be let go before it answers.
pub struct Held<'a> {
    inner: &'a Memory,
    pub reached: tokio::sync::Notify,
    pub go: tokio::sync::Notify,
}

#[async_trait]
impl WeightSource for Held<'_> {
    async fn open(&self, spec: &ModelSpec, offset: u64) -> Result<SourceReply, ModelError> {
        self.reached.notify_one();
        self.go.notified().await;
        self.inner.open(spec, offset).await
    }
}

impl<'a> Held<'a> {
    pub fn new(inner: &'a Memory) -> Self {
        Self {
            inner,
            reached: Default::default(),
            go: Default::default(),
        }
    }
}
