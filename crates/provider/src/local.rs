// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! `LocalLlama` provider: supervises the llama.cpp server through
//! `isonomic-llama` (lazy start on the first inference request, idle unload,
//! memory gate) and forwards OpenAI-compatible requests to it, streaming
//! tokens back as they arrive.

use std::sync::Arc;

use async_stream::try_stream;
use async_trait::async_trait;
use futures_util::StreamExt;
use isonomic_inference_core::{
    Capability, ChatRequest, CostEstimate, EmbedRequest, Embeddings, ModelInfo, ModelMetadata,
    ProviderHealth, ProviderId, ReasoningChoice,
};
use isonomic_llama::{Endpoint, LlamaError, LlamaSupervisor, ServerMode, ServiceState};
use serde::Deserialize;

use crate::provider::{ChatStream, GatewayError, InferenceProvider};
use crate::stream::ChatStreamDecoder;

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
    client: reqwest::Client,
}

impl LocalLlama {
    pub fn new(supervisor: Arc<LlamaSupervisor>, model_name: impl Into<String>) -> Self {
        Self {
            supervisor,
            model_name: model_name.into(),
            context_length: None,
            reasoning_policy: ReasoningPolicy::for_this_machine(),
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

    /// What the supervised server instance can do. One instance does one
    /// job: chat, or embeddings.
    pub fn capability(&self) -> Capability {
        match self.supervisor.config().mode {
            ServerMode::Chat => Capability::Chat,
            ServerMode::Embedding => Capability::Embeddings,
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

    async fn ensure_endpoint(&self) -> Result<Endpoint, GatewayError> {
        // Lazy start on first inference request; typed errors let a caller
        // render exactly what is wrong.
        let endpoint = self
            .supervisor
            .ensure_running()
            .await
            .map_err(|e| self.typed_error(e))?;
        self.supervisor.touch();
        Ok(endpoint)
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

    /// A POST to the running server, carrying this launch's secret.
    fn post(&self, endpoint: &Endpoint, path: &str) -> reqwest::RequestBuilder {
        let request = self.client.post(format!("{}{path}", endpoint.base_url()));
        match &endpoint.api_key {
            Some(key) => request.bearer_auth(key),
            None => request,
        }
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
            ServiceState::Stopped => ProviderHealth::Stopped,
            ServiceState::Starting => ProviderHealth::Starting,
            ServiceState::Healthy => ProviderHealth::Healthy,
            ServiceState::Degraded => ProviderHealth::Degraded,
        }
    }

    async fn chat(&self, req: ChatRequest) -> Result<ChatStream, GatewayError> {
        self.require(Capability::Chat)?;
        // In flight from here until the stream is dropped: the model stays
        // loaded however long the server takes between tokens.
        let lease = self.supervisor.lease();
        let endpoint = self.ensure_endpoint().await?;
        let mut body = self.request_body(serde_json::to_value(&req), &req.model, true)?;
        if let Some(choice) = self.reasoning_policy.resolve(req.reasoning) {
            // The server's chat template reads this per request, over the
            // launch default set by `--reasoning`.
            body["chat_template_kwargs"] =
                serde_json::json!({ "enable_thinking": choice == ReasoningChoice::On });
        }
        let response = self
            .post(&endpoint, "/v1/chat/completions")
            .json(&body)
            .send()
            .await?
            .error_for_status()?;

        let supervisor = Arc::clone(&self.supervisor);
        let stream = try_stream! {
            let _lease = lease;
            let mut bytes = response.bytes_stream();
            let mut decoder = ChatStreamDecoder::new();
            while let Some(bytes) = bytes.next().await {
                let (chunks, result) = decoder.push(&bytes?);
                for chunk in chunks {
                    // Active streams count as activity for idle unload.
                    supervisor.touch();
                    yield chunk;
                }
                result?;
                if decoder.is_done() {
                    break;
                }
            }
            // A reply that stopped with neither a finish reason nor the
            // closing frame was cut short: say so rather than end quietly.
            decoder.finish()?;
        };
        Ok(Box::pin(stream) as ChatStream)
    }

    async fn embeddings(&self, req: EmbedRequest) -> Result<Embeddings, GatewayError> {
        self.require(Capability::Embeddings)?;
        // Held until the reply is read: a large batch can take longer than
        // the idle timeout.
        let _lease = self.supervisor.lease();
        let endpoint = self.ensure_endpoint().await?;
        let body = self.request_body(serde_json::to_value(&req), &req.model, false)?;
        let response = self
            .post(&endpoint, "/v1/embeddings")
            .json(&body)
            .send()
            .await?
            .error_for_status()?;
        let reply = response.bytes().await?;
        Ok(Embeddings {
            vectors: decode_embeddings(&reply, req.input.len())?,
        })
    }

    fn cost(&self, _req: &ChatRequest) -> CostEstimate {
        // Local inference is free.
        CostEstimate { usdc_micros: 0 }
    }
}

/// The embeddings reply, read straight into `f32` vectors.
#[derive(Deserialize)]
struct EmbeddingsReply {
    data: Vec<EmbeddingItem>,
}

#[derive(Deserialize)]
struct EmbeddingItem {
    /// Which input the vector belongs to.
    #[serde(default)]
    index: Option<usize>,
    embedding: Vec<f32>,
}

/// One vector per input, in the order of the inputs. The server numbers
/// its vectors; they are put in that order, and a reply that does not hold
/// exactly one vector per input is refused rather than handed on misaligned.
fn decode_embeddings(reply: &[u8], inputs: usize) -> Result<Vec<Vec<f32>>, GatewayError> {
    let reply: EmbeddingsReply = serde_json::from_slice(reply)
        .map_err(|e| GatewayError::Protocol(format!("bad embeddings reply: {e}")))?;
    let mut data = reply.data;
    if data.len() != inputs {
        return Err(GatewayError::Protocol(format!(
            "{} embeddings for {inputs} inputs",
            data.len()
        )));
    }
    if data.iter().all(|item| item.index.is_some()) {
        data.sort_by_key(|item| item.index);
        if data
            .iter()
            .enumerate()
            .any(|(at, item)| item.index != Some(at))
        {
            return Err(GatewayError::Protocol(
                "embedding indexes do not match the inputs".to_string(),
            ));
        }
    }
    Ok(data.into_iter().map(|item| item.embedding).collect())
}

#[cfg(test)]
mod tests {
    use super::decode_embeddings;

    #[test]
    fn vectors_come_back_in_the_order_of_the_inputs() {
        let reply = br#"{"object":"list","data":[
            {"index":1,"embedding":[3,4.5]},{"index":0,"embedding":[1.0,2e0]}]}"#;
        let got = decode_embeddings(reply, 2).unwrap();
        assert_eq!(got, [vec![1.0, 2.0], vec![3.0, 4.5]]);
        // Without indexes the order of the reply is kept.
        let reply = br#"{"data":[{"embedding":[1]},{"embedding":[2]}]}"#;
        assert_eq!(decode_embeddings(reply, 2).unwrap(), [vec![1.0], vec![2.0]]);
    }

    #[test]
    fn a_reply_that_does_not_match_the_inputs_is_refused() {
        for (reply, inputs) in [
            (r#"{"data":[{"embedding":[1]}]}"#, 2),
            (
                r#"{"data":[{"index":0,"embedding":[1]},{"index":0,"embedding":[2]}]}"#,
                2,
            ),
            (
                r#"{"data":[{"index":0,"embedding":[1]},{"index":2,"embedding":[2]}]}"#,
                2,
            ),
            (r#"{"data":[{"embedding":["x"]}]}"#, 1),
            (r#"{"data":[{"index":0}]}"#, 1),
            (r#"{"error":{"message":"no"}}"#, 1),
            ("not json", 1),
        ] {
            let got = decode_embeddings(reply.as_bytes(), inputs);
            assert!(got.is_err(), "reply {reply}");
        }
    }
}
