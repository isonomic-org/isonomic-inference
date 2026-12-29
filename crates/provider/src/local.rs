// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! `LocalLlama` provider: supervises the llama.cpp server through
//! `isonomic-llama` (lazy start on the first inference request, idle unload,
//! memory gate) and forwards requests to the local HTTP server. Chat
//! completion chunks stream back as they arrive.

use std::sync::Arc;

use async_stream::try_stream;
use async_trait::async_trait;
use futures_util::StreamExt;
use isonomic_inference_core::{
    Capability, ChatRequest, CostEstimate, EmbedPrefixes, EmbedRequest, Embeddings, ModelInfo,
    ModelMetadata, ProviderHealth, ProviderId, ReasoningChoice,
};
use isonomic_llama::{
    ActivityGuard, Endpoint, LlamaError, LlamaSupervisor, ServerMode, ServiceState,
};
use isonomic_model_protocol::Limits;

use crate::provider::{ChatStream, GatewayError, InferenceProvider};
use crate::sse::ChatStreamDecoder;

mod calibrate;
mod embed;
mod identity;
mod rerank;

pub use calibrate::{CALIBRATION_TIME, FIRST_TOKEN_LIMIT};
pub use embed::DEFAULT_EMBEDDING_BATCH;
pub use identity::{EmbeddingIdentity, IdentifiedEmbeddings};

/// Whether a request may turn reasoning on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningPolicy {
    /// A request's `reasoning` choice is sent to the server; unset keeps
    /// the launch default.
    PerRequest,
    /// Reasoning is off for every request, whatever it asks.
    AlwaysOff,
}

impl ReasoningPolicy {
    /// Off on Intel Macs, where a small model generates a few tokens per
    /// second and reasoning would consume the whole reply; per request
    /// elsewhere.
    pub fn for_this_machine() -> Self {
        if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
            ReasoningPolicy::AlwaysOff
        } else {
            ReasoningPolicy::PerRequest
        }
    }

    /// The choice to send for a request; `None` sends nothing.
    pub fn resolve(self, requested: Option<ReasoningChoice>) -> Option<ReasoningChoice> {
        match self {
            ReasoningPolicy::PerRequest => requested,
            ReasoningPolicy::AlwaysOff => Some(ReasoningChoice::Off),
        }
    }
}

pub struct LocalLlama {
    supervisor: Arc<LlamaSupervisor>,
    model_name: String,
    context_length: Option<u32>,
    reasoning_policy: ReasoningPolicy,
    always_reasons: bool,
    embedding_batch: usize,
    embed_prefixes: EmbedPrefixes,
    weights_hash: Option<String>,
    client: reqwest::Client,
}

impl LocalLlama {
    pub fn new(supervisor: Arc<LlamaSupervisor>, model_name: impl Into<String>) -> Self {
        Self {
            supervisor,
            model_name: model_name.into(),
            context_length: None,
            reasoning_policy: ReasoningPolicy::for_this_machine(),
            always_reasons: false,
            embedding_batch: DEFAULT_EMBEDDING_BATCH,
            embed_prefixes: EmbedPrefixes::default(),
            weights_hash: None,
            // Requests go to loopback only. Proxy settings in the environment
            // must never be able to route them anywhere else.
            client: reqwest::Client::builder()
                .no_proxy()
                .build()
                .expect("a client without a proxy always builds"),
        }
    }

    /// A provider for a model from the library.
    pub fn for_model(supervisor: Arc<LlamaSupervisor>, model: &ModelMetadata) -> Self {
        let mut provider = Self::new(supervisor, model.id.as_str());
        provider.context_length = model.context_length;
        provider
    }

    pub fn supervisor(&self) -> &Arc<LlamaSupervisor> {
        &self.supervisor
    }

    pub fn model_name(&self) -> &str {
        &self.model_name
    }

    pub fn reasoning_policy(&self) -> ReasoningPolicy {
        self.reasoning_policy
    }

    /// Replace the machine's default policy, for tests and for an engine
    /// that knows the hardware better.
    pub fn with_reasoning_policy(mut self, policy: ReasoningPolicy) -> Self {
        self.reasoning_policy = policy;
        self
    }

    /// Whether the model reasons before every answer whatever it is asked
    /// (the catalogue's `always_reasons`).
    pub fn always_reasons(&self) -> bool {
        self.always_reasons
    }

    /// Mark the model as one that always reasons. A chat request that would
    /// go out with reasoning off is then refused before the server starts,
    /// with a reason a person can read: the model would reason anyway, and
    /// a reply cut off by the token limit would come back with no text.
    pub fn with_always_reasons(mut self, always_reasons: bool) -> Self {
        self.always_reasons = always_reasons;
        self
    }

    /// How many inputs go out in one embeddings request, and how many
    /// documents in one rerank request.
    pub fn embedding_batch(&self) -> usize {
        self.embedding_batch
    }

    /// Send embeddings inputs in requests of at most `count` (at least
    /// one). The vectors still come back in input order, as one list.
    pub fn with_embedding_batch(mut self, count: usize) -> Self {
        self.embedding_batch = count.max(1);
        self
    }

    /// What the supervised server instance can do. One instance does one
    /// job: chat, embeddings or reranking.
    pub fn capability(&self) -> Capability {
        match self.supervisor.config().mode {
            ServerMode::Chat => Capability::Chat,
            ServerMode::Embedding => Capability::Embeddings,
            ServerMode::Rerank => Capability::Rerank,
        }
    }

    fn require(&self, wanted: Capability) -> Result<(), GatewayError> {
        if self.capability() == wanted {
            return Ok(());
        }
        Err(GatewayError::Unavailable(format!(
            "model {} is served for {}, not {}",
            self.model_name,
            self.capability().as_str(),
            wanted.as_str()
        )))
    }

    /// The running server's endpoint, and a guard that keeps it loaded until
    /// the request is done.
    async fn ensure_endpoint(&self) -> Result<(Endpoint, ActivityGuard), GatewayError> {
        // The guard comes first, so an idle unload cannot begin between the
        // start and the request.
        let activity = self.supervisor.activity();
        // Lazy start on first inference request; typed errors let a caller
        // render exactly what is wrong.
        let endpoint = self
            .supervisor
            .ensure_running()
            .await
            .map_err(|e| self.typed_error(e))?;
        self.supervisor.touch();
        Ok((endpoint, activity))
    }

    /// Map supervisor errors to the typed gateway states.
    pub fn typed_error(&self, error: LlamaError) -> GatewayError {
        match error {
            LlamaError::RamDenied(denial) => GatewayError::InsufficientRam {
                reason: denial.to_string(),
            },
            LlamaError::Degraded | LlamaError::StartFailed => GatewayError::ServerCrashed {
                last_logs: self.supervisor.last_logs(),
            },
            LlamaError::Io(err) if err.kind() == std::io::ErrorKind::NotFound => {
                GatewayError::ModelMissing {
                    path: self.supervisor.model_path().display().to_string(),
                }
            }
            other => GatewayError::Unavailable(other.to_string()),
        }
    }

    fn request_body(
        &self,
        value: Result<serde_json::Value, serde_json::Error>,
        model: &Option<String>,
        stream: bool,
    ) -> Result<serde_json::Value, GatewayError> {
        let mut body = value.map_err(|e| GatewayError::Protocol(e.to_string()))?;
        if stream {
            body["stream"] = serde_json::Value::Bool(true);
        }
        if model.is_none() {
            body["model"] = serde_json::Value::String(self.model_name.clone());
        }
        Ok(body)
    }

    /// A POST to the running server, carrying this launch's secret. The
    /// server is reached on a port only, which is all a `LlamaConfig` asks
    /// for, so the refusal below is never met before a model is loaded.
    fn post(
        &self,
        endpoint: &Endpoint,
        path: &str,
    ) -> Result<reqwest::RequestBuilder, GatewayError> {
        let base = endpoint.base_url().ok_or_else(|| {
            GatewayError::Unavailable("the model server listens on a socket".to_string())
        })?;
        let request = self.client.post(format!("{base}{path}"));
        Ok(match &endpoint.api_key {
            Some(key) => request.bearer_auth(key),
            None => request,
        })
    }
}

#[async_trait]
impl InferenceProvider for LocalLlama {
    fn id(&self) -> ProviderId {
        ProviderId::LocalLlama
    }

    async fn models(&self) -> Vec<ModelInfo> {
        vec![ModelInfo {
            id: self.model_name.clone(),
            context_length: self.context_length,
            capabilities: vec![self.capability().as_str().to_string()],
        }]
    }

    async fn health(&self) -> ProviderHealth {
        match self.supervisor.state() {
            // A worker being stopped takes no requests until the next start.
            ServiceState::Stopped | ServiceState::Stopping => ProviderHealth::Stopped,
            ServiceState::Starting => ProviderHealth::Starting,
            ServiceState::Healthy => ProviderHealth::Healthy,
            ServiceState::Degraded => ProviderHealth::Degraded,
        }
    }

    async fn chat(&self, req: ChatRequest) -> Result<ChatStream, GatewayError> {
        self.require(Capability::Chat)?;
        let reasoning = self.reasoning_policy.resolve(req.reasoning);
        if self.always_reasons && reasoning == Some(ReasoningChoice::Off) {
            return Err(GatewayError::Unavailable(format!(
                "model {} always reasons before it answers and cannot answer with \
                 reasoning off; ask with reasoning on, or choose another model",
                self.model_name
            )));
        }
        let (endpoint, activity) = self.ensure_endpoint().await?;
        let mut body = self.request_body(serde_json::to_value(&req), &req.model, true)?;
        if let Some(choice) = reasoning {
            // The server's chat template reads this per request, over the
            // launch default set by `--reasoning`.
            body["chat_template_kwargs"] =
                serde_json::json!({ "enable_thinking": choice == ReasoningChoice::On });
        }
        // Time to first chunk is measured from here, on the supervisor's
        // clock, and kept in its metrics.
        let sent_at = self.supervisor.now();
        let response = self
            .post(&endpoint, "/v1/chat/completions")?
            .json(&body)
            .send()
            .await?
            .error_for_status()?;

        let supervisor = Arc::clone(&self.supervisor);
        let stream = try_stream! {
            // In flight until the stream ends or is dropped.
            let _activity = activity;
            let mut bytes = response.bytes_stream();
            // Bounded: one line and one event at a time, under the
            // protocol crate's default limits.
            let mut decoder = ChatStreamDecoder::new(Limits::default());
            let mut first_chunk = true;
            loop {
                let (items, ended) = match bytes.next().await {
                    Some(read) => (decoder.push(&read?), false),
                    None => (decoder.finish(), true),
                };
                // Before the chunk goes out: a caller may drop the stream
                // once it has the finish reason.
                if let Some(timings) = decoder.take_timings() {
                    supervisor.record_reply(timings);
                }
                for item in items {
                    let chunk = item?;
                    // Active streams count as activity for idle unload.
                    supervisor.touch();
                    if std::mem::take(&mut first_chunk) {
                        supervisor.record_first_chunk(sent_at);
                    }
                    yield chunk;
                }
                if ended || decoder.is_done() {
                    break;
                }
            }
        };
        Ok(Box::pin(stream) as ChatStream)
    }

    async fn embeddings(&self, req: EmbedRequest) -> Result<Embeddings, GatewayError> {
        self.require(Capability::Embeddings)?;
        // Nothing to embed needs no server.
        if req.input.is_empty() {
            return Ok(Embeddings {
                vectors: Vec::new(),
            });
        }
        // In flight, and the worker kept loaded, until every batch is in.
        let _activity = self.ensure_endpoint().await?.1;
        self.embed_batches(&req).await
    }

    fn cost(&self, _req: &ChatRequest) -> CostEstimate {
        // Local inference is free.
        CostEstimate { usdc_micros: 0 }
    }
}
