// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Downloads that fail or are abandoned halfway: what is left in the cache
//! folder. Nothing may be.

mod support;

use std::sync::Arc;

use isonomic_model_library::{DownloadProgress, ModelSpec};
use support::{ensure, names_in, HeldServer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Notify;

/// Serve one response that promises `promised` bytes, sends `sent` of them
/// and closes the connection.
async fn cut_off_server(promised: usize, sent: usize) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = sock.read(&mut buf).await;
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {promised}\r\n\r\n");
        let _ = sock.write_all(head.as_bytes()).await;
        let _ = sock.write_all(&vec![7u8; sent]).await;
        let _ = sock.shutdown().await;
    });
    format!("http://{addr}/model.gguf")
}

#[tokio::test]
async fn a_download_cut_off_halfway_leaves_no_part_file() {
    let dir = tempfile::tempdir().unwrap();
    let spec = ModelSpec {
        file_name: "model.gguf".to_string(),
        url: cut_off_server(1 << 20, 1 << 16).await,
        sha256_hex: "0".repeat(64),
        size_bytes: 1 << 20,
    };
    let result = ensure(&spec, dir.path(), |_| {}).await;
    assert!(result.is_err(), "a cut-off download succeeded");
    let left = names_in(dir.path());
    assert!(left.is_empty(), "left behind: {left:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_dropped_halfway_leaves_no_part_file() {
    let dir = tempfile::tempdir().unwrap();
    let body = vec![5u8; 128 * 1024];
    let server = HeldServer::start(body.clone()).await;
    let spec = support::spec_for("model.gguf", server.url.clone(), &body);

    let received = Arc::new(Notify::new());
    let signal = received.clone();
    let path = dir.path().to_path_buf();
    let task = tokio::spawn(async move {
        ensure(&spec, &path, |p| {
            if matches!(p, DownloadProgress::Received { .. }) {
                signal.notify_one();
            }
        })
        .await
    });
    // Bytes have arrived, so the part file exists; the rest never comes.
    received.notified().await;
    assert_eq!(names_in(dir.path()).len(), 1);
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    let left = names_in(dir.path());
    assert!(left.is_empty(), "left behind: {left:?}");
}
