// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! What a download accepts: one plain file name inside the models directory,
//! and no more bytes than the spec expects.

mod support;

use isonomic_model_library::{DownloadProgress, ModelError, ModelSpec, MAX_DOWNLOAD_BYTES};
use support::{dead_url, endless_server, ensure, names_in, serve_once};

fn spec(file_name: &str, url: String, size_bytes: u64) -> ModelSpec {
    ModelSpec {
        file_name: file_name.to_string(),
        url,
        sha256_hex: "0".repeat(64),
        size_bytes,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_that_is_not_one_plain_file_name_is_refused_before_anything_is_touched() {
    let root = tempfile::tempdir().unwrap();
    let models = root.path().join("models");
    // A file next to the models directory, reachable by a relative name.
    let neighbour = root.path().join("neighbour.gguf");
    std::fs::write(&neighbour, b"keep me").unwrap();
    let absolute = neighbour.to_str().unwrap().to_string();

    for name in [
        "../neighbour.gguf",
        absolute.as_str(),
        "sub/model.gguf",
        "sub\\model.gguf",
        "..",
        ".",
        "",
        "model\0.gguf",
        "model.gguf.part",
        "model.gguf.lock",
    ] {
        let mut events = Vec::new();
        let err = ensure(&spec(name, dead_url(), 8), &models, |p| events.push(p))
            .await
            .unwrap_err();
        assert!(
            matches!(&err, ModelError::InvalidFileName { name: n, .. } if n == name),
            "{name:?}: {err}"
        );
        assert!(events.is_empty(), "{name:?}: {events:?}");
    }
    assert_eq!(std::fs::read(&neighbour).unwrap(), b"keep me");
    assert!(!models.exists(), "the models directory was created");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_directory_at_the_model_path_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("model.gguf")).unwrap();
    std::fs::write(dir.path().join("model.gguf").join("inside"), b"x").unwrap();
    let err = ensure(&spec("model.gguf", dead_url(), 8), dir.path(), |_| {})
        .await
        .unwrap_err();
    assert!(matches!(err, ModelError::NotAFile { .. }), "{err}");
    assert!(dir.path().join("model.gguf").join("inside").exists());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_link_at_the_model_path_is_not_followed() {
    let root = tempfile::tempdir().unwrap();
    let models = root.path().join("models");
    std::fs::create_dir(&models).unwrap();
    let target = root.path().join("elsewhere.gguf");
    std::fs::write(&target, b"keep me").unwrap();
    std::os::unix::fs::symlink(&target, models.join("model.gguf")).unwrap();
    let err = ensure(&spec("model.gguf", dead_url(), 8), &models, |_| {})
        .await
        .unwrap_err();
    assert!(matches!(err, ModelError::NotAFile { .. }), "{err}");
    assert_eq!(std::fs::read(&target).unwrap(), b"keep me");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_spec_larger_than_the_hard_limit_is_refused_without_a_request() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    let big = spec("big.gguf", dead_url(), MAX_DOWNLOAD_BYTES + 1);
    let err = ensure(&big, &models, |_| {}).await.unwrap_err();
    assert!(
        matches!(err, ModelError::TooLarge { limit_bytes, .. } if limit_bytes == MAX_DOWNLOAD_BYTES),
        "{err}"
    );
    assert!(!models.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_declared_length_over_the_expected_size_is_refused_before_the_body() {
    let dir = tempfile::tempdir().unwrap();
    let url = serve_once("Content-Length: 10485760\r\n", vec![1u8; 4096]).await;
    let mut events = Vec::new();
    let err = ensure(&spec("model.gguf", url, 1 << 20), dir.path(), |p| {
        events.push(p)
    })
    .await
    .unwrap_err();
    assert!(
        matches!(err, ModelError::TooLarge { limit_bytes, .. } if limit_bytes == 1 << 20),
        "{err}"
    );
    assert!(events.is_empty(), "{events:?}");
    assert!(names_in(dir.path()).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_body_longer_than_the_expected_size_is_cut_off_at_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let max_served = 256 << 20;
    let (url, server) = endless_server(max_served).await;
    let mut most = 0;
    let err = ensure(&spec("model.gguf", url, 1 << 20), dir.path(), |p| {
        if let DownloadProgress::Received { bytes, .. } = p {
            most = bytes;
        }
    })
    .await
    .unwrap_err();
    assert!(matches!(err, ModelError::TooLarge { .. }), "{err}");
    assert!(most <= 1 << 20, "received {most} bytes");
    // The connection was closed: the server could not send everything.
    let written = server.await.unwrap();
    assert!(written < max_served, "the whole body was read");
    assert!(names_in(dir.path()).is_empty());
}
