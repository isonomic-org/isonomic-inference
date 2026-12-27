// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The worker supervisor's public handle: lazy start, stop, state, logs and
//! the activity guard. The task that owns the worker is in `actor/`.

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{fence, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use isonomic_inference_core::{Clock, RamGate, ReplyTimings, SystemClock};
use tokio::sync::{mpsc, oneshot, watch, Notify};

use crate::actor::{self, Command};
use crate::address::WorkerAddress;
use crate::metrics::{Recorded, StateChange, StateReason, WorkerMetrics};
use crate::process;
use crate::spec::{WorkerError, WorkerSpec};
use crate::state::ServiceState;

/// How many log lines are retained (last 50).
pub const LOG_RING_CAPACITY: usize = 50;

/// The longest [`keep_loaded_for`](WorkerSupervisor::keep_loaded_for)
/// extension (a year); a longer one counts as this.
pub const LONGEST_KEEP_ALIVE: Duration = Duration::from_secs(365 * 24 * 3600);

/// The longest log line kept, in bytes; a longer one is cut at a character
/// boundary.
pub const MAX_LOG_LINE: usize = 4096;

/// Where a running worker can be reached, and the secret it expects.
#[derive(Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub addr: WorkerAddress,
    /// Sent as `Authorization: Bearer …` on every request. Changes with
    /// every launch.
    pub api_key: Option<String>,
}

impl Endpoint {
    /// `http://<address>` for a worker on a port. `None` for one on a
    /// socket, which no URL reaches: a client of such a worker connects to
    /// [`socket_path`](WorkerAddress::socket_path) itself.
    pub fn base_url(&self) -> Option<String> {
        self.addr.tcp().map(|addr| format!("http://{addr}"))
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
    /// The state with the reason it was entered, written with `state_tx`.
    pub change_tx: watch::Sender<StateChange>,
    /// Counts and timings for the snapshot.
    pub recorded: std::sync::Mutex<Recorded>,
    /// The current launch's pid and endpoint, written only by the actor.
    pub view_tx: watch::Sender<View>,
    pub logs: std::sync::Mutex<VecDeque<String>>,
    pub restarts: std::sync::Mutex<VecDeque<Instant>>,
    pub last_used: std::sync::Mutex<Instant>,
    pub restart_total: AtomicU32,
    /// Requests in flight. While any is, idle unload waits.
    pub active: AtomicUsize,
    /// Signalled when the last request in flight ends.
    pub drained: Notify,
    /// The longest pending keep-alive: no idle unload before it.
    pub keep_until: std::sync::Mutex<Option<Instant>>,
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
        if self.shared.active.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.shared.drained.notify_one();
        }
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
        let (change_tx, _) = watch::channel(StateChange {
            state: ServiceState::Stopped,
            reason: StateReason::Created,
        });
        let now = clock.now();
        Self {
            shared: Arc::new(Shared {
                spec,
                gate,
                clock,
                state_tx,
                state_rx,
                change_tx,
                recorded: std::sync::Mutex::new(Recorded::default()),
                view_tx,
                logs: std::sync::Mutex::new(VecDeque::with_capacity(LOG_RING_CAPACITY)),
                restarts: std::sync::Mutex::new(VecDeque::new()),
                last_used: std::sync::Mutex::new(now),
                restart_total: AtomicU32::new(0),
                active: AtomicUsize::new(0),
                drained: Notify::new(),
                keep_until: std::sync::Mutex::new(None),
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

    /// Subscribe to state transitions with the reason for each. The change
    /// is published just before [`state`](Self::state) moves, so a caller
    /// woken here may briefly read the previous state there; the change
    /// itself and [`metrics`](Self::metrics) agree.
    pub fn subscribe_changes(&self) -> watch::Receiver<StateChange> {
        self.shared.change_tx.subscribe()
    }

    /// A snapshot of the worker: state and reason, launches, restarts, the
    /// last load time, exit and refusal, and the time since last activity.
    pub fn metrics(&self) -> WorkerMetrics {
        let change = *self.shared.change_tx.borrow();
        let now = self.shared.clock.now();
        let last_used = *self.shared.last_used.lock().expect("last_used lock");
        let recorded = self.shared.recorded.lock().expect("recorded lock");
        WorkerMetrics {
            state: change.state,
            reason: change.reason,
            launches: recorded.launches,
            restarts: self.restart_total(),
            last_load: recorded.last_load,
            last_exit: recorded.last_exit,
            last_refusal: recorded.last_refusal.clone(),
            since_activity: now.saturating_duration_since(last_used),
            last_first_chunk: recorded.last_first_chunk,
            last_reply: recorded.last_reply,
        }
    }

    /// Requests in flight now, the caller's own guard included.
    pub fn in_flight(&self) -> usize {
        self.shared.active.load(Ordering::SeqCst)
    }

    /// The clock every wait about this worker goes through.
    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.shared.clock
    }

    /// The supervisor's clock. A caller that times a request against the
    /// worker reads it here, so its timings move with the clock tests move.
    pub fn now(&self) -> Instant {
        self.shared.clock.now()
    }

    /// Record that a request sent at `sent_at` (from [`now`](Self::now)) got
    /// its first streamed chunk now. Returns the time it took.
    pub fn record_first_chunk(&self, sent_at: Instant) -> Duration {
        let took = self.shared.clock.now().saturating_duration_since(sent_at);
        self.shared
            .recorded
            .lock()
            .expect("recorded lock")
            .last_first_chunk = Some(took);
        took
    }

    /// Record what the server says its last finished reply cost.
    pub fn record_reply(&self, timings: ReplyTimings) {
        let mut recorded = self.shared.recorded.lock().expect("recorded lock");
        recorded.last_reply = Some(timings);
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
        *self.shared.keep_until.lock().expect("keep_until lock") = None;
        let (answer, answered) = oneshot::channel();
        self.send(Command::Stop(answer));
        let _ = answered.await;
    }

    /// Keep the worker loaded for at least `duration` from now: idle unload
    /// waits for both its own timeout and the longest extension asked for,
    /// whichever ends later. A shorter extension never shortens a longer
    /// one. It holds across restarts; [`unload`](Self::unload) and
    /// [`stop`](Self::stop) drop it. Does not start the worker. A duration
    /// longer than [`LONGEST_KEEP_ALIVE`] counts as that. Like
    /// [`touch`](Self::touch), an extension asked just as an idle unload
    /// has been decided does not call it off.
    pub fn keep_loaded_for(&self, duration: Duration) {
        let now = self.shared.clock.now();
        let Some(until) = now.checked_add(duration.min(LONGEST_KEEP_ALIVE)) else {
            return;
        };
        let mut keep = self.shared.keep_until.lock().expect("keep_until lock");
        if keep.is_none_or(|current| current < until) {
            *keep = Some(until);
        }
    }

    /// Free the worker's memory now, without waiting for the idle timeout:
    /// stop it once no request is in flight (no [`ActivityGuard`] is held).
    /// A request that starts meanwhile keeps it loaded until it ends.
    /// Returns once the worker is gone, or at once if it is not running.
    /// Pending [`keep_loaded_for`](Self::keep_loaded_for) extensions are
    /// dropped. The next request starts the worker again. Cancelling the
    /// call does not cancel the unload: it still happens once the last
    /// request ends.
    pub async fn unload(&self) {
        *self.shared.keep_until.lock().expect("keep_until lock") = None;
        let (answer, answered) = oneshot::channel();
        self.send(Command::Unload(answer));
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

pub(crate) fn push_log(shared: &Shared, mut line: String) {
    if line.len() > MAX_LOG_LINE {
        let mut end = MAX_LOG_LINE;
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        line.truncate(end);
    }
    let mut logs = shared.logs.lock().expect("logs lock");
    if logs.len() == LOG_RING_CAPACITY {
        logs.pop_front();
    }
    logs.push_back(line);
}
