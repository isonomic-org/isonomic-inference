// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! One request's turn at the server, and what happens if it is abandoned.

use std::sync::Arc;

use isonomic_worker::{Endpoint, WorkerSupervisor};
use tokio::sync::OwnedMutexGuard;

/// A request's turn while its job may be running on the server. Dropped
/// before [`finish`](Turn::finish) (its caller gave up, or its time ran
/// out), it stops the server that has the job, keeping the turn until the
/// server is gone, so the next request never waits behind a job no one
/// wants and never reaches a server about to be stopped.
pub(crate) struct Turn {
    held: Option<Held>,
}

struct Held {
    turn: OwnedMutexGuard<()>,
    supervisor: Arc<WorkerSupervisor>,
    endpoint: Endpoint,
}

impl Turn {
    pub fn new(
        turn: OwnedMutexGuard<()>,
        supervisor: Arc<WorkerSupervisor>,
        endpoint: Endpoint,
    ) -> Self {
        Self {
            held: Some(Held {
                turn,
                supervisor,
                endpoint,
            }),
        }
    }

    /// The answer is in: nothing to stop.
    pub fn finish(mut self) {
        self.held = None;
    }

    /// Stop the server now and wait until it is gone. The stop runs on its
    /// own task, holding the turn, so it is finished even if this wait is
    /// given up on.
    pub async fn abandon(mut self) {
        if let Some(held) = self.held.take() {
            let _ = tokio::spawn(held.stop()).await;
        }
    }
}

impl Held {
    /// Stop the server, unless it has meanwhile crashed and been started
    /// again: that one is not busy with this job.
    async fn stop(self) {
        if self.supervisor.endpoint().await.as_ref() == Some(&self.endpoint) {
            self.supervisor.stop().await;
        }
        drop(self.turn);
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let Some(held) = self.held.take() else {
            return;
        };
        // Dropped outside a runtime there is nothing to run the stop on; the
        // supervisor then ends the server when it is itself dropped.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(held.stop());
        }
    }
}
