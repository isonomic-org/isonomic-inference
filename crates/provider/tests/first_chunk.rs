// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The local provider records, per chat request, how long the first
//! streamed chunk took, in the supervisor's metrics and on its clock, and
//! what the server says the reply cost.
#![cfg(unix)]

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use isonomic_inference_core::{FixedGate, ManualClock, ReplyTimings};
use isonomic_inference_testkit::{write_model, write_script, FakeModelServer, FAKE_TIMINGS};
use isonomic_llama::{LlamaConfig, LlamaSupervisor};
use isonomic_provider::{ChatMessage, ChatRequest, InferenceProvider, LocalLlama};

const SLEEPER: &str = "#!/bin/sh\nexec /bin/sleep 3600\n";
const NEVER: Duration = Duration::from_secs(100 * 24 * 3600);

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_request_records_its_time_to_first_chunk() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeModelServer::start().await;
    let bin = write_script(dir.path(), "stand-in", SLEEPER);
    let mut config = LlamaConfig::new(bin, write_model(dir.path()));
    // The fake server answers for the stand-in, which logs nothing.
    config.wait_for_listening_line = false;
    config.port = Some(server.port());
    config.idle_unload = None;
    config.steady_probe_interval = NEVER;
    let clock = Arc::new(ManualClock::new());
    let supervisor = Arc::new(LlamaSupervisor::with_clock(
        config,
        Arc::new(FixedGate::unlimited()),
        clock.clone(),
    ));
    let provider = LocalLlama::new(Arc::clone(&supervisor), "model");
    assert_eq!(supervisor.metrics().last_first_chunk, None);
    assert_eq!(supervisor.metrics().last_reply, None);

    let request = ChatRequest {
        messages: vec![ChatMessage::text("user", "hi")],
        ..ChatRequest::default()
    };
    let mut stream = provider.chat(request).await.unwrap();
    // Sent, not yet read: nothing recorded. The clock moves 250 ms before
    // the first chunk is read.
    assert_eq!(supervisor.metrics().last_first_chunk, None);
    clock.advance(Duration::from_millis(250));
    stream.next().await.unwrap().unwrap();
    assert_eq!(
        supervisor.metrics().last_first_chunk,
        Some(Duration::from_millis(250))
    );
    // Later chunks leave it alone.
    clock.advance(Duration::from_secs(1));
    while let Some(chunk) = stream.next().await {
        chunk.unwrap();
    }
    assert_eq!(
        supervisor.metrics().last_first_chunk,
        Some(Duration::from_millis(250))
    );
    let (cached, prompt, generated, prompt_ms, generation_ms) = FAKE_TIMINGS;
    assert_eq!(
        supervisor.metrics().last_reply,
        Some(ReplyTimings {
            cached_tokens: cached,
            prompt_tokens: prompt,
            prompt_time: Duration::from_millis(prompt_ms),
            generated_tokens: generated,
            generation_time: Duration::from_millis(generation_ms),
        })
    );
}
