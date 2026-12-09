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
/// an environment of `env` only (nothing inherited). This does not check
/// `env`: the caller passes one already checked against its allow-list, as
/// a start does with [`WorkerSpec::validate`](crate::WorkerSpec::validate).
/// No input, its own process group with a guardian, so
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
    if !process::GUARDIAN_SUPPORTED {
        let why = format!("no guardian on {}", std::env::consts::OS);
        return Err(RunError::Spawn(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            why,
        )));
    }
    let mut run = Group(process::spawn_worker(binary, args, env).map_err(RunError::Spawn)?);
    let stdout = run.0.child.stdout.take();
    let stderr = run.0.child.stderr.take();
    let process::Spawned {
        child,
        pid,
        guardian,
    } = &mut run.0;
    let finished = timeout(clock, limit, async move {
        // Once the binary has exited, what it left in its group goes, so a
        // leftover holding the output pipes open cannot keep the run going.
        let exited = async {
            let status = child.wait().await;
            process::reap_group(guardian, *pid);
            status
        };
        let (out, err, status) = tokio::join!(read_capped(stdout), read_capped(stderr), exited);
        Ok::<_, std::io::Error>(RunOutput {
            status: status?,
            stdout: out?,
            stderr: err?,
        })
    })
    .await;
    match finished {
        None => {
            run.kill();
            // The binary itself, even if its guardian is already gone (and
            // with it the right to signal the group): a child not yet
            // reaped is still this one, so the wait below ends.
            let _ = run.0.child.start_kill();
            let _ = run.0.child.wait().await;
            Err(RunError::TimedOut(limit))
        }
        Some(result) => result.map_err(RunError::Io),
    }
}

/// One run's process group. Whatever is left of it is killed when the run
/// ends, however it ends: all of it after a time-out, what the binary
/// started and left behind after an exit, and everything if the caller
/// stops waiting. Only while the guardian lives, so the group id is still
/// this run's.
struct Group(process::Spawned);

impl Group {
    fn kill(&mut self) {
        process::reap_group(&mut self.0.guardian, self.0.pid);
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.kill();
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
