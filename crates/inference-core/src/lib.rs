// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Shared types for Isonomic Inference.
//!
//! Spec: docs/spec.md. Status and deviations: docs/status.md.
//!
//! This crate has no process, network or file-system code. It holds the types
//! every other crate in the workspace agrees on: model references and
//! metadata, the chat and embedding wire types, the memory gate trait and its
//! denial type, what a reply cost the server, and injectable clocks.

pub mod chat;
pub mod clock;
pub mod gate;
pub mod model;
pub mod timings;
pub mod tools;
pub mod weights;

pub use chat::{
    ChatChunk, ChatMessage, ChatRequest, CostEstimate, EmbedRequest, Embeddings, ModelInfo,
    ProviderHealth, ProviderId, ReasoningChoice,
};
pub use clock::{timeout, Clock, ManualClock, Sleep, SystemClock};
pub use gate::{FixedGate, RamDenial, RamGate, Reservation, ReservingGate};
pub use model::{Capability, EmbedKind, EmbedPrefixes, License, ModelMetadata, ModelRef};
pub use timings::ReplyTimings;
pub use tools::{ChatTool, ChatToolCall, ToolCallAssembler, ToolCallDelta};
pub use weights::{NotAWeightsId, WeightsId};
