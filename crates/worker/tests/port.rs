// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! A worker whose port another process took before it could bind it is
//! launched again on a new port, without counting a crash.
#![cfg(unix)]

use std::future::Future;
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use isonomic_inference_core::{FixedGate, ManualClock};
use isonomic_inference_testkit::{pump_until, read_lines, wait_until, write_model, write_script};
use isonomic_worker::{
    Endpoint, HealthProbe, ServiceState, WorkerError, WorkerSpec, WorkerSupervisor,
    MAX_PORT_RETRIES,
};

/// Records each address it is given. Launches listed in `taken` (by their
/// number, from 1) wait for a `go<n>` file and exit, as a server does when
/// its port is in use; the others stay up.
fn stand_in(taken: &[usize]) -> String {
    let taken: Vec<String> = taken.iter().map(|n| n.to_string()).collect();
    format!(
        "#!/bin/sh\n\
dir=\"$(dirname \"$0\")\"\n\
printf '%s\\n' \"$1\" >> \"$dir/addrs.txt\"\n\
n=$(wc -l < \"$dir/addrs.txt\" | tr -d ' ')\n\
case \" {} \" in *\" $n \"*)\n\
  while [ ! -e \"$dir/go$n\" ]; do /bin/sleep 0.01; done\n\
  exit 1 ;;\n\
esac\n\
exec /bin/sleep 3600\n",
        taken.join(" ")
    )
}

/// Healthy once the launch it is asked about stays up: the address is the
/// last one recorded and that launch is not one that exits.
struct LastLaunchHealthy {
    addrs: PathBuf,
    taken: Vec<usize>,
}

impl HealthProbe for LastLaunchHealthy {
    fn check<'a>(
        &'a self,
        endpoint: &'a Endpoint,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        let addrs = read_lines(&self.addrs);
        let healthy =
            addrs.last() == Some(&endpoint.addr.to_string()) && !self.taken.contains(&addrs.len());
        Box::pin(async move { healthy })
    }
}

fn supervisor(dir: &Path, taken: &[usize]) -> (Arc<WorkerSupervisor>, Arc<ManualClock>) {
    let bin = write_script(dir, "stand-in", &stand_in(taken));
    let probe = LastLaunchHealthy {
        addrs: dir.join("addrs.txt"),
        taken: taken.to_vec(),
    };
    let mut spec = WorkerSpec::new(
        "port-worker",
        bin,
        write_model(dir),
        |addr| vec![addr.to_string().into()],
        probe,
    );
    spec.idle_unload = None;
    // The tests move the clock in steps until the operating system has done
    // its part; on a busy machine that can take many steps, and the start
    // must not time out meanwhile.
    spec.start_timeout = Duration::from_secs(24 * 60 * 60);
    let clock = Arc::new(ManualClock::new());
    let sup = WorkerSupervisor::with_clock(spec, Arc::new(FixedGate::unlimited()), clock.clone());
    (Arc::new(sup), clock)
}

/// Wait for launch `n` to record its address, take that port, and let the
/// launch exit.
async fn take_port_of_launch(dir: &Path, n: usize) -> TcpListener {
    let addrs = dir.join("addrs.txt");
    wait_until("the launch to record its address", || {
        read_lines(&addrs).len() >= n
    })
    .await;
    let addr: SocketAddr = read_lines(&addrs)[n - 1].parse().unwrap();
    let holder = TcpListener::bind(addr).expect("the port is still free");
    std::fs::write(dir.join(format!("go{n}")), "").unwrap();
    holder
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_whose_port_was_taken_goes_on_on_a_new_port() {
    let dir = tempfile::tempdir().unwrap();
    let (sup, clock) = supervisor(dir.path(), &[1]);
    let start = tokio::spawn({
        let sup = sup.clone();
        async move { sup.ensure_running().await }
    });
    let holder = take_port_of_launch(dir.path(), 1).await;

    // The failed probe sees the exit; the next launch gets a new port.
    pump_until("the start", &clock, Duration::from_secs(5), || {
        start.is_finished()
    })
    .await;
    let endpoint = start.await.unwrap().unwrap();
    assert_ne!(endpoint.addr.tcp(), holder.local_addr().ok());
    assert_eq!(read_lines(&dir.path().join("addrs.txt")).len(), 2);
    assert_eq!(sup.state(), ServiceState::Healthy);
    assert_eq!(sup.restart_total(), 0, "not counted as a crash");
    assert!(sup
        .last_logs()
        .iter()
        .any(|l| l.contains("was taken by another process")));
    assert!(!sup
        .last_logs()
        .iter()
        .any(|l| l.contains("exited unexpectedly")));
    sup.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_gives_up_after_its_port_was_taken_too_often() {
    let dir = tempfile::tempdir().unwrap();
    let all: Vec<usize> = (1..=MAX_PORT_RETRIES as usize + 1).collect();
    let (sup, clock) = supervisor(dir.path(), &all);
    let start = tokio::spawn({
        let sup = sup.clone();
        async move { sup.ensure_running().await }
    });
    let mut holders = Vec::new();
    for n in all.iter().copied() {
        holders.push(take_port_of_launch(dir.path(), n).await);
        pump_until(
            "the exit to be seen",
            &clock,
            Duration::from_secs(5),
            || read_lines(&dir.path().join("addrs.txt")).len() > n || start.is_finished(),
        )
        .await;
    }
    let err = start.await.unwrap().unwrap_err();
    assert!(matches!(err, WorkerError::StartFailed), "{err:?}");
    assert_eq!(
        read_lines(&dir.path().join("addrs.txt")).len(),
        MAX_PORT_RETRIES as usize + 1
    );
    assert_eq!(sup.state(), ServiceState::Stopped);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_whose_port_was_taken_counts_one_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (sup, clock) = supervisor(dir.path(), &[2]);
    let first = tokio::spawn({
        let sup = sup.clone();
        async move { sup.ensure_running().await }
    });
    pump_until("the first start", &clock, Duration::from_secs(5), || {
        first.is_finished()
    })
    .await;
    first.await.unwrap().unwrap();
    let pid = sup.pid().await.unwrap();

    // The worker crashes; its restart's port is taken.
    let killed = std::process::Command::new("/bin/kill")
        .args(["-KILL", &pid.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let addrs = dir.path().join("addrs.txt");
    pump_until(
        "the restart to launch",
        &clock,
        Duration::from_secs(1),
        || read_lines(&addrs).len() >= 2,
    )
    .await;
    let _holder = take_port_of_launch(dir.path(), 2).await;

    pump_until(
        "the third launch to be healthy",
        &clock,
        Duration::from_secs(5),
        || read_lines(&addrs).len() == 3 && sup.state() == ServiceState::Healthy,
    )
    .await;
    assert_eq!(sup.restart_total(), 1, "one crash, one restart");
    let crashes = sup
        .last_logs()
        .iter()
        .filter(|l| l.contains("exited unexpectedly"))
        .count();
    assert_eq!(crashes, 1, "the taken port is not a crash");
    sup.stop().await;
}
