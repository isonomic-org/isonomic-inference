// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Speech to text from a worker process.
//!
//! Spec: docs/spec-speech.md, "The worker". Status: docs/status.md.
//!
//! The engine uses this crate, not `isonomic-speech`: the speech library
//! has its own copy of ggml and stays in the worker's process.

#[cfg(feature = "client")]
mod client;
pub mod wire;

#[cfg(feature = "client")]
pub use client::{worker_spec, SpeechFailure, SpeechStream, SpeechWorker, WorkerFiles};
pub use wire::{Heard, Rules};
