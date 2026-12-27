// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Asking a model worker that listens on a private socket.
//!
//! Spec: docs/spec-worker.md.
//!
//! A worker whose server takes no secret is put on a Unix socket in a
//! private folder (`isonomic-worker`'s `ListenOn::UnixSocket`). This crate
//! is the client side every such worker shares: an HTTP request over the
//! socket ([`request`]), and [`Turns`], which sends a worker's jobs one at
//! a time with a time limit and stops a server left busy with a job no one
//! wants.

mod http;
mod turn;
mod turns;

pub use http::{request, Answer, Method, RequestError, StatusCode};
pub use turns::{Settled, TurnError, Turns};
