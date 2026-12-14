// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! A model file moved from one store to another, the way it moves between
//! two of the person's devices: the holder serves catalogue files by hash,
//! the receiver runs the one downloader, and the whole-file hash decides.
//! A source that fails hands over to the next.

use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::StreamExt;
use isonomic_model_library::{
    ensure_model_from, ensure_model_from_any, DownloadOptions, DownloadProgress, ModelError,
    ModelSpec, ServeError, SourceReply, StoreSource, WeightSource, WeightStore,
};
use sha2::{Digest, Sha256};

fn patterned(len: usize) -> Vec<u8> {
    (0..len as u32).map(|i| (i % 251) as u8).collect()
}

fn spec_for(name: &str, bytes: &[u8]) -> ModelSpec {
    ModelSpec {
        file_name: name.into(),
        url: "http://127.0.0.1:9/unused".into(),
        sha256_hex: hex::encode(Sha256::digest(bytes)),
        size_bytes: bytes.len() as u64,
    }
}

/// A holder whose models directory has `bytes` under `spec`'s name.
fn holder(dir: &Path, spec: &ModelSpec, bytes: &[u8]) -> WeightStore {
    std::fs::write(dir.join(&spec.file_name), bytes).unwrap();
    WeightStore::new(dir, [spec.clone()])
}

/// Wraps a source: records each offset asked for, and can cut the reply
/// short after some bytes or send it from the wrong place.
struct Watched<'a> {
    inner: &'a dyn WeightSource,
    offsets: Arc<Mutex<Vec<u64>>>,
    cut_after: Option<usize>,
    wrong_start: bool,
}

impl<'a> Watched<'a> {
    fn new(inner: &'a dyn WeightSource) -> Self {
        Self {
            inner,
            offsets: Arc::default(),
            cut_after: None,
            wrong_start: false,
        }
    }

    fn offsets(&self) -> Vec<u64> {
        self.offsets.lock().unwrap().clone()
    }
}

#[async_trait]
impl WeightSource for Watched<'_> {
    async fn open(&self, spec: &ModelSpec, offset: u64) -> Result<SourceReply, ModelError> {
        self.offsets.lock().unwrap().push(offset);
        let mut reply = self.inner.open(spec, offset).await?;
        if self.wrong_start {
            reply.start = offset + 1;
        }
        if let Some(cut) = self.cut_after {
            let name = spec.file_name.clone();
            let mut body = reply.body;
            let first = async move {
                let mut taken = Vec::new();
                while taken.len() < cut {
                    match body.next().await {
                        Some(Ok(chunk)) => taken.extend_from_slice(&chunk),
                        _ => break,
                    }
                }
                taken.truncate(cut);
                Bytes::from(taken)
            }
            .await;
            reply.body = futures_util::stream::iter([
                Ok(first),
                Err(ModelError::Source {
                    name,
                    reason: "the connection was lost".into(),
                }),
            ])
            .boxed();
        }
        Ok(reply)
    }
}

fn part_files(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".part"))
        .collect()
}

#[tokio::test]
async fn a_file_moves_from_one_store_to_another() {
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let bytes = patterned(100_000);
    let spec = spec_for("model.gguf", &bytes);
    let store = holder(from.path(), &spec, &bytes);

    let mut events = Vec::new();
    let path = ensure_model_from(
        &StoreSource { store: &store },
        &spec,
        to.path(),
        &DownloadOptions::default(),
        |e| events.push(e),
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert!(events.contains(&DownloadProgress::Started {
        total_bytes: 100_000
    }));
    assert_eq!(events.last(), Some(&DownloadProgress::Done));
    assert!(part_files(to.path()).is_empty());
}

#[tokio::test]
async fn the_holder_serves_only_catalogue_files_it_holds_whole() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = patterned(1000);
    let spec = spec_for("a.gguf", &bytes);
    let short = spec_for("b.gguf", &patterned(2000));
    std::fs::write(dir.path().join("b.gguf"), patterned(10)).unwrap();
    std::fs::write(dir.path().join("a.gguf"), &bytes).unwrap();
    // A file the catalogue does not name is never found, even by its hash.
    std::fs::write(dir.path().join("secret.txt"), b"private").unwrap();
    let secret = hex::encode(Sha256::digest(b"private"));
    let store = WeightStore::new(dir.path(), [spec.clone(), short.clone()]);

    let asked = vec![
        spec.sha256_hex.to_uppercase(),
        short.sha256_hex.clone(),
        secret.clone(),
    ];
    assert_eq!(store.held(&asked).await, vec![asked[0].clone()]);
    assert!(matches!(
        store.open_range(&secret, 0).await,
        Err(ServeError::NotHeld)
    ));
    assert!(matches!(
        store.open_range(&short.sha256_hex, 0).await,
        Err(ServeError::NotHeld)
    ));

    // Ranges: from an offset, in frames no larger than asked.
    let range = store.open_range(&spec.sha256_hex, 300).await.unwrap();
    assert_eq!((range.start, range.total), (300, 1000));
    let frames: Vec<Bytes> = range.frames(256).map(|f| f.unwrap()).collect().await;
    assert!(frames.iter().all(|f| f.len() <= 256));
    assert_eq!(frames.concat(), bytes[300..]);
    let end = store.open_range(&spec.sha256_hex, 1000).await.unwrap();
    assert_eq!(end.frames(256).count().await, 0);
    // Past the end: the whole file, from its start.
    let past = store.open_range(&spec.sha256_hex, 1001).await.unwrap();
    assert_eq!((past.start, past.total), (0, 1000));
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_in_place_of_a_weight_file_is_not_served() {
    let dir = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let bytes = patterned(500);
    let spec = spec_for("a.gguf", &bytes);
    std::fs::write(elsewhere.path().join("target"), &bytes).unwrap();
    std::os::unix::fs::symlink(elsewhere.path().join("target"), dir.path().join("a.gguf")).unwrap();
    let store = WeightStore::new(dir.path(), [spec.clone()]);
    assert!(store
        .held(std::slice::from_ref(&spec.sha256_hex))
        .await
        .is_empty());
    assert!(store.open_range(&spec.sha256_hex, 0).await.is_err());
}

#[tokio::test]
async fn a_corrupt_copy_is_not_kept_and_the_next_source_serves() {
    let (bad, good, to) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let bytes = patterned(50_000);
    let spec = spec_for("model.gguf", &bytes);
    let mut corrupt = bytes.clone();
    corrupt[25_000] ^= 0xFF;
    let bad_store = holder(bad.path(), &spec, &corrupt);
    let good_store = holder(good.path(), &spec, &bytes);

    // Alone, the corrupt copy is refused and nothing is left behind.
    let err = ensure_model_from(
        &StoreSource { store: &bad_store },
        &spec,
        to.path(),
        &DownloadOptions::default(),
        |_| {},
    )
    .await
    .unwrap_err();
    assert!(
        matches!(err, ModelError::ChecksumMismatch { .. }),
        "{err:?}"
    );
    assert!(!to.path().join("model.gguf").exists());
    assert!(part_files(to.path()).is_empty());

    // With a second source, it serves.
    let first = StoreSource { store: &bad_store };
    let second = StoreSource { store: &good_store };
    let path = ensure_model_from_any(
        &[&first, &second],
        &spec,
        to.path(),
        &DownloadOptions::default(),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}

#[tokio::test]
async fn a_lost_peer_hands_over_and_the_next_source_resumes() {
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let bytes = patterned(80_000);
    let spec = spec_for("model.gguf", &bytes);
    let store = holder(from.path(), &spec, &bytes);
    let inner = StoreSource { store: &store };

    let mut lost = Watched::new(&inner);
    lost.cut_after = Some(30_000);
    let next = Watched::new(&inner);
    let path = ensure_model_from_any(
        &[&lost, &next],
        &spec,
        to.path(),
        &DownloadOptions::default(),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), bytes);
    assert_eq!(lost.offsets(), vec![0]);
    // The bytes that arrived were kept and hashed again, not fetched again.
    assert_eq!(next.offsets(), vec![30_000]);
}

#[tokio::test]
async fn a_reply_from_the_wrong_place_is_refused() {
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let bytes = patterned(1000);
    let spec = spec_for("model.gguf", &bytes);
    let store = holder(from.path(), &spec, &bytes);
    let inner = StoreSource { store: &store };
    let mut wrong = Watched::new(&inner);
    wrong.wrong_start = true;
    let err = ensure_model_from(
        &wrong,
        &spec,
        to.path(),
        &DownloadOptions::default(),
        |_| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(err, ModelError::Source { .. }), "{err:?}");
    assert!(err.is_source_failure());
}

#[tokio::test]
async fn a_problem_here_is_not_handed_to_another_source() {
    let to = tempfile::tempdir().unwrap();
    let from = tempfile::tempdir().unwrap();
    let bytes = patterned(10);
    let mut spec = spec_for("model.gguf", &bytes);
    let store = holder(from.path(), &spec, &bytes);
    spec.file_name = "../escape.gguf".into();
    let inner = StoreSource { store: &store };
    let first = Watched::new(&inner);
    let err = ensure_model_from_any(
        &[&first],
        &spec,
        to.path(),
        &DownloadOptions::default(),
        |_| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(err, ModelError::InvalidFileName { .. }), "{err:?}");
    assert!(first.offsets().is_empty());

    let none = ensure_model_from_any(
        &[],
        &spec_for("x.gguf", &bytes),
        to.path(),
        &DownloadOptions::default(),
        |_| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(none, ModelError::Source { .. }));
}

#[tokio::test]
async fn removing_a_held_file() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = patterned(100);
    let spec = spec_for("a.gguf", &bytes);
    let store = holder(dir.path(), &spec, &bytes);
    assert!(store.remove(&spec.sha256_hex).await.unwrap());
    assert!(!dir.path().join("a.gguf").exists());
    assert!(!store.remove(&spec.sha256_hex).await.unwrap());
    assert!(!store.remove("00").await.unwrap());
}

/// A device that took the request and never answered.
struct Silent;

#[async_trait]
impl WeightSource for Silent {
    async fn open(&self, _spec: &ModelSpec, _offset: u64) -> Result<SourceReply, ModelError> {
        std::future::pending().await
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_silent_peer_is_given_up_on_at_the_stall_limit() {
    use isonomic_inference_core::ManualClock;
    use std::time::Duration;

    const STALL: Duration = Duration::from_secs(30);
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let bytes = patterned(5000);
    let spec = spec_for("model.gguf", &bytes);
    let store = Arc::new(holder(from.path(), &spec, &bytes));
    let clock = Arc::new(ManualClock::new());
    let options = DownloadOptions {
        clock: clock.clone(),
        stall_limit: STALL,
        ..DownloadOptions::default()
    };
    let task = tokio::spawn({
        let (spec, dir, store) = (spec.clone(), to.path().to_path_buf(), store.clone());
        async move {
            let next = StoreSource { store: &store };
            ensure_model_from_any(&[&Silent, &next], &spec, &dir, &options, |_| {}).await
        }
    });
    isonomic_inference_testkit::wait_until("the request to wait on the clock", || {
        clock.sleeping_for(STALL) >= 1
    })
    .await;
    assert_eq!(
        clock.sleeping_for(STALL),
        1,
        "the request waits on the clock"
    );
    assert!(!task.is_finished());
    clock.advance(STALL);
    let path = task.await.unwrap().unwrap();
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}

#[tokio::test]
async fn a_part_file_longer_than_the_file_starts_again() {
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let bytes = patterned(5000);
    // A catalogue entry without a size, so nothing caps the part file.
    let spec = ModelSpec {
        size_bytes: 0,
        ..spec_for("model.gguf", &bytes)
    };
    let store = holder(from.path(), &spec, &bytes);
    std::fs::write(to.path().join("model.gguf.4242-0.part"), vec![7u8; 6000]).unwrap();
    let inner = StoreSource { store: &store };
    let watched = Watched::new(&inner);
    let path = ensure_model_from(
        &watched,
        &spec,
        to.path(),
        &DownloadOptions::default(),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), bytes);
    // Asked from where the part file ended, answered from the start.
    assert_eq!(watched.offsets(), vec![6000]);
    assert!(part_files(to.path()).is_empty());
}
