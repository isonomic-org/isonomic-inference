// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Reranking through the local provider, and embeddings of one kind of
//! text with the identity of what made them.
#![cfg(unix)]

use std::sync::Arc;
use std::time::Duration;

use isonomic_inference_core::{EmbedKind, EmbedPrefixes, FixedGate, ManualClock};
use isonomic_inference_testkit::{
    fake_embedding, fake_rerank_score, write_model, write_script, FakeModelServer, Launches,
    COUNTING_STANDIN, FAKE_EMBED_INPUT_LIMIT,
};
use isonomic_llama::{LlamaConfig, LlamaSupervisor, ServerMode};
use isonomic_provider::{
    EmbeddingIdentity, GatewayError, InferenceProvider, LocalLlama, ProviderHealth,
};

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

    fn provider(&self, port: u16, mode: ServerMode) -> LocalLlama {
        let bin = write_script(self.dir.path(), "stand-in", COUNTING_STANDIN);
        let mut config = LlamaConfig::new(bin, write_model(self.dir.path()));
        config.wait_for_listening_line = false;
        config.mode = mode;
        config.port = Some(port);
        config.idle_unload = None;
        config.steady_probe_interval = NEVER;
        let gate = Arc::new(FixedGate::unlimited());
        let supervisor = LlamaSupervisor::with_clock(config, gate, self.clock.clone());
        LocalLlama::new(Arc::new(supervisor), "test-model")
    }
}

fn texts(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn scores_come_back_in_document_order_over_batches() {
    let rig = Rig::new();
    let server = FakeModelServer::start().await;
    server.require_bearer(true);
    let provider = rig
        .provider(server.port(), ServerMode::Rerank)
        .with_embedding_batch(2);
    let query = "giant panda bear";
    let documents = texts(&[
        "paris",
        "the giant panda",
        "a bear",
        "panda bear giant",
        "x",
    ]);
    let scores = provider.rerank(query, &documents).await.unwrap();
    let expected: Vec<f32> = documents
        .iter()
        .map(|d| fake_rerank_score(query, d))
        .collect();
    assert_eq!(scores, expected);
    let sent = server.requests_to("POST /v1/rerank");
    assert_eq!(sent.len(), 3);
    let first: serde_json::Value = serde_json::from_str(&sent[0].body).unwrap();
    assert_eq!(first["query"], query);
    assert_eq!(first["model"], "test-model");
    assert_eq!(
        first["documents"],
        serde_json::json!(["paris", "the giant panda"])
    );
    assert_eq!(first["top_n"], 2);
    let models = provider.models().await;
    assert_eq!(models[0].capabilities, ["rerank"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_documents_need_no_server() {
    let rig = Rig::new();
    let server = FakeModelServer::start().await;
    let provider = rig.provider(server.port(), ServerMode::Rerank);
    assert!(provider.rerank("q", &[]).await.unwrap().is_empty());
    assert_eq!(provider.health().await, ProviderHealth::Stopped);
    assert!(server.requests().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_document_the_server_refuses_is_named_by_its_index() {
    let rig = Rig::new();
    let server = FakeModelServer::start().await;
    let provider = rig
        .provider(server.port(), ServerMode::Rerank)
        .with_embedding_batch(3);
    let mut documents = texts(&["a", "b", "c", "d", "e"]);
    documents[4] = "x".repeat(FAKE_EMBED_INPUT_LIMIT + 1);
    match provider.rerank("q", &documents).await {
        Err(GatewayError::Unavailable(why)) => {
            assert!(why.contains("document 4:"), "{why}");
            assert!(why.contains("too large"), "{why}");
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_server_does_its_own_job_only() {
    let rig = Rig::new();
    let server = FakeModelServer::start().await;
    let embedder = rig.provider(server.port(), ServerMode::Embedding);
    match embedder.rerank("q", &texts(&["a"])).await {
        Err(GatewayError::Unavailable(why)) => assert!(why.contains("not rerank"), "{why}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
    let reranker = rig.provider(server.port(), ServerMode::Rerank);
    let request = isonomic_provider::EmbedRequest {
        model: None,
        input: texts(&["a"]),
    };
    assert!(matches!(
        reranker.embeddings(request).await,
        Err(GatewayError::Unavailable(_))
    ));
    assert!(server.requests_to("POST /v1/rerank").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn each_kind_of_input_gets_its_prefix_and_the_vectors_their_identity() {
    let rig = Rig::new();
    let server = FakeModelServer::start().await;
    let prefixes = EmbedPrefixes {
        query: Some("search_query: ".into()),
        document: Some("search_document: ".into()),
    };
    let provider = rig
        .provider(server.port(), ServerMode::Embedding)
        .with_embed_prefixes(prefixes.clone())
        .with_weights_hash("ab".repeat(32));
    assert_eq!(provider.embed_prefixes(), &prefixes);

    let got = provider
        .embed_as(EmbedKind::Query, texts(&["pandas"]))
        .await
        .unwrap();
    assert_eq!(got.vectors, vec![fake_embedding("search_query: pandas")]);
    assert_eq!(
        got.identity,
        EmbeddingIdentity {
            model: "test-model".into(),
            weights_hash: Some("ab".repeat(32)),
            dimension: 2,
        }
    );
    provider
        .embed_as(EmbedKind::Document, texts(&["a note"]))
        .await
        .unwrap();
    let inputs: Vec<serde_json::Value> = server
        .requests_to("POST /v1/embeddings")
        .iter()
        .map(|r| serde_json::from_str::<serde_json::Value>(&r.body).unwrap()["input"].clone())
        .collect();
    assert_eq!(
        inputs,
        [
            serde_json::json!(["search_query: pandas"]),
            serde_json::json!(["search_document: a note"])
        ]
    );

    // A model without prefixes gets the text as it is; no inputs have no
    // dimension.
    let plain = rig.provider(server.port(), ServerMode::Embedding);
    let got = plain.embed_as(EmbedKind::Query, Vec::new()).await.unwrap();
    assert_eq!(got.identity.dimension, 0);
    assert_eq!(got.identity.weights_hash, None);
    let got = plain
        .embed_as(EmbedKind::Document, texts(&["x"]))
        .await
        .unwrap();
    assert_eq!(got.vectors, vec![fake_embedding("x")]);
}
