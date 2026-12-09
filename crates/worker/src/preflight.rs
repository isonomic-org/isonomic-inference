// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! A check of the worker binary before a start asks the memory gate, and a
//! bounded way to run the binary once for it, such as to read its version.

use std::ffi::OsString;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::process::ExitStatus;
use std::sync::Arc;
use std::time::Duration;

use isonomic_inference_core::{timeout, Clock};
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::process;
use crate::spec::WorkerError;

/// What a [`Preflight`] check returns.
pub type PreflightFuture = Pin<Box<dyn Future<Output = Result<(), WorkerError>> + Send>>;

/// A check run before every start and restart asks the memory gate, with
/// the supervisor's clock. An error ends the start with that error; nothing
/// is admitted or launched.
pub type Preflight = Arc<dyn Fn(Arc<dyn Clock>) -> PreflightFuture + Send + Sync>;

/// Bytes kept of each output stream of [`run_once`]; the rest is read and
/// dropped.
pub const MAX_RUN_OUTPUT: usize = 64 * 1024;

/// What one run of the binary printed, and how it ended.
#[derive(Debug)]
pub struct RunOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Why [`run_once`] has no output.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("could not run it: {0}")]
    Spawn(std::io::Error),
    #[error("no answer within {0:?}")]
    TimedOut(Duration),
    #[error("could not read its output: {0}")]
    Io(std::io::Error),
}

/// Run `binary` with `args` once, to its end, the way a worker is started:
/// an environment of `env` only (nothing inherited; the caller passes the
/// allow-listed one), no input, its own process group with a guardian, so
/// nothing it starts outlives it or this process. It is given `limit` on
/// `clock`; then its whole group is killed. What it leaves in its group
/// once it exits is killed too.
pub async fn run_once(
    binary: &Path,
    args: &[OsString],
    env: &[(String, String)],
    clock: &dyn Clock,
    limit: Duration,
) -> Result<RunOutput, RunError> {
    let mut spawned = process::spawn_worker(binary, args, env).map_err(RunError::Spawn)?;
    let pid = spawned.pid;
    let stdout = spawned.child.stdout.take();
    let stderr = spawned.child.stderr.take();
    let child = &mut spawned.child;
    let run = async move {
        let (out, err, status) =
            tokio::join!(read_capped(stdout), read_capped(stderr), child.wait());
        Ok::<_, std::io::Error>(RunOutput {
            status: status?,
            stdout: out?,
            stderr: err?,
        })
    };
    let finished = timeout(clock, limit, run).await;
    // Whatever is left of the group goes: all of it after a time-out, and
    // anything the binary started and left behind after an exit.
    if finished.is_none() {
        process::kill_group_now(pid);
        let _ = spawned.child.wait().await;
    } else {
        process::reap_group(&mut spawned.guardian, pid);
    }
    match finished {
        None => Err(RunError::TimedOut(limit)),
        Some(result) => result.map_err(RunError::Io),
    }
}

/// Read a stream to its end, keeping the first [`MAX_RUN_OUTPUT`] bytes.
/// Reading on after the cap keeps the binary from blocking on a full pipe.
async fn read_capped<R: AsyncRead + Unpin>(reader: Option<R>) -> std::io::Result<Vec<u8>> {
    let mut kept = Vec::new();
    let Some(mut reader) = reader else {
        return Ok(kept);
    };
    let mut chunk = [0u8; 8192];
    loop {
        let n = reader.read(&mut chunk).await?;
        if n == 0 {
            return Ok(kept);
        }
        let room = MAX_RUN_OUTPUT.saturating_sub(kept.len());
        kept.extend_from_slice(&chunk[..n.min(room)]);
    }
}
