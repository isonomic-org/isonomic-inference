// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Pictures and video: the stable-diffusion.cpp server (`sd-server`) as a
//! supervised model worker on a private socket. See `docs/spec-image.md`.

mod client;
mod config;
mod size;
mod wire;

pub use client::{ImageError, ImageWorker, Png, Video, MAX_ANSWER_BYTES, MAX_POLL_FAILURES};
pub use config::{
    Defaults, Family, ImageConfig, Job, ModelFiles, DEFAULT_POLL_INTERVAL, DEFAULT_REQUEST_TIMEOUT,
    HEALTH_PATH, PROBE_TIMEOUT, RESERVED_ARGS, START_TIMEOUT, WORKER_NAME,
};
pub use wire::{ImageRequest, VideoRequest, MAX_FPS, MAX_STEPS, MAX_VIDEO_FRAMES};
