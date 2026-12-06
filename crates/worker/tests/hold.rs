// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! What keeps a worker up: a request in flight holds the model past the
//! idle timeout, and nothing the worker prints can stop its log capture.
#![cfg(unix)]

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use isonomic_inference_core::{FixedGate, ManualClock};
use isonomic_inference_testkit::{
    process_gone, wait_for_sleepers, wait_until, write_model, write_script,
};
use isonomic_worker::{
    Endpoint, HealthProbe, ServiceState, WorkerSpec, WorkerSupervisor, LOG_LINE_MAX_BYTES,
};

const IDLE: Duration = Duration::from_secs(300);
/// Longer than any test moves the clock.
const NEVER: Duration = Duration::from_secs(100 * 24 * 3600);

/// Always ready.
struct Ready;

impl HealthProbe for Ready {
    fn check<'a>(
        &'a self,
        _endpoint: &'a Endpoint,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async { true })
    }
}

fn supervisor(dir: &std::path::Path, script: &str, clock: &Arc<ManualClock>) -> WorkerSupervisor {
    let bin = write_script(dir, "stand-in", script);
    let mut spec = WorkerSpec::new("held-worker", bin, write_model(dir), |_| vec![], Ready);
    spec.idle_unload = Some(IDLE);
    spec.steady_probe_interval = NEVER;
    WorkerSupervisor::with_clock(spec, Arc::new(FixedGate::unlimited()), clock.clone())
}

/// Let the idle watcher make one half-timeout check.
async fn one_idle_check(clock: &ManualClock) {
    wait_for_sleepers(clock, 2).await; // idle watcher + parked steady probe
    clock.advance(IDLE / 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_in_flight_holds_the_worker_and_the_unload_comes_one_timeout_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new());
    let sup = supervisor(dir.path(), "#!/bin/sh\nexec /bin/sleep 3600\n", &clock);

    let lease = sup.lease();
    let second = sup.lease();
    assert_eq!(sup.in_flight(), 2);
    sup.ensure_running().await.unwrap();
    let pid = sup.pid().await.unwrap();

    // Two idle timeouts pass with no activity at all: the requests hold it.
    for _ in 0..4 {
        one_idle_check(&clock).await;
    }
    wait_for_sleepers(&clock, 2).await;
    assert_eq!(sup.state(), ServiceState::Healthy);
    assert_eq!(sup.pid().await, Some(pid));

    // One request ends; the other still holds it.
    drop(second);
    for _ in 0..2 {
        one_idle_check(&clock).await;
    }
    wait_for_sleepers(&clock, 2).await;
    assert_eq!(sup.state(), ServiceState::Healthy);

    // The last one ends: the idle timer starts from here, not from the
    // last activity before it.
    drop(lease);
    assert_eq!(sup.in_flight(), 0);
    one_idle_check(&clock).await;
    wait_for_sleepers(&clock, 2).await;
    assert_eq!(
        sup.state(),
        ServiceState::Healthy,
        "half a timeout after the request"
    );
    wait_for_sleepers(&clock, 2).await;
    clock.advance(IDLE / 2);
    let mut state = sup.subscribe();
    state
        .wait_for(|s| *s == ServiceState::Stopped)
        .await
        .unwrap();
    wait_until("the idle worker to exit", || process_gone(pid)).await;
    assert_eq!(sup.restart_total(), 0, "an unload is not a crash");
}

#[tokio::test(flavor = "multi_thread")]
async fn log_capture_survives_bytes_that_are_not_text_and_a_very_long_line() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new());
    // Bytes that are not UTF-8, then a 1 MB line, then ordinary lines on
    // both streams. A pump that stopped would leave the stand-in blocked on
    // a full pipe before it reached them.
    let script = "#!/bin/sh\n\
        printf '\\377\\376 not text\\n'\n\
        /usr/bin/head -c 1048576 /dev/zero | /usr/bin/tr '\\000' 'x'\n\
        printf '\\nafter the long line\\n'\n\
        printf 'on stderr\\n' >&2\n\
        exec /bin/sleep 3600\n";
    let sup = supervisor(dir.path(), script, &clock);
    sup.ensure_running().await.unwrap();

    let has = |sup: &WorkerSupervisor, text: &str| sup.last_logs().iter().any(|l| l.contains(text));
    wait_until("the lines after the long one", || {
        has(&sup, "after the long line") && has(&sup, "on stderr")
    })
    .await;
    let logs = sup.last_logs();
    assert!(logs
        .iter()
        .any(|l| l.ends_with("\u{fffd}\u{fffd} not text")));
    let long = logs.iter().find(|l| l.contains("xxxx")).unwrap();
    assert!(long.ends_with("[line cut]"), "the long line is marked");
    assert!(long.len() < LOG_LINE_MAX_BYTES + 64, "and capped");
    assert_eq!(sup.state(), ServiceState::Healthy);
    sup.stop().await;
}
