// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Interleavings of `stop` with a start, a cancelled start followed by a
//! stop, and the worker's log capture under output that is not UTF-8.
//! Every test here is a known defect, ignored until it is fixed.
#![cfg(unix)]

mod common;

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use common::Rig;
use isonomic_inference_core::{RamDenial, RamGate};
use isonomic_inference_testkit::{
    advance_while_waiting, process_gone, wait_until, Launches, COUNTING_STANDIN,
};
use isonomic_llama::{LlamaError, ServiceState};

const SECOND: Duration = Duration::from_secs(1);
/// Longer than any test moves the clock.
const NEVER: Duration = Duration::from_secs(100 * 24 * 3600);

/// A future the gate runs one step of.
type Step = Pin<Box<dyn Future<Output = ()> + Send>>;

/// A gate that, the first time it is asked, runs the first step of the
/// future the test left in it. A `stop` left here begins at the exact point
/// where the start has passed the gate and has not launched the worker yet.
#[derive(Default)]
struct SteppingGate {
    step: Mutex<Option<Step>>,
    asked: AtomicBool,
}

impl RamGate for SteppingGate {
    fn admit(&self, _model_bytes: u64) -> Result<(), RamDenial> {
        if !self.asked.swap(true, Ordering::SeqCst) {
            let mut step = self.step.lock().unwrap();
            if let Some(future) = step.as_mut() {
                let mut cx = Context::from_waker(Waker::noop());
                if future.as_mut().poll(&mut cx).is_ready() {
                    *step = None;
                }
            }
        }
        Ok(())
    }
}

/// Poll `future` once, so it runs up to its first wait.
async fn poll_once<F: Future + Unpin>(future: &mut F) -> Poll<F::Output> {
    std::future::poll_fn(|cx| Poll::Ready(Pin::new(&mut *future).poll(cx))).await
}

/// `stop` called while a start is between the memory gate and the launch.
/// The stop wins: the start returns `Stopped` without launching, and the
/// worker stays stopped: nothing is counted as a crash or launched again.
///
/// The test runs on one thread and the gate itself takes the first step of
/// the stop, so the order of events is fixed. When `stop` returns, the task
/// that watched the worker has already decided what its exit was: a crash
/// leaves a restart waiting on the clock for the backoff.
#[tokio::test]
async fn a_stop_during_a_start_is_not_undone() {
    let rig = Rig::new().await;
    let launches = Launches::in_dir(rig.dir.path());
    let mut config = rig.config(COUNTING_STANDIN);
    config.steady_probe_interval = NEVER;
    config.backoff = |_| SECOND;
    let gate = Arc::new(SteppingGate::default());
    let sup = Arc::new(rig.supervisor_with_gate(config, gate.clone()));
    *gate.step.lock().unwrap() = Some(Box::pin({
        let sup = Arc::clone(&sup);
        async move { sup.stop().await }
    }));

    // The stop begins inside this start and ends it.
    let started = sup.ensure_running().await;
    assert!(
        matches!(started, Err(LlamaError::Stopped)),
        "the start was not ended by the stop: {started:?}"
    );
    let stop = gate.step.lock().unwrap().take();
    stop.expect("the stop to be waiting for the start").await;
    assert_eq!(sup.state(), ServiceState::Stopped);
    wait_until("the stopped worker to be gone", || {
        launches.live().is_empty()
    })
    .await;

    // A restart, if one was scheduled, is a sleep that ends with the
    // backoff. Nothing else waits on the clock for so short a time.
    let waiting = rig.clock.sleepers();
    rig.clock.advance(SECOND);
    assert_eq!(
        rig.clock.sleepers(),
        waiting,
        "the deliberate stop was taken for a crash: a restart was scheduled"
    );
    assert_eq!(
        sup.restart_total(),
        0,
        "the deliberate stop was counted as a crash"
    );
    assert_eq!(
        launches.count(),
        0,
        "the worker was launched although the stop came first"
    );
    assert_eq!(sup.state(), ServiceState::Stopped);
}

/// A stop and then a second start, both asked while the first start is at
/// the memory gate: the stop ends the first start, and the second start
/// gets a launch of its own. One process in all, and it is the one tracked.
#[tokio::test]
async fn a_start_asked_after_a_stop_at_the_gate_gets_one_launch() {
    let rig = Rig::new().await;
    let launches = Launches::in_dir(rig.dir.path());
    let mut config = rig.config(COUNTING_STANDIN);
    config.steady_probe_interval = NEVER;
    let gate = Arc::new(SteppingGate::default());
    let sup = Arc::new(rig.supervisor_with_gate(config, gate.clone()));
    let second = Arc::new(Mutex::new(None));
    *gate.step.lock().unwrap() = Some(Box::pin({
        let sup = Arc::clone(&sup);
        let second = Arc::clone(&second);
        async move {
            let (_, started) = tokio::join!(sup.stop(), sup.ensure_running());
            *second.lock().unwrap() = Some(started);
        }
    }));

    let first = sup.ensure_running().await;
    assert!(
        matches!(first, Err(LlamaError::Stopped)),
        "the first start was not ended by the stop: {first:?}"
    );
    let step = gate.step.lock().unwrap().take();
    step.expect("the stop and second start to be waiting").await;
    let started = second.lock().unwrap().take().expect("an answer");
    let endpoint = started.expect("the second start to succeed");
    wait_until("the launch to be recorded", || launches.count() == 1).await;
    let pid = sup.pid().await.unwrap();
    assert_eq!(launches.pids(), [pid], "more than one process was launched");
    assert_eq!(sup.endpoint().await, Some(endpoint));
    assert_eq!(sup.state(), ServiceState::Healthy);
    sup.stop().await;
    assert!(
        launches.live().is_empty(),
        "left running: {:?}",
        launches.live()
    );
    // Every launch has recorded itself by now: still only the tracked one.
    assert_eq!(launches.pids(), [pid], "more than one process was launched");
}

/// A stop during a crash backoff cancels the restart (#63): no worker is
/// launched for it, and the next request's worker is the one the
/// supervisor reports and stops.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stop_during_a_crash_backoff_cancels_the_restart() {
    let rig = Rig::new().await;
    let launches = Launches::in_dir(rig.dir.path());
    let mut config = rig.config(COUNTING_STANDIN);
    config.steady_probe_interval = NEVER;
    config.backoff = |_| SECOND;
    let sup = Arc::new(rig.supervisor(config));
    sup.ensure_running().await.unwrap();
    wait_until("the launch to be recorded", || launches.count() == 1).await;
    let first = sup.pid().await.unwrap();

    kill_9(first);
    wait_until("the crash backoff", || {
        sup.state() == ServiceState::Starting && rig.clock.sleepers() >= 2
    })
    .await;
    sup.stop().await;
    assert_eq!(sup.state(), ServiceState::Stopped);
    rig.clock.advance(SECOND * 2);
    tokio::task::yield_now().await;
    assert_eq!(
        launches.count(),
        1,
        "the cancelled restart launched a worker"
    );
    assert_eq!(sup.restart_total(), 0);

    let endpoint = sup.ensure_running().await.unwrap();
    wait_until("the second launch to be recorded", || launches.count() == 2).await;
    let second = sup.pid().await.unwrap();
    assert_eq!(launches.live(), [second]);
    assert_eq!(sup.endpoint().await, Some(endpoint));
    sup.stop().await;
    assert!(
        launches.live().is_empty(),
        "left running: {:?}",
        launches.live()
    );
}

fn kill_9(pid: u32) {
    let killed = std::process::Command::new("/bin/kill")
        .args(["-KILL", &pid.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
}

/// After a caller abandons a first start, `stop` must still return.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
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

    // The first step of the stop runs here, so it is known to have begun.
    let mut stop = Box::pin({
        let sup = Arc::clone(&sup);
        async move { sup.stop().await }
    });
    let stop = match poll_once(&mut stop).await {
        Poll::Ready(()) => return,
        Poll::Pending => tokio::spawn(stop),
    };
    // Up to twenty seconds on the clock, four times the stop grace. The
    // clock moves only while the stop waits on it.
    let step = Duration::from_millis(100);
    let budget = Duration::from_secs(20);
    let finished = advance_while_waiting(&rig.clock, 0, step, budget, || stop.is_finished()).await;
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
