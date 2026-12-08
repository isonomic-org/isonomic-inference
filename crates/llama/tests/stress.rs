// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Stress tests for the supervised worker: many concurrent requests on a
//! cold supervisor, start and stop churn, crash loops through the breaker
//! and back, and the races between `stop`, a start and the fast path. Every
//! test counts launches with the stand-in itself and checks that no worker
//! is left running. Time is a clock the tests move by hand.
#![cfg(unix)]

mod common;

use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use common::{wait_for_state, Rig};
use isonomic_inference_core::{RamDenial, RamGate};
use isonomic_inference_testkit::{
    advance_while_waiting, process_gone, pump_until, wait_for_sleepers, wait_until, Launches,
    COUNTING_STANDIN,
};
use isonomic_llama::{LlamaError, ServiceState};

const SECOND: Duration = Duration::from_secs(1);
/// Longer than any test moves the clock.
const NEVER: Duration = Duration::from_secs(100 * 24 * 3600);

/// Like `COUNTING_STANDIN`, but exits at once while `{dir}/crash` exists.
const FLAKY_STANDIN: &str = "#!/bin/sh\n\
if [ -e \"{dir}/crash\" ]; then echo crashing; exit 1; fi\n\
printf '%s\\n' \"$$\" >> \"{dir}/launches.txt\"\n\
exec /bin/sleep 3600\n";

/// Like `COUNTING_STANDIN`, but ignores SIGTERM, so a graceful stop has to
/// wait out the whole grace period before the kill.
const STUBBORN_STANDIN: &str = "#!/bin/sh\n\
trap '' TERM\n\
printf '%s\\n' \"$$\" >> \"{dir}/launches.txt\"\n\
while :; do /bin/sleep 1; done\n";

fn kill(pid: u32) {
    let status = std::process::Command::new("/bin/kill")
        .args(["-KILL", &pid.to_string()])
        .status()
        .unwrap();
    assert!(status.success());
}

/// A gate that admits everything and counts how often it was asked.
#[derive(Default)]
struct CountingGate(AtomicUsize);

impl RamGate for CountingGate {
    fn admit(&self, _model_bytes: u64) -> Result<(), RamDenial> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_concurrent_requests_on_a_cold_supervisor_start_one_worker() {
    let rig = Rig::new().await;
    let launches = Launches::in_dir(rig.dir.path());
    let mut config = rig.config(COUNTING_STANDIN);
    config.steady_probe_interval = NEVER;
    let gate = Arc::new(CountingGate::default());
    let sup = Arc::new(rig.supervisor_with_gate(config, gate.clone()));

    let requests: Vec<_> = (0..64)
        .map(|_| {
            let sup = Arc::clone(&sup);
            tokio::spawn(async move { sup.ensure_running().await })
        })
        .collect();
    let mut endpoints = Vec::new();
    for request in requests {
        endpoints.push(request.await.unwrap().unwrap());
    }
    assert!(endpoints.windows(2).all(|w| w[0] == w[1]));
    wait_until("the launch to be recorded", || launches.count() == 1).await;
    let pid = sup.pid().await.unwrap();
    assert_eq!(launches.pids(), [pid]);
    assert_eq!(launches.live(), [pid]);
    assert_eq!(
        gate.0.load(Ordering::SeqCst),
        1,
        "the gate is asked once per launch"
    );
    assert_eq!(sup.state(), ServiceState::Healthy);
    sup.stop().await;
    assert!(
        launches.live().is_empty(),
        "left running: {:?}",
        launches.live()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn start_stop_churn_leaves_no_worker_behind() {
    let rig = Rig::new().await;
    let launches = Launches::in_dir(rig.dir.path());
    let mut config = rig.config(COUNTING_STANDIN);
    config.steady_probe_interval = NEVER;
    let sup = rig.supervisor(config);

    for round in 1..=25 {
        sup.ensure_running().await.unwrap();
        let pid = sup.pid().await.unwrap();
        wait_until("the launch to be recorded", || launches.count() == round).await;
        sup.stop().await;
        assert_eq!(sup.state(), ServiceState::Stopped);
        assert!(
            process_gone(pid),
            "round {round}: stop left the worker running"
        );
        assert!(sup.pid().await.is_none());
    }
    assert_eq!(launches.count(), 25);
    assert!(
        launches.live().is_empty(),
        "left running: {:?}",
        launches.live()
    );
    assert_eq!(sup.restart_total(), 0, "deliberate stops are not crashes");
}

/// Ten rounds of one `stop` racing seven requests on a running worker.
/// Each round has a single stop, begun while no start is under way: a stop
/// that overlaps a start (#62) or another stop is a known defect with its
/// own test.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_requests_and_stops_never_leave_two_workers() {
    let rig = Rig::new().await;
    let launches = Launches::in_dir(rig.dir.path());
    let mut config = rig.config(COUNTING_STANDIN);
    config.steady_probe_interval = NEVER;
    let sup = Arc::new(rig.supervisor(config));

    for round in 1..=10 {
        sup.ensure_running().await.unwrap();
        let before = sup.pid().await.unwrap();
        let mut tasks = vec![tokio::spawn({
            let sup = Arc::clone(&sup);
            async move { sup.stop().await }
        })];
        for _ in 0..7 {
            let sup = Arc::clone(&sup);
            tasks.push(tokio::spawn(async move {
                sup.ensure_running().await.unwrap();
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
        // The stop returned only once its worker was gone, and a request
        // started a new one only after that.
        assert!(
            process_gone(before),
            "round {round}: stop left the worker running"
        );
        let live = launches.live();
        assert!(live.len() <= 1, "round {round}: live: {live:?}");
    }
    sup.stop().await;
    assert!(
        launches.live().is_empty(),
        "left running: {:?}",
        launches.live()
    );
    assert_eq!(sup.state(), ServiceState::Stopped);
    assert_eq!(sup.restart_total(), 0);
}

/// A second `stop` that arrives while the first is still waiting for the
/// worker to exit must not report `Stopped` early: the next request would
/// then start a second worker next to the first, and the first stop would
/// return without ever ending its worker.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "known defect #83: a stop that overlaps another reports Stopped while the worker is alive; the next start leaves two workers and the first is never ended"]
async fn overlapping_stops_never_leave_two_workers() {
    let rig = Rig::new().await;
    let launches = Launches::in_dir(rig.dir.path());
    let mut config = rig.config(STUBBORN_STANDIN);
    config.steady_probe_interval = NEVER;
    let sup = Arc::new(rig.supervisor(config));
    sup.ensure_running().await.unwrap();
    wait_until("the launch to be recorded", || launches.count() == 1).await;
    let first = sup.pid().await.unwrap();

    let first_stop = tokio::spawn({
        let sup = Arc::clone(&sup);
        async move { sup.stop().await }
    });
    // The stand-in ignores SIGTERM, so the first stop is now waiting out
    // its grace and the worker is alive.
    wait_for_sleepers(&rig.clock, 2).await; // grace + parked steady probe

    // The second stop is polled once by hand, so whether it returned
    // without waiting is known before the clock moves.
    let mut second_stop = Box::pin({
        let sup = Arc::clone(&sup);
        async move { sup.stop().await }
    });
    let early = std::future::poll_fn(|cx| Poll::Ready(second_stop.as_mut().poll(cx)))
        .await
        .is_ready();
    let reported = sup.state();
    let alive_then = !process_gone(first);
    if !early {
        // It waits for the first stop: let the grace pass for both.
        let second_stop = tokio::spawn(second_stop);
        pump_until("both stops to return", &rig.clock, SECOND, || {
            first_stop.is_finished() && second_stop.is_finished()
        })
        .await;
    }
    sup.ensure_running().await.unwrap();
    wait_until("the second launch to be recorded", || launches.count() == 2).await;
    let first_left_running = !process_gone(first);

    // Leave nothing behind, whatever happened above. If the second stop
    // returned early, the first is still parked on the test clock.
    first_stop.abort();
    for pid in launches.pids() {
        if !process_gone(pid) {
            kill(pid);
        }
    }
    assert!(
        !(early && reported == ServiceState::Stopped && alive_then),
        "the second stop reported Stopped while the worker was alive"
    );
    assert!(
        !first_left_running,
        "a second worker was started next to the first"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crash_loop_trips_the_breaker_and_reset_recovers() {
    let rig = Rig::new().await;
    let launches = Launches::in_dir(rig.dir.path());
    let mut config = rig.config(COUNTING_STANDIN);
    config.steady_probe_interval = NEVER;
    config.backoff = |_| SECOND;
    let sup = rig.supervisor(config);
    sup.ensure_running().await.unwrap();

    // Five crashes are restarted; the sixth inside the window trips the breaker.
    for crash in 1..=6u32 {
        wait_until("the launch to be recorded", || {
            launches.count() == crash as usize
        })
        .await;
        wait_for_state(&sup, ServiceState::Healthy).await;
        let pid = sup.pid().await.unwrap();
        kill(pid);
        if crash == 6 {
            break;
        }
        wait_for_state(&sup, ServiceState::Starting).await;
        wait_for_sleepers(&rig.clock, 2).await; // backoff + parked steady probe
        rig.clock.advance(SECOND);
        wait_until("the restart to be counted", || sup.restart_total() == crash).await;
    }
    wait_for_state(&sup, ServiceState::Degraded).await;
    assert_eq!(sup.restart_total(), 5);
    assert!(launches.live().is_empty(), "degraded with workers alive");
    assert!(matches!(
        sup.ensure_running().await.unwrap_err(),
        LlamaError::Degraded
    ));

    // Report and retry: a reset clears the breaker and the next request starts.
    sup.reset().await;
    assert_eq!(sup.state(), ServiceState::Stopped);
    sup.ensure_running().await.unwrap();
    wait_until("the new launch to be recorded", || launches.count() == 7).await;
    assert_eq!(launches.live().len(), 1);
    assert_eq!(sup.state(), ServiceState::Healthy);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_worker_that_crashes_on_start_trips_the_breaker_without_leaks() {
    let rig = Rig::new().await;
    let launches = Launches::in_dir(rig.dir.path());
    let mut config = rig.config(FLAKY_STANDIN);
    config.steady_probe_interval = NEVER;
    config.backoff = |_| SECOND;
    let sup = rig.supervisor(config);
    sup.ensure_running().await.unwrap();
    wait_until("the first launch to be recorded", || launches.count() == 1).await;

    // From now on every launch dies at once; the fake server still answers
    // the probe, so each restart looks healthy and is then found dead.
    std::fs::write(rig.dir.path().join("crash"), b"").unwrap();
    kill(sup.pid().await.unwrap());
    pump_until("the breaker to trip", &rig.clock, SECOND, || {
        sup.state() == ServiceState::Degraded
    })
    .await;
    assert_eq!(sup.restart_total(), 5);
    assert_eq!(
        launches.count(),
        1,
        "crashing launches never record themselves"
    );
    assert!(launches.live().is_empty());

    // The cause is fixed; a reset brings it back.
    std::fs::remove_file(rig.dir.path().join("crash")).unwrap();
    sup.reset().await;
    sup.ensure_running().await.unwrap();
    wait_until("the new launch to be recorded", || launches.count() == 2).await;
    assert_eq!(launches.live().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn idle_unload_and_lazy_restart_churn() {
    let rig = Rig::new().await;
    let launches = Launches::in_dir(rig.dir.path());
    let mut config = rig.config(COUNTING_STANDIN);
    config.steady_probe_interval = NEVER;
    config.idle_unload = Some(Duration::from_secs(60));
    let sup = rig.supervisor(config);

    for round in 1..=10 {
        sup.ensure_running().await.unwrap();
        wait_until("the launch to be recorded", || launches.count() == round).await;
        let pid = sup.pid().await.unwrap();
        pump_until(
            "the idle unload",
            &rig.clock,
            Duration::from_secs(10),
            || sup.state() == ServiceState::Stopped,
        )
        .await;
        wait_until("the unloaded worker to be gone", || process_gone(pid)).await;
    }
    assert!(launches.live().is_empty());
    assert_eq!(sup.restart_total(), 0, "idle unloads are not crashes");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn steady_activity_keeps_the_worker_loaded_under_load() {
    let rig = Rig::new().await;
    let launches = Launches::in_dir(rig.dir.path());
    let mut config = rig.config(COUNTING_STANDIN);
    config.steady_probe_interval = NEVER;
    config.idle_unload = Some(Duration::from_secs(60));
    let sup = Arc::new(rig.supervisor(config));
    sup.ensure_running().await.unwrap();
    wait_until("the launch to be recorded", || launches.count() == 1).await;

    // Ten minutes of clock time with a request every 10 s from 8 callers.
    for _ in 0..60 {
        let calls: Vec<_> = (0..8)
            .map(|_| {
                let sup = Arc::clone(&sup);
                tokio::spawn(async move { sup.ensure_running().await })
            })
            .collect();
        for call in calls {
            call.await.unwrap().unwrap();
        }
        // The idle watcher and the parked steady probe are both waiting on
        // the clock before it moves, so the idle check really runs.
        wait_for_sleepers(&rig.clock, 2).await;
        rig.clock.advance(Duration::from_secs(10));
        tokio::task::yield_now().await;
    }
    assert_eq!(sup.state(), ServiceState::Healthy);
    assert_eq!(launches.count(), 1, "the worker was unloaded while in use");
    sup.stop().await;
    assert!(
        launches.live().is_empty(),
        "left running: {:?}",
        launches.live()
    );
}

/// A caller that gives up on a slow first start (a client that disconnects,
/// or a `select!` with a deadline) must not leave the supervisor reporting
/// `Starting` with the pid of a worker that is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "known defect: a cancelled ensure_running leaves the state Starting and a stale pid (#61)"]
async fn a_cancelled_start_leaves_a_consistent_state() {
    let rig = Rig::new().await;
    let launches = Launches::in_dir(rig.dir.path());
    let mut config = rig.config(COUNTING_STANDIN);
    config.steady_probe_interval = NEVER;
    let sup = Arc::new(rig.supervisor(config));
    rig.server.set_hung(true); // the start probe never gets an answer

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

    assert_eq!(sup.state(), ServiceState::Stopped, "stuck in Starting");
    assert_eq!(sup.pid().await, None, "pid of a worker that is gone");
}

/// While `stop` waits out the grace period, the worker is on its way out.
/// A request in that window must not be handed the dying worker's endpoint.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "known defect: during stop the state stays Healthy and requests get the dying worker (#64)"]
async fn a_request_during_a_stop_is_not_given_the_dying_worker() {
    let rig = Rig::new().await;
    let launches = Launches::in_dir(rig.dir.path());
    let mut config = rig.config(STUBBORN_STANDIN);
    config.steady_probe_interval = NEVER;
    let sup = Arc::new(rig.supervisor(config));
    let old = sup.ensure_running().await.unwrap();
    wait_until("the launch to be recorded", || launches.count() == 1).await;

    let stop = tokio::spawn({
        let sup = Arc::clone(&sup);
        async move { sup.stop().await }
    });
    // The stand-in ignores SIGTERM, so stop is now waiting out its grace.
    wait_for_sleepers(&rig.clock, 2).await; // grace + parked steady probe
    assert_ne!(
        sup.state(),
        ServiceState::Healthy,
        "a worker being stopped is reported healthy"
    );
    rig.clock.advance(Duration::from_secs(5));
    stop.await.unwrap();
    let new = sup.ensure_running().await.unwrap();
    assert_ne!(new, old);
}

/// `stop` during a slow first start must end it within the stop grace, not
/// wait for the start deadline (two minutes by default).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "known defect #86: stop waits behind a first start until the start deadline"]
async fn stop_interrupts_a_first_start() {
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
    // The first step of the stop runs here, so it is known to have begun
    // before the clock moves.
    let mut stop = Box::pin({
        let sup = Arc::clone(&sup);
        async move { sup.stop().await }
    });
    let first = std::future::poll_fn(|cx| Poll::Ready(stop.as_mut().poll(cx))).await;
    let stop = first.is_pending().then(|| tokio::spawn(stop));
    // Up to twenty seconds on the clock: the start may need one probe
    // interval to notice and the stop its grace, far from the start
    // deadline. The clock moves only while a task waits on it.
    let step = Duration::from_millis(100);
    let budget = Duration::from_secs(20);
    let finished = advance_while_waiting(&rig.clock, 0, step, budget, || {
        stop.as_ref().is_none_or(|stop| stop.is_finished())
    })
    .await;
    rig.server.set_hung(false);
    // Let the start finish either way so nothing is left behind.
    pump_until("the start to end", &rig.clock, SECOND, || {
        start.is_finished()
    })
    .await;
    let _ = start.await;
    sup.stop().await;
    assert!(finished, "stop was still waiting behind the start");
    assert!(process_gone(pid));
}
