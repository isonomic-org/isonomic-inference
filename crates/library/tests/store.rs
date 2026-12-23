// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The model store: names by hash, the index, and room made by removing
//! what was used longest ago.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bytes::Bytes;
use isonomic_model_library::{
    blob_name, DownloadOptions, FreeSpace, Manifest, ModelEntry, ModelError, ModelSpec, ModelStore,
    SourceReply, StoreError, StoreLimit, StoreUse, WeightSource, WeightsId,
};
use sha2::{Digest, Sha256};

fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// A manifest of models, each made of the given file contents.
fn manifest(models: &[(&str, &[&[u8]])]) -> Manifest {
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
struct Memory {
    files: HashMap<String, Vec<u8>>,
    asked: Mutex<Vec<String>>,
}

impl Memory {
    fn new(files: &[&[u8]]) -> Self {
        Self {
            files: files.iter().map(|f| (sha(f), f.to_vec())).collect(),
            asked: Mutex::default(),
        }
    }

    fn asked(&self) -> usize {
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

struct Free(u64);

impl FreeSpace for Free {
    fn available_bytes(&self, _dir: &Path) -> Option<u64> {
        Some(self.0)
    }
}

fn options(free: u64) -> DownloadOptions {
    DownloadOptions {
        free_space: Arc::new(Free(free)),
        ..DownloadOptions::default()
    }
}

fn limit(bytes: u64) -> StoreUse {
    StoreUse {
        limit: StoreLimit {
            limit_bytes: Some(bytes),
            keep_free_bytes: 0,
        },
        ..StoreUse::default()
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    store: ModelStore,
    manifest: Manifest,
    source: Memory,
}

impl Fixture {
    fn new(models: &[(&str, &[&[u8]])]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let files: Vec<&[u8]> = models.iter().flat_map(|(_, f)| f.iter().copied()).collect();
        Self {
            store: ModelStore::new(dir.path().join("models")),
            _dir: dir,
            manifest: manifest(models),
            source: Memory::new(&files),
        }
    }

    fn entry(&self, id: &str) -> &ModelEntry {
        let id = isonomic_inference_core::ModelRef::new(id);
        self.manifest.get(&id).unwrap()
    }

    fn id(&self, id: &str) -> WeightsId {
        self.entry(id).weights_id()
    }

    async fn ensure(&self, id: &str, in_use: &StoreUse) -> Result<Vec<PathBuf>, StoreError> {
        self.ensure_with(id, in_use, 1 << 40).await
    }

    async fn ensure_with(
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
    async fn listed(&self) -> Vec<String> {
        let models = self.store.models().await.unwrap();
        let ids = models.into_iter().map(|m| m.catalogue_id.unwrap());
        let mut ids: Vec<String> = ids.map(|id| id.to_string()).collect();
        ids.sort();
        ids
    }

    /// The weight files on the disk, sorted.
    fn blobs(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.store.dir())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.ends_with(".gguf"))
            .collect();
        names.sort();
        names
    }
}

const A: &[u8] = &[b'a'; 100];
const B: &[u8] = &[b'b'; 100];
const C: &[u8] = &[b'c'; 100];

#[tokio::test]
async fn a_model_is_kept_under_its_hash_and_listed() {
    let f = Fixture::new(&[("a", &[A])]);
    assert!(f.store.models().await.unwrap().is_empty());
    let paths = f.ensure("a", &StoreUse::default()).await.unwrap();
    assert_eq!(paths, [f.store.dir().join(blob_name(&sha(A)))]);
    assert_eq!(std::fs::read(&paths[0]).unwrap(), A);
    let models = f.store.models().await.unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id.as_str(), sha(A));
    assert_eq!(models[0].name, "Model a");
    assert_eq!(models[0].size_bytes(), 100);
    assert_eq!(f.store.paths(&f.id("a")).await.unwrap(), paths);
    // A second call reuses the file.
    f.ensure("a", &StoreUse::default()).await.unwrap();
    assert_eq!(f.source.asked(), 1);
}

#[tokio::test]
async fn a_split_model_is_found_by_the_names_the_server_expects() {
    let f = Fixture::new(&[("ab", &[A, B]), ("bc", &[B, C])]);
    let paths = f.ensure("ab", &StoreUse::default()).await.unwrap();
    let names: Vec<_> = paths.iter().map(|p| p.file_name().unwrap()).collect();
    assert_eq!(
        names,
        ["model-00001-of-00002.gguf", "model-00002-of-00002.gguf"]
    );
    assert_eq!(std::fs::read(&paths[0]).unwrap(), A);
    assert_eq!(std::fs::read(&paths[1]).unwrap(), B);
    // The part both models have is stored, and fetched, once.
    f.ensure("bc", &StoreUse::default()).await.unwrap();
    assert_eq!(f.source.asked(), 3);
    assert_eq!(f.blobs().len(), 3);
    // Removing one model leaves the shared part to the other.
    f.store.remove(&f.id("ab")).await.unwrap();
    assert!(!paths[0].exists() && !paths[1].parent().unwrap().exists());
    assert_eq!(f.listed().await, ["bc"]);
    assert_eq!(f.blobs().len(), 2);
    let left = f.store.paths(&f.id("bc")).await.unwrap();
    assert_eq!(std::fs::read(&left[0]).unwrap(), B);
}

#[tokio::test]
async fn a_fetch_past_the_limit_removes_what_was_used_longest_ago() {
    let f = Fixture::new(&[("a", &[A]), ("b", &[B]), ("c", &[C])]);
    let in_use = limit(250);
    f.ensure("a", &in_use).await.unwrap();
    f.ensure("b", &in_use).await.unwrap();
    f.store.touch(&f.id("a")).await.unwrap();
    f.ensure("c", &in_use).await.unwrap();
    assert_eq!(f.listed().await, ["a", "c"]);
    assert_eq!(f.blobs().len(), 2);
}

#[tokio::test]
async fn pinned_and_loaded_models_stay_and_a_full_store_says_so() {
    let f = Fixture::new(&[("a", &[A]), ("b", &[B]), ("c", &[C])]);
    let mut in_use = limit(250);
    f.ensure("a", &in_use).await.unwrap();
    f.ensure("b", &in_use).await.unwrap();
    f.store.set_pinned(&f.id("a"), true).await.unwrap();
    in_use.loaded = HashSet::from([f.id("b")]);
    let refused = f.ensure("c", &in_use).await.unwrap_err();
    assert!(matches!(refused, StoreError::NoRoom(_)), "{refused}");
    assert_eq!(f.listed().await, ["a", "b"], "nothing was removed");
    assert_eq!(f.source.asked(), 2, "nothing was fetched");
    // Once b is unloaded it is the one to go, though a is older.
    in_use.loaded.clear();
    f.ensure("c", &in_use).await.unwrap();
    assert_eq!(f.listed().await, ["a", "c"]);
    // A pin survives the model being ensured again.
    f.ensure("a", &in_use).await.unwrap();
    let models = f.store.models().await.unwrap();
    assert!(models.iter().any(|m| m.id == f.id("a") && m.pinned));
    // The person can remove it all the same.
    f.store.remove(&f.id("a")).await.unwrap();
    assert_eq!(f.listed().await, ["c"]);
}

#[tokio::test]
async fn a_full_disk_makes_room_and_a_resumed_part_counts_once() {
    let f = Fixture::new(&[("a", &[A]), ("b", &[B])]);
    let keep = StoreUse {
        limit: StoreLimit {
            limit_bytes: None,
            keep_free_bytes: 50,
        },
        ..StoreUse::default()
    };
    f.ensure("a", &keep).await.unwrap();
    // 60 of b's 100 bytes are on the disk: 40 more leave 50 free.
    let part = format!("{}.1-0.part", blob_name(&sha(B)));
    std::fs::write(f.store.dir().join(part), &B[..60]).unwrap();
    f.ensure_with("b", &keep, 90).await.unwrap();
    assert_eq!(f.listed().await, ["a", "b"]);
    f.store.remove(&f.id("b")).await.unwrap();
    // Without the part, a has to go.
    f.ensure_with("b", &keep, 100).await.unwrap();
    assert_eq!(f.listed().await, ["b"]);
}

#[tokio::test]
async fn a_cached_model_needs_no_room() {
    let f = Fixture::new(&[("a", &[A])]);
    f.ensure("a", &limit(100)).await.unwrap();
    f.ensure("a", &limit(10)).await.unwrap();
    assert_eq!(f.listed().await, ["a"]);
}

#[tokio::test]
async fn files_from_earlier_versions_are_taken_over() {
    let f = Fixture::new(&[("a", &[A]), ("ab", &[A, B]), ("c", &[C])]);
    assert_eq!(f.store.adopt(&f.manifest).await.unwrap(), 0);
    std::fs::create_dir(f.store.dir()).unwrap();
    let write = |name: &str, bytes: &[u8]| {
        std::fs::write(f.store.dir().join(name), bytes).unwrap();
    };
    write("a.gguf", A);
    write("ab-00002-of-00002.gguf", B);
    // Not c: another size, and an unfinished download of the real one.
    write("c.gguf", b"something else");
    write("c.gguf.7-0.part", &C[..10]);
    assert_eq!(f.store.adopt(&f.manifest).await.unwrap(), 2);
    assert_eq!(f.listed().await, ["a", "ab"]);
    assert!(!f.store.dir().join("a.gguf").exists());
    assert!(f.store.dir().join("c.gguf").exists());
    assert_eq!(f.store.adopt(&f.manifest).await.unwrap(), 0);
    f.ensure("ab", &StoreUse::default()).await.unwrap();
    assert_eq!(f.source.asked(), 0, "nothing is fetched again");
    let resumed = format!("{}.7-0.part", blob_name(&sha(C)));
    assert!(f.store.dir().join(resumed).exists());
    f.ensure("c", &StoreUse::default()).await.unwrap();
    assert_eq!(f.listed().await, ["a", "ab", "c"]);
}

#[tokio::test]
async fn a_model_whose_file_is_gone_is_not_listed_and_a_damaged_index_is_an_error() {
    let f = Fixture::new(&[("a", &[A]), ("b", &[B])]);
    f.ensure("a", &StoreUse::default()).await.unwrap();
    let b = f.ensure("b", &StoreUse::default()).await.unwrap();
    std::fs::remove_file(&b[0]).unwrap();
    assert_eq!(f.listed().await, ["a"]);
    let missing = f.store.paths(&f.id("b")).await.unwrap_err();
    assert!(matches!(missing, StoreError::NotStored));

    let index = f.store.dir().join("index.json");
    let good = std::fs::read_to_string(&index).unwrap();
    for bad in [
        "not json".to_string(),
        good.replace("\"version\": 1", "\"version\": 2"),
        good.replace(
            &format!("\"sha256\": \"{}\"", sha(A)),
            "\"sha256\": \"../x\"",
        ),
    ] {
        assert_ne!(bad, good);
        std::fs::write(&index, &bad).unwrap();
        let refused = f.ensure("a", &limit(10)).await.unwrap_err();
        assert!(matches!(refused, StoreError::Index { .. }), "{refused}");
        assert_eq!(std::fs::read_to_string(&index).unwrap(), bad);
    }
    // Moved away, the files are listed again.
    std::fs::remove_file(&index).unwrap();
    assert_eq!(f.store.adopt(&f.manifest).await.unwrap(), 1);
    assert_eq!(f.listed().await, ["a"]);
}

/// A source that waits to be let go before it answers.
struct Held<'a> {
    inner: &'a Memory,
    reached: tokio::sync::Notify,
    go: tokio::sync::Notify,
}

#[async_trait]
impl WeightSource for Held<'_> {
    async fn open(&self, spec: &ModelSpec, offset: u64) -> Result<SourceReply, ModelError> {
        self.reached.notify_one();
        self.go.notified().await;
        self.inner.open(spec, offset).await
    }
}

#[tokio::test]
async fn a_fetch_counts_what_another_one_is_bringing() {
    let f = Fixture::new(&[("a", &[A]), ("b", &[B]), ("c", &[C])]);
    let in_use = limit(250);
    f.ensure("a", &in_use).await.unwrap();
    let held = Held {
        inner: &f.source,
        reached: Default::default(),
        go: Default::default(),
    };
    let opts = options(1 << 40);
    let sources: [&dyn WeightSource; 1] = [&held];
    let slow = f
        .store
        .ensure(f.entry("b"), &sources, &opts, &in_use, |_| {});
    let second = async {
        held.reached.notified().await;
        // a and the coming b leave 50 bytes, so a goes for c.
        let done = f.ensure("c", &in_use).await;
        held.go.notify_one();
        done
    };
    let (slow, second) = tokio::join!(slow, second);
    slow.unwrap();
    second.unwrap();
    assert_eq!(f.listed().await, ["b", "c"]);
}

#[tokio::test]
async fn the_store_serves_the_catalogues_files_by_hash_only() {
    let f = Fixture::new(&[("a", &[A]), ("b", &[B])]);
    f.ensure("a", &StoreUse::default()).await.unwrap();
    std::fs::write(f.store.dir().join(blob_name(&sha(C))), C).unwrap();
    let served = f.store.weight_store(&f.manifest);
    let asked = [sha(A), sha(B), sha(C)];
    assert_eq!(served.held(&asked).await, [sha(A)]);
    assert_eq!(served.open_range(&sha(A), 0).await.unwrap().total, 100);
}
