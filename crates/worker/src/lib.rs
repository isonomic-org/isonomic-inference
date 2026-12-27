// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Lifecycle of a model worker process.
//!
//! Spec: docs/spec-worker.md. Status and deviations: docs/status.md.
//!
//! A worker is an external program that serves one model. This crate starts
//! it lazily on the first request, probes it until healthy, probes it again
//! at steady state, restarts it with backoff when it crashes, unloads it
//! when idle, and refuses to start it when the memory gate says no. The
//! worker listens on loopback only, with a port and a secret chosen at each
//! launch, an environment built from an allow-list, and a process group that
//! dies with this process.
//!
//! What differs between kinds of worker is a [`WorkerSpec`]: the binary, its
//! arguments and its health probe. `isonomic-llama` is the first user.

mod actor;
mod address;
mod health;
mod launch;
mod metrics;
mod preflight;
mod process;
mod spec;
mod state;
mod supervisor;

pub use actor::{BREAKER_WINDOW, MAX_PORT_RETRIES};
#[cfg(unix)]
pub use address::private_dir;
pub use address::{ListenOn, WorkerAddress, MAX_SOCKET_PATH};
pub use health::{probe_http, probe_http_at};
pub use metrics::{StateChange, StateReason, WorkerMetrics};
pub use preflight::{run_once, Preflight, PreflightFuture, RunError, RunOutput, MAX_RUN_OUTPUT};
pub use spec::{HealthProbe, HttpProbe, ReadyLine, SecretMode, WorkerError, WorkerSpec};
pub use state::{restart_backoff_secs, should_trip_breaker, ServiceState};
pub use supervisor::{
    ActivityGuard, Endpoint, WorkerSupervisor, LOG_RING_CAPACITY, LONGEST_KEEP_ALIVE, MAX_LOG_LINE,
};
