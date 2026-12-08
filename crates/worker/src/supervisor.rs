// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The worker supervisor's public handle: lazy start, stop, state, logs and
//! the activity guard. The task that owns the worker is in `actor.rs`.

use std::collections::VecDeque;
use std::fmt;
use std::net::SocketAddr;
use std::sync::atomic::{fence, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use isonomic_inference_core::{Clock, RamGate, SystemClock};
use tokio::sync::{mpsc, oneshot, watch};

use crate::actor::{self, Command};
use crate::process;
use crate::spec::{WorkerError, WorkerSpec};
use crate::state::ServiceState;

/// How many log lines are retained (last 50).
pub const LOG_RING_CAPACITY: usize = 50;

/// Where a running worker can be reached, and the secret it expects.
#[derive(Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub addr: SocketAddr,
    /// Sent as `Authorization: Bearer …` on every request. Changes with
    /// every launch.
    pub api_key: Option<String>,
}

impl Endpoint {
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let key = self.api_key.as_ref().map(|_| "<redacted>");
        f.debug_struct("Endpoint")
            .field("addr", &self.addr)
            .field("api_key", &key)
            .finish()
    }
}

pub(crate) struct Shared {
    pub spec: WorkerSpec,
    pub gate: Arc<dyn RamGate>,
    pub clock: Arc<dyn Clock>,
    pub state_tx: watch::Sender<ServiceState>,
    pub state_rx: watch::Receiver<ServiceState>,
    /// The current launch's pid and endpoint, written only by the actor.
    pub view_tx: watch::Sender<View>,
    pub logs: std::sync::Mutex<VecDeque<String>>,
    pub restarts: std::sync::Mutex<VecDeque<Instant>>,
    pub last_used: std::sync::Mutex<Instant>,
    pub restart_total: AtomicU32,
    /// Requests in flight. While any is, idle unload waits.
    pub active: AtomicUsize,
    /// Process-group id of the current worker (0 = none), set while it runs
    /// and is not reaped. Used for teardown on drop.
    pub pgid: AtomicU32,
}

/// What callers can read about the current launch without waiting.
#[derive(Clone, Default)]
pub(crate) struct View {
    /// Pid of the worker that is running and not yet reaped.
    pub pid: Option<u32>,
    /// Where the current (or most recent) launch listens.
    pub endpoint: Option<Endpoint>,
}

/// Supervises a single worker. Dropping it tears the process group down.
///
/// One task, started on first use, owns the worker process and handles
/// every start, stop and restart in turn. Callers only send it requests and
/// wait for the answer, so a caller that gives up changes nothing but its
/// own wait.
pub struct WorkerSupervisor {
    shared: Arc<Shared>,
    commands: OnceLock<mpsc::UnboundedSender<Command>>,
}

/// Held while a request is in flight: idle unload does not stop the worker
/// while any guard is alive. Dropping the last one restarts the idle timer.
#[must_use = "the request counts as in flight only while the guard is held"]
pub struct ActivityGuard {
    shared: Arc<Shared>,
}

impl Drop for ActivityGuard {
    fn drop(&mut self) {
        touch(&self.shared);
        self.shared.active.fetch_sub(1, Ordering::SeqCst);
    }
}

impl fmt::Debug for ActivityGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActivityGuard").finish_non_exhaustive()
    }
}

impl WorkerSupervisor {
    pub fn new(spec: WorkerSpec, gate: Arc<dyn RamGate>) -> Self {
        Self::with_clock(spec, gate, Arc::new(SystemClock))
    }

    /// Like [`new`](Self::new), with an injected clock. Every wait the
    /// supervisor makes goes through it.
    pub fn with_clock(spec: WorkerSpec, gate: Arc<dyn RamGate>, clock: Arc<dyn Clock>) -> Self {
        let (state_tx, state_rx) = watch::channel(ServiceState::Stopped);
        let (view_tx, _) = watch::channel(View::default());
        let now = clock.now();
        Self {
            shared: Arc::new(Shared {
                spec,
                gate,
                clock,
                state_tx,
                state_rx,
                view_tx,
                logs: std::sync::Mutex::new(VecDeque::with_capacity(LOG_RING_CAPACITY)),
                restarts: std::sync::Mutex::new(VecDeque::new()),
                last_used: std::sync::Mutex::new(now),
                restart_total: AtomicU32::new(0),
                active: AtomicUsize::new(0),
                pgid: AtomicU32::new(0),
            }),
            commands: OnceLock::new(),
        }
    }

    /// Current lifecycle state.
    pub fn state(&self) -> ServiceState {
        *self.shared.state_tx.borrow()
    }

    /// Subscribe to state transitions.
    pub fn subscribe(&self) -> watch::Receiver<ServiceState> {
        self.shared.state_rx.clone()
    }

    pub fn spec(&self) -> &WorkerSpec {
        &self.shared.spec
    }

    /// Path to the model this supervisor serves.
    pub fn model_path(&self) -> &std::path::Path {
        &self.shared.spec.model_path
    }

    /// Last ≤50 captured log lines (kept when the breaker trips).
    pub fn last_logs(&self) -> Vec<String> {
        let logs = self.shared.logs.lock().expect("logs lock");
        logs.iter().cloned().collect()
    }

    /// Total unexpected-exit restarts since creation (not reset by deliberate stops).
    pub fn restart_total(&self) -> u32 {
        self.shared.restart_total.load(Ordering::SeqCst)
    }

    /// Where the current (or most recent) launch listens. Never waits for a
    /// start or a stop.
    pub async fn endpoint(&self) -> Option<Endpoint> {
        self.shared.view_tx.borrow().endpoint.clone()
    }

    /// The current worker pid, if one is running. Never waits for a start
    /// or a stop.
    pub async fn pid(&self) -> Option<u32> {
        self.shared.view_tx.borrow().pid
    }

    /// Record activity so the idle-unload timer restarts.
    pub fn touch(&self) {
        touch(&self.shared);
    }

    /// Mark a request as in flight until the guard is dropped. Take it
    /// before [`ensure_running`](Self::ensure_running), so an idle unload
    /// either sees it or has already begun and the start waits for it.
    pub fn activity(&self) -> ActivityGuard {
        self.shared.active.fetch_add(1, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        touch(&self.shared);
        ActivityGuard {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Lazy start: ensure the worker is running and healthy, starting it on
    /// demand. A call that arrives while a start or restart is under way
    /// joins it. Consults the memory gate before any spawn (refuses with a
    /// clear reason rather than thrashing). Returns where to reach it.
    ///
    /// Cancelling the call is safe: if every caller waiting on a first
    /// start gives up, that start is ended.
    pub async fn ensure_running(&self) -> Result<Endpoint, WorkerError> {
        self.touch();
        match self.state() {
            ServiceState::Degraded => return Err(WorkerError::Degraded),
            ServiceState::Healthy => {
                if let Some(endpoint) = self.shared.view_tx.borrow().endpoint.clone() {
                    return Ok(endpoint);
                }
            }
            _ => {}
        }
        let (answer, answered) = oneshot::channel();
        let mut waiting = Waiting {
            supervisor: self,
            armed: true,
        };
        self.send(Command::Start(answer));
        let result = answered.await.unwrap_or(Err(WorkerError::Stopped));
        waiting.armed = false;
        if result.is_ok() {
            self.touch();
        }
        result
    }

    /// Deliberate stop (also used by idle unload): SIGTERM to the process
    /// group, a grace period, then SIGKILL. Not counted as a crash. Returns
    /// once the worker is gone; a start under way is ended and its callers
    /// get [`WorkerError::Stopped`]. Overlapping stops all return together.
    pub async fn stop(&self) {
        let (answer, answered) = oneshot::channel();
        self.send(Command::Stop(answer));
        let _ = answered.await;
    }

    /// "Report and retry": clear the breaker window and return to Stopped so
    /// the next request can lazily start again.
    pub async fn reset(&self) {
        self.stop().await;
        self.shared.restarts.lock().expect("restarts lock").clear();
    }

    fn send(&self, command: Command) {
        let commands = self
            .commands
            .get_or_init(|| actor::spawn(Arc::clone(&self.shared)));
        // If the task is gone (its runtime ended), the answer channel closes
        // and the caller sees that.
        let _ = commands.send(command);
    }
}

/// Tells the actor when a caller stops waiting for a start.
struct Waiting<'a> {
    supervisor: &'a WorkerSupervisor,
    armed: bool,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.supervisor.send(Command::Abandoned);
        }
    }
}

impl Drop for WorkerSupervisor {
    fn drop(&mut self) {
        // Non-zero only while the worker is running and not yet reaped, so
        // the group id is still ours.
        let pgid = self.shared.pgid.swap(0, Ordering::SeqCst);
        process::kill_group_now(pgid);
    }
}

pub(crate) fn touch(shared: &Shared) {
    *shared.last_used.lock().expect("last_used lock") = shared.clock.now();
}

pub(crate) fn push_log(shared: &Shared, line: String) {
    let mut logs = shared.logs.lock().expect("logs lock");
    if logs.len() == LOG_RING_CAPACITY {
        logs.pop_front();
    }
    logs.push_back(line);
}
