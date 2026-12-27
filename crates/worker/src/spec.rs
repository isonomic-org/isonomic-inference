// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! What a worker is: its binary, its arguments, its health probe, and the
//! policy numbers that govern its lifecycle.

use std::ffi::OsString;
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use isonomic_inference_core::RamDenial;

use crate::address::{ListenOn, WorkerAddress};
use crate::health::probe_http_at;
use crate::preflight::Preflight;
use crate::process;
use crate::state::restart_backoff_secs;
use crate::supervisor::Endpoint;

/// Decides whether a running worker is ready to serve.
pub trait HealthProbe: Send + Sync + 'static {
    /// One attempt. The supervisor bounds how long it may take.
    fn check<'a>(
        &'a self,
        endpoint: &'a Endpoint,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>>;
}

/// Port check, then `GET <path>` expecting 200. The launch secret is sent as
/// a bearer token.
#[derive(Debug, Clone)]
pub struct HttpProbe {
    path: String,
    send_secret: bool,
}

impl HttpProbe {
    /// `GET {path}` without the launch secret. Use this when the worker
    /// answers its health path without one: the secret then only ever goes
    /// to a worker that has already answered as healthy.
    pub fn get(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            send_secret: false,
        }
    }

    /// `GET {path}` with the launch secret as a bearer token, for a worker
    /// whose health path requires it.
    pub fn get_with_secret(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            send_secret: true,
        }
    }
}

impl HealthProbe for HttpProbe {
    fn check<'a>(
        &'a self,
        endpoint: &'a Endpoint,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(probe_http_at(
            &endpoint.addr,
            &self.path,
            endpoint.api_key.as_deref().filter(|_| self.send_secret),
        ))
    }
}

/// Whether the worker is started with a secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretMode {
    /// A fresh random secret for every launch, handed to the worker in this
    /// environment variable (never on its command line).
    PerLaunch { env_var: String },
    /// No secret. Only for a worker that has no such option.
    Disabled,
}

type ArgsFn = dyn Fn(&WorkerAddress) -> Vec<OsString> + Send + Sync;

/// Whether a log line of the worker says it listens on the given address.
pub type ReadyLine = Arc<dyn Fn(&str, &WorkerAddress) -> bool + Send + Sync>;

/// Everything the supervisor needs to run one kind of worker. All timings
/// are injectable so the state machine is testable; [`WorkerSpec::new`] sets
/// the production values.
#[derive(Clone)]
pub struct WorkerSpec {
    /// Name used in log lines.
    pub name: String,
    /// Path to the worker binary. Supplied by the caller; this crate knows
    /// nothing about where binaries are bundled.
    pub binary_path: PathBuf,
    /// The model file the worker loads. Its size, with that of
    /// `model_parts`, is what the memory gate is asked about before every
    /// start.
    pub model_path: PathBuf,
    /// The other files of a model split into several, after `model_path`.
    /// The worker finds them itself; they count towards the load.
    pub model_parts: Vec<PathBuf>,
    /// The arguments the supervisor owns, for a launch on the given address.
    pub args: Arc<ArgsFn>,
    /// Extra arguments appended after the owned ones.
    pub extra_args: Vec<String>,
    /// Arguments that may not appear in `extra_args`.
    pub reserved_args: Vec<String>,
    pub probe: Arc<dyn HealthProbe>,
    pub secret: SecretMode,
    /// A check of the binary before every start and restart asks the
    /// memory gate, such as its build. `None`: no check.
    pub preflight: Option<Preflight>,
    /// When set, a start probe's healthy answer counts only once the worker
    /// has logged a line this accepts for its address: whatever answers on
    /// the port before that may be another process. A probe that sends the
    /// secret (`HttpProbe::get_with_secret`) still sends it before the line.
    /// Not waited for on a socket, which has a fresh name at every launch.
    pub ready_line: Option<ReadyLine>,
    /// Environment for the worker. Every name must be on `env_allow_list`.
    /// Nothing is inherited from this process.
    pub env: Vec<(String, String)>,
    pub env_allow_list: Vec<String>,
    /// Variables the supervisor sets itself on every launch, whatever the
    /// configuration says; `env` may not name them.
    pub owned_env: Vec<(String, String)>,
    /// A loopback port (the default) or a socket in a private folder.
    pub listen: ListenOn,
    /// `None` (production): a free loopback port is chosen at every launch.
    /// `Some` is a seam for tests, where a fake server already owns a port.
    pub port: Option<u16>,
    /// Idle unload timeout; `None` disables idle unload.
    pub idle_unload: Option<Duration>,
    /// How long to wait for the worker to become healthy after spawn.
    pub start_timeout: Duration,
    /// The first wait between health probes while starting (100 ms). Each
    /// wait after a failed start probe doubles, up to `probe_interval`.
    pub first_probe_interval: Duration,
    /// The longest wait between health probes while starting (5 s).
    pub probe_interval: Duration,
    /// Interval between health probes at steady state (30 s).
    pub steady_probe_interval: Duration,
    /// Per-probe timeout.
    pub probe_timeout: Duration,
    /// Grace between asking the worker to stop and killing it.
    pub stop_grace: Duration,
    /// Backoff schedule between restarts.
    pub backoff: fn(u32) -> Duration,
}

impl WorkerSpec {
    pub fn new(
        name: impl Into<String>,
        binary_path: PathBuf,
        model_path: PathBuf,
        args: impl Fn(&WorkerAddress) -> Vec<OsString> + Send + Sync + 'static,
        probe: impl HealthProbe,
    ) -> Self {
        Self {
            name: name.into(),
            binary_path,
            model_path,
            model_parts: Vec::new(),
            args: Arc::new(args),
            extra_args: Vec::new(),
            reserved_args: Vec::new(),
            probe: Arc::new(probe),
            secret: SecretMode::Disabled,
            preflight: None,
            ready_line: None,
            env: Vec::new(),
            env_allow_list: Vec::new(),
            owned_env: Vec::new(),
            listen: ListenOn::Loopback,
            port: None,
            idle_unload: Some(Duration::from_secs(5 * 60)),
            start_timeout: Duration::from_secs(120),
            first_probe_interval: Duration::from_millis(100),
            probe_interval: Duration::from_secs(5),
            steady_probe_interval: Duration::from_secs(30),
            probe_timeout: Duration::from_secs(2),
            stop_grace: Duration::from_secs(5),
            backoff: default_backoff,
        }
    }

    /// The full command line for a launch on `addr`.
    pub fn command_line(&self, addr: &WorkerAddress) -> Vec<OsString> {
        let mut args = (self.args)(addr);
        args.extend(self.extra_args.iter().map(OsString::from));
        args
    }

    /// Refuse a spec that would widen the worker's environment or take over
    /// an argument the supervisor owns.
    ///
    /// Also refuses to run any worker on a platform without a guardian
    /// (anything but Unix): there the worker would have no process group
    /// and could outlive this process.
    pub fn validate(&self) -> Result<(), WorkerError> {
        platform_check(process::GUARDIAN_SUPPORTED)?;
        let secret_var = match &self.secret {
            SecretMode::PerLaunch { env_var } => Some(env_var.as_str()),
            SecretMode::Disabled => None,
        };
        for (name, _) in &self.env {
            let owned = self.owned_env.iter().any(|(owned, _)| owned == name);
            if !self.env_allow_list.contains(name) || Some(name.as_str()) == secret_var || owned {
                return Err(WorkerError::EnvNotAllowed(name.clone()));
            }
        }
        for arg in &self.extra_args {
            let name = arg_name(arg);
            if self
                .reserved_args
                .iter()
                .any(|reserved| arg_name(reserved) == name)
            {
                return Err(WorkerError::ReservedArg(arg.clone()));
            }
        }
        Ok(())
    }
}

/// The name an argument is matched by: the part before any `=`, and for a
/// long argument (`--`) with `_` read as `-`, since a server may accept
/// either spelling.
fn arg_name(arg: &str) -> String {
    let name = arg.split('=').next().unwrap_or(arg);
    if name.starts_with("--") {
        name.replace('_', "-")
    } else {
        name.to_string()
    }
}

impl fmt::Debug for WorkerSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkerSpec")
            .field("name", &self.name)
            .field("binary_path", &self.binary_path)
            .field("model_path", &self.model_path)
            .field("extra_args", &self.extra_args)
            .field("secret", &self.secret)
            .field("preflight", &self.preflight.is_some())
            .field("ready_line", &self.ready_line.is_some())
            .field("listen", &self.listen)
            .field("port", &self.port)
            .field("idle_unload", &self.idle_unload)
            .finish_non_exhaustive()
    }
}

/// Refuse to start a worker where there is no guardian.
fn platform_check(has_guardian: bool) -> Result<(), WorkerError> {
    if has_guardian {
        Ok(())
    } else {
        Err(WorkerError::UnsupportedPlatform(std::env::consts::OS))
    }
}

fn default_backoff(attempt: u32) -> Duration {
    Duration::from_secs(restart_backoff_secs(attempt))
}

#[derive(Debug, thiserror::Error)]
pub enum WorkerError {
    #[error("memory gate refused start: {0}")]
    RamDenied(RamDenial),
    #[error("worker is degraded (circuit breaker tripped); see the worker's last log lines")]
    Degraded,
    #[error("worker exited during startup; see the worker's last log lines")]
    StartFailed,
    #[error("worker failed to become healthy within {0:?}")]
    StartTimeout(Duration),
    #[error("failed to spawn worker: {0}")]
    Spawn(std::io::Error),
    #[error("environment variable {0} is not on the worker allow-list")]
    EnvNotAllowed(String),
    #[error("argument {0} is set by the supervisor and cannot be overridden")]
    ReservedArg(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("worker was stopped before it became ready")]
    Stopped,
    #[error("worker binary is build {found}; at least build {minimum} is needed")]
    BuildTooOld { found: u32, minimum: u32 },
    #[error("could not read the worker binary's build: {0}")]
    BuildUnreadable(String),
    #[error("workers cannot be started on {0}: it has no guardian to end them with this process")]
    UnsupportedPlatform(&'static str),
}

impl WorkerError {
    /// A copy for each caller that waited on the same start. I/O errors keep
    /// their kind and message.
    pub(crate) fn duplicate(&self) -> WorkerError {
        let io = |err: &std::io::Error| std::io::Error::new(err.kind(), err.to_string());
        match self {
            WorkerError::RamDenied(denial) => WorkerError::RamDenied(denial.clone()),
            WorkerError::Degraded => WorkerError::Degraded,
            WorkerError::StartFailed => WorkerError::StartFailed,
            WorkerError::StartTimeout(limit) => WorkerError::StartTimeout(*limit),
            WorkerError::Spawn(err) => WorkerError::Spawn(io(err)),
            WorkerError::EnvNotAllowed(name) => WorkerError::EnvNotAllowed(name.clone()),
            WorkerError::ReservedArg(arg) => WorkerError::ReservedArg(arg.clone()),
            WorkerError::Io(err) => WorkerError::Io(io(err)),
            WorkerError::Stopped => WorkerError::Stopped,
            WorkerError::BuildTooOld { found, minimum } => WorkerError::BuildTooOld {
                found: *found,
                minimum: *minimum,
            },
            WorkerError::BuildUnreadable(why) => WorkerError::BuildUnreadable(why.clone()),
            WorkerError::UnsupportedPlatform(os) => WorkerError::UnsupportedPlatform(os),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use super::*;

    fn spec() -> WorkerSpec {
        WorkerSpec::new(
            "speech-worker",
            PathBuf::from("/bin/worker"),
            PathBuf::from("/models/m.bin"),
            |addr| vec!["--listen".into(), addr.to_string().into()],
            HttpProbe::get("/ready"),
        )
    }

    /// Answers one request with 200 and hands back what it was sent.
    async fn one_request() -> (SocketAddr, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 512];
            let n = sock.read(&mut buf).await.unwrap();
            let _ = sock
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
            String::from_utf8_lossy(&buf[..n]).to_string()
        });
        (addr, seen)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_probe_sends_the_secret_only_when_asked_to() {
        for (probe, sends) in [
            (HttpProbe::get("/ready"), false),
            (HttpProbe::get_with_secret("/ready"), true),
        ] {
            let (addr, seen) = one_request().await;
            let endpoint = Endpoint {
                addr: WorkerAddress::Tcp(addr),
                api_key: Some("s3cret".to_string()),
            };
            assert!(probe.check(&endpoint).await);
            let request = seen.await.unwrap();
            assert!(request.starts_with("GET /ready HTTP/1.1\r\n"));
            assert_eq!(request.contains("Authorization: Bearer s3cret"), sends);
        }
    }

    #[test]
    fn the_defaults_are_the_production_values() {
        let spec = spec();
        assert_eq!(spec.port, None);
        assert_eq!(spec.listen, ListenOn::Loopback);
        assert_eq!(spec.secret, SecretMode::Disabled);
        assert_eq!(spec.idle_unload, Some(Duration::from_secs(300)));
        assert_eq!(spec.first_probe_interval, Duration::from_millis(100));
        assert_eq!(spec.probe_interval, Duration::from_secs(5));
        assert_eq!(spec.steady_probe_interval, Duration::from_secs(30));
        assert_eq!((spec.backoff)(0), Duration::from_secs(1));
        assert_eq!((spec.backoff)(10), Duration::from_secs(60));
        assert!(spec.validate().is_ok());
        assert!(format!("{spec:?}").contains("speech-worker"));
    }

    #[test]
    fn owned_arguments_come_first_and_extra_arguments_last() {
        let mut spec = spec();
        spec.extra_args = vec!["--threads".to_string(), "4".to_string()];
        let addr: SocketAddr = "127.0.0.1:4100".parse().unwrap();
        let line: Vec<String> = spec
            .command_line(&WorkerAddress::Tcp(addr))
            .into_iter()
            .map(|a| a.to_string_lossy().to_string())
            .collect();
        assert_eq!(line, ["--listen", "127.0.0.1:4100", "--threads", "4"]);
    }

    #[test]
    fn a_variable_the_supervisor_sets_cannot_come_from_the_configuration() {
        let mut spec = spec();
        // Allow-listed, yet owned by the supervisor: still refused.
        spec.env_allow_list = vec!["SETTINGS".to_string()];
        spec.owned_env = vec![("SETTINGS".to_string(), "/dev/null".to_string())];
        spec.env = vec![("SETTINGS".to_string(), "/elsewhere".to_string())];
        assert!(matches!(
            spec.validate(),
            Err(WorkerError::EnvNotAllowed(ref n)) if n == "SETTINGS"
        ));
        spec.env.clear();
        assert!(spec.validate().is_ok());
    }

    #[test]
    fn the_environment_is_limited_to_the_allow_list() {
        let mut spec = spec();
        spec.secret = SecretMode::PerLaunch {
            env_var: "WORKER_KEY".to_string(),
        };
        spec.env_allow_list = vec!["TMPDIR".to_string(), "WORKER_KEY".to_string()];
        spec.env = vec![("TMPDIR".to_string(), "/tmp".to_string())];
        assert!(spec.validate().is_ok());
        // Off the list, or the secret's own variable: refused.
        for name in ["LD_PRELOAD", "PATH", "WORKER_KEY"] {
            spec.env = vec![(name.to_string(), "x".to_string())];
            match spec.validate() {
                Err(WorkerError::EnvNotAllowed(got)) => assert_eq!(got, name),
                other => panic!("expected EnvNotAllowed for {name}, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_platform_without_a_guardian_is_refused() {
        assert!(platform_check(true).is_ok());
        match platform_check(false) {
            Err(WorkerError::UnsupportedPlatform(os)) => assert_eq!(os, std::env::consts::OS),
            other => panic!("expected UnsupportedPlatform, got {other:?}"),
        }
        let err = WorkerError::UnsupportedPlatform("plan9");
        assert!(err.to_string().contains("plan9"));
        assert!(matches!(
            err.duplicate(),
            WorkerError::UnsupportedPlatform("plan9")
        ));
        // Linux and macOS have one.
        assert_eq!(process::GUARDIAN_SUPPORTED, cfg!(unix));
    }

    #[test]
    fn reserved_arguments_are_refused_in_either_spelling() {
        for arg in [
            "--listen",
            "--listen=0.0.0.0:1",
            "--listen_addr",
            "--listen-addr=x",
        ] {
            let mut spec = spec();
            spec.reserved_args = vec!["--listen".to_string(), "--listen-addr".to_string()];
            spec.extra_args = vec![arg.to_string()];
            assert!(matches!(spec.validate(), Err(WorkerError::ReservedArg(_))));
        }
        // Only long arguments read `_` as `-`.
        let mut spec = spec();
        spec.reserved_args = vec!["-a-b".to_string()];
        spec.extra_args = vec!["-a_b".to_string()];
        assert!(spec.validate().is_ok());
    }
}
