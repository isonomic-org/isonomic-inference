// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! What the supervisor reports about its worker besides the state: why the
//! state last changed, and counts and timings measured on its clock. The
//! engine reads the snapshot; nothing is exported from here.

use std::process::ExitStatus;
use std::time::{Duration, Instant};

use isonomic_inference_core::{RamDenial, ReplyTimings};

use crate::state::ServiceState;

/// Why the state last changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateReason {
    /// Nothing has happened yet.
    Created,
    /// A request asked for the worker and it was not running.
    LazyStart,
    /// The worker answered its health probe, or was kept because a request
    /// began just as it was to be unloaded.
    Ready,
    /// The worker exited without being asked to.
    Crash,
    /// The worker stopped answering its health probe and was killed.
    Hung,
    /// The worker was not used for the idle timeout.
    Idle,
    /// A caller stopped the worker, or every caller gave up on its start.
    Stop,
    /// A caller asked to unload the worker once no request was in flight.
    Unload,
    /// The memory gate refused a start or a restart.
    Gate,
    /// A first start failed (the worker exited before it was healthy, timed
    /// out or could not be spawned), or a restart timed out or could not be
    /// spawned. A restart that exits before it is healthy is a crash.
    StartFailed,
    /// More than five restarts in ten minutes.
    Breaker,
}

impl StateReason {
    /// Stable string form.
    pub fn as_str(&self) -> &'static str {
        match self {
            StateReason::Created => "created",
            StateReason::LazyStart => "lazy_start",
            StateReason::Ready => "ready",
            StateReason::Crash => "crash",
            StateReason::Hung => "hung",
            StateReason::Idle => "idle",
            StateReason::Stop => "stop",
            StateReason::Unload => "unload",
            StateReason::Gate => "gate",
            StateReason::StartFailed => "start_failed",
            StateReason::Breaker => "breaker",
        }
    }
}

/// A state and why the supervisor entered it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateChange {
    pub state: ServiceState,
    pub reason: StateReason,
}

/// A snapshot of one supervised worker. Durations are on the supervisor's
/// clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerMetrics {
    pub state: ServiceState,
    /// Why the state last changed.
    pub reason: StateReason,
    /// Worker processes spawned: first starts, restarts and launches again
    /// on a new port.
    pub launches: u32,
    /// Crash restarts, as [`restart_total`](crate::WorkerSupervisor::restart_total).
    pub restarts: u32,
    /// From spawn to the first passing probe, for the last launch that
    /// became healthy.
    pub last_load: Option<Duration>,
    /// How the last worker process ended.
    pub last_exit: Option<ExitStatus>,
    /// The memory gate's last refusal.
    pub last_refusal: Option<RamDenial>,
    /// Time since the last activity: a request started or ended, a streamed
    /// chunk, or `touch`.
    pub since_activity: Duration,
    /// From a chat request being sent to its first streamed chunk, for the
    /// request whose first chunk arrived last (recorded by the provider).
    /// With overlapping requests that need not be the last one sent.
    pub last_first_chunk: Option<Duration>,
    /// What the last chat reply that ran to its end cost, as the server
    /// reports it: prompt tokens reused and read, tokens written, and the
    /// time each took. `None` until a server that reports it has answered.
    pub last_reply: Option<ReplyTimings>,
}

/// What the actor and the provider record between snapshots.
#[derive(Debug, Default)]
pub(crate) struct Recorded {
    pub launches: u32,
    /// When the current launch was spawned.
    pub launched_at: Option<Instant>,
    pub last_load: Option<Duration>,
    pub last_exit: Option<ExitStatus>,
    pub last_refusal: Option<RamDenial>,
    pub last_first_chunk: Option<Duration>,
    pub last_reply: Option<ReplyTimings>,
}
