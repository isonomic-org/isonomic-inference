// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The supervisor's snapshot across a start, a crash and an idle unload, and
//! the reason it gives for each state it enters.
#![cfg(unix)]

use std::future::Future;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use isonomic_inference_core::{FixedGate, ManualClock, RamGate};
use isonomic_inference_testkit::{
    pump_until, wait_until, write_model, write_script, RECORDING_STANDIN,
};
use isonomic_worker::{
    Endpoint, HealthProbe, ServiceState, StateChange, StateReason, WorkerError, WorkerSpec,
    WorkerSupervisor, LOG_RING_CAPACITY, MAX_LOG_LINE,
};

/// Longer than any wait between start probes, so the two are told apart.
const PROBE_TIMEOUT: Duration = Duration::from_secs(7);
const IDLE: Duration = Duration::from_secs(10);
const STEADY: Duration = Duration::from_secs(1000);
const SECOND: Duration = Duration::from_secs(1);

/// Passes while `healthy` is set; counts how often it was asked.
#[derive(Clone)]
struct Switch {
    healthy: Arc<AtomicBool>,
    asked: Arc<AtomicUsize>,
}

impl HealthProbe for Switch {
    fn check<'a>(
        &'a self,
        _endpoint: &'a Endpoint,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        // The answer is fixed before the call is counted, so a test that
        // sees the count knows what the probe answered.
        let healthy = self.healthy.load(Ordering::SeqCst);
        self.asked.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { healthy })
    }
}

fn supervisor(
    dir: &Path,
    clock: &Arc<ManualClock>,
    gate: Arc<dyn RamGate>,
    healthy: bool,
    idle: Option<Duration>,
) -> (WorkerSupervisor, Switch) {
    supervisor_with(dir, clock, gate, healthy, |spec| spec.idle_unload = idle)
}

fn supervisor_with(
    dir: &Path,
    clock: &Arc<ManualClock>,
    gate: Arc<dyn RamGate>,
    healthy: bool,
    adjust: impl FnOnce(&mut WorkerSpec),
) -> (WorkerSupervisor, Switch) {
    let switch = Switch {
        healthy: Arc::new(AtomicBool::new(healthy)),
        asked: Arc::new(AtomicUsize::new(0)),
    };
    let bin = write_script(dir, "stand-in", RECORDING_STANDIN);
    let mut spec = WorkerSpec::new(
        "worker",
        bin,
        write_model(dir),
        |addr| vec!["--listen".into(), addr.to_string().into()],
        switch.clone(),
    );
    spec.probe_timeout = PROBE_TIMEOUT;
    spec.steady_probe_interval = STEADY;
    adjust(&mut spec);
    let sup = WorkerSupervisor::with_clock(spec, gate, clock.clone());
    (sup, switch)
}

fn kill(pid: u32, signal: &str) {
    let status = std::process::Command::new("/bin/kill")
        .args([signal, &pid.to_string()])
        .status()
        .unwrap();
    assert!(status.success());
}

fn change(sup: &WorkerSupervisor) -> StateChange {
    *sup.subscribe_changes().borrow()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_snapshot_follows_a_start_a_crash_and_an_idle_unload() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new());
    let (sup, switch) = supervisor(
        dir.path(),
        &clock,
        Arc::new(FixedGate::unlimited()),
        false,
        Some(IDLE),
    );
    let sup = Arc::new(sup);
    let before = sup.metrics();
    assert_eq!(
        (before.state, before.reason),
        (ServiceState::Stopped, StateReason::Created)
    );
    assert_eq!((before.launches, before.restarts), (0, 0));
    assert_eq!(before.last_load, None);
    assert_eq!(before.last_exit, None);

    // Start: the first probe fails; the server is ready 5 s after spawn.
    let start = tokio::spawn({
        let sup = Arc::clone(&sup);
        async move { sup.ensure_running().await.map(|_| ()) }
    });
    wait_until("the first probe", || {
        switch.asked.load(Ordering::SeqCst) == 1
    })
    .await;
    assert_eq!(
        change(&sup),
        StateChange {
            state: ServiceState::Starting,
            reason: StateReason::LazyStart
        }
    );
    switch.healthy.store(true, Ordering::SeqCst);
    // Counted twice around the look at the probe timeout: a probe that
    // ends between two looks leaves nothing waiting until the next wait.
    wait_until("the wait before the next probe", || {
        clock.sleepers() == 1 && clock.sleeping_for(PROBE_TIMEOUT) == 0 && clock.sleepers() == 1
    })
    .await;
    clock.advance(Duration::from_secs(5));
    start.await.unwrap().unwrap();
    let healthy = sup.metrics();
    assert_eq!(
        (healthy.state, healthy.reason),
        (ServiceState::Healthy, StateReason::Ready)
    );
    assert_eq!((healthy.launches, healthy.restarts), (1, 0));
    assert_eq!(healthy.last_load, Some(Duration::from_secs(5)));
    assert_eq!(healthy.since_activity, Duration::ZERO);

    // Crash: killed outright, restarted after 1 s, healthy at its first
    // probe.
    let pid = sup.pid().await.unwrap();
    kill(pid, "-KILL");
    wait_until("the crash", || sup.state() == ServiceState::Starting).await;
    let crashed = sup.metrics();
    assert_eq!(crashed.reason, StateReason::Crash);
    assert_eq!(crashed.last_exit.and_then(|s| s.signal()), Some(9));
    assert_eq!(crashed.restarts, 0);
    wait_until("the backoff", || clock.sleeping_for(SECOND) == 1).await;
    clock.advance(SECOND);
    wait_until("the restart", || sup.state() == ServiceState::Healthy).await;
    let restarted = sup.metrics();
    assert_eq!(restarted.reason, StateReason::Ready);
    assert_eq!((restarted.launches, restarted.restarts), (2, 1));
    assert_eq!(restarted.last_load, Some(Duration::ZERO));
    // Becoming healthy counts as activity.
    assert_eq!(restarted.since_activity, Duration::ZERO);

    // Idle: unused for 10 s, then unloaded.
    sup.touch();
    clock.advance(Duration::from_secs(3));
    assert_eq!(sup.metrics().since_activity, Duration::from_secs(3));
    // Move the clock only until the unload begins, so the stop's grace
    // never runs out and the worker ends on SIGTERM.
    pump_until("the idle unload", &clock, SECOND, || {
        sup.state() != ServiceState::Healthy
    })
    .await;
    wait_until("the unload", || sup.state() == ServiceState::Stopped).await;
    let unloaded = sup.metrics();
    assert_eq!(
        (unloaded.state, unloaded.reason),
        (ServiceState::Stopped, StateReason::Idle)
    );
    assert_eq!((unloaded.launches, unloaded.restarts), (2, 1));
    // Asked to stop with SIGTERM.
    assert_eq!(unloaded.last_exit.and_then(|s| s.signal()), Some(15));
    assert!(unloaded.since_activity >= IDLE);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_a_hung_worker_and_a_stop_are_reasons_too() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new());

    // The gate refuses: the refusal is kept.
    let (refused, _) = supervisor(
        dir.path(),
        &clock,
        Arc::new(FixedGate::with_available(1)),
        true,
        None,
    );
    assert!(matches!(
        refused.ensure_running().await,
        Err(WorkerError::RamDenied(_))
    ));
    let metrics = refused.metrics();
    assert_eq!(
        (metrics.state, metrics.reason),
        (ServiceState::Stopped, StateReason::Gate)
    );
    assert_eq!(metrics.launches, 0);
    let denial = metrics.last_refusal.expect("the refusal");
    assert_eq!((denial.required_bytes, denial.available_bytes), (4, 1));

    // Hung: two failed steady probes, killed, restarted.
    let (sup, switch) = supervisor(
        dir.path(),
        &clock,
        Arc::new(FixedGate::unlimited()),
        true,
        None,
    );
    sup.ensure_running().await.unwrap();
    assert_eq!(sup.metrics().last_refusal, None);
    switch.healthy.store(false, Ordering::SeqCst);
    for asked in [2, 3] {
        wait_until("the steady probe's wait", || {
            clock.sleeping_for(STEADY) == 1
        })
        .await;
        clock.advance(STEADY);
        wait_until("the steady probe", || {
            switch.asked.load(Ordering::SeqCst) == asked
        })
        .await;
    }
    wait_until("the hung worker's restart", || {
        sup.state() == ServiceState::Starting
    })
    .await;
    assert_eq!(change(&sup).reason, StateReason::Hung);

    // Stop.
    sup.stop().await;
    let stopped = sup.metrics();
    assert_eq!(
        (stopped.state, stopped.reason),
        (ServiceState::Stopped, StateReason::Stop)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn log_lines_are_cut_at_the_fixed_length() {
    let dir = tempfile::tempdir().unwrap();
    // A stand-in that writes one very long line, with a character of two
    // bytes across the limit, then stays alive.
    let long = format!(
        "{}é{}",
        "x".repeat(MAX_LOG_LINE - 10),
        "y".repeat(MAX_LOG_LINE)
    );
    let script = format!("#!/bin/sh\nprintf '%s\\n' '{long}' >&2\nexec /bin/sleep 3600\n");
    let bin = write_script(dir.path(), "chatty", &script);
    let probe = Switch {
        healthy: Arc::new(AtomicBool::new(true)),
        asked: Arc::new(AtomicUsize::new(0)),
    };
    let mut spec = WorkerSpec::new("worker", bin, write_model(dir.path()), |_| vec![], probe);
    spec.idle_unload = None;
    let sup = WorkerSupervisor::with_clock(
        spec,
        Arc::new(FixedGate::unlimited()),
        Arc::new(ManualClock::new()),
    );
    sup.ensure_running().await.unwrap();
    wait_until("the long line", || {
        sup.last_logs().iter().any(|l| l.starts_with("[stderr] x"))
    })
    .await;
    let logs = sup.last_logs();
    assert!(logs.len() <= LOG_RING_CAPACITY);
    let line = logs.iter().find(|l| l.starts_with("[stderr] x")).unwrap();
    assert!(line.len() <= MAX_LOG_LINE, "{}", line.len());
    assert!(line.len() >= MAX_LOG_LINE - 1);
    assert!(logs.iter().all(|l| l.len() <= MAX_LOG_LINE));
    sup.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_that_times_out_is_a_failed_start_not_a_crash() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new());
    let (sup, switch) = supervisor_with(
        dir.path(),
        &clock,
        Arc::new(FixedGate::unlimited()),
        true,
        |spec| {
            spec.idle_unload = None;
            spec.start_timeout = Duration::from_secs(10);
        },
    );
    let sup = Arc::new(sup);
    sup.ensure_running().await.unwrap();
    // It crashes, and its restart never answers.
    switch.healthy.store(false, Ordering::SeqCst);
    kill(sup.pid().await.unwrap(), "-KILL");
    wait_until("the crash", || change(&sup).reason == StateReason::Crash).await;
    pump_until("the restart to time out", &clock, SECOND, || {
        change(&sup).reason == StateReason::StartFailed
    })
    .await;
    let failed = sup.metrics();
    assert_eq!(
        (failed.state, failed.reason),
        (ServiceState::Starting, StateReason::StartFailed)
    );
    assert_eq!((failed.launches, failed.restarts), (2, 1));
    // Killed by the supervisor at the start deadline.
    assert_eq!(failed.last_exit.and_then(|s| s.signal()), Some(9));
    sup.stop().await;
}
