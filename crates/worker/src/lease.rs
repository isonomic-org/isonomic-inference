// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! A lease: one request in flight. While any lease is alive the idle
//! watcher does not unload the worker, however long the request stays
//! silent (a long prompt before the first token, a large embedding batch).
//! Dropping the last lease restarts the idle timer, so the unload comes one
//! idle timeout after the last request ended.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::supervisor::{touch, Shared};

/// Held for as long as a request is using the worker. Take it before
/// `ensure_running` and keep it until the reply has been read in full.
#[must_use = "the worker may be unloaded once the lease is dropped"]
pub struct Lease {
    shared: Arc<Shared>,
}

impl Lease {
    pub(crate) fn new(shared: Arc<Shared>) -> Self {
        shared.in_flight.fetch_add(1, Ordering::SeqCst);
        touch(&shared);
        Self { shared }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // Touch first: the watcher must never see no lease and an old
        // activity time together.
        touch(&self.shared);
        self.shared.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

impl std::fmt::Debug for Lease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lease").finish_non_exhaustive()
    }
}
