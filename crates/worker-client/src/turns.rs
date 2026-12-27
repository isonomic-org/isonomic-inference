// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Requests to one worker, one at a time.

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use isonomic_inference_core::timeout;
use isonomic_worker::{WorkerError, WorkerSupervisor};
use tokio::sync::Mutex;

use crate::turn::Turn;

/// Why a turn did not run to its end.
#[derive(Debug, thiserror::Error)]
pub enum TurnError {
    /// The worker could not be started.
    #[error("the server could not be started: {0}")]
    Start(#[from] WorkerError),
    /// The worker is on a port, not a socket.
    #[error("the server is not on a socket")]
    NotOnSocket,
    /// The turn ran out of time; the worker was stopped.
    #[error("the server gave no answer within {0:?}; it was stopped")]
    TimedOut(Duration),
}

/// Whether the server is done with a job when the job hands back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settled {
    /// Done: the next turn may start.
    Idle,
    /// It may still be working on it: it is stopped first.
    Busy,
}

/// Turns at one worker's server, which runs one job at a time.
///
/// Each turn keeps the model loaded from when it is asked for until it
/// ends, waits for the turns before it, starts the server if needed, and
/// then has at most `limit` on the supervisor's clock. A turn that runs out
/// of time, or whose caller gives up once it has started, has the server
/// stopped: it may still be busy with the job, and every later turn would
/// wait behind it. The turn is held until the server is gone, so the next
/// one never reaches a server being stopped, and starts a fresh one. Not if
/// the server has meanwhile crashed and been started again, since that one
/// is not busy with the job.
///
/// Make one `Turns` for a supervisor and share it; two would not take turns
/// with each other.
pub struct Turns {
    supervisor: Arc<WorkerSupervisor>,
    lock: Arc<Mutex<()>>,
    limit: Duration,
}

impl Turns {
    pub fn new(supervisor: Arc<WorkerSupervisor>, limit: Duration) -> Self {
        Self {
            supervisor,
            lock: Arc::default(),
            limit,
        }
    }

    /// The supervisor, for its state and metrics.
    pub fn supervisor(&self) -> &Arc<WorkerSupervisor> {
        &self.supervisor
    }

    /// The longest a turn may take once it has started.
    pub fn limit(&self) -> Duration {
        self.limit
    }

    /// Run `job` with the server's socket, in this caller's turn.
    pub async fn take<F, Fut, T>(&self, job: F) -> Result<T, TurnError>
    where
        F: FnOnce(PathBuf) -> Fut,
        Fut: Future<Output = T>,
    {
        let job = |socket| {
            let ran = job(socket);
            async move { (ran.await, Settled::Idle) }
        };
        self.take_settled(job).await
    }

    /// Like [`take`](Self::take), for a job that can end with the server
    /// still busy with it, such as one whose progress could no longer be
    /// read: it says so with [`Settled::Busy`], and the server is stopped
    /// before the next turn, as for a job that ran out of time.
    pub async fn take_settled<F, Fut, T>(&self, job: F) -> Result<T, TurnError>
    where
        F: FnOnce(PathBuf) -> Fut,
        Fut: Future<Output = (T, Settled)>,
    {
        let activity = self.supervisor.activity();
        let held = Arc::clone(&self.lock).lock_owned().await;
        let endpoint = self.supervisor.ensure_running().await?;
        let socket = endpoint
            .addr
            .socket_path()
            .ok_or(TurnError::NotOnSocket)?
            .to_path_buf();
        let turn = Turn::new(held, Arc::clone(&self.supervisor), endpoint);
        let ran = timeout(self.supervisor.clock().as_ref(), self.limit, job(socket)).await;
        drop(activity);
        match ran {
            Some((output, Settled::Idle)) => {
                turn.finish();
                Ok(output)
            }
            Some((output, Settled::Busy)) => {
                turn.abandon().await;
                Ok(output)
            }
            None => {
                turn.abandon().await;
                Err(TurnError::TimedOut(self.limit))
            }
        }
    }
}
