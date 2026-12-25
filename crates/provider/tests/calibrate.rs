// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The calibration run: it measures for three seconds on the supervisor's
//! clock, starts nothing, and gives way to a real request.
#![cfg(unix)]

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use isonomic_inference_core::{FixedGate, ManualClock};
use isonomic_inference_testkit::{
    pump_until, wait_until, write_model, write_script, FakeModelServer,
};
use isonomic_llama::{LlamaConfig, LlamaSupervisor, ServerMode};
use isonomic_provider::{
    ChatMessage, ChatRequest, GatewayError, InferenceProvider, LocalLlama, CALIBRATION_TIME,
    FIRST_TOKEN_LIMIT,
};

const SLEEPER: &str = "#!/bin/sh\nexec /bin/sleep 3600\n";
const NEVER: Duration = Duration::from_secs(100 * 24 * 3600);
const RUN: &str = "POST /completion";

struct Rig {
    server: FakeModelServer,
    clock: Arc<ManualClock>,
    provider: Arc<LocalLlama>,
    _dir: tempfile::TempDir,
}

async fn rig(mode: ServerMode) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeModelServer::start().await;
    let bin = write_script(dir.path(), "stand-in", SLEEPER);
    let mut config = LlamaConfig::new(bin, write_model(dir.path()));
    config.mode = mode;
    // The fake server answers for the stand-in, which logs nothing.
    config.wait_for_listening_line = false;
    config.port = Some(server.port());
    config.idle_unload = None;
    config.steady_probe_interval = NEVER;
    let clock = Arc::new(ManualClock::new());
    let gate = Arc::new(FixedGate::unlimited());
    let supervisor = LlamaSupervisor::with_clock(config, gate, clock.clone());
    Rig {
        server,
        clock,
        provider: Arc::new(LocalLlama::new(Arc::new(supervisor), "model")),
        _dir: dir,
    }
}

impl Rig {
    /// Start a calibration and wait until the server has its request.
    async fn begin(
        &self,
    ) -> tokio::task::JoinHandle<Result<Option<isonomic_inference_core::ReplyTimings>, GatewayError>>
    {
        self.provider.supervisor().ensure_running().await.unwrap();
        let provider = Arc::clone(&self.provider);
        let run = tokio::spawn(async move { provider.calibrate().await });
        wait_until("the calibration request", || {
            self.server.requests_to(RUN).len() == 1
        })
        .await;
        run
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_measures_the_tokens_after_the_first() {
    let rig = rig(ServerMode::Chat).await;
    let run = rig.begin().await;
    // Hand out tokens and move the clock until three seconds are over.
    let step = CALIBRATION_TIME / 200;
    pump_until("the run to end", &rig.clock, step, || {
        rig.server.next_token();
        run.is_finished()
    })
    .await;
    let measured = run.await.unwrap().unwrap();
    // The fake server writes one token per 100 ms by its own account.
    let measured = measured.unwrap();
    assert!(measured.generated_tokens >= 1);
    assert!((measured.generation_rate().unwrap() - 10.0).abs() < 1e-6);
    // The run is not a reply of the person's.
    assert_eq!(rig.provider.supervisor().metrics().last_reply, None);
    assert_eq!(rig.provider.supervisor().in_flight(), 0);
    let body: serde_json::Value =
        serde_json::from_str(&rig.server.requests_to(RUN)[0].body).unwrap();
    assert_eq!(body["ignore_eos"], true);
    assert_eq!(body["cache_prompt"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_real_request_ends_the_run_without_a_figure() {
    let rig = rig(ServerMode::Chat).await;
    let run = rig.begin().await;
    let request = ChatRequest {
        messages: vec![ChatMessage::text("user", "hi")],
        ..ChatRequest::default()
    };
    // Held open, so it is still in flight when the run looks.
    let stream = rig.provider.chat(request).await.unwrap();
    pump_until(
        "the run to end",
        &rig.clock,
        Duration::from_millis(50),
        || run.is_finished(),
    )
    .await;
    let measured = run.await.unwrap().unwrap();
    assert_eq!(measured, None);
    assert!(stream.map(|c| c.is_ok()).all(|ok| async move { ok }).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_writes_nothing_gives_no_figure() {
    let rig = rig(ServerMode::Chat).await;
    rig.provider.supervisor().ensure_running().await.unwrap();
    rig.server.set_hung(true);
    let run = rig.begin().await;
    pump_until("the run to end", &rig.clock, FIRST_TOKEN_LIMIT, || {
        run.is_finished()
    })
    .await;
    let measured = run.await.unwrap().unwrap();
    assert_eq!(measured, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_started_or_interrupted_for_a_run() {
    let idle = rig(ServerMode::Chat).await;
    assert_eq!(idle.provider.calibrate().await.unwrap(), None);
    assert_eq!(idle.provider.supervisor().metrics().launches, 0);

    idle.provider.supervisor().ensure_running().await.unwrap();
    let busy = idle.provider.supervisor().activity();
    assert_eq!(idle.provider.calibrate().await.unwrap(), None);
    drop(busy);
    assert!(idle.server.requests_to(RUN).is_empty());

    // Only a chat launch writes.
    let embedding = rig(ServerMode::Embedding).await;
    assert!(matches!(
        embedding.provider.calibrate().await,
        Err(GatewayError::Unavailable(_))
    ));
}
