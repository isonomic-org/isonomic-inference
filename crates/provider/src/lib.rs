// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The inference provider trait and the local provider.
//!
//! Spec: docs/spec.md. Status and deviations: docs/status.md.
//!
//! Providers share one trait and common request and response types. The
//! engine's model gateway supplies routing, remote providers and the HTTP
//! endpoint.

pub mod local;
pub mod provider;
mod sse;
mod timings;

pub use isonomic_inference_core::{
    ChatChunk, ChatMessage, ChatRequest, ChatTool, ChatToolCall, CostEstimate, EmbedRequest,
    Embeddings, ModelInfo, ProviderHealth, ProviderId, ReasoningChoice, ToolCallDelta,
};
pub use local::{
    EmbeddingIdentity, IdentifiedEmbeddings, LocalLlama, ReasoningPolicy, CALIBRATION_TIME,
    DEFAULT_EMBEDDING_BATCH, FIRST_TOKEN_LIMIT,
};
pub use provider::{ChatStream, GatewayError, InferenceProvider};
