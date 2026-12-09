// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The restart backoff grows with crashes that come close together and
//! starts again at 1 s once the worker has stayed healthy for the breaker
//! window (10 minutes), even if it was never unloaded.
#![cfg(unix)]

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use isonomic_inference_core::{FixedGate, ManualClock};
use isonomic_inference_testkit::{wait_until, write_model, write_script, RECORDING_STANDIN};
use isonomic_worker::{
    Endpoint, HealthProbe, ServiceState, WorkerSpec, WorkerSupervisor, BREAKER_WINDOW,
};

const MS: Duration = Duration::from_millis(1);
/// Not a whole number of seconds, so the steady probe's wait is never
/// mistaken for a backoff.
const STEADY: Duration = Duration::from_millis(7_300);

struct AlwaysHealthy;

impl HealthProbe for AlwaysHealthy {
    fn check<'a>(
        &'a self,
        _endpoint: &'a Endpoint,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async { true })
    }
}

fn supervisor(dir: &Path, clock: &Arc<ManualClock>) -> WorkerSupervisor {
    let bin = write_script(dir, "stand-in", RECORDING_STANDIN);
    let mut spec = WorkerSpec::new(
        "worker",
        bin,
        write_model(dir),
        |addr| vec!["--listen".into(), addr.to_string().into()],
        AlwaysHealthy,
    );
    spec.idle_unload = None;
    spec.steady_probe_interval = STEADY;
    WorkerSupervisor::with_clock(spec, Arc::new(FixedGate::unlimited()), clock.clone())
}

/// Kill the worker and check that its restart waits exactly `backoff`.
async fn crash_and_expect_backoff(sup: &WorkerSupervisor, clock: &ManualClock, backoff: Duration) {
    let restarts = sup.restart_total();
    let pid = sup.pid().await.unwrap();
    let status = std::process::Command::new("/bin/kill")
        .args(["-KILL", &pid.to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    wait_until("the crash to be seen", || {
        sup.state() == ServiceState::Starting && clock.sleeping_for(backoff) == 1
    })
    .await;
    clock.advance(backoff - MS);
    assert_eq!(sup.state(), ServiceState::Starting);
    assert_eq!(
        sup.restart_total(),
        restarts,
        "restarted before {backoff:?}"
    );
    clock.advance(MS);
    wait_until("the restart to be healthy", || {
        sup.state() == ServiceState::Healthy && sup.restart_total() == restarts + 1
    })
    .await;
}

/// Stay healthy for `period`, longer than the steady probe's interval: the
/// probe runs once and its next wait begins.
async fn stay_healthy(sup: &WorkerSupervisor, clock: &ManualClock, period: Duration) {
    clock.advance(period);
    wait_until("the steady probe to pass", || {
        clock.sleeping_for(STEADY) == 1
    })
    .await;
    assert_eq!(sup.state(), ServiceState::Healthy);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_backoff_starts_again_after_the_worker_stayed_healthy_for_the_breaker_window() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new());
    let sup = supervisor(dir.path(), &clock);
    sup.ensure_running().await.unwrap();
    let secs = Duration::from_secs;

    // Crashes close together: 1 s, then 2 s, then (healthy for less than
    // the window) 4 s.
    crash_and_expect_backoff(&sup, &clock, secs(1)).await;
    crash_and_expect_backoff(&sup, &clock, secs(2)).await;
    stay_healthy(&sup, &clock, BREAKER_WINDOW - secs(1)).await;
    crash_and_expect_backoff(&sup, &clock, secs(4)).await;

    // Healthy for the whole window without being unloaded: 1 s again.
    stay_healthy(&sup, &clock, BREAKER_WINDOW).await;
    crash_and_expect_backoff(&sup, &clock, secs(1)).await;
    // And it grows again from there.
    crash_and_expect_backoff(&sup, &clock, secs(2)).await;
    assert_eq!(sup.restart_total(), 5);
    assert_ne!(sup.state(), ServiceState::Degraded);
    sup.stop().await;
}
