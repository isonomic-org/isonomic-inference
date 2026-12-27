// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Voice and music on the person's own computer: the audio.cpp server as a
//! supervised model worker.
//!
//! Spec: docs/spec-audio.md.
//!
//! The lifecycle (lazy start, probes, restarts, idle unload, the memory
//! gate, the allow-listed environment, the process group) is
//! `isonomic-worker`. This crate supplies what is specific to audio.cpp:
//! its command line, a private socket (the server takes no secret), and
//! the two requests it answers here, speech and music.

mod client;
mod config;
mod http;
mod turn;
mod wire;

pub use client::{AudioError, AudioWorker, Wav};
pub use config::{
    AudioConfig, Backend, Family, DEFAULT_REQUEST_TIMEOUT, HEALTH_PATH, MODEL_ID, PROBE_TIMEOUT,
    RESERVED_ARGS, WORKER_NAME,
};
pub use http::MAX_ANSWER_BYTES;
pub use wire::{MusicRequest, SpeechRequest, MAX_MUSIC_SECS};
