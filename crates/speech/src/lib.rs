// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Speech to text on the person's own computer.
//!
//! Spec: docs/spec-speech.md. Status and deviations: docs/status.md.
//!
//! [`Speech`] loads the models once and turns recorded speech into text.
//! [`Speech::listen`] tells speech from silence and cuts a stream into
//! segments to transcribe.
//! Sound is 16 kHz mono `f32` in memory; nothing here writes it to disk,
//! and nothing here uses the network.
//!
//! This crate contains its own copy of ggml. Do not link it into a process
//! that links another one.

pub mod audio;
mod engine;
mod error;
mod language;
mod listener;
mod segment;
mod speech;
mod waiting;
#[cfg(feature = "worker")]
pub mod worker;

pub use engine::silence_library_log;
pub use error::SpeechError;
pub use listener::Listener;
pub use segment::{Segment, SegmentRules, Segmenter, FRAME_SAMPLES};
pub use speech::{Cancel, Speech, SpeechModels, Text};
pub use waiting::{Lost, Waiting, MAX_WAITING_MS};
