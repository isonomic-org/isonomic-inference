// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! A start counts only once the server has said it listens on its own
//! address: until then, whatever answers on the port may be another process.
#![cfg(unix)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::Rig;
use isonomic_inference_testkit::{pump_until, wait_until};
use isonomic_llama::{LlamaError, ServiceState, WorkerAddress};

/// Prints the server's listening line for the address it was given
/// (`--host H --port P`) once a file `go` exists, then stays up.
const LISTENS_ON_GO: &str = "#!/bin/sh\n\
while [ ! -e \"$(dirname \"$0\")/go\" ]; do /bin/sleep 0.01; done\n\
echo \"main: server is listening on http://$2:$4 - starting the main loop\" >&2\n\
exec /bin/sleep 3600\n";

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_before_the_listening_line_is_not_a_start() {
    let rig = Rig::new().await;
    let mut config = rig.config(LISTENS_ON_GO);
    config.wait_for_listening_line = true;
    // The clock moves in steps until the operating system has done its
    // part; the start must not time out meanwhile.
    config.start_timeout = Duration::from_secs(24 * 60 * 60);
    let step = config.probe_interval;
    let sup = Arc::new(rig.supervisor(config));
    let start = tokio::spawn({
        let sup = sup.clone();
        async move { sup.ensure_running().await }
    });
    // The fake server answers every probe, but the worker has not said it
    // listens: several probes go by and the start is still under way.
    pump_until("three probes", &rig.clock, step, || {
        rig.server.requests_to("GET /health").len() >= 3
    })
    .await;
    assert!(!start.is_finished());
    assert_eq!(sup.state(), ServiceState::Starting);

    // Now it says so: the next healthy answer counts.
    std::fs::write(rig.dir.path().join("go"), "").unwrap();
    wait_until("the listening line", || {
        sup.last_logs().iter().any(|l| l.contains("listening on"))
    })
    .await;
    pump_until("the start", &rig.clock, step, || start.is_finished()).await;
    start.await.unwrap().unwrap();
    assert_eq!(sup.state(), ServiceState::Healthy);
    sup.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_never_says_it_listens_times_out() {
    let rig = Rig::new().await;
    let mut config = rig.config("#!/bin/sh\nexec /bin/sleep 3600\n");
    config.wait_for_listening_line = true;
    config.start_timeout = Duration::from_secs(10);
    let sup = Arc::new(rig.supervisor(config));
    let start = tokio::spawn({
        let sup = sup.clone();
        async move { sup.ensure_running().await }
    });
    pump_until(
        "the start to end",
        &rig.clock,
        Duration::from_secs(1),
        || start.is_finished(),
    )
    .await;
    let err = start.await.unwrap().unwrap_err();
    assert!(matches!(err, LlamaError::StartTimeout(_)), "{err:?}");
}

#[test]
fn the_check_is_on_by_default() {
    let config = isonomic_llama::LlamaConfig::new("/bin/server".into(), "/m.gguf".into());
    assert!(config.wait_for_listening_line);
    assert!(config.to_spec().ready_line.is_some());
    let mut off = config.clone();
    off.wait_for_listening_line = false;
    assert!(off.to_spec().ready_line.is_none());
    // The line the tested server build logs, for its own address only.
    let accepts = config.to_spec().ready_line.unwrap();
    let addr = &WorkerAddress::Tcp("127.0.0.1:18999".parse().unwrap());
    assert!(accepts(
        "srv  server_on_li: listening on http://127.0.0.1:18999",
        addr
    ));
    assert!(!accepts("listening on http://127.0.0.1:18998", addr));
    let short = &WorkerAddress::Tcp("127.0.0.1:1899".parse().unwrap());
    assert!(!accepts("listening on http://127.0.0.1:18990", short));
    assert!(accepts(
        "listening on http://127.0.0.1:1899 - started",
        short
    ));
}

#[test]
fn arguments_that_silence_the_log_are_refused_while_the_line_is_awaited() {
    let mut config = isonomic_llama::LlamaConfig::new("/bin/server".into(), "/m.gguf".into());
    for arg in ["--log-disable", "-lv", "--verbosity", "--log-verbosity"] {
        config.extra_args = vec![arg.to_string(), "1".to_string()];
        assert!(
            matches!(config.validate(), Err(LlamaError::ReservedArg(_))),
            "{arg}"
        );
    }
    config.wait_for_listening_line = false;
    assert!(config.validate().is_ok());
}
