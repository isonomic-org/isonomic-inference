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
    Endpoint, HealthProbe, ServiceState, StateReason, WorkerError, WorkerSpec, WorkerSupervisor,
};

/// Idle unload after 10 s, checked every 5 s.
const IDLE: Duration = Duration::from_secs(10);
const CHECK: Duration = Duration::from_secs(5);
/// Real time, only as a limit on waiting for the operating system.
const SAFETY_LIMIT: Duration = Duration::from_secs(30);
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
    // A duration too long for the clock counts as the longest extension;
    // the stop drops it.
    sup.keep_loaded_for(Duration::MAX);
    sup.stop().await;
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
    // Commands come first, so the unload is handled before the idle check;
    // the request in flight keeps the worker through both.
    one_idle_check(&sup, &clock).await;
    assert_eq!(sup.state(), ServiceState::Healthy);
    assert_eq!(sup.pid().await, Some(pid));

    // The request ends: the worker is unloaded at once.
    drop(request);
    unload.await;
    assert_eq!(sup.state(), ServiceState::Stopped);
    assert_eq!(sup.metrics().reason, StateReason::Unload);
    assert_eq!(sup.pid().await, None);
    assert_eq!(clock.elapsed(), CHECK);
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

/// Poll `future` once: what it sends on its first poll is sent.
async fn poll_once<F: Future + Unpin>(future: &mut F) {
    let pending =
        std::future::poll_fn(|cx| Poll::Ready(Pin::new(&mut *future).poll(cx).is_pending()));
    assert!(pending.await, "expected the call to wait");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unload_asked_while_a_start_is_checked_is_answered_when_it_fails() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new());
    // Ignores SIGTERM, so a stop waits out its grace on the clock.
    // It says when the trap is set, so the stop is not sent before.
    let bin = write_script(
        dir.path(),
        "stubborn",
        "#!/bin/sh\ntrap '' TERM\n: > \"{dir}/ready\"\nexec /bin/sleep 3600\n",
    );
    let mut spec = WorkerSpec::new(
        "worker",
        bin,
        write_model(dir.path()),
        |_| vec![],
        AlwaysHealthy,
    );
    spec.idle_unload = None;
    spec.steady_probe_interval = NEVER;
    // The first start's check passes; the next one fails after 3 s.
    let checks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    spec.preflight = Some(Arc::new({
        let checks = Arc::clone(&checks);
        move |clock| {
            let first = checks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
            Box::pin(async move {
                if first {
                    return Ok(());
                }
                clock.sleep(Duration::from_secs(3)).await;
                Err(WorkerError::StartFailed)
            })
        }
    }));
    let sup = WorkerSupervisor::with_clock(spec, Arc::new(FixedGate::unlimited()), clock.clone());
    sup.ensure_running().await.unwrap();
    let ready = dir.path().join("ready");
    wait_until("the stand-in to ignore SIGTERM", || ready.exists()).await;

    // A stop waits out its grace; a start asked meanwhile runs after it.
    let mut stop = Box::pin(sup.stop());
    poll_once(&mut stop).await;
    wait_until("the stop", || sup.state() == ServiceState::Stopping).await;
    let mut start = Box::pin(sup.ensure_running());
    poll_once(&mut start).await;
    wait_until("the stop's grace", || {
        clock.sleeping_for(Duration::from_secs(5)) == 1
    })
    .await;
    clock.advance(Duration::from_secs(5));
    stop.await;
    // The next start's check is under way; an unload is asked now.
    wait_until("the start's check", || {
        clock.sleeping_for(Duration::from_secs(3)) == 1
    })
    .await;
    let mut unload = Box::pin(sup.unload());
    poll_once(&mut unload).await;
    clock.advance(Duration::from_secs(3));
    assert!(matches!(start.await, Err(WorkerError::StartFailed)));
    assert_eq!(sup.state(), ServiceState::Stopped);
    tokio::select! {
        () = unload => {}
        () = tokio::time::sleep(SAFETY_LIMIT) => panic!("the unload was never answered"),
    }
}
