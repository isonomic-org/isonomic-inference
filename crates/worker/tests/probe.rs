// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! A start probe's answer counts only while the launch's process is alive.
#![cfg(unix)]

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use isonomic_inference_core::{FixedGate, ManualClock};
use isonomic_inference_testkit::{wait_until, write_model, write_script};
use isonomic_worker::{
    Endpoint, HealthProbe, ServiceState, WorkerError, WorkerSpec, WorkerSupervisor,
};
use tokio::sync::watch;

/// A probe that answers what the test says, when the test says it.
struct HeldProbe {
    asked: Arc<AtomicUsize>,
    answer: watch::Receiver<Option<bool>>,
}

impl HealthProbe for HeldProbe {
    fn check<'a>(
        &'a self,
        _endpoint: &'a Endpoint,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let mut answer = self.answer.clone();
        Box::pin(async move {
            let seen = answer.wait_for(Option::is_some).await;
            seen.map(|a| a.unwrap_or(false)).unwrap_or(false)
        })
    }
}

/// Whether `pid` has exited and waits to be reaped.
fn is_zombie(pid: u32) -> bool {
    let out = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .trim_start()
        .starts_with('Z')
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_after_the_worker_exited_is_not_a_start() {
    let dir = tempfile::tempdir().unwrap();
    let bin = write_script(dir.path(), "stand-in", "#!/bin/sh\nexec /bin/sleep 3600\n");
    let asked = Arc::new(AtomicUsize::new(0));
    let (answer, answer_rx) = watch::channel(None);
    let probe = HeldProbe {
        asked: asked.clone(),
        answer: answer_rx,
    };
    let mut spec = WorkerSpec::new(
        "held-worker",
        bin,
        write_model(dir.path()),
        |_| vec![],
        probe,
    );
    spec.idle_unload = None;
    let sup = Arc::new(WorkerSupervisor::with_clock(
        spec,
        Arc::new(FixedGate::unlimited()),
        Arc::new(ManualClock::new()),
    ));
    let start = tokio::spawn({
        let sup = sup.clone();
        async move { sup.ensure_running().await }
    });

    // The probe is out; the worker dies before it is answered.
    wait_until("the start probe", || asked.load(Ordering::SeqCst) == 1).await;
    let pid = sup.pid().await.expect("a worker is running");
    let killed = std::process::Command::new("/bin/kill")
        .args(["-KILL", &pid.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    wait_until("the worker to exit", || is_zombie(pid)).await;

    // Something answers as healthy: that is not the worker.
    answer.send_replace(Some(true));
    let err = start.await.unwrap().unwrap_err();
    assert!(matches!(err, WorkerError::StartFailed), "{err:?}");
    assert_eq!(sup.state(), ServiceState::Stopped);
    assert!(sup.pid().await.is_none());
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}
