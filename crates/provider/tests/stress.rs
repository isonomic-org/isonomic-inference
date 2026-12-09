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
    pump_until, wait_for_sleepers, wait_until, write_model, write_script, FakeModelServer,
    Launches, COUNTING_STANDIN,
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
    // The fake server answers for the stand-in, which logs nothing.
    config.wait_for_listening_line = false;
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
    // Two sleeps wait on the clock while the worker is loaded: the steady
    // probe, parked, and the idle check. Each round moves the clock by one
    // idle check and waits until that check has either gone back to sleep
    // or begun to unload the worker.
    let supervisor = provider.supervisor();
    let mut unloaded = false;
    for _ in 0..6 {
        wait_for_sleepers(&clock, 2).await;
        clock.advance(Duration::from_secs(30));
        wait_until("the idle check to run", || {
            clock.sleepers() >= 2 || supervisor.state() != ServiceState::Healthy
        })
        .await;
        // An unload gives up the worker's pid before it waits on anything.
        if supervisor.state() != ServiceState::Healthy || supervisor.pid().await.is_none() {
            unloaded = true;
            break;
        }
    }
    let state = supervisor.state();
    server.release_stream();
    while stream.next().await.is_some() {}
    assert!(!unloaded, "unloaded mid-request; the state was {state:?}");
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
                // Read the whole request: the head, then as many body
                // bytes as its Content-Length announces.
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let body_start = loop {
                    if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                    match sock.read(&mut tmp).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    }
                };
                let head = String::from_utf8_lossy(&buf[..body_start]).to_ascii_lowercase();
                let body_len = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                while buf.len() < body_start + body_len {
                    match sock.read(&mut tmp).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    }
                }
                let answer = if buf.starts_with(b"GET /health") {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                } else {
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
    assert!(
        matches!(result, Err(isonomic_provider::GatewayError::Protocol(_))),
        "got {:?}",
        result.map(|e| e.vectors)
    );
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

/// Collect every item of a chat against a server that sends `reply`.
async fn chat_items(reply: &'static str) -> Vec<Result<String, String>> {
    let dir = tempfile::tempdir().unwrap();
    let port = scripted_server(reply).await;
    let clock = Arc::new(ManualClock::new());
    let _launches = Launches::in_dir(dir.path());
    let provider = provider(config(dir.path(), port), &clock);
    let mut stream = provider.chat(hello()).await.unwrap();
    let mut items = Vec::new();
    while let Some(item) = stream.next().await {
        items.push(item.map(|c| c.delta).map_err(|e| e.to_string()));
    }
    items
}

/// The model server's own error line ends the stream with its message.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_error_line_inside_the_stream_is_an_error() {
    let items = chat_items(concat!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"},\"finish_reason\":null}]}\n\n",
        "error: {\"code\":500,\"message\":\"context full\",\"type\":\"server_error\"}\n\n",
    ))
    .await;
    assert_eq!(items[0], Ok("Hel".to_string()));
    assert!(
        matches!(items.last(), Some(Err(m)) if m.contains("context full")),
        "{items:?}"
    );
}

/// A last `[DONE]` without a line ending still ends the reply normally.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_end_marker_without_a_line_ending_completes_the_reply() {
    let items = chat_items(concat!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"},\"finish_reason\":\"stop\"}]}\r\n\r\n",
        "data: [DONE]",
    ))
    .await;
    assert_eq!(items, [Ok("Hel".to_string())]);
}

/// A line longer than the stream decoder's limit ends the reply with a
/// protocol error instead of growing a buffer without bound; the text
/// before it is delivered.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_line_over_the_limit_is_a_protocol_error() {
    let reply = format!(
        "{}{}data: {}\n\n",
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"},\"finish_reason\":null}]}\n\n",
        "x".repeat(1 << 20),
    );
    let items = chat_items(Box::leak(reply.into_boxed_str())).await;
    assert_eq!(items[0], Ok("Hel".to_string()));
    assert_eq!(items.len(), 2, "{:?}", &items[1..]);
    assert!(
        matches!(&items[1], Err(m) if m.contains("protocol error") && m.contains("over the limit")),
        "{:?}",
        items[1]
    );
}
