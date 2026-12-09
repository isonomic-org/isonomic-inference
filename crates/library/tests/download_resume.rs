// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Resuming a part file left by an interrupted download: a range request
//! for the rest, the whole file hashed, and a clean restart from zero when
//! the server does not resume.

mod support;

use isonomic_model_library::{DownloadProgress, ModelError};
use support::range::{RangeServer, Ranges};
use support::{dead_url, ensure, names_in, patterned, spec_for};

/// Leave the first `len` bytes of `body` as a part file of `m.gguf`, as an
/// interrupted download in another process would.
fn leave_part(dir: &std::path::Path, body: &[u8], len: usize) {
    std::fs::write(dir.join("m.gguf.4242-0.part"), &body[..len]).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_part_file_is_resumed_with_a_range_request() {
    let dir = tempfile::tempdir().unwrap();
    let body = patterned(300 * 1024);
    leave_part(dir.path(), &body, 100 * 1024);
    let server = RangeServer::start(body.clone(), Ranges::Honor).await;
    let spec = spec_for("m.gguf", server.url.clone(), &body);

    let mut events = Vec::new();
    let path = ensure(&spec, dir.path(), |p| events.push(p)).await.unwrap();
    assert_eq!(std::fs::read(path).unwrap(), body);
    assert_eq!(server.asked(), [Some(format!("bytes={}-", 100 * 1024))]);
    assert_eq!(server.sent(), 200 * 1024);
    let total = body.len() as u64;
    assert!(events.contains(&DownloadProgress::Started { total_bytes: total }));
    let received: Vec<u64> = events
        .iter()
        .filter_map(|e| match e {
            DownloadProgress::Received { bytes, .. } => Some(*bytes),
            _ => None,
        })
        .collect();
    assert!(received[0] > 100 * 1024, "counts the bytes it already had");
    assert_eq!(received.last(), Some(&total));
    assert_eq!(names_in(dir.path()), ["m.gguf"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_bytes_in_a_resumed_part_file_fail_the_whole_file_hash() {
    let dir = tempfile::tempdir().unwrap();
    let body = patterned(64 * 1024);
    let mut wrong = body.clone();
    wrong[10] ^= 0xff;
    leave_part(dir.path(), &wrong, 32 * 1024);
    let server = RangeServer::start(body.clone(), Ranges::Honor).await;
    let spec = spec_for("m.gguf", server.url.clone(), &body);

    let err = ensure(&spec, dir.path(), |_| {}).await.unwrap_err();
    assert!(matches!(err, ModelError::ChecksumMismatch { .. }), "{err}");
    assert!(
        names_in(dir.path()).is_empty(),
        "{:?}",
        names_in(dir.path())
    );

    // The wrong part file is gone, so the next call starts from zero.
    let path = ensure(&spec, dir.path(), |_| {}).await.unwrap();
    assert_eq!(std::fs::read(path).unwrap(), body);
    assert_eq!(server.asked()[1], None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_ignores_the_range_restarts_the_download_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let body = patterned(64 * 1024);
    leave_part(dir.path(), &body, 16 * 1024);
    let server = RangeServer::start(body.clone(), Ranges::Ignore).await;
    let spec = spec_for("m.gguf", server.url.clone(), &body);

    let path = ensure(&spec, dir.path(), |_| {}).await.unwrap();
    assert_eq!(std::fs::read(path).unwrap(), body);
    assert_eq!(server.asked().len(), 1);
    assert_eq!(server.sent(), body.len());
    assert_eq!(names_in(dir.path()), ["m.gguf"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_refuses_the_range_is_asked_for_the_whole_file() {
    let dir = tempfile::tempdir().unwrap();
    let body = patterned(64 * 1024);
    leave_part(dir.path(), &body, 16 * 1024);
    let server = RangeServer::start(body.clone(), Ranges::Refuse).await;
    let spec = spec_for("m.gguf", server.url.clone(), &body);

    let path = ensure(&spec, dir.path(), |_| {}).await.unwrap();
    assert_eq!(std::fs::read(path).unwrap(), body);
    assert_eq!(
        server.asked(),
        [Some(format!("bytes={}-", 16 * 1024)), None]
    );
    assert_eq!(names_in(dir.path()), ["m.gguf"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_complete_part_file_is_verified_and_used_without_a_request() {
    let dir = tempfile::tempdir().unwrap();
    let body = patterned(64 * 1024);
    leave_part(dir.path(), &body, body.len());
    // Nothing listens here: the part file has every byte already.
    let spec = spec_for("m.gguf", dead_url(), &body);

    let mut events = Vec::new();
    let path = ensure(&spec, dir.path(), |p| events.push(p)).await.unwrap();
    assert_eq!(std::fs::read(path).unwrap(), body);
    assert_eq!(
        events,
        [DownloadProgress::Verifying, DownloadProgress::Done]
    );
    assert_eq!(names_in(dir.path()), ["m.gguf"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_complete_part_file_with_wrong_bytes_is_fetched_again_from_zero() {
    let dir = tempfile::tempdir().unwrap();
    let body = patterned(64 * 1024);
    leave_part(dir.path(), &vec![0u8; body.len()], body.len());
    let server = RangeServer::start(body.clone(), Ranges::Honor).await;
    let spec = spec_for("m.gguf", server.url.clone(), &body);

    let path = ensure(&spec, dir.path(), |_| {}).await.unwrap();
    assert_eq!(std::fs::read(path).unwrap(), body);
    assert_eq!(server.asked(), [None]);
    assert_eq!(names_in(dir.path()), ["m.gguf"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_valid_cached_file_wins_and_its_part_files_are_removed() {
    let dir = tempfile::tempdir().unwrap();
    let body = patterned(16 * 1024);
    std::fs::write(dir.path().join("m.gguf"), &body).unwrap();
    leave_part(dir.path(), &body, 1024);
    let spec = spec_for("m.gguf", dead_url(), &body);

    ensure(&spec, dir.path(), |_| {}).await.unwrap();
    assert_eq!(names_in(dir.path()), ["m.gguf"]);
}
