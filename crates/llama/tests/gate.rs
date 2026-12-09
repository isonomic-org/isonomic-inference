// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Two supervisors on one machine share the memory gate: a load that was
//! admitted counts against the next one until its server is healthy.
#![cfg(unix)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{wait_for_state, Rig, SLEEPER};
use isonomic_inference_core::{FixedGate, RamGate, ReservingGate};
use isonomic_inference_testkit::{pump_until, wait_until, DeadPort};
use isonomic_llama::{LlamaError, ServiceState};

/// The stand-in model file is 4 bytes: room for one, not for two.
const ROOM_FOR_ONE: u64 = 6;

#[tokio::test(flavor = "multi_thread")]
async fn a_start_under_way_holds_its_memory_until_it_is_healthy() {
    let rig = Rig::new().await;
    let gate = Arc::new(ReservingGate::new(Arc::new(FixedGate::with_available(
        ROOM_FOR_ONE,
    ))));
    let chat = Arc::new(rig.supervisor_with_gate(rig.config(SLEEPER), gate.clone()));
    let embed = rig.supervisor_with_gate(rig.config(SLEEPER), gate.clone());

    // The first start is admitted and waits for its server to load.
    rig.server.set_hung(true);
    let first = tokio::spawn({
        let chat = chat.clone();
        async move { chat.ensure_running().await }
    });
    wait_until("the first start to be admitted", || {
        gate.reserved_bytes() == 4
    })
    .await;

    // The second is asked about together with it, and refused.
    let err = embed.ensure_running().await.unwrap_err();
    match err {
        LlamaError::RamDenied(denial) => {
            assert_eq!(denial.required_bytes, 8);
            assert!(
                denial.reason.contains("still starting"),
                "{}",
                denial.reason
            );
        }
        other => panic!("expected a memory refusal, got {other:?}"),
    }
    assert_eq!(embed.state(), ServiceState::Stopped);
    assert!(embed.pid().await.is_none());

    // Once the first is healthy its memory is in use, not held: the gate
    // that sees the machine accounts for it from then on.
    rig.server.set_hung(false);
    let step = chat.config().probe_interval;
    pump_until("the first server to be healthy", &rig.clock, step, || {
        first.is_finished()
    })
    .await;
    first.await.unwrap().unwrap();
    wait_for_state(&chat, ServiceState::Healthy).await;
    assert_eq!(gate.reserved_bytes(), 0);
    chat.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_that_ends_before_it_is_healthy_gives_its_memory_back() {
    let rig = Rig::new().await;
    let gate = Arc::new(ReservingGate::new(Arc::new(FixedGate::with_available(
        ROOM_FOR_ONE,
    ))));
    let sup = Arc::new(rig.supervisor_with_gate(rig.config(SLEEPER), gate.clone()));
    rig.server.set_hung(true);
    let start = tokio::spawn({
        let sup = sup.clone();
        async move { sup.ensure_running().await }
    });
    wait_until("the start to be admitted", || gate.reserved_bytes() == 4).await;
    sup.stop().await;
    assert!(matches!(start.await.unwrap(), Err(LlamaError::Stopped)));
    assert_eq!(gate.reserved_bytes(), 0);
    assert!(gate.admit(4).is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_that_times_out_gives_its_memory_back() {
    let rig = Rig::new().await;
    let gate = Arc::new(ReservingGate::new(Arc::new(FixedGate::with_available(
        ROOM_FOR_ONE,
    ))));
    let mut config = rig.config(SLEEPER);
    let dead = DeadPort::new();
    config.port = Some(dead.port());
    config.start_timeout = Duration::from_secs(10);
    let sup = Arc::new(rig.supervisor_with_gate(config, gate.clone()));
    let start = tokio::spawn({
        let sup = sup.clone();
        async move { sup.ensure_running().await }
    });
    wait_until("the start to be admitted", || gate.reserved_bytes() == 4).await;
    pump_until(
        "the start to time out",
        &rig.clock,
        Duration::from_secs(1),
        || start.is_finished(),
    )
    .await;
    assert!(matches!(
        start.await.unwrap(),
        Err(LlamaError::StartTimeout(_))
    ));
    assert_eq!(gate.reserved_bytes(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_split_into_files_is_asked_about_as_one_load() {
    let rig = Rig::new().await;
    let first = rig.config(SLEEPER);
    // A second file of the same model next to the first, 4 bytes each.
    let second = rig.dir.path().join("model-00002-of-00002.gguf");
    std::fs::write(&second, b"gguf").unwrap();
    let files = [first.model_path.clone(), second];
    let mut config =
        isonomic_llama::LlamaConfig::for_model_files(first.binary_path.clone(), &files).unwrap();
    config.port = first.port;
    config.idle_unload = None;
    assert_eq!(config.model_path, files[0]);

    // Room for one file, not for the whole model.
    let gate = Arc::new(FixedGate::with_available(ROOM_FOR_ONE));
    let sup = rig.supervisor_with_gate(config, gate);
    match sup.ensure_running().await.unwrap_err() {
        LlamaError::RamDenied(denial) => assert_eq!(denial.required_bytes, 8),
        other => panic!("expected a memory refusal, got {other:?}"),
    }
    assert!(sup.pid().await.is_none(), "nothing started");
}
