// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! While a worker starts it is probed soon and then less often: 100 ms,
//! doubling to the start interval (5 s), so a model that loads fast is
//! reported ready fast. The start timeout still ends a start that never
//! becomes healthy.
#![cfg(unix)]

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use isonomic_inference_core::{FixedGate, ManualClock};
use isonomic_inference_testkit::{wait_until, write_model, write_script, RECORDING_STANDIN};
use isonomic_worker::{
    Endpoint, HealthProbe, ServiceState, WorkerError, WorkerSpec, WorkerSupervisor,
};

/// Longer than any wait between start probes, so the two are told apart.
const PROBE_TIMEOUT: Duration = Duration::from_secs(7);
const STEP: Duration = Duration::from_millis(100);

/// Healthy once the clock reaches `ready_at`. Records when it was asked.
struct ReadyAt {
    clock: Arc<ManualClock>,
    ready_at: Option<Duration>,
    asked: Arc<Mutex<Vec<Duration>>>,
}

impl HealthProbe for ReadyAt {
    fn check<'a>(
        &'a self,
        _endpoint: &'a Endpoint,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        let now = self.clock.elapsed();
        self.asked.lock().unwrap().push(now);
        let ready = self.ready_at.is_some_and(|at| now >= at);
        Box::pin(async move { ready })
    }
}

fn supervisor(
    dir: &Path,
    clock: &Arc<ManualClock>,
    ready_at: Option<Duration>,
) -> (Arc<WorkerSupervisor>, Arc<Mutex<Vec<Duration>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let probe = ReadyAt {
        clock: Arc::clone(clock),
        ready_at,
        asked: Arc::clone(&asked),
    };
    let bin = write_script(dir, "stand-in", RECORDING_STANDIN);
    let mut spec = WorkerSpec::new(
        "worker",
        bin,
        write_model(dir),
        |addr| vec!["--listen".into(), addr.to_string().into()],
        probe,
    );
    spec.idle_unload = None;
    spec.probe_timeout = PROBE_TIMEOUT;
    let sup = WorkerSupervisor::with_clock(spec, Arc::new(FixedGate::unlimited()), clock.clone());
    (Arc::new(sup), asked)
}

/// Move the clock in steps of [`STEP`], only while the one thing waiting
/// on it is the wait between start probes, until `done` holds.
async fn drive(clock: &ManualClock, mut done: impl FnMut() -> bool) {
    loop {
        wait_until("the wait between start probes, or the end", || {
            done() || only_the_wait_between_probes(clock)
        })
        .await;
        if done() {
            return;
        }
        clock.advance(STEP);
    }
}

/// One sleep is waiting and it is not a probe's timeout. Counted twice
/// around the look at the timeout: a probe that ends between two looks
/// leaves nothing waiting until the next wait begins, and only the test
/// moves the clock, so no new probe starts meanwhile.
fn only_the_wait_between_probes(clock: &ManualClock) -> bool {
    clock.sleepers() == 1 && clock.sleeping_for(PROBE_TIMEOUT) == 0 && clock.sleepers() == 1
}

fn ms(values: &[u64]) -> Vec<Duration> {
    values.iter().map(|&v| Duration::from_millis(v)).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_healthy_after_300_ms_is_reported_healthy_by_400_ms() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new());
    let (sup, asked) = supervisor(dir.path(), &clock, Some(Duration::from_millis(300)));
    let start = tokio::spawn({
        let sup = Arc::clone(&sup);
        async move { sup.ensure_running().await.map(|_| ()) }
    });
    // Once healthy the steady probe waits on the clock too: stop moving it
    // as soon as the state says so (at most one step late).
    drive(&clock, || sup.state() == ServiceState::Healthy).await;
    start.await.unwrap().unwrap();
    assert!(
        clock.elapsed() <= Duration::from_millis(400),
        "{:?}",
        clock.elapsed()
    );
    // At once, then after 100 ms and 200 ms.
    assert_eq!(*asked.lock().unwrap(), ms(&[0, 100, 300]));
    sup.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_waits_double_to_the_start_interval_and_the_start_timeout_holds() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new());
    let (sup, asked) = supervisor(dir.path(), &clock, None);
    let start = tokio::spawn({
        let sup = Arc::clone(&sup);
        async move { sup.ensure_running().await.map(|_| ()) }
    });
    drive(&clock, || start.is_finished()).await;
    match start.await.unwrap() {
        Err(WorkerError::StartTimeout(limit)) => assert_eq!(limit, Duration::from_secs(120)),
        other => panic!("expected a start timeout, got {other:?}"),
    }
    assert_eq!(sup.state(), ServiceState::Stopped);
    let asked = asked.lock().unwrap().clone();
    // 100, 200, 400, 800, 1600 and 3200 ms, then every 5 s.
    assert_eq!(asked[..7], ms(&[0, 100, 300, 700, 1500, 3100, 6300]));
    for pair in asked[6..].windows(2) {
        assert_eq!(pair[1] - pair[0], Duration::from_secs(5));
    }
    // The first probe at or past the 120 s deadline ends the start.
    let last = *asked.last().unwrap();
    assert!(last >= Duration::from_secs(120), "{last:?}");
    assert!(asked[asked.len() - 2] < Duration::from_secs(120));
    assert_eq!(clock.elapsed(), last);
}
