// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Speech to text on the person's own computer.
//!
//! Spec: docs/spec-speech.md. Status and deviations: docs/status.md.
//!
//! [`Speech`] loads the models once and turns recorded speech into text.
//! Sound is 16 kHz mono `f32` in memory; nothing here writes it to disk,
//! and nothing here uses the network.
//!
//! This crate contains its own copy of ggml. Do not link it into a process
//! that links another one.

pub mod audio;
mod engine;
mod error;
mod language;
mod speech;

pub use error::SpeechError;
pub use speech::{Cancel, Speech, SpeechModels, Text};
