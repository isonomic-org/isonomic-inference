// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Downloads that fail halfway: what is left in the cache folder.

use isonomic_model_library::{ensure_model_with, ModelSpec};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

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
#[ignore = "known defect: a download that fails halfway leaves its .part file behind (#71)"]
async fn a_download_cut_off_halfway_leaves_no_part_file() {
    let dir = tempfile::tempdir().unwrap();
    let spec = ModelSpec {
        file_name: "model.gguf".to_string(),
        url: cut_off_server(1 << 20, 1 << 16).await,
        sha256_hex: "0".repeat(64),
        size_bytes: 1 << 20,
    };
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let result = ensure_model_with(&client, &spec, dir.path(), |_| {}).await;
    assert!(result.is_err(), "a cut-off download succeeded");
    let left: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(left.is_empty(), "left behind: {left:?}");
}
