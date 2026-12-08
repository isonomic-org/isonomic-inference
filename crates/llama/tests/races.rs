// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Interleavings of `stop` with a start, a cancelled start followed by a
//! stop, and the worker's log capture under output that is not UTF-8.
//! Every test here is a known defect, ignored until it is fixed.
#![cfg(unix)]

mod common;

use std::future::Future;
use std::sync::{mpsc, Arc, Mutex};
use std::task::Poll;
use std::time::Duration;

use common::Rig;
use isonomic_inference_core::{RamDenial, RamGate};
use isonomic_inference_testkit::{process_gone, wait_until, Launches, COUNTING_STANDIN};
use isonomic_llama::ServiceState;

const SECOND: Duration = Duration::from_secs(1);
/// Longer than any test moves the clock.
const NEVER: Duration = Duration::from_secs(100 * 24 * 3600);

/// A gate whose first answer waits until the test releases it.
struct HeldGate {
    entered: Mutex<Option<mpsc::Sender<()>>>,
    release: Mutex<Option<mpsc::Receiver<()>>>,
}

impl HeldGate {
    fn new() -> (Arc<Self>, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let gate = Arc::new(Self {
            entered: Mutex::new(Some(entered_tx)),
            release: Mutex::new(Some(release_rx)),
        });
        (gate, entered_rx, release_tx)
    }
}

impl RamGate for HeldGate {
    fn admit(&self, _model_bytes: u64) -> Result<(), RamDenial> {
        if let Some(entered) = self.entered.lock().unwrap().take() {
            let _ = entered.send(());
            if let Some(release) = self.release.lock().unwrap().take() {
                let _ = release.recv_timeout(Duration::from_secs(30));
            }
        }
        Ok(())
    }
}

/// Poll `future` once, so it runs up to its first wait.
async fn poll_once<F: Future + Unpin>(future: &mut F) -> Poll<F::Output> {
    std::future::poll_fn(|cx| Poll::Ready(std::pin::Pin::new(&mut *future).poll(cx))).await
}

/// `stop` called while a start is asking the memory gate. Once `stop` has
/// returned, the worker must stay stopped: its exit is not a crash and it
/// is not launched again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "known defect: a stop that overlaps a start is undone and the worker is relaunched (#62)"]
async fn a_stop_during_a_start_is_not_undone() {
    let rig = Rig::new().await;
    let launches = Launches::in_dir(rig.dir.path());
    let mut config = rig.config(COUNTING_STANDIN);
    config.steady_probe_interval = NEVER;
    config.backoff = |_| SECOND;
    let (gate, entered, release) = HeldGate::new();
    let sup = Arc::new(rig.supervisor_with_gate(config, gate));

    let start = tokio::spawn({
        let sup = Arc::clone(&sup);
        async move { sup.ensure_running().await }
    });
    tokio::task::spawn_blocking(move || entered.recv_timeout(Duration::from_secs(30)))
        .await
        .unwrap()
        .expect("the start to reach the gate");

    // The stop begins (it waits for the start to let go of the lock).
    let mut stop = Box::pin({
        let sup = Arc::clone(&sup);
        async move { sup.stop().await }
    });
    assert!(poll_once(&mut stop).await.is_pending());
    release.send(()).unwrap();
    start.await.unwrap().unwrap();
    stop.await;
    assert_eq!(sup.state(), ServiceState::Stopped);
    wait_until("the stopped worker to be gone", || {
        launches.live().is_empty()
    })
    .await;

    // Give a wrongly counted crash every chance to restart the worker.
    for _ in 0..5 {
        rig.clock.advance(SECOND);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        sup.restart_total(),
        0,
        "the deliberate stop was counted as a crash"
    );
    assert_eq!(
        launches.count(),
        1,
        "the worker was launched again after stop"
    );
    assert_eq!(sup.state(), ServiceState::Stopped);
}

/// After a caller abandons a first start, `stop` must still return.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "known defect: after a cancelled start, stop waits forever for a worker no one reaps (#61)"]
async fn stop_returns_after_a_cancelled_start() {
    let rig = Rig::new().await;
    let launches = Launches::in_dir(rig.dir.path());
    let mut config = rig.config(COUNTING_STANDIN);
    config.steady_probe_interval = NEVER;
    let sup = Arc::new(rig.supervisor(config));
    rig.server.set_hung(true);

    let start = tokio::spawn({
        let sup = Arc::clone(&sup);
        async move { sup.ensure_running().await }
    });
    wait_until("the launch to be recorded", || launches.count() == 1).await;
    let pid = launches.pids()[0];
    start.abort();
    let _ = start.await;
    wait_until("the abandoned worker to be gone", || process_gone(pid)).await;
    rig.server.set_hung(false);

    let stop = tokio::spawn({
        let sup = Arc::clone(&sup);
        async move { sup.stop().await }
    });
    // Twenty seconds of clock time: four times the stop grace.
    for _ in 0..200 {
        if stop.is_finished() {
            break;
        }
        rig.clock.advance(Duration::from_millis(100));
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let finished = stop.is_finished();
    stop.abort();
    assert!(finished, "stop never returned");
}

/// One line that is not UTF-8 must not end log capture, and must not cost
/// the worker its output pipe.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "known defect: a log line that is not UTF-8 stops log capture and closes the pipe (#65)"]
async fn a_log_line_that_is_not_utf8_does_not_end_log_capture() {
    let rig = Rig::new().await;
    let script = "#!/bin/sh\n\
printf '%s\\n' \"$$\" >> \"{dir}/launches.txt\"\n\
printf 'bad \\377 byte\\nafter\\n' >&2\n\
while [ ! -e \"{dir}/go\" ]; do /bin/sleep 0.01; done\n\
echo later >&2\n\
exec /bin/sleep 3600\n";
    let launches = Launches::in_dir(rig.dir.path());
    let mut config = rig.config(script);
    config.steady_probe_interval = NEVER;
    let sup = rig.supervisor(config);
    sup.ensure_running().await.unwrap();
    wait_until("the launch to be recorded", || launches.count() == 1).await;
    let pid = launches.pids()[0];

    // Real time here only bounds the wait for the operating system.
    let seen = |what: &str| sup.last_logs().iter().any(|l| l.contains(what));
    let give_up = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < give_up && !seen("after") {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let after = seen("after");
    std::fs::write(rig.dir.path().join("go"), b"").unwrap();
    let give_up = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < give_up && !seen("later") && !process_gone(pid) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let alive = !process_gone(pid);
    sup.stop().await;
    assert!(
        after,
        "the line after the bad one was not captured: {:?}",
        sup.last_logs()
    );
    assert!(alive, "the worker died writing to its log");
}
