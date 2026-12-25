// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The speech worker: [`Speech`](crate::Speech) behind HTTP on loopback.
//! The messages are in `isonomic_speech_client::wire`. The binary
//! `isonomic-speech-worker` is only a command line around [`serve`].

mod http;
mod hub;
#[cfg(test)]
mod tests;

pub use http::serve;
