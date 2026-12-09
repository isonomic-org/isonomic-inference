// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! What a download waits for and reports, on a manual clock: the stall
//! limit, coalesced progress, and the free-space check before the first
//! byte.

mod support;

use std::sync::Arc;
use std::time::Duration;

use isonomic_inference_core::ManualClock;
use isonomic_model_library::{
    DownloadOptions, DownloadProgress, ModelError, DEFAULT_PROGRESS_INTERVAL,
};
use support::range::{RangeServer, Ranges};
use support::{
    ensure_using, names_in, parts_in, patterned, serve_body_once, spec_for, stepped_server, until,
    FixedSpace, HeldServer,
};
use tokio::io::AsyncReadExt;
use tokio::sync::Notify;

const STALL: Duration = Duration::from_secs(30);

fn options(clock: &Arc<ManualClock>) -> DownloadOptions {
    DownloadOptions {
        clock: clock.clone(),
        free_space: Arc::new(FixedSpace(None)),
        stall_limit: STALL,
        ..DownloadOptions::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_stops_sending_is_given_up_on_after_the_stall_limit() {
    let dir = tempfile::tempdir().unwrap();
    let body = patterned(128 * 1024);
    let server = HeldServer::start(body.clone()).await;
    let mut spec = spec_for("m.gguf", server.url.clone(), &body);
    let clock = Arc::new(ManualClock::new());

    // Every chunk is reported, so the test knows when the first half is in.
    let half = (body.len() / 2) as u64;
    let all_in = Arc::new(Notify::new());
    let task = tokio::spawn({
        let (spec, dir) = (spec.clone(), dir.path().to_path_buf());
        let options = DownloadOptions {
            progress_interval: Duration::ZERO,
            ..options(&clock)
        };
        let signal = all_in.clone();
        async move {
            ensure_using(&spec, &dir, &options, |p| {
                if matches!(p, DownloadProgress::Received { bytes, .. } if bytes == half) {
                    signal.notify_one();
                }
            })
            .await
        }
    });
    all_in.notified().await;
    clock.advance(STALL - Duration::from_secs(1));
    for _ in 0..64 {
        tokio::task::yield_now().await;
    }
    assert!(!task.is_finished(), "gave up before the stall limit");
    clock.advance(Duration::from_secs(1));
    let err = task.await.unwrap().unwrap_err();
    assert!(
        matches!(err, ModelError::Stalled { limit, .. } if limit == STALL),
        "{err}"
    );
    assert_eq!(parts_in(dir.path()).len(), 1);
    assert!(!dir.path().join("m.gguf").exists());

    // What arrived is resumed.
    let resumed = RangeServer::start(body.clone(), Ranges::Honor).await;
    spec.url = resumed.url.clone();
    let path = ensure_using(&spec, dir.path(), &options(&clock), |_| {})
        .await
        .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), body);
    assert!(resumed.asked()[0].is_some(), "{:?}", resumed.asked());
}

/// Three pieces: one byte, one byte, then the rest. One byte cannot arrive
/// in two chunks, so the test knows exactly when each is in.
fn three_pieces() -> (Vec<Vec<u8>>, Vec<u8>) {
    let body = patterned(64 * 1024);
    let pieces = vec![body[..1].to_vec(), body[1..2].to_vec(), body[2..].to_vec()];
    (pieces, body)
}

/// Start a download of `pieces` that signals each `Received` byte count.
async fn start_stepped(
    dir: &std::path::Path,
    clock: &Arc<ManualClock>,
    pieces: Vec<Vec<u8>>,
    body: &[u8],
) -> (
    tokio::sync::watch::Sender<usize>,
    tokio::sync::watch::Receiver<Vec<u64>>,
    tokio::task::JoinHandle<Result<std::path::PathBuf, ModelError>>,
) {
    let (url, step) = stepped_server(pieces).await;
    let spec = spec_for("m.gguf", url, body);
    let (seen, events) = tokio::sync::watch::channel(Vec::new());
    let (dir, options) = (dir.to_path_buf(), options(clock));
    let task = tokio::spawn(async move {
        ensure_using(&spec, &dir, &options, |p| {
            if let DownloadProgress::Received { bytes, .. } = p {
                seen.send_modify(|events| events.push(bytes));
            }
        })
        .await
    });
    (step, events, task)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_stall_limit_counts_from_the_last_byte_not_from_the_start() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new());
    let (pieces, body) = three_pieces();
    let (step, mut events, task) = start_stepped(dir.path(), &clock, pieces, &body).await;
    events.wait_for(|e| e.contains(&1)).await.unwrap();
    until(|| clock.sleeping_for(STALL) == 1).await;

    // A byte arrives 20 s in; 20 s later the first wait ends and finds the
    // server silent for only 20 s, so it waits 10 s more.
    clock.advance(Duration::from_secs(20));
    step.send_replace(1);
    events.wait_for(|e| e.contains(&2)).await.unwrap();
    clock.advance(Duration::from_secs(20));
    until(|| clock.sleeping_for(Duration::from_secs(10)) == 1).await;
    assert!(!task.is_finished(), "stalled 20 s after the last byte");
    clock.advance(Duration::from_secs(10));
    let err = task.await.unwrap().unwrap_err();
    assert!(matches!(err, ModelError::Stalled { .. }), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn progress_is_reported_again_once_the_interval_has_passed() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new());
    let (pieces, body) = three_pieces();
    let (step, mut events, task) = start_stepped(dir.path(), &clock, pieces, &body).await;
    events.wait_for(|e| e.contains(&1)).await.unwrap();
    clock.advance(DEFAULT_PROGRESS_INTERVAL);
    step.send_replace(1);
    events.wait_for(|e| e.contains(&2)).await.unwrap();
    // The rest arrives without the clock moving: only its last byte counts.
    step.send_replace(2);
    task.await.unwrap().unwrap();
    assert_eq!(*events.borrow(), [1, 2, body.len() as u64]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_never_answers_is_given_up_on_after_the_stall_limit() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/m.gguf", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = sock.read(&mut buf).await;
        // Holds the connection open and never answers.
        std::future::pending::<()>().await;
        drop(sock);
    });
    let spec = spec_for("m.gguf", url, b"never sent");
    let clock = Arc::new(ManualClock::new());
    let task = tokio::spawn({
        let (dir, options) = (dir.path().to_path_buf(), options(&clock));
        async move { ensure_using(&spec, &dir, &options, |_| {}).await }
    });
    until(|| clock.sleeping_for(STALL) == 1).await;
    clock.advance(STALL);
    let err = task.await.unwrap().unwrap_err();
    assert!(matches!(err, ModelError::Stalled { .. }), "{err}");
    assert!(
        names_in(dir.path()).is_empty(),
        "{:?}",
        names_in(dir.path())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn progress_is_reported_at_most_once_per_interval_and_for_the_last_byte() {
    let dir = tempfile::tempdir().unwrap();
    let body = patterned(4 << 20);
    let spec = spec_for("m.gguf", serve_body_once(body.clone()).await, &body);
    // The clock stands still, so no interval passes during the download.
    let clock = Arc::new(ManualClock::new());
    let mut received = Vec::new();
    ensure_using(&spec, dir.path(), &options(&clock), |p| {
        if let DownloadProgress::Received { bytes, total_bytes } = p {
            assert_eq!(total_bytes, body.len() as u64);
            received.push(bytes);
        }
    })
    .await
    .unwrap();
    assert_eq!(received.len(), 2, "{received:?}");
    assert_eq!(received[1], body.len() as u64);
}

#[tokio::test(flavor = "multi_thread")]
async fn too_little_free_space_is_refused_before_the_first_byte() {
    let dir = tempfile::tempdir().unwrap();
    let body = patterned(64 * 1024);
    let server = RangeServer::start(body.clone(), Ranges::Honor).await;
    let spec = spec_for("m.gguf", server.url.clone(), &body);
    let clock = Arc::new(ManualClock::new());
    let tight = |available| DownloadOptions {
        free_space: Arc::new(FixedSpace(Some(available))),
        ..options(&clock)
    };

    let err = ensure_using(&spec, dir.path(), &tight(1000), |_| {})
        .await
        .unwrap_err();
    match err {
        ModelError::NotEnoughSpace {
            required_bytes,
            available_bytes,
            ..
        } => assert_eq!((required_bytes, available_bytes), (64 * 1024, 1000)),
        other => panic!("{other}"),
    }
    assert!(
        names_in(dir.path()).is_empty(),
        "{:?}",
        names_in(dir.path())
    );

    // A resumed download needs room only for the rest, and keeps its part
    // file when that room is missing too.
    std::fs::write(dir.path().join("m.gguf.4242-0.part"), &body[..48 * 1024]).unwrap();
    let err = ensure_using(&spec, dir.path(), &tight(1000), |_| {})
        .await
        .unwrap_err();
    assert!(
        matches!(err, ModelError::NotEnoughSpace { required_bytes, .. } if required_bytes == 16 * 1024),
        "{err}"
    );
    assert_eq!(names_in(dir.path()), ["m.gguf.4242-0.part"]);
    let path = ensure_using(&spec, dir.path(), &tight(16 * 1024), |_| {})
        .await
        .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), body);
    assert_eq!(
        server.asked().last().unwrap().as_deref(),
        Some("bytes=49152-")
    );
}
