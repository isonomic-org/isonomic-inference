// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Test support for Isonomic Inference.
//!
//! Hermetic tests are the default in this workspace: stand-in binaries
//! instead of a real model server, a fake server that speaks the same HTTP
//! surface, and a clock the test moves by hand. Nothing here touches the
//! network beyond loopback, the machine's memory, or a GPU.

pub mod fake_server;
pub mod launches;
pub mod port;
#[cfg(unix)]
pub mod socket_server;
pub mod standin;
pub mod wait;

pub use fake_server::{
    fake_embedding, fake_rerank_score, FakeModelServer, Recorded, FAKE_EMBED_INPUT_LIMIT,
    FAKE_TIMINGS,
};
#[cfg(unix)]
pub use launches::Launches;
pub use launches::COUNTING_STANDIN;
pub use port::DeadPort;
#[cfg(unix)]
pub use socket_server::{serve_on_socket, SocketRequest};
pub use standin::{process_gone, read_lines, write_model, write_script, RECORDING_STANDIN};
pub use wait::{advance_while_waiting, pump_until, wait_for_sleepers, wait_until};
