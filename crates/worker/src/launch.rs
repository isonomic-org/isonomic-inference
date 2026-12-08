// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! One launch of the worker process, its health probe and its log capture.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use isonomic_inference_core::timeout;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Child;

use crate::process::{self, Guardian};
use crate::spec::{SecretMode, WorkerError};
use crate::supervisor::{push_log, Endpoint, Shared};

/// One launch of the worker.
pub(crate) struct Launch {
    pub child: Child,
    pub pid: u32,
    pub endpoint: Endpoint,
    pub guardian: Guardian,
}

impl Launch {
    /// Whether the process has exited (`None` if that cannot be told).
    pub fn child_exited(&mut self) -> Option<bool> {
        self.child.try_wait().ok().map(|status| status.is_some())
    }
}

/// Start the worker: a loopback address and a secret chosen for this launch,
/// an environment built from the allow-list, its own process group.
pub(crate) fn launch(shared: &Arc<Shared>) -> Result<Launch, WorkerError> {
    let spec = &shared.spec;
    spec.validate()?;
    let addr = process::alloc_loopback_addr(spec.port)?;
    let mut env = spec.env.clone();
    let api_key = match &spec.secret {
        SecretMode::PerLaunch { env_var } => {
            let key = process::new_secret()?;
            env.push((env_var.clone(), key.clone()));
            Some(key)
        }
        SecretMode::Disabled => None,
    };
    let args = spec.command_line(addr);
    let mut spawned =
        process::spawn_worker(&spec.binary_path, &args, &env).map_err(WorkerError::Spawn)?;
    let pid = spawned.pid;
    if let Some(stdout) = spawned.child.stdout.take() {
        spawn_log_pump(Arc::clone(shared), stdout, "stdout");
    }
    if let Some(stderr) = spawned.child.stderr.take() {
        spawn_log_pump(Arc::clone(shared), stderr, "stderr");
    }
    push_log(
        shared,
        format!("spawned {} (pid {pid}) on {addr}", spec.name),
    );
    shared.pgid.store(pid, Ordering::SeqCst);
    Ok(Launch {
        child: spawned.child,
        pid,
        endpoint: Endpoint { addr, api_key },
        guardian: spawned.guardian,
    })
}

/// One bounded health probe against `endpoint`.
pub(crate) async fn probe(shared: &Shared, endpoint: &Endpoint) -> bool {
    let attempt = shared.spec.probe.check(endpoint);
    timeout(shared.clock.as_ref(), shared.spec.probe_timeout, attempt)
        .await
        .unwrap_or(false)
}

/// Ask the memory gate whether the model may be loaded now.
pub(crate) async fn admit(shared: &Shared) -> Result<(), WorkerError> {
    let model_bytes = tokio::fs::metadata(&shared.spec.model_path).await?.len();
    shared
        .gate
        .admit(model_bytes)
        .map_err(WorkerError::RamDenied)
}

fn spawn_log_pump<R>(shared: Arc<Shared>, reader: R, label: &'static str)
where
    R: AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            push_log(&shared, format!("[{label}] {line}"));
        }
    });
}
