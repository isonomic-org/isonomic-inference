// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Downloads that succeed, and the cached copy that is hashed before reuse.

mod support;

use isonomic_model_library::{DownloadProgress, ModelError, ModelSpec};
use support::{dead_url, ensure, names_in, serve_body_once, spec_for};

#[tokio::test(flavor = "multi_thread")]
async fn downloads_verifies_and_caches() {
    let dir = tempfile::tempdir().unwrap();
    let body = b"fake-gguf-bytes".to_vec();
    let spec = spec_for("test.gguf", serve_body_once(body.clone()).await, &body);
    let mut events = Vec::new();
    let path = ensure(&spec, dir.path(), |p| events.push(p)).await.unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), body);
    assert!(events
        .iter()
        .any(|e| matches!(e, DownloadProgress::Started { .. })));
    assert!(events.iter().any(|e| matches!(e, DownloadProgress::Done)));
    assert_eq!(names_in(dir.path()), ["test.gguf"]);

    // Second call reuses the cache: no server is listening any more.
    let mut events2 = Vec::new();
    let path2 = ensure(&spec, dir.path(), |p| events2.push(p))
        .await
        .unwrap();
    assert_eq!(path, path2);
    assert_eq!(
        events2,
        [DownloadProgress::Verifying, DownloadProgress::Cached]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_of_exactly_the_expected_size_is_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let body = vec![3u8; 256 * 1024];
    let spec = spec_for("exact.gguf", serve_body_once(body.clone()).await, &body);
    let path = ensure(&spec, dir.path(), |_| {}).await.unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), body);
}

#[tokio::test(flavor = "multi_thread")]
async fn rejects_a_checksum_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let body = b"tampered-bytes".to_vec();
    let spec = ModelSpec {
        sha256_hex: "0".repeat(64),
        ..spec_for("bad.gguf", serve_body_once(body.clone()).await, &body)
    };
    let err = ensure(&spec, dir.path(), |_| {}).await.unwrap_err();
    assert!(matches!(err, ModelError::ChecksumMismatch { .. }));
    assert!(
        names_in(dir.path()).is_empty(),
        "{:?}",
        names_in(dir.path())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_corrupt_cached_file_is_reverified_discarded_and_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let body = b"the-real-model".to_vec();
    let spec = spec_for("cached.gguf", serve_body_once(body.clone()).await, &body);

    // A file with the right name and the wrong bytes is already cached.
    std::fs::write(dir.path().join("cached.gguf"), b"tampered").unwrap();

    let mut events = Vec::new();
    let path = ensure(&spec, dir.path(), |p| events.push(p)).await.unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), body);
    // It was hashed before use, found wrong, and downloaded again.
    assert_eq!(events.first(), Some(&DownloadProgress::Verifying));
    assert!(!events.contains(&DownloadProgress::Cached));
    assert!(events.contains(&DownloadProgress::Done));
    assert_eq!(names_in(dir.path()), ["cached.gguf"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_corrupt_cached_file_is_never_handed_back_when_the_download_fails() {
    let dir = tempfile::tempdir().unwrap();
    // Nothing listens here, so the replacement download cannot succeed.
    let spec = ModelSpec {
        file_name: "cached.gguf".to_string(),
        url: dead_url(),
        sha256_hex: "0".repeat(64),
        size_bytes: 8,
    };
    std::fs::write(dir.path().join("cached.gguf"), b"tampered").unwrap();

    let err = ensure(&spec, dir.path(), |_| {}).await.unwrap_err();
    assert!(matches!(err, ModelError::Http(_)));
    assert!(names_in(dir.path()).is_empty());
}
