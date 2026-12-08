// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The local provider under load, across the supervisor, the stand-in
//! worker and a model server: many concurrent streams, streams dropped
//! halfway, idle unload while a stream is open, and replies that end early.
#![cfg(unix)]

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use isonomic_inference_core::{FixedGate, ManualClock};
use isonomic_inference_testkit::{
    pump_until, wait_until, write_model, write_script, FakeModelServer, Launches, COUNTING_STANDIN,
};
use isonomic_llama::{LlamaConfig, LlamaSupervisor, ServerMode, ServiceState};
use isonomic_provider::{ChatMessage, ChatRequest, EmbedRequest, InferenceProvider, LocalLlama};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Longer than any test moves the clock.
const NEVER: Duration = Duration::from_secs(100 * 24 * 3600);

fn hello() -> ChatRequest {
    ChatRequest {
        messages: vec![ChatMessage::text("user", "hi")],
        ..ChatRequest::default()
    }
}

fn config(dir: &std::path::Path, port: u16) -> LlamaConfig {
    let bin = write_script(dir, "stand-in", COUNTING_STANDIN);
    let mut config = LlamaConfig::new(bin, write_model(dir));
    config.port = Some(port);
    config.idle_unload = None;
    config.steady_probe_interval = NEVER;
    config
}

fn provider(config: LlamaConfig, clock: &Arc<ManualClock>) -> Arc<LocalLlama> {
    let gate = Arc::new(FixedGate::unlimited());
    let supervisor = LlamaSupervisor::with_clock(config, gate, clock.clone());
    Arc::new(LocalLlama::new(Arc::new(supervisor), "test-model"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_concurrent_streams_share_one_worker_and_all_complete() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeModelServer::start().await;
    server.require_bearer(true);
    let clock = Arc::new(ManualClock::new());
    let launches = Launches::in_dir(dir.path());
    let provider = provider(config(dir.path(), server.port()), &clock);

    let calls: Vec<_> = (0..48)
        .map(|_| {
            let provider = Arc::clone(&provider);
            tokio::spawn(async move {
                let mut stream = provider.chat(hello()).await.unwrap();
                let mut text = String::new();
                while let Some(chunk) = stream.next().await {
                    text.push_str(&chunk.unwrap().delta);
                }
                text
            })
        })
        .collect();
    for call in calls {
        assert_eq!(call.await.unwrap(), "Hello world");
    }
    wait_until("the launch to be recorded", || launches.count() == 1).await;
    assert_eq!(launches.live().len(), 1);
    let sent = server.requests_to("POST /v1/chat/completions");
    assert_eq!(sent.len(), 48);
    let key = sent[0].authorization.clone();
    assert!(key.is_some());
    assert!(
        sent.iter().all(|r| r.authorization == key),
        "one launch, one secret"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn streams_dropped_halfway_do_not_disturb_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeModelServer::start().await;
    let clock = Arc::new(ManualClock::new());
    let launches = Launches::in_dir(dir.path());
    let provider = provider(config(dir.path(), server.port()), &clock);

    server.hold_stream_after_first_event();
    let mut streams = Vec::new();
    for _ in 0..16 {
        let mut stream = provider.chat(hello()).await.unwrap();
        assert_eq!(stream.next().await.unwrap().unwrap().delta, "Hello");
        streams.push(stream);
    }
    // Drop every other stream while the server is still holding it open.
    let kept: Vec<_> = streams
        .into_iter()
        .enumerate()
        .filter_map(|(i, s)| (i % 2 == 0).then_some(s))
        .collect();
    server.release_stream();
    for mut stream in kept {
        let mut rest = String::new();
        while let Some(chunk) = stream.next().await {
            rest.push_str(&chunk.unwrap().delta);
        }
        assert_eq!(rest, " world");
    }
    // And new requests still work on the same worker.
    let mut stream = provider.chat(hello()).await.unwrap();
    while let Some(chunk) = stream.next().await {
        chunk.unwrap();
    }
    assert_eq!(launches.count(), 1);
}

/// A stream that is still open is a request in flight: idle unload must
/// wait for it. Today only chunks count as activity, so a prompt that takes
/// longer than the idle timeout to evaluate is cut off.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "known defect: idle unload stops the worker while a request is in flight (F2 in docs/architecture-backlog.md)"]
async fn an_open_stream_keeps_the_worker_loaded() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeModelServer::start().await;
    let clock = Arc::new(ManualClock::new());
    let launches = Launches::in_dir(dir.path());
    let mut config = config(dir.path(), server.port());
    config.idle_unload = Some(Duration::from_secs(60));
    let provider = provider(config, &clock);

    server.hold_stream_after_first_event();
    let mut stream = provider.chat(hello()).await.unwrap();
    assert_eq!(stream.next().await.unwrap().unwrap().delta, "Hello");
    // The model is busy for three idle timeouts without sending a token.
    for _ in 0..18 {
        clock.advance(Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let state = provider.supervisor().state();
    server.release_stream();
    while stream.next().await.is_some() {}
    assert_eq!(state, ServiceState::Healthy, "unloaded mid-request");
    assert_eq!(launches.count(), 1);
}

/// A model server that answers the health probe and replies to every
/// other request with `reply` verbatim, then closes the connection.
async fn scripted_server(reply: &'static str) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                // Read the head and whatever body arrives with it.
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match sock.read(&mut tmp).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    }
                }
                let answer = if buf.starts_with(b"GET /health") {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                } else {
                    // Give the body time to arrive before closing.
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    reply
                };
                let _ = sock.write_all(answer.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    port
}

/// The server dies after the first token: no finish reason, no `[DONE]`.
/// The caller must see an error, not a reply that looks complete.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "known defect: a stream cut off before [DONE] ends as if it were complete (#69)"]
async fn a_stream_cut_off_before_done_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let reply = concat!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"},\"finish_reason\":null}]}\n\n",
    );
    let port = scripted_server(reply).await;
    let clock = Arc::new(ManualClock::new());
    let _launches = Launches::in_dir(dir.path());
    let provider = provider(config(dir.path(), port), &clock);

    let mut stream = provider.chat(hello()).await.unwrap();
    let mut items = Vec::new();
    while let Some(item) = stream.next().await {
        items.push(item);
    }
    assert_eq!(items[0].as_ref().unwrap().delta, "Hel");
    assert!(
        items.iter().any(|i| i.is_err()),
        "a truncated reply ended without an error"
    );
}

/// An embedding that is not a list of numbers is a protocol error, not a
/// vector of zeros.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "known defect: non-numeric embedding values are silently read as 0.0 (F10 in docs/architecture-backlog.md)"]
async fn a_malformed_embedding_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let reply = concat!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 41\r\n",
        "Connection: close\r\n\r\n",
        "{\"data\":[{\"embedding\":[0.5,\"NaN\",null]}]}",
    );
    let port = scripted_server(reply).await;
    let clock = Arc::new(ManualClock::new());
    let _launches = Launches::in_dir(dir.path());
    let mut config = config(dir.path(), port);
    config.mode = ServerMode::Embedding;
    let provider = provider(config, &clock);

    let result = provider
        .embeddings(EmbedRequest {
            model: None,
            input: vec!["x".to_string()],
        })
        .await;
    assert!(result.is_err(), "got {:?}", result.map(|e| e.vectors));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_request_after_an_idle_unload_under_load_starts_a_fresh_worker() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeModelServer::start().await;
    let clock = Arc::new(ManualClock::new());
    let launches = Launches::in_dir(dir.path());
    let mut config = config(dir.path(), server.port());
    config.idle_unload = Some(Duration::from_secs(60));
    let provider = provider(config, &clock);

    for round in 1..=5 {
        let calls: Vec<_> = (0..8)
            .map(|_| {
                let provider = Arc::clone(&provider);
                tokio::spawn(async move {
                    let mut stream = provider.chat(hello()).await.unwrap();
                    while let Some(chunk) = stream.next().await {
                        chunk.unwrap();
                    }
                })
            })
            .collect();
        for call in calls {
            call.await.unwrap();
        }
        wait_until("the launch to be recorded", || launches.count() == round).await;
        pump_until("the idle unload", &clock, Duration::from_secs(10), || {
            provider.supervisor().state() == ServiceState::Stopped
        })
        .await;
        wait_until("the worker to be gone", || launches.live().is_empty()).await;
    }
    assert_eq!(provider.supervisor().restart_total(), 0);
}

/// The server reports a failure inside the stream (the way the model server
/// does when generation fails part-way). The caller must see an error.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "known defect: an error event inside the stream is dropped or read as an empty chunk (#69)"]
async fn an_error_event_inside_the_stream_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let reply = concat!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"},\"finish_reason\":null}]}\n\n",
        "data: {\"error\":{\"code\":500,\"message\":\"generation failed\",\"type\":\"server_error\"}}\n\n",
        "data: [DONE]\n\n",
    );
    let port = scripted_server(reply).await;
    let clock = Arc::new(ManualClock::new());
    let _launches = Launches::in_dir(dir.path());
    let provider = provider(config(dir.path(), port), &clock);

    let mut stream = provider.chat(hello()).await.unwrap();
    let mut items = Vec::new();
    while let Some(item) = stream.next().await {
        items.push(item);
    }
    assert!(
        items.iter().any(|i| i.is_err()),
        "the error event was not reported: {:?}",
        items
            .iter()
            .map(|i| i.as_ref().map(|c| c.delta.clone()))
            .collect::<Vec<_>>()
    );
}
