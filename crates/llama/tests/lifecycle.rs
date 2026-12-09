// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Lifecycle of the supervised worker: lazy start, the memory gate, crash
//! recovery on the backoff schedule, the breaker, idle unload, hung-server
//! detection and teardown. Time is a clock the tests move by hand.
#![cfg(unix)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{wait_for_state, Rig, CRASHER, SLEEPER};
use isonomic_inference_core::FixedGate;
use isonomic_inference_testkit::{
    process_gone, pump_until, wait_for_sleepers, wait_until, DeadPort, Launches, COUNTING_STANDIN,
};
use isonomic_llama::{LlamaError, ServiceState, LOG_RING_CAPACITY};

const SECOND: Duration = Duration::from_secs(1);
/// Longer than any test moves the clock.
const NEVER: Duration = Duration::from_secs(100 * 24 * 3600);

fn kill(pid: u32) {
    let status = std::process::Command::new("/bin/kill")
        .args(["-KILL", &pid.to_string()])
        .status()
        .unwrap();
    assert!(status.success());
}

fn crashes_seen(sup: &isonomic_llama::LlamaSupervisor) -> usize {
    let logs = sup.last_logs();
    logs.iter()
        .filter(|l| l.contains("exited unexpectedly"))
        .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn lazy_start_reaches_healthy_and_exposes_state() {
    let rig = Rig::new().await;
    let sup = rig.supervisor(rig.config(SLEEPER));
    // Lazy: nothing runs until the first request.
    assert_eq!(sup.state(), ServiceState::Stopped);
    assert!(sup.pid().await.is_none());
    let endpoint = sup.ensure_running().await.unwrap();
    assert_eq!(endpoint.addr.port(), rig.server.port());
    assert!(endpoint.addr.ip().is_loopback());
    assert_eq!(sup.state(), ServiceState::Healthy);
    assert!(sup.pid().await.is_some());
    // A second request reuses the running worker.
    let pid = sup.pid().await;
    assert_eq!(sup.ensure_running().await.unwrap(), endpoint);
    assert_eq!(sup.pid().await, pid);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_too_large_for_the_gate_is_refused_and_nothing_starts() {
    let rig = Rig::new().await;
    // The stand-in model file is 4 bytes; the gate has room for 3.
    let sup = rig.supervisor_with_gate(rig.config(SLEEPER), Arc::new(FixedGate::with_available(3)));
    let err = sup.ensure_running().await.unwrap_err();
    match err {
        LlamaError::RamDenied(denial) => {
            assert_eq!(denial.required_bytes, 4);
            assert_eq!(denial.available_bytes, 3);
            assert!(denial.reason.contains("not enough free memory"));
        }
        other => panic!("expected RamDenied, got {other:?}"),
    }
    // Refused before any spawn: still stopped, no process, no probe.
    assert_eq!(sup.state(), ServiceState::Stopped);
    assert!(sup.pid().await.is_none());
    assert!(rig.server.requests().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn kill_9_restarts_on_the_backoff_schedule() {
    let rig = Rig::new().await;
    let sup = rig.supervisor(rig.config(SLEEPER));
    sup.ensure_running().await.unwrap();
    let pid = sup.pid().await.unwrap();
    kill(pid);

    // The monitor notices the crash and waits out the first backoff (1 s).
    wait_for_state(&sup, ServiceState::Starting).await;
    wait_for_sleepers(&rig.clock, 2).await; // steady probe + backoff
    assert_eq!(sup.restart_total(), 0);
    rig.clock.advance(Duration::from_millis(999));
    assert_eq!(
        sup.state(),
        ServiceState::Starting,
        "restarted before the backoff ran out"
    );
    assert_eq!(sup.restart_total(), 0);

    rig.clock.advance(Duration::from_millis(1));
    wait_for_state(&sup, ServiceState::Healthy).await;
    assert_eq!(sup.restart_total(), 1);
    let new_pid = sup.pid().await.unwrap();
    assert_ne!(new_pid, pid);
}

/// A request that arrives while the monitor waits out a crash backoff must
/// join that restart: one new worker, asked of the gate once, and nothing
/// left running beside it.
///
/// Ignored because it fails today: the request launches a worker of its own
/// and the monitor launches another when the backoff ends, so two workers
/// hold the model. The defect and its fix are F1 in
/// `docs/architecture-backlog.md`; remove the attribute with that fix. Run
/// it with `cargo test -p isonomic-llama --test lifecycle -- --ignored`.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_during_a_crash_backoff_joins_the_restart() {
    let rig = Rig::new().await;
    // Declared before the supervisor, so it is dropped after it and kills
    // any worker the supervisor lost track of, also when an assertion fails.
    let launches = Launches::in_dir(rig.dir.path());
    let mut config = rig.config(COUNTING_STANDIN);
    config.steady_probe_interval = NEVER; // keep the steady probe out of the way
    let sup = Arc::new(rig.supervisor(config));
    sup.ensure_running().await.unwrap();
    wait_until("the first launch to be recorded", || launches.count() == 1).await;
    let first = sup.pid().await.unwrap();
    assert_eq!(launches.pids(), [first]);

    // Crash it; the monitor starts waiting out the first backoff (1 s).
    kill(first);
    wait_for_state(&sup, ServiceState::Starting).await;
    wait_for_sleepers(&rig.clock, 2).await; // backoff + the parked steady probe
    assert_eq!(sup.restart_total(), 0);

    // A request arrives during the backoff. It is answered once the restart
    // is done, which needs the clock to move.
    let request = tokio::spawn({
        let sup = Arc::clone(&sup);
        async move { sup.ensure_running().await }
    });
    pump_until("the request to be answered", &rig.clock, SECOND, || {
        request.is_finished()
    })
    .await;
    let endpoint = request.await.unwrap().unwrap();
    pump_until("the restart to happen", &rig.clock, SECOND, || {
        sup.restart_total() == 1
    })
    .await;
    wait_for_state(&sup, ServiceState::Healthy).await;

    // The stand-in records each launch itself; wait for the current one.
    let current = sup.pid().await.unwrap();
    assert_ne!(current, first);
    wait_until("the restarted worker to be recorded", || {
        launches.pids().contains(&current)
    })
    .await;

    // One restart, one new worker, and it is the only one alive.
    assert_eq!(sup.restart_total(), 1);
    assert_eq!(
        launches.count(),
        2,
        "expected the first start and one restart, got launches {:?}",
        launches.pids()
    );
    assert_eq!(launches.live(), [current]);
    // And the request was given that worker, not one of its own.
    assert_eq!(sup.endpoint().await, Some(endpoint));
}

#[tokio::test(flavor = "multi_thread")]
async fn breaker_trips_to_degraded_with_logs_after_repeated_crashes() {
    let rig = Rig::new().await;
    let mut config = rig.config(CRASHER);
    config.backoff = |_| SECOND;
    let sup = rig.supervisor(config);
    // The first launch starts; once told to go, it and every later launch
    // exits by itself.
    sup.ensure_running().await.unwrap();
    std::fs::write(rig.dir.path().join("go"), "").unwrap();
    for crash in 1..=5 {
        // Wait for this crash to be recorded and its backoff to begin.
        wait_until("the crash to be recorded", || {
            crashes_seen(&sup) == crash && sup.state() == ServiceState::Starting
        })
        .await;
        wait_for_sleepers(&rig.clock, 2).await; // steady probe + backoff
        rig.clock.advance(SECOND);
    }
    // The sixth crash inside ten minutes trips the breaker.
    wait_for_state(&sup, ServiceState::Degraded).await;
    assert_eq!(sup.restart_total(), 5);
    let logs = sup.last_logs();
    assert!(!logs.is_empty() && logs.len() <= LOG_RING_CAPACITY);
    assert!(logs.iter().any(|l| l.contains("circuit breaker tripped")));
    // Each crash line says how the worker ended.
    assert!(
        logs.iter()
            .any(|l| l.contains("exited unexpectedly (exit status: 1)")),
        "{logs:?}"
    );
    assert!(logs.iter().any(|l| l.contains("[stdout] starting")));
    assert!(matches!(
        sup.ensure_running().await.unwrap_err(),
        LlamaError::Degraded
    ));
    // reset() clears the breaker so a lazy start can be attempted again.
    sup.reset().await;
    assert_eq!(sup.state(), ServiceState::Stopped);
}

#[tokio::test(flavor = "multi_thread")]
async fn idle_unload_stops_without_counting_a_crash_and_restarts_lazily() {
    let rig = Rig::new().await;
    let mut config = rig.config(SLEEPER);
    config.idle_unload = Some(Duration::from_secs(300));
    config.steady_probe_interval = NEVER; // keep the steady probe out of the way
    let sup = rig.supervisor(config);
    sup.ensure_running().await.unwrap();
    let pid = sup.pid().await.unwrap();

    // The idle watcher checks every half timeout. Halfway: still loaded.
    wait_for_sleepers(&rig.clock, 2).await; // idle watcher (+ the parked steady probe)
    rig.clock.advance(Duration::from_secs(150));
    wait_for_sleepers(&rig.clock, 2).await;
    assert_eq!(sup.state(), ServiceState::Healthy);

    // The full timeout with no activity: unloaded.
    rig.clock.advance(Duration::from_secs(150));
    wait_for_state(&sup, ServiceState::Stopped).await;
    assert_eq!(
        sup.restart_total(),
        0,
        "idle unload must not count as a crash"
    );
    assert!(sup.pid().await.is_none());
    wait_until("the unloaded worker to exit", || process_gone(pid)).await;

    // And the next request lazily brings it back.
    sup.ensure_running().await.unwrap();
    assert_eq!(sup.state(), ServiceState::Healthy);
    assert_ne!(sup.pid().await, Some(pid));
}

#[tokio::test(flavor = "multi_thread")]
async fn activity_keeps_the_model_loaded() {
    let rig = Rig::new().await;
    let mut config = rig.config(SLEEPER);
    config.idle_unload = Some(Duration::from_secs(300));
    config.steady_probe_interval = NEVER; // keep the steady probe out of the way
    let sup = rig.supervisor(config);
    sup.ensure_running().await.unwrap();

    wait_for_sleepers(&rig.clock, 2).await;
    rig.clock.advance(Duration::from_secs(150));
    wait_for_sleepers(&rig.clock, 2).await;
    sup.touch(); // activity at 150 s

    // 300 s after start, but only 150 s after the last activity.
    rig.clock.advance(Duration::from_secs(150));
    wait_for_sleepers(&rig.clock, 2).await;
    assert_eq!(sup.state(), ServiceState::Healthy);

    // 300 s after the last activity.
    rig.clock.advance(Duration::from_secs(150));
    wait_for_state(&sup, ServiceState::Stopped).await;
    assert_eq!(sup.restart_total(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hung_server_is_killed_and_restarted() {
    let rig = Rig::new().await;
    let sup = rig.supervisor(rig.config(SLEEPER));
    sup.ensure_running().await.unwrap();
    let pid = sup.pid().await.unwrap();

    // The process stays alive but stops answering.
    rig.server.set_hung(true);
    for _ in 0..2 {
        wait_for_sleepers(&rig.clock, 1).await; // steady probe interval
        rig.clock.advance(Duration::from_secs(30));
        wait_for_sleepers(&rig.clock, 1).await; // probe timeout
        assert_eq!(sup.state(), ServiceState::Healthy);
        rig.clock.advance(Duration::from_secs(2));
    }

    // Two failed probes: killed, then restarted through the crash path.
    wait_for_state(&sup, ServiceState::Starting).await;
    rig.server.set_hung(false);
    wait_for_sleepers(&rig.clock, 2).await; // steady probe + backoff
    rig.clock.advance(SECOND);
    wait_for_state(&sup, ServiceState::Healthy).await;
    assert_eq!(sup.restart_total(), 1);
    assert_ne!(sup.pid().await, Some(pid));
    assert!(sup
        .last_logs()
        .iter()
        .any(|l| l.contains("health probe failed twice")));
}

/// The steady probe counts failures per launch (#66): one failure against a
/// worker that then crashed, and one against its replacement, do not add up
/// to the two that mark a server as hung.
#[tokio::test(flavor = "multi_thread")]
async fn a_steady_probe_failure_does_not_carry_over_to_the_restarted_worker() {
    let rig = Rig::new().await;
    let launches = Launches::in_dir(rig.dir.path());
    let mut config = rig.config(COUNTING_STANDIN);
    config.backoff = |_| SECOND;
    let sup = rig.supervisor(config);
    sup.ensure_running().await.unwrap();
    wait_until("the launch to be recorded", || launches.count() == 1).await;
    let first = sup.pid().await.unwrap();

    // One failed steady probe against the first worker.
    rig.server.set_hung(true);
    wait_for_sleepers(&rig.clock, 1).await; // steady probe interval
    rig.clock.advance(Duration::from_secs(30));
    wait_for_sleepers(&rig.clock, 1).await; // probe timeout
    rig.clock.advance(Duration::from_secs(2));
    rig.server.set_hung(false);

    // It crashes and is restarted.
    wait_for_sleepers(&rig.clock, 1).await; // the next steady interval
    kill(first);
    wait_for_state(&sup, ServiceState::Starting).await;
    wait_for_sleepers(&rig.clock, 2).await; // steady probe + backoff
    rig.clock.advance(SECOND);
    wait_for_state(&sup, ServiceState::Healthy).await;
    assert_eq!(sup.restart_total(), 1);
    let second = sup.pid().await.unwrap();

    // One failure of its own is not two.
    rig.server.set_hung(true);
    wait_for_sleepers(&rig.clock, 1).await; // steady probe interval
    rig.clock.advance(Duration::from_secs(30));
    wait_for_sleepers(&rig.clock, 1).await; // probe timeout
    rig.clock.advance(Duration::from_secs(2));
    rig.server.set_hung(false);
    wait_for_sleepers(&rig.clock, 1).await; // the probe is done
    assert_eq!(sup.state(), ServiceState::Healthy);
    assert_eq!(
        sup.restart_total(),
        1,
        "the restarted worker was killed as hung"
    );
    assert_eq!(sup.pid().await, Some(second));
    assert!(!process_gone(second));
    sup.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn start_failure_is_reported_when_child_dies_before_healthy() {
    let rig = Rig::new().await;
    let mut config = rig.config("#!/bin/sh\nexit 1\n");
    // A port with nothing listening so the probe can never succeed.
    let dead = DeadPort::new();
    config.port = Some(dead.port());
    let sup = Arc::new(rig.supervisor(config));
    let starting = tokio::spawn({
        let sup = Arc::clone(&sup);
        async move { sup.ensure_running().await }
    });
    pump_until("the start to fail", &rig.clock, SECOND, || {
        starting.is_finished()
    })
    .await;
    let err = starting.await.unwrap().unwrap_err();
    assert!(matches!(err, LlamaError::StartFailed), "{err:?}");
    assert_eq!(sup.state(), ServiceState::Stopped);
    assert!(sup.pid().await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_that_never_becomes_healthy_is_killed_at_the_start_deadline() {
    let rig = Rig::new().await;
    let mut config = rig.config(SLEEPER);
    let dead = DeadPort::new();
    config.port = Some(dead.port());
    config.start_timeout = Duration::from_secs(10);
    let sup = Arc::new(rig.supervisor(config));
    let starting = tokio::spawn({
        let sup = Arc::clone(&sup);
        async move { sup.ensure_running().await }
    });
    wait_until("the worker to be spawned", || {
        sup.last_logs().iter().any(|l| l.contains("spawned"))
    })
    .await;
    pump_until("the start to time out", &rig.clock, SECOND, || {
        starting.is_finished()
    })
    .await;
    let err = starting.await.unwrap().unwrap_err();
    assert!(matches!(err, LlamaError::StartTimeout(_)), "{err:?}");
    assert_eq!(sup.state(), ServiceState::Stopped);
    assert!(sup.pid().await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_ends_the_worker_and_the_next_request_starts_it_again() {
    let rig = Rig::new().await;
    let sup = rig.supervisor(rig.config(SLEEPER));
    sup.ensure_running().await.unwrap();
    let pid = sup.pid().await.unwrap();
    sup.stop().await;
    assert_eq!(sup.state(), ServiceState::Stopped);
    assert!(
        process_gone(pid),
        "stop returned before the worker was gone"
    );
    assert_eq!(sup.restart_total(), 0);
    sup.ensure_running().await.unwrap();
    assert_eq!(sup.state(), ServiceState::Healthy);
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_the_supervisor_tears_down_the_process_group() {
    let rig = Rig::new().await;
    let sup = rig.supervisor(rig.config(SLEEPER));
    sup.ensure_running().await.unwrap();
    let pid = sup.pid().await.unwrap();
    drop(sup);
    wait_until("the worker to die with its supervisor", || {
        process_gone(pid)
    })
    .await;
}
