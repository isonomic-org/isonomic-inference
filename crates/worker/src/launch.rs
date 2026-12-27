// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! One launch of the worker process, its health probe and its log capture.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use isonomic_inference_core::{timeout, Reservation};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Child;

use crate::address::{self, WorkerAddress};
use crate::process::{self, Guardian};
use crate::spec::{ReadyLine, SecretMode, WorkerError};
use crate::supervisor::{push_log, Endpoint, Shared, MAX_LOG_LINE};

/// One launch of the worker.
pub(crate) struct Launch {
    pub child: Child,
    pub pid: u32,
    pub endpoint: Endpoint,
    pub guardian: Guardian,
    /// The memory admitted for this launch, held until it is healthy or ends.
    pub reservation: Option<Reservation>,
    /// Whether the worker has said it listens (always, when the spec asks
    /// for no such line).
    pub ready: Arc<AtomicBool>,
}

impl Launch {
    /// Whether the process has exited (`None` if that cannot be told).
    pub fn child_exited(&mut self) -> Option<bool> {
        self.child.try_wait().ok().map(|status| status.is_some())
    }
}

impl Drop for Launch {
    /// A launch is dropped once its worker is ended, so its socket file,
    /// if it has one, is no longer wanted.
    fn drop(&mut self) {
        address::remove_socket(&self.endpoint.addr);
    }
}

/// Start the worker: an address and a secret chosen for this launch,
/// an environment built from the allow-list, its own process group.
pub(crate) fn launch(
    shared: &Arc<Shared>,
    reservation: Reservation,
) -> Result<Launch, WorkerError> {
    let spec = &shared.spec;
    spec.validate()?;
    let addr = address::for_launch(&spec.listen, spec.port, &spec.name)?;
    let mut env = spec.env.clone();
    env.extend(spec.owned_env.iter().cloned());
    let api_key = match &spec.secret {
        SecretMode::PerLaunch { env_var } => {
            let key = process::new_secret()?;
            env.push((env_var.clone(), key.clone()));
            Some(key)
        }
        SecretMode::Disabled => None,
    };
    let args = spec.command_line(&addr);
    let mut spawned = match process::spawn_worker(&spec.binary_path, &args, &env) {
        Ok(spawned) => spawned,
        Err(err) => {
            address::remove_socket(&addr);
            return Err(WorkerError::Spawn(err));
        }
    };
    let pid = spawned.pid;
    // A socket has a fresh name at every launch in a folder only this user
    // can open, so no other user can answer on it: there is no line to wait
    // for. (Another program of the same user could, but it can also read
    // this user's files, secrets included.)
    let ready = Arc::new(AtomicBool::new(
        spec.ready_line.is_none() || addr.socket_path().is_some(),
    ));
    let listen = Listen {
        ready: Arc::clone(&ready),
        line: spec.ready_line.clone(),
        addr: addr.clone(),
    };
    if let Some(stdout) = spawned.child.stdout.take() {
        spawn_log_pump(Arc::clone(shared), stdout, "stdout", listen.clone());
    }
    if let Some(stderr) = spawned.child.stderr.take() {
        spawn_log_pump(Arc::clone(shared), stderr, "stderr", listen.clone());
    }
    push_log(
        shared,
        format!("spawned {} (pid {pid}) on {addr}", spec.name),
    );
    {
        let mut recorded = shared.recorded.lock().expect("recorded lock");
        recorded.launches = recorded.launches.saturating_add(1);
        recorded.launched_at = Some(shared.clock.now());
    }
    shared.pgid.store(pid, Ordering::SeqCst);
    Ok(Launch {
        child: spawned.child,
        pid,
        endpoint: Endpoint { addr, api_key },
        guardian: spawned.guardian,
        reservation: Some(reservation),
        ready,
    })
}

/// What a log pump looks for: the line that says the worker listens.
#[derive(Clone)]
struct Listen {
    ready: Arc<AtomicBool>,
    line: Option<ReadyLine>,
    addr: WorkerAddress,
}

impl Listen {
    fn see(&self, line: &str) {
        if let Some(accepts) = &self.line {
            if !self.ready.load(Ordering::SeqCst) && accepts(line, &self.addr) {
                self.ready.store(true, Ordering::SeqCst);
            }
        }
    }
}

/// One bounded health probe against `endpoint`.
pub(crate) async fn probe(shared: &Shared, endpoint: &Endpoint) -> bool {
    let attempt = shared.spec.probe.check(endpoint);
    timeout(shared.clock.as_ref(), shared.spec.probe_timeout, attempt)
        .await
        .unwrap_or(false)
}

/// Check the binary (the spec's preflight), then ask the memory gate
/// whether the model may be loaded now, and hold what it admitted until the
/// launch is healthy or ends. A binary that fails its check never reaches
/// the gate.
pub(crate) async fn admit(shared: &Shared) -> Result<Reservation, WorkerError> {
    if let Some(check) = &shared.spec.preflight {
        check(Arc::clone(&shared.clock)).await?;
    }
    // The whole model: every file of one split into several.
    let mut model_bytes = 0u64;
    for file in std::iter::once(&shared.spec.model_path).chain(&shared.spec.model_parts) {
        model_bytes = model_bytes.saturating_add(tokio::fs::metadata(file).await?.len());
    }
    shared.gate.reserve(model_bytes).map_err(|denial| {
        shared.recorded.lock().expect("recorded lock").last_refusal = Some(denial.clone());
        WorkerError::RamDenied(denial)
    })
}

fn spawn_log_pump<R>(shared: Arc<Shared>, reader: R, label: &'static str, listen: Listen)
where
    R: AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut reader = BufReader::new(reader);
        // Read to the end of the stream whatever it holds: a line that is not
        // UTF-8 is decoded lossily, and closing the pipe early would end the
        // worker with SIGPIPE on its next write.
        while let Some(line) = read_log_line(&mut reader).await {
            listen.see(&line);
            push_log(&shared, format!("[{label}] {line}"));
        }
    });
}

/// The next line, without its line ending, cut to [`MAX_LOG_LINE`] bytes and
/// then decoded lossily (a character cut in two becomes U+FFFD). `None` at the end of the stream or on a read
/// error.
pub(crate) async fn read_log_line<R>(reader: &mut BufReader<R>) -> Option<String>
where
    R: AsyncRead + Unpin,
{
    let mut line: Vec<u8> = Vec::new();
    let mut read_any = false;
    loop {
        let buf = match reader.fill_buf().await {
            Ok(buf) => buf,
            // A read error on a pipe does not clear by retrying; stopping
            // here avoids spinning on it.
            Err(_) => return None,
        };
        if buf.is_empty() {
            // End of the stream: a last line without a line ending counts.
            return read_any.then(|| decode(&line));
        }
        read_any = true;
        let (chunk, used, done) = match buf.iter().position(|&b| b == b'\n') {
            Some(at) => (&buf[..at], at + 1, true),
            None => (buf, buf.len(), false),
        };
        let room = MAX_LOG_LINE.saturating_sub(line.len());
        line.extend_from_slice(&chunk[..chunk.len().min(room)]);
        reader.consume(used);
        if done {
            return Some(decode(&line));
        }
    }
}

fn decode(line: &[u8]) -> String {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    String::from_utf8_lossy(line).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn lines(input: &[u8]) -> Vec<String> {
        let mut reader = BufReader::with_capacity(16, input);
        let mut out = Vec::new();
        while let Some(line) = read_log_line(&mut reader).await {
            out.push(line);
        }
        out
    }

    #[tokio::test]
    async fn lines_that_are_not_utf8_are_kept_and_reading_goes_on() {
        let got = lines(b"bad \xff byte\nafter\r\nlast").await;
        assert_eq!(got, ["bad \u{fffd} byte", "after", "last"]);
        assert!(lines(b"").await.is_empty());
        assert_eq!(lines(b"\n\n").await, ["", ""]);
    }

    #[tokio::test]
    async fn a_long_line_is_cut_and_the_next_one_is_whole() {
        let mut input = vec![b'x'; MAX_LOG_LINE * 3];
        input.extend_from_slice(b"\nnext\n");
        let got = lines(&input).await;
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].len(), MAX_LOG_LINE);
        assert_eq!(got[1], "next");
    }
}
