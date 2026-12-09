// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Several callers ensure the same model at once: one download, and every
//! caller gets the complete, verified file.

mod support;

use isonomic_model_library::DownloadProgress;
use support::{ensure, names_in, spec_for, HeldServer};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_ensures_of_one_model_download_it_once_and_all_get_the_whole_file() {
    let dir = tempfile::tempdir().unwrap();
    let body: Vec<u8> = (0..512 * 1024u32).map(|i| (i % 251) as u8).collect();
    let server = HeldServer::start(body.clone()).await;
    let spec = spec_for("model.gguf", server.url.clone(), &body);

    let start = |spec: isonomic_model_library::ModelSpec| {
        let path = dir.path().to_path_buf();
        tokio::spawn(async move {
            let mut events = Vec::new();
            let result = ensure(&spec, &path, |p| events.push(p)).await;
            (result, events)
        })
    };
    let first = start(spec.clone());
    // The first download is halfway through and holds the rest of its body.
    server.first_half_sent().await;
    let others: Vec<_> = (0..7).map(|_| start(spec.clone())).collect();
    for _ in 0..64 {
        tokio::task::yield_now().await;
    }
    server.release();

    let (first_path, first_events) = first.await.unwrap();
    let first_path = first_path.unwrap();
    assert!(first_events.contains(&DownloadProgress::Done));
    for other in others {
        let (path, events) = other.await.unwrap();
        assert_eq!(path.unwrap(), first_path);
        assert_eq!(
            events,
            [DownloadProgress::Verifying, DownloadProgress::Cached]
        );
    }
    assert_eq!(std::fs::read(&first_path).unwrap(), body);
    assert_eq!(server.requests(), 1);
    assert_eq!(names_in(dir.path()), ["model.gguf"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_ensures_through_different_spellings_of_the_directory_share_one_download() {
    let dir = tempfile::tempdir().unwrap();
    let body = vec![9u8; 64 * 1024];
    let server = HeldServer::start(body.clone()).await;
    let spec = spec_for("model.gguf", server.url.clone(), &body);

    let plain = dir.path().to_path_buf();
    let dotted = dir.path().join(".");
    let (s1, s2) = (spec.clone(), spec.clone());
    let first = tokio::spawn(async move { ensure(&s1, &plain, |_| {}).await });
    server.first_half_sent().await;
    let second = tokio::spawn(async move { ensure(&s2, &dotted, |_| {}).await });
    for _ in 0..64 {
        tokio::task::yield_now().await;
    }
    server.release();
    let a = first.await.unwrap().unwrap();
    let b = second.await.unwrap().unwrap();
    assert_eq!(std::fs::read(a).unwrap(), body);
    assert_eq!(std::fs::read(b).unwrap(), body);
    assert_eq!(server.requests(), 1);
    assert_eq!(names_in(dir.path()), ["model.gguf"]);
}
