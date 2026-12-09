// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! A caller can keep the worker loaded past the idle timeout, and can unload
//! it at once, which waits for the requests in flight.
#![cfg(unix)]

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use isonomic_inference_core::{FixedGate, ManualClock};
use isonomic_inference_testkit::{wait_until, write_model, write_script, RECORDING_STANDIN};
use isonomic_worker::{
    Endpoint, HealthProbe, ServiceState, StateReason, WorkerSpec, WorkerSupervisor,
};

/// Idle unload after 10 s, checked every 5 s.
const IDLE: Duration = Duration::from_secs(10);
const CHECK: Duration = Duration::from_secs(5);
const NEVER: Duration = Duration::from_secs(100 * 24 * 3600);

struct AlwaysHealthy;

impl HealthProbe for AlwaysHealthy {
    fn check<'a>(
        &'a self,
        _endpoint: &'a Endpoint,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async { true })
    }
}

fn supervisor(dir: &Path, clock: &Arc<ManualClock>) -> Arc<WorkerSupervisor> {
    let bin = write_script(dir, "stand-in", RECORDING_STANDIN);
    let mut spec = WorkerSpec::new(
        "worker",
        bin,
        write_model(dir),
        |addr| vec!["--listen".into(), addr.to_string().into()],
        AlwaysHealthy,
    );
    spec.idle_unload = Some(IDLE);
    spec.steady_probe_interval = NEVER;
    let sup = WorkerSupervisor::with_clock(spec, Arc::new(FixedGate::unlimited()), clock.clone());
    Arc::new(sup)
}

/// Let one idle check run: wait for its sleep, move the clock to it, and
/// wait until it has decided (the next check is armed, or the worker is
/// being unloaded).
async fn one_idle_check(sup: &WorkerSupervisor, clock: &ManualClock) {
    wait_until("the idle check's wait", || clock.sleeping_for(CHECK) == 1).await;
    clock.advance(CHECK);
    wait_until("the idle check", || {
        clock.sleeping_for(CHECK) == 1 || sup.state() != ServiceState::Healthy
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_longest_keep_alive_holds_off_idle_unload() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new());
    let sup = supervisor(dir.path(), &clock);
    sup.ensure_running().await.unwrap();
    // Kept for a minute; a shorter extension asked later changes nothing.
    sup.keep_loaded_for(Duration::from_secs(60));
    sup.keep_loaded_for(Duration::from_secs(5));
    // Checks at 5 s, 10 s, ..., 55 s: idle since 10 s, but kept.
    for _ in 0..11 {
        one_idle_check(&sup, &clock).await;
        assert_eq!(
            sup.state(),
            ServiceState::Healthy,
            "at {:?}",
            clock.elapsed()
        );
    }
    assert_eq!(clock.elapsed(), Duration::from_secs(55));
    // At 60 s the extension is over: unloaded as idle.
    one_idle_check(&sup, &clock).await;
    wait_until("the unload", || sup.state() == ServiceState::Stopped).await;
    assert_eq!(sup.metrics().reason, StateReason::Idle);
    assert_eq!(clock.elapsed(), Duration::from_secs(60));
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_keep_alive_the_idle_timeout_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new());
    let sup = supervisor(dir.path(), &clock);
    sup.ensure_running().await.unwrap();
    one_idle_check(&sup, &clock).await;
    assert_eq!(sup.state(), ServiceState::Healthy);
    one_idle_check(&sup, &clock).await;
    wait_until("the unload", || sup.state() == ServiceState::Stopped).await;
    assert_eq!(clock.elapsed(), IDLE);
}

#[tokio::test(flavor = "multi_thread")]
async fn unload_waits_for_the_request_in_flight() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new());
    let sup = supervisor(dir.path(), &clock);
    let request = sup.activity();
    sup.ensure_running().await.unwrap();
    let pid = sup.pid().await.unwrap();
    // Polled once, the unload is asked for; it waits for the request.
    let mut unload = Box::pin(sup.unload());
    let pending = std::future::poll_fn(|cx| Poll::Ready(unload.as_mut().poll(cx).is_pending()));
    assert!(pending.await);
    // Commands are handled in order: once a later start is answered, the
    // unload has been looked at. The request is still in flight.
    sup.ensure_running().await.unwrap();
    assert_eq!(sup.state(), ServiceState::Healthy);
    assert_eq!(sup.pid().await, Some(pid));

    // The request ends: the worker is unloaded, without moving the clock.
    drop(request);
    unload.await;
    assert_eq!(sup.state(), ServiceState::Stopped);
    assert_eq!(sup.metrics().reason, StateReason::Unload);
    assert_eq!(sup.pid().await, None);
    assert_eq!(clock.elapsed(), Duration::ZERO);
    assert!(sup.last_logs().iter().any(|l| l.contains("on request")));

    // Not running: returns at once. The next request starts it again.
    sup.unload().await;
    sup.ensure_running().await.unwrap();
    assert_ne!(sup.pid().await, Some(pid));
    sup.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn unload_drops_the_keep_alive() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new());
    let sup = supervisor(dir.path(), &clock);
    sup.ensure_running().await.unwrap();
    sup.keep_loaded_for(Duration::from_secs(3600));
    sup.unload().await;
    assert_eq!(sup.state(), ServiceState::Stopped);
    // Started again, it is unloaded after the plain idle timeout.
    sup.ensure_running().await.unwrap();
    one_idle_check(&sup, &clock).await;
    one_idle_check(&sup, &clock).await;
    wait_until("the unload", || sup.state() == ServiceState::Stopped).await;
    assert_eq!(sup.metrics().reason, StateReason::Idle);
    assert_eq!(clock.elapsed(), IDLE);
}
