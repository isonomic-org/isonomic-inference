// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! A model that always reasons is refused, in plain words, when a request
//! would turn reasoning off, instead of answering with no text.
#![cfg(unix)]

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use isonomic_inference_core::{FixedGate, ManualClock};
use isonomic_inference_testkit::{write_model, write_script, FakeModelServer};
use isonomic_llama::{LlamaConfig, LlamaSupervisor, ServiceState};
use isonomic_provider::{
    ChatMessage, ChatRequest, GatewayError, InferenceProvider, LocalLlama, ReasoningChoice,
    ReasoningPolicy,
};

const SLEEPER: &str = "#!/bin/sh\nexec /bin/sleep 3600\n";
const NEVER: Duration = Duration::from_secs(100 * 24 * 3600);

/// A fake server that, like the real one started with a key, answers only
/// requests that carry the launch's secret.
async fn server() -> FakeModelServer {
    let server = FakeModelServer::start().await;
    server.require_bearer(true);
    server
}

fn provider(dir: &tempfile::TempDir, server: &FakeModelServer) -> LocalLlama {
    let bin = write_script(dir.path(), "stand-in", SLEEPER);
    let mut config = LlamaConfig::new(bin, write_model(dir.path()));
    // The fake server answers for the stand-in, which logs nothing.
    config.wait_for_listening_line = false;
    config.port = Some(server.port());
    config.idle_unload = None;
    config.steady_probe_interval = NEVER;
    let gate = Arc::new(FixedGate::unlimited());
    let supervisor = LlamaSupervisor::with_clock(config, gate, Arc::new(ManualClock::new()));
    LocalLlama::new(Arc::new(supervisor), "always-reasons-model")
        .with_reasoning_policy(ReasoningPolicy::PerRequest)
        .with_always_reasons(true)
}

fn request(reasoning: Option<ReasoningChoice>) -> ChatRequest {
    ChatRequest {
        messages: vec![ChatMessage::text("user", "hi")],
        reasoning,
        ..ChatRequest::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn reasoning_off_is_refused_before_the_server_starts() {
    let (dir, server) = (tempfile::tempdir().unwrap(), server().await);
    for policy in [ReasoningPolicy::PerRequest, ReasoningPolicy::AlwaysOff] {
        let provider = provider(&dir, &server).with_reasoning_policy(policy);
        assert!(provider.always_reasons());
        let choice = match policy {
            ReasoningPolicy::PerRequest => Some(ReasoningChoice::Off),
            ReasoningPolicy::AlwaysOff => Some(ReasoningChoice::On),
        };
        let Err(GatewayError::Unavailable(reason)) = provider.chat(request(choice)).await else {
            panic!("a request with reasoning off must be refused");
        };
        assert!(reason.contains("always-reasons-model"), "{reason}");
        assert!(reason.contains("always reasons"), "{reason}");
        assert_eq!(provider.supervisor().state(), ServiceState::Stopped);
    }
    assert!(server.requests_to("POST /v1/chat/completions").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn reasoning_on_or_unset_is_served() {
    let (dir, server) = (tempfile::tempdir().unwrap(), server().await);
    let provider = provider(&dir, &server);
    for choice in [Some(ReasoningChoice::On), None] {
        let mut stream = provider.chat(request(choice)).await.unwrap();
        let mut answer = String::new();
        while let Some(chunk) = stream.next().await {
            answer.push_str(&chunk.unwrap().delta);
        }
        assert_eq!(answer, "Hello world");
        let sent = server.requests_to("POST /v1/chat/completions");
        let body: serde_json::Value = serde_json::from_str(&sent.last().unwrap().body).unwrap();
        match choice {
            // Unset keeps the launch default: nothing is sent.
            None => assert!(body.get("chat_template_kwargs").is_none()),
            Some(_) => assert_eq!(body["chat_template_kwargs"]["enable_thinking"], true),
        }
    }
    provider.supervisor().stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn other_models_still_send_reasoning_off() {
    let (dir, server) = (tempfile::tempdir().unwrap(), server().await);
    let provider = provider(&dir, &server).with_always_reasons(false);
    let mut stream = provider
        .chat(request(Some(ReasoningChoice::Off)))
        .await
        .unwrap();
    while stream.next().await.is_some() {}
    let sent = server.requests_to("POST /v1/chat/completions");
    let body: serde_json::Value = serde_json::from_str(&sent.last().unwrap().body).unwrap();
    assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);
    provider.supervisor().stop().await;
}
