// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Embeddings through the local provider: batches in input order, the
//! worker kept loaded between batches, refused inputs named by index, and
//! replies that are not one vector of numbers per input refused.
#![cfg(unix)]

use std::sync::Arc;
use std::time::Duration;

use isonomic_inference_core::{FixedGate, ManualClock};
use isonomic_inference_testkit::{
    fake_embedding, wait_for_sleepers, wait_until, write_model, write_script, FakeModelServer,
    Launches, COUNTING_STANDIN, FAKE_EMBED_INPUT_LIMIT,
};
use isonomic_llama::{LlamaConfig, LlamaSupervisor, ServerMode, ServiceState};
use isonomic_provider::{
    EmbedRequest, GatewayError, InferenceProvider, LocalLlama, ProviderHealth,
    DEFAULT_EMBEDDING_BATCH,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Longer than any test moves the clock.
const NEVER: Duration = Duration::from_secs(100 * 24 * 3600);

struct Rig {
    dir: tempfile::TempDir,
    clock: Arc<ManualClock>,
    _launches: Launches,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let launches = Launches::in_dir(dir.path());
        Self {
            dir,
            clock: Arc::new(ManualClock::new()),
            _launches: launches,
        }
    }

    fn config(&self, port: u16) -> LlamaConfig {
        let bin = write_script(self.dir.path(), "stand-in", COUNTING_STANDIN);
        let mut config = LlamaConfig::new(bin, write_model(self.dir.path()));
        // The fake server answers for the stand-in, which logs nothing.
        config.wait_for_listening_line = false;
        config.mode = ServerMode::Embedding;
        config.port = Some(port);
        config.idle_unload = None;
        config.steady_probe_interval = NEVER;
        config
    }

    fn provider(&self, config: LlamaConfig) -> LocalLlama {
        let gate = Arc::new(FixedGate::unlimited());
        let supervisor = LlamaSupervisor::with_clock(config, gate, self.clock.clone());
        LocalLlama::new(Arc::new(supervisor), "test-model")
    }
}

fn request(input: &[String]) -> EmbedRequest {
    EmbedRequest {
        model: None,
        input: input.to_vec(),
    }
}

/// Inputs of distinct lengths, so each has its own vector.
fn inputs(count: usize) -> Vec<String> {
    (1..=count).map(|n| "a".repeat(n)).collect()
}

/// The inputs of every embeddings request the server received, in order.
fn batches(server: &FakeModelServer) -> Vec<Vec<String>> {
    server
        .requests_to("POST /v1/embeddings")
        .iter()
        .map(|r| {
            let body: serde_json::Value = serde_json::from_str(&r.body).unwrap();
            assert_eq!(body["model"], "test-model");
            serde_json::from_value(body["input"].clone()).unwrap()
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn inputs_go_out_in_batches_and_come_back_in_order() {
    let rig = Rig::new();
    let server = FakeModelServer::start().await;
    server.require_bearer(true);
    let provider = rig
        .provider(rig.config(server.port()))
        .with_embedding_batch(2);
    assert_eq!(provider.embedding_batch(), 2);

    let input = inputs(5);
    let emb = provider.embeddings(request(&input)).await.unwrap();
    let expected: Vec<Vec<f32>> = input.iter().map(|i| fake_embedding(i)).collect();
    assert_eq!(emb.vectors, expected);
    assert_eq!(batches(&server), [&input[0..2], &input[2..4], &input[4..5]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_default_batch_caps_one_request() {
    let rig = Rig::new();
    let server = FakeModelServer::start().await;
    let provider = rig.provider(rig.config(server.port()));
    assert_eq!(provider.embedding_batch(), DEFAULT_EMBEDDING_BATCH);
    // A batch of zero would send nothing: it counts as one.
    assert_eq!(
        rig.provider(rig.config(server.port()))
            .with_embedding_batch(0)
            .embedding_batch(),
        1
    );

    let input = inputs(2 * DEFAULT_EMBEDDING_BATCH + 1);
    let emb = provider.embeddings(request(&input)).await.unwrap();
    assert_eq!(emb.vectors.len(), input.len());
    let sizes: Vec<usize> = batches(&server).iter().map(Vec::len).collect();
    assert_eq!(sizes, [DEFAULT_EMBEDDING_BATCH, DEFAULT_EMBEDDING_BATCH, 1]);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_inputs_need_no_server() {
    let rig = Rig::new();
    let server = FakeModelServer::start().await;
    let provider = rig.provider(rig.config(server.port()));
    let emb = provider.embeddings(request(&[])).await.unwrap();
    assert!(emb.vectors.is_empty());
    assert_eq!(provider.health().await, ProviderHealth::Stopped);
    assert!(server.requests().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_input_the_server_refuses_is_named_by_its_index() {
    let rig = Rig::new();
    let server = FakeModelServer::start().await;
    let provider = rig
        .provider(rig.config(server.port()))
        .with_embedding_batch(4);

    let mut input = inputs(7);
    input[5] = "x".repeat(FAKE_EMBED_INPUT_LIMIT + 1);
    match provider.embeddings(request(&input)).await {
        Err(GatewayError::Unavailable(why)) => {
            assert!(why.contains("input 5:"), "{why}");
            assert!(why.contains("too large"), "{why}");
        }
        other => panic!("expected the refused input, got {other:?}"),
    }
    // The first batch, the refused one, then its inputs one at a time up
    // to the refused input; nothing after it.
    assert_eq!(
        batches(&server),
        [
            input[0..4].to_vec(),
            input[4..7].to_vec(),
            vec![input[4].clone()],
            vec![input[5].clone()],
        ]
    );

    // A refused input alone in its batch is named without another request.
    let provider = rig
        .provider(rig.config(server.port()))
        .with_embedding_batch(1);
    let before = batches(&server).len();
    match provider.embeddings(request(&input[5..6])).await {
        Err(GatewayError::Unavailable(why)) => assert!(why.contains("input 0:"), "{why}"),
        other => panic!("expected the refused input, got {other:?}"),
    }
    assert_eq!(batches(&server).len(), before + 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_worker_stays_loaded_between_batches() {
    let rig = Rig::new();
    let server = FakeModelServer::start().await;
    let mut config = rig.config(server.port());
    config.idle_unload = Some(Duration::from_secs(60));
    let provider = Arc::new(rig.provider(config).with_embedding_batch(1));
    server.hold_embeddings_after_first_request();

    let input = inputs(3);
    let call = tokio::spawn({
        let provider = Arc::clone(&provider);
        let input = input.clone();
        async move { provider.embeddings(request(&input)).await }
    });
    wait_until("the second batch to reach the server", || {
        server.requests_to("POST /v1/embeddings").len() == 2
    })
    .await;
    let pid = provider.supervisor().pid().await.unwrap();

    // Far past the idle timeout while the second batch is in flight.
    for _ in 0..10 {
        wait_for_sleepers(&rig.clock, 2).await; // idle watcher, steady probe
        rig.clock.advance(Duration::from_secs(30));
    }
    assert_eq!(provider.supervisor().state(), ServiceState::Healthy);

    server.release_embeddings();
    let emb = call.await.unwrap().unwrap();
    assert_eq!(emb.vectors.len(), 3);
    assert_eq!(provider.supervisor().pid().await, Some(pid));
    assert_eq!(provider.supervisor().restart_total(), 0);
}

/// A model server that answers the health probe, and each embeddings
/// request with the next of `replies` (status and JSON body).
async fn scripted_server(replies: Vec<(&'static str, &'static str)>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let replies = Arc::new(std::sync::Mutex::new(replies.into_iter()));
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let replies = Arc::clone(&replies);
            tokio::spawn(async move {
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
                let (status, body) = if buf.starts_with(b"GET /health") {
                    ("200 OK", "ok")
                } else {
                    replies.lock().unwrap().next().expect("a scripted reply")
                };
                let answer = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(answer.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    port
}

async fn protocol_error(replies: Vec<(&'static str, &'static str)>, input: usize) -> String {
    let rig = Rig::new();
    let port = scripted_server(replies).await;
    let provider = rig.provider(rig.config(port)).with_embedding_batch(2);
    match provider.embeddings(request(&inputs(input))).await {
        Err(GatewayError::Protocol(why)) => why,
        other => panic!("expected a protocol error, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn vectors_of_different_lengths_are_a_protocol_error() {
    // Within one batch.
    let why = protocol_error(
        vec![(
            "200 OK",
            r#"{"data":[{"embedding":[1,2]},{"embedding":[1]}]}"#,
        )],
        2,
    )
    .await;
    assert!(why.contains("input 1"), "{why}");
    // Across batches.
    let why = protocol_error(
        vec![
            (
                "200 OK",
                r#"{"data":[{"embedding":[1,2]},{"embedding":[3,4]}]}"#,
            ),
            ("200 OK", r#"{"data":[{"embedding":[1,2,3]}]}"#),
        ],
        3,
    )
    .await;
    assert!(why.contains("input 2"), "{why}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_or_malformed_vector_is_a_protocol_error() {
    for body in [
        r#"{"data":[{"embedding":[1,2]}]}"#,
        r#"{"data":[{"embedding":[1,2]},{"index":1}]}"#,
        r#"{"data":[{"embedding":[1,2]},{"embedding":[1,"2"]}]}"#,
        r#"{"data":[{"embedding":[1,2]},{"embedding":[[1,2]]}]}"#,
        r#"{"error":"none"}"#,
    ] {
        let why = protocol_error(vec![("200 OK", body)], 2).await;
        assert!(why.contains("embeddings reply"), "{body}: {why}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn other_failures_keep_their_http_error() {
    let rig = Rig::new();
    let port = scripted_server(vec![("503 Service Unavailable", "{}")]).await;
    let provider = rig.provider(rig.config(port));
    match provider.embeddings(request(&inputs(2))).await {
        Err(GatewayError::Http(error)) => assert_eq!(error.status().unwrap(), 503),
        other => panic!("expected an http error, got {other:?}"),
    }
}

const TOO_LARGE: &str = r#"{"error":{"code":500,"message":"input is too large to process. increase the physical batch size","type":"server_error"}}"#;

#[tokio::test(flavor = "multi_thread")]
async fn a_server_error_about_size_is_a_refusal_and_names_the_input() {
    let rig = Rig::new();
    let port = scripted_server(vec![
        ("500 Internal Server Error", TOO_LARGE),
        ("200 OK", r#"{"data":[{"embedding":[1,2]}]}"#),
        ("500 Internal Server Error", TOO_LARGE),
    ])
    .await;
    let provider = rig.provider(rig.config(port)).with_embedding_batch(2);
    match provider.embeddings(request(&inputs(2))).await {
        Err(GatewayError::Unavailable(why)) => {
            assert!(why.contains("input 1:"), "{why}");
            assert!(why.contains("too large"), "{why}");
        }
        other => panic!("expected the refused input, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_batch_whose_inputs_pass_alone_returns_their_vectors() {
    let rig = Rig::new();
    let port = scripted_server(vec![
        (
            "413 Payload Too Large",
            r#"{"error":{"message":"request too big"}}"#,
        ),
        ("200 OK", r#"{"data":[{"embedding":[1,2]}]}"#),
        ("200 OK", r#"{"data":[{"embedding":[3,4]}]}"#),
    ])
    .await;
    let provider = rig.provider(rig.config(port)).with_embedding_batch(2);
    let emb = provider.embeddings(request(&inputs(2))).await.unwrap();
    assert_eq!(emb.vectors, vec![vec![1.0, 2.0], vec![3.0, 4.0]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn any_other_server_error_keeps_its_http_error() {
    let rig = Rig::new();
    // One reply only: a second request would find none and fail otherwise.
    let port = scripted_server(vec![(
        "500 Internal Server Error",
        r#"{"error":{"code":500,"message":"something broke"}}"#,
    )])
    .await;
    let provider = rig.provider(rig.config(port)).with_embedding_batch(2);
    match provider.embeddings(request(&inputs(2))).await {
        Err(GatewayError::Http(error)) => assert_eq!(error.status().unwrap(), 500),
        other => panic!("expected an http error, got {other:?}"),
    }
}
