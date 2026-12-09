// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Processes that share a models directory: one download per file at a
//! time, and part files a killed download left behind are cleared.

mod support;

use support::{ensure, names_in, spec_for, HeldServer};

/// An open of the lock file stands in for another process: the operating
/// system's lock belongs to an open file, not to a process.
fn hold_lock_elsewhere(dir: &std::path::Path, file_name: &str) -> std::fs::File {
    let lock = std::fs::File::create(dir.join(format!("{file_name}.lock"))).unwrap();
    lock.lock().unwrap();
    lock
}

/// The reuse path: what another process finished while this one waited is
/// used, not fetched again. That the wait happens at all is shown by
/// `another_process_cannot_take_the_file_while_a_download_runs` and the
/// lock's own tests.
#[tokio::test(flavor = "multi_thread")]
async fn a_download_waits_for_another_process_and_uses_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let body = b"model bytes from another process".to_vec();
    let server = HeldServer::start(body.clone()).await;
    let spec = spec_for("m.gguf", server.url.clone(), &body);

    let other = hold_lock_elsewhere(dir.path(), "m.gguf");
    let waiting = tokio::spawn({
        let (spec, dir) = (spec.clone(), dir.path().to_path_buf());
        async move { ensure(&spec, &dir, |_| {}).await }
    });
    // The other process finishes its download while this one waits.
    std::fs::write(dir.path().join("m.gguf"), &body).unwrap();
    other.unlock().unwrap();
    drop(other);

    let path = waiting.await.unwrap().unwrap();
    assert_eq!(std::fs::read(path).unwrap(), body);
    assert_eq!(
        server.requests(),
        0,
        "the verified file was used, not fetched"
    );
    assert_eq!(names_in(dir.path()), ["m.gguf"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn another_process_cannot_take_the_file_while_a_download_runs() {
    let dir = tempfile::tempdir().unwrap();
    let body = b"half now, half later".to_vec();
    let server = HeldServer::start(body.clone()).await;
    let spec = spec_for("m.gguf", server.url.clone(), &body);
    let download = tokio::spawn({
        let (spec, dir) = (spec.clone(), dir.path().to_path_buf());
        async move { ensure(&spec, &dir, |_| {}).await }
    });
    server.first_half_sent().await;

    // Another process trying the lock now is refused.
    let lock_path = dir.path().join("m.gguf.lock");
    let other = std::fs::File::open(&lock_path).unwrap();
    assert!(
        other.try_lock().is_err(),
        "the lock is not held during the download"
    );

    server.release();
    download.await.unwrap().unwrap();
    other
        .try_lock()
        .expect("the lock is let go once the download ends");
}

#[tokio::test(flavor = "multi_thread")]
async fn part_files_of_a_killed_download_are_removed() {
    let dir = tempfile::tempdir().unwrap();
    let body = b"bytes".to_vec();
    let server = HeldServer::start(body.clone()).await;
    server.release();
    let spec = spec_for("m.gguf", server.url.clone(), &body);
    // Left by a download whose process was killed, and one of another model.
    std::fs::write(dir.path().join("m.gguf.4242-0.part"), b"half").unwrap();
    std::fs::write(dir.path().join("n.gguf.4242-0.part"), b"half").unwrap();

    ensure(&spec, dir.path(), |_| {}).await.unwrap();
    assert_eq!(names_in(dir.path()), ["m.gguf", "n.gguf.4242-0.part"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_lock_across_processes_part_files_are_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let body = b"bytes".to_vec();
    let server = HeldServer::start(body.clone()).await;
    server.release();
    let spec = spec_for("m.gguf", server.url.clone(), &body);
    // No lock file can be made (its path is a directory), so another
    // process may be writing this part file right now.
    std::fs::create_dir(dir.path().join("m.gguf.lock")).unwrap();
    std::fs::write(dir.path().join("m.gguf.4242-0.part"), b"half").unwrap();

    ensure(&spec, dir.path(), |_| {}).await.unwrap();
    assert!(dir.path().join("m.gguf.4242-0.part").exists());
}
