// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Downloads that are cut off or abandoned halfway: no final file, and a
//! part file that the next call resumes. Without a lock across processes
//! nothing is left at all.

mod support;

use std::sync::Arc;

use isonomic_model_library::DownloadProgress;
use support::range::{RangeServer, Ranges};
use support::{ensure, names_in, parts_in, patterned, spec_for, HeldServer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Notify;

/// Serve one response that promises all of `body`, sends its first `sent`
/// bytes and closes the connection.
async fn cut_off_server(body: Vec<u8>, sent: usize) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = sock.read(&mut buf).await;
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
        let _ = sock.write_all(head.as_bytes()).await;
        let _ = sock.write_all(&body[..sent]).await;
        let _ = sock.shutdown().await;
    });
    format!("http://{addr}/model.gguf")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_cut_off_halfway_is_resumed_by_the_next_call() {
    let dir = tempfile::tempdir().unwrap();
    let body = patterned(1 << 20);
    let mut spec = spec_for(
        "model.gguf",
        cut_off_server(body.clone(), 1 << 16).await,
        &body,
    );
    let result = ensure(&spec, dir.path(), |_| {}).await;
    assert!(result.is_err(), "a cut-off download succeeded");
    assert_eq!(parts_in(dir.path()).len(), 1, "{:?}", names_in(dir.path()));
    assert!(!dir.path().join("model.gguf").exists());

    let server = RangeServer::start(body.clone(), Ranges::Honor).await;
    spec.url = server.url.clone();
    let path = ensure(&spec, dir.path(), |_| {}).await.unwrap();
    assert_eq!(std::fs::read(path).unwrap(), body);
    assert_eq!(server.asked(), [Some(format!("bytes={}-", 1 << 16))]);
    assert_eq!(server.sent(), body.len() - (1 << 16));
    assert_eq!(names_in(dir.path()), ["model.gguf"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_dropped_halfway_leaves_a_resumable_part_file_and_no_final_file() {
    let dir = tempfile::tempdir().unwrap();
    let body = patterned(128 * 1024);
    let server = HeldServer::start(body.clone()).await;
    let mut spec = spec_for("model.gguf", server.url.clone(), &body);

    let received = Arc::new(Notify::new());
    let signal = received.clone();
    let path = dir.path().to_path_buf();
    let task = tokio::spawn({
        let spec = spec.clone();
        async move {
            ensure(&spec, &path, |p| {
                if matches!(p, DownloadProgress::Received { .. }) {
                    signal.notify_one();
                }
            })
            .await
        }
    });
    // Bytes have arrived, so the part file exists; the rest never comes.
    received.notified().await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(parts_in(dir.path()).len(), 1, "{:?}", names_in(dir.path()));
    assert!(!dir.path().join("model.gguf").exists());

    // The next call waits for the abandoned write to end, then resumes.
    let resumed = RangeServer::start(body.clone(), Ranges::Honor).await;
    spec.url = resumed.url.clone();
    let path = ensure(&spec, dir.path(), |_| {}).await.unwrap();
    assert_eq!(std::fs::read(path).unwrap(), body);
    let asked = resumed.asked();
    let from: usize = asked[0]
        .as_deref()
        .and_then(|r| r.strip_prefix("bytes=")?.strip_suffix('-')?.parse().ok())
        .expect("a range request");
    assert!(from > 0 && from <= body.len() / 2, "resumed from {from}");
    assert_eq!(asked.len(), 1);
    assert_eq!(names_in(dir.path()), ["model.gguf"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_lock_across_processes_an_interrupted_download_leaves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    // No lock file can be made (its path is a directory), so a part file
    // left now could never safely be resumed.
    std::fs::create_dir(dir.path().join("model.gguf.lock")).unwrap();
    let body = patterned(1 << 20);
    let spec = spec_for(
        "model.gguf",
        cut_off_server(body.clone(), 1 << 16).await,
        &body,
    );
    assert!(ensure(&spec, dir.path(), |_| {}).await.is_err());
    let left = names_in(dir.path());
    assert!(left.is_empty(), "left behind: {left:?}");
}
