// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The server build is checked before a start asks the memory gate: a build
//! new enough starts, a build too old, unreadable output or a binary that
//! hangs on its version fails the start with a typed error, and nothing is
//! admitted or launched.
#![cfg(unix)]

mod common;

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use common::Rig;
use isonomic_inference_core::{RamDenial, RamGate};
use isonomic_inference_testkit::{process_gone, read_lines, wait_until};
use isonomic_llama::{
    server_build, LlamaConfig, LlamaError, LlamaSupervisor, ServiceState, TESTED_BUILD,
};

/// A gate that admits everything and counts how often it was asked.
#[derive(Default)]
struct CountingGate {
    asked: AtomicUsize,
}

impl RamGate for CountingGate {
    fn admit(&self, _model_bytes: u64) -> Result<(), RamDenial> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// A stand-in server whose `--version` runs `version` (shell), recording its
/// pid and environment first; any other run records its arguments and
/// stays alive.
fn standin(version: &str) -> String {
    format!(
        "#!/bin/sh\n\
         here=\"$(dirname \"$0\")\"\n\
         if [ \"$1\" = \"--version\" ]; then\n\
           echo $$ >> \"$here/version-runs\"\n\
           /usr/bin/env > \"$here/version-env.txt\"\n\
           {version}\n\
         fi\n\
         printf '%s\\n' \"$@\" > \"$here/args.txt\"\n\
         exec /bin/sleep 3600\n"
    )
}

fn prints(line: &str) -> String {
    standin(&format!("echo '{line}' >&2; exit 0"))
}

const CURRENT: &str = "version: 1.2.0 (build 12387, commit a956a85)";

struct Checked {
    rig: Rig,
    gate: Arc<CountingGate>,
    sup: LlamaSupervisor,
}

impl Checked {
    async fn new(script: &str, minimum: u32) -> Self {
        let rig = Rig::new().await;
        let mut config = rig.config(script);
        config.minimum_build = Some(minimum);
        let gate = Arc::new(CountingGate::default());
        let sup = rig.supervisor_with_gate(config, gate.clone());
        Self { rig, gate, sup }
    }

    fn file(&self, name: &str) -> std::path::PathBuf {
        self.rig.dir.path().join(name)
    }

    fn version_runs(&self) -> Vec<String> {
        lines_if_any(&self.file("version-runs"))
    }

    fn asked(&self) -> usize {
        self.gate.asked.load(Ordering::SeqCst)
    }

    fn assert_nothing_started(&self) {
        assert_eq!(self.asked(), 0, "the gate was asked");
        assert!(!self.file("args.txt").exists(), "the server was launched");
        assert_eq!(self.sup.state(), ServiceState::Stopped);
    }
}

fn lines_if_any(path: &Path) -> Vec<String> {
    if path.exists() {
        read_lines(path)
    } else {
        Vec::new()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_build_new_enough_starts_and_is_checked_once() {
    let t = Checked::new(&prints(CURRENT), TESTED_BUILD).await;
    t.sup.ensure_running().await.unwrap();
    assert_eq!(t.version_runs().len(), 1);
    assert_eq!(t.asked(), 1);

    // The version run got the allow-listed environment only, no secret.
    let env = read_lines(&t.file("version-env.txt"));
    let names: Vec<&str> = env
        .iter()
        .filter_map(|l| l.split_once('='))
        .map(|(n, _)| n)
        .collect();
    assert!(
        names
            .iter()
            .all(|n| ["PWD", "OLDPWD", "SHLVL", "_"].contains(n)),
        "{names:?}"
    );

    // The next start does not read the build again but asks the gate again.
    t.sup.stop().await;
    t.sup.ensure_running().await.unwrap();
    assert_eq!(t.version_runs().len(), 1);
    assert_eq!(t.asked(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_build_too_old_fails_before_the_gate_is_asked() {
    let t = Checked::new(
        &prints("version: 1.0.0 (build 12000, commit 0abc123)"),
        12387,
    )
    .await;
    let err = t.sup.ensure_running().await.unwrap_err();
    assert!(
        matches!(
            err,
            LlamaError::BuildTooOld {
                found: 12000,
                minimum: 12387
            }
        ),
        "{err:?}"
    );
    t.assert_nothing_started();
    // A failed check is not remembered: the next start reads the build again.
    assert!(t.sup.ensure_running().await.is_err());
    assert_eq!(t.version_runs().len(), 2);
    t.assert_nothing_started();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_version_format_is_read_too() {
    let t = Checked::new(&prints("version: 4567 (abc1234)"), 4000).await;
    t.sup.ensure_running().await.unwrap();
    assert_eq!(t.asked(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn garbage_version_output_is_an_unreadable_build() {
    let t = Checked::new(&prints("hello from somewhere else"), TESTED_BUILD).await;
    match t.sup.ensure_running().await {
        Err(LlamaError::BuildUnreadable(why)) => {
            assert!(why.contains("hello from somewhere else"), "{why}")
        }
        other => panic!("expected BuildUnreadable, got {other:?}"),
    }
    t.assert_nothing_started();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_binary_that_prints_nothing_is_an_unreadable_build() {
    let t = Checked::new(&standin("exit 3"), TESTED_BUILD).await;
    match t.sup.ensure_running().await {
        Err(LlamaError::BuildUnreadable(why)) => assert!(why.contains("printed nothing"), "{why}"),
        other => panic!("expected BuildUnreadable, got {other:?}"),
    }
    t.assert_nothing_started();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_binary_that_hangs_on_its_version_is_killed_on_the_clock() {
    let t = Arc::new(Checked::new(&standin("exec /bin/sleep 3600"), TESTED_BUILD).await);
    let start = {
        let t = t.clone();
        tokio::spawn(async move { t.sup.ensure_running().await })
    };
    wait_until("the version run to start", || !t.version_runs().is_empty()).await;
    let pid: u32 = t.version_runs()[0].parse().unwrap();
    let limit = Duration::from_secs(10);
    wait_until("the check to wait out its limit", || {
        t.rig.clock.sleeping_for(limit) >= 1
    })
    .await;
    t.rig.clock.advance(limit - Duration::from_millis(1));
    assert!(!start.is_finished());
    t.rig.clock.advance(Duration::from_millis(1));
    match start.await.unwrap() {
        Err(LlamaError::BuildUnreadable(why)) => assert!(why.contains("10s"), "{why}"),
        other => panic!("expected BuildUnreadable, got {other:?}"),
    }
    wait_until("the hung version run to be killed", || process_gone(pid)).await;
    t.assert_nothing_started();
}

#[tokio::test(flavor = "multi_thread")]
async fn server_build_reads_the_build_and_validates_the_config_first() {
    let rig = Rig::new().await;
    let mut config: LlamaConfig = rig.config(&prints(CURRENT));
    config.env = vec![("TMPDIR".to_string(), "/tmp/isonomic-test".to_string())];
    assert_eq!(
        server_build(&config, rig.clock.as_ref()).await.unwrap(),
        12387
    );
    // The allow-listed variable reaches the version run, and nothing else
    // but what the shell adds itself.
    let env = read_lines(&rig.dir.path().join("version-env.txt"));
    assert!(
        env.contains(&"TMPDIR=/tmp/isonomic-test".to_string()),
        "{env:?}"
    );
    assert!(
        env.iter().all(|l| l.starts_with("TMPDIR=")
            || ["PWD=", "OLDPWD=", "SHLVL=", "_="]
                .iter()
                .any(|p| l.starts_with(p))),
        "{env:?}"
    );

    config.env = vec![("LD_PRELOAD".to_string(), "/x".to_string())];
    let err = server_build(&config, rig.clock.as_ref()).await.unwrap_err();
    assert!(matches!(err, LlamaError::EnvNotAllowed(_)), "{err:?}");
    assert_eq!(lines_if_any(&rig.dir.path().join("version-runs")).len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_minimum_no_version_is_read() {
    let rig = Rig::new().await;
    let sup = rig.supervisor(rig.config(&prints(CURRENT)));
    sup.ensure_running().await.unwrap();
    assert!(!rig.dir.path().join("version-runs").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_version_run_leaves_behind_is_killed() {
    let script = standin(&format!(
        "/bin/sleep 3600 & echo $! > \"$here/left-behind\"; echo '{CURRENT}' >&2; exit 0"
    ));
    let t = Checked::new(&script, TESTED_BUILD).await;
    t.sup.ensure_running().await.unwrap();
    let pid: u32 = read_lines(&t.file("left-behind"))[0].parse().unwrap();
    wait_until("the left-behind process to be killed", || process_gone(pid)).await;
}
