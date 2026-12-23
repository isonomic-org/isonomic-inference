// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Importing a model file the person already has.

use std::path::{Path, PathBuf};

use isonomic_inference_core::{Capability, ModelRef};
use isonomic_model_library::{
    weights_id, DownloadOptions, DownloadProgress, ImportError, Manifest, ModelStore, StoreError,
    StoreLimit, StoreUse, StoredModel,
};
use sha2::{Digest, Sha256};

/// A small GGUF file: text and number metadata, tensors of 32-bit floats,
/// and their data.
fn gguf(texts: &[(&str, &str)], numbers: &[(&str, u32)], tensors: &[(&str, u64)]) -> Vec<u8> {
    let mut out = b"GGUF".to_vec();
    out.extend(3u32.to_le_bytes());
    out.extend((tensors.len() as u64).to_le_bytes());
    out.extend(((texts.len() + numbers.len()) as u64).to_le_bytes());
    let string = |out: &mut Vec<u8>, s: &str| {
        out.extend((s.len() as u64).to_le_bytes());
        out.extend(s.as_bytes());
    };
    for (key, value) in texts {
        string(&mut out, key);
        out.extend(8u32.to_le_bytes());
        string(&mut out, value);
    }
    for (key, value) in numbers {
        string(&mut out, key);
        out.extend(4u32.to_le_bytes());
        out.extend(value.to_le_bytes());
    }
    for (name, count) in tensors {
        string(&mut out, name);
        out.extend(1u32.to_le_bytes());
        out.extend(count.to_le_bytes());
        out.extend(0u32.to_le_bytes());
        out.extend(0u64.to_le_bytes());
    }
    let data: u64 = tensors.iter().map(|(_, n)| n * 4).sum();
    out.resize(out.len() + data as usize, 7);
    out
}

const LLAMA: (&str, &str) = ("general.architecture", "llama");

fn chat_model(name: &str) -> Vec<u8> {
    gguf(
        &[LLAMA, ("general.name", name), ("general.license", "mit")],
        &[("general.file_type", 15), ("llama.context_length", 4096)],
        &[("token_embd.weight", 64)],
    )
}

struct Fixture {
    dir: tempfile::TempDir,
    store: ModelStore,
    manifest: Manifest,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            store: ModelStore::new(dir.path().join("models")),
            manifest: Manifest::builtin(),
            dir,
        }
    }

    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    async fn import(&self, path: &Path) -> Result<StoredModel, ImportError> {
        self.import_with(path, &StoreUse::default()).await
    }

    async fn import_with(
        &self,
        path: &Path,
        in_use: &StoreUse,
    ) -> Result<StoredModel, ImportError> {
        let options = DownloadOptions::default();
        self.store
            .import(path, &self.manifest, &options, in_use, |_| {})
            .await
    }
}

#[tokio::test]
async fn an_import_is_copied_described_and_never_served() {
    let f = Fixture::new();
    let bytes = chat_model("My\nmodel");
    let path = f.write("my model:v1.gguf", &bytes);
    let mut events = Vec::new();
    let options = DownloadOptions::default();
    let model = f
        .store
        .import(&path, &f.manifest, &options, &StoreUse::default(), |e| {
            events.push(e)
        })
        .await
        .unwrap();
    assert_eq!(events.first(), Some(&DownloadProgress::Verifying));
    assert_eq!(events.last(), Some(&DownloadProgress::Done));
    let hash = hex::encode(Sha256::digest(&bytes));
    assert_eq!(model.id.as_str(), hash);
    assert_eq!(model.model_ref(), ModelRef::new(hash.as_str()));
    assert_eq!(model.name, "Mymodel");
    assert_eq!(model.catalogue_id, None);
    let about = model.imported.unwrap();
    assert_eq!(about.file_name, "my model:v1.gguf");
    assert_eq!(about.architecture, "llama");
    assert_eq!(about.capability, Capability::Chat);
    assert_eq!(about.context_length, Some(4096));
    assert_eq!(about.quantisation.as_deref(), Some("Q4_K_M"));
    assert_eq!(about.license.as_deref(), Some("mit"));
    // The original stays, and the store has its own copy.
    assert!(path.exists());
    std::fs::remove_file(&path).unwrap();
    let stored = f.store.paths(&model.id).await.unwrap();
    assert_eq!(std::fs::read(&stored[0]).unwrap(), bytes);
    let served = f.store.weight_store(&f.manifest);
    assert!(served.held(&[hash]).await.is_empty());
}

#[tokio::test]
async fn embedding_and_reranking_models_are_told_apart() {
    let f = Fixture::new();
    for (pooling, tensor, capability) in [
        (0, "token_embd.weight", Capability::Chat),
        (1, "token_embd.weight", Capability::Embeddings),
        (4, "token_embd.weight", Capability::Rerank),
        (1, "cls.weight", Capability::Rerank),
    ] {
        let bytes = gguf(&[LLAMA], &[("llama.pooling_type", pooling)], &[(tensor, 8)]);
        let model = f.import(&f.write("m.gguf", &bytes)).await.unwrap();
        assert_eq!(model.name, "m", "the file name stands in for a name");
        assert_eq!(model.imported.unwrap().capability, capability, "{pooling}");
    }
    assert_eq!(f.store.models().await.unwrap().len(), 4);
}

#[tokio::test]
async fn what_is_not_a_whole_model_is_refused_and_nothing_is_stored() {
    let f = Fixture::new();
    let adapter = gguf(&[LLAMA, ("general.type", "adapter")], &[], &[("a", 1)]);
    let projector = gguf(&[("general.architecture", "clip")], &[], &[("a", 1)]);
    let empty = gguf(&[LLAMA], &[], &[]);
    let lost_name = gguf(&[LLAMA], &[("split.count", 2)], &[("a", 1)]);
    let mut short = chat_model("m");
    short.truncate(short.len() - 200);
    for bytes in [
        &b"PK not a model"[..],
        &adapter,
        &projector,
        &empty,
        &lost_name,
        &short,
    ] {
        let refused = f.import(&f.write("m.gguf", bytes)).await.unwrap_err();
        assert!(matches!(refused, ImportError::NotAModel(_)), "{refused}");
    }
    let folder = f.import(f.dir.path()).await.unwrap_err();
    assert!(matches!(folder, ImportError::NotAModel(_)), "{folder}");
    let missing = f.import(Path::new("/nonexistent/m.gguf")).await;
    assert!(matches!(
        missing.unwrap_err(),
        ImportError::Store(StoreError::Io(_))
    ));
    assert!(!f.store.dir().exists());
}

#[tokio::test]
async fn any_file_of_a_split_model_brings_the_others() {
    let f = Fixture::new();
    let first = gguf(&[LLAMA], &[("split.count", 2)], &[("token_embd.weight", 8)]);
    let second = gguf(&[], &[("split.count", 2)], &[("blk.0.attn_q.weight", 8)]);
    let path = f.write("big-00002-of-00002.gguf", &second);
    let refused = f.import(&path).await.unwrap_err();
    assert!(matches!(&refused, ImportError::MissingPart(n) if n == "big-00001-of-00002.gguf"));
    f.write("big-00001-of-00002.gguf", &first);
    let model = f.import(&path).await.unwrap();
    assert_eq!(model.name, "big");
    let hashes = [&first, &second].map(|b| hex::encode(Sha256::digest(b)));
    let expected = weights_id(&[&hashes[0], &hashes[1]]).unwrap();
    assert_eq!(model.id, expected);
    let paths = f.store.paths(&model.id).await.unwrap();
    assert_eq!(std::fs::read(&paths[0]).unwrap(), first);
    assert_eq!(std::fs::read(&paths[1]).unwrap(), second);
}

#[tokio::test]
async fn the_first_file_may_hold_only_the_description() {
    let f = Fixture::new();
    let first = gguf(&[LLAMA], &[("split.count", 2)], &[]);
    let path = f.write("big-00001-of-00002.gguf", &first);
    f.write(
        "big-00002-of-00002.gguf",
        &gguf(&[], &[("split.count", 2)], &[]),
    );
    let refused = f.import(&path).await.unwrap_err();
    assert!(matches!(&refused, ImportError::NotAModel(why) if why.contains("no weights")));
    let second = gguf(&[], &[("split.count", 2)], &[("cls.output.weight", 8)]);
    f.write("big-00002-of-00002.gguf", &second);
    let model = f.import(&path).await.unwrap();
    assert_eq!(model.imported.unwrap().capability, Capability::Rerank);
}

#[tokio::test]
async fn nothing_goes_for_an_import_that_is_refused() {
    let f = Fixture::new();
    let room = |bytes| StoreUse {
        limit: StoreLimit {
            limit_bytes: Some(bytes),
            keep_free_bytes: 0,
        },
        ..StoreUse::default()
    };
    let old = f
        .import(&f.write("old.gguf", &chat_model("Old")))
        .await
        .unwrap();
    // The second part is a copy of the first.
    let part = gguf(&[LLAMA], &[("split.count", 2)], &[("a.weight", 8)]);
    f.write("big-00001-of-00002.gguf", &part);
    let path = f.write("big-00002-of-00002.gguf", &part);
    let mut in_use = room(old.size_bytes() + 1);
    in_use.elsewhere.insert(old.id.clone());
    f.import_with(&path, &in_use).await.unwrap_err();
    assert_eq!(f.store.models().await.unwrap(), [old]);
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_is_imported_under_the_name_it_has() {
    // Download caches keep files by hash, with links that have the names.
    let f = Fixture::new();
    let first = gguf(&[LLAMA], &[("split.count", 2)], &[("token_embd.weight", 8)]);
    let second = gguf(&[], &[("split.count", 2)], &[("blk.0.attn_q.weight", 8)]);
    let link = |blob: &str, bytes: &[u8], name: &str| {
        let path = f.dir.path().join(name);
        std::os::unix::fs::symlink(f.write(blob, bytes), &path).unwrap();
        path
    };
    let path = link("blob1", &first, "big-00001-of-00002.gguf");
    link("blob2", &second, "big-00002-of-00002.gguf");
    let model = f.import(&path).await.unwrap();
    assert_eq!((model.name.as_str(), model.files.len()), ("big", 2));
    // A link with a name of its own leads to the parts beside its target.
    let other = tempfile::tempdir().unwrap();
    for name in ["current.gguf", "big-00001-of-00002.gguf"] {
        let alone = other.path().join(name);
        f.write("huge-00001-of-00002.gguf", &first);
        f.write("huge-00002-of-00002.gguf", &second);
        let target = f.dir.path().join("huge-00001-of-00002.gguf");
        std::os::unix::fs::symlink(target, &alone).unwrap();
        let again = f.import(&alone).await.unwrap();
        assert_eq!(
            (again.id.as_str(), again.files.len()),
            (model.id.as_str(), 2)
        );
    }
    let one = gguf(&[LLAMA], &[], &[("token_embd.weight", 8)]);
    let model = f.import(&link("blob3", &one, "small.gguf")).await.unwrap();
    assert_eq!(model.imported.unwrap().file_name, "small.gguf");
}

#[tokio::test]
async fn a_catalogue_model_is_listed_as_itself() {
    let mut f = Fixture::new();
    let bytes = chat_model("whatever");
    f.manifest = Manifest::from_json(
        &serde_json::json!({ "default_chat": "known", "models": [{
            "id": "known", "name": "Known", "file_name": "known.gguf",
            "source_url": "https://example.invalid/known.gguf",
            "sha256": hex::encode(Sha256::digest(&bytes)), "size_bytes": bytes.len(),
            "capabilities": ["chat"],
            "license": {"name": "MIT", "commercial_use": true, "url": "https://example.invalid/l"}
        }]})
        .to_string(),
    )
    .unwrap();
    let model = f.import(&f.write("x.gguf", &bytes)).await.unwrap();
    assert_eq!(model.catalogue_id, Some(ModelRef::new("known")));
    assert_eq!((model.name.as_str(), model.imported), ("Known", None));
}

#[tokio::test]
async fn the_last_copy_of_an_import_is_never_removed_for_room() {
    let f = Fixture::new();
    let old = f
        .import(&f.write("a.gguf", &chat_model("a")))
        .await
        .unwrap();
    let next = f.write("b.gguf", &chat_model("b"));
    let mut in_use = StoreUse {
        limit: StoreLimit {
            limit_bytes: Some(old.size_bytes() + 10),
            keep_free_bytes: 0,
        },
        ..StoreUse::default()
    };
    let refused = f.import_with(&next, &in_use).await.unwrap_err();
    assert!(matches!(refused, ImportError::Store(StoreError::NoRoom(_))));
    assert_eq!(f.store.models().await.unwrap(), std::slice::from_ref(&old));
    // With a copy on another device it may go.
    in_use.elsewhere.insert(old.id.clone());
    let new = f.import_with(&next, &in_use).await.unwrap();
    assert_eq!(f.store.models().await.unwrap(), [new]);
}
