// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! How the audio.cpp server is started: one model, on a private socket.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use isonomic_worker::{HttpProbe, ListenOn, SecretMode, WorkerAddress, WorkerSpec};

/// The name in log lines.
pub const WORKER_NAME: &str = "audio-cpp";

/// The server's health path. It answers before a model is loaded.
pub const HEALTH_PATH: &str = "/health";

/// The id the one model is served under; every request names it.
pub const MODEL_ID: &str = "model";

/// The longest wait for one health answer: longer than the worker's
/// default, for a server whose job keeps every core busy.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// The longest wait for one answer by default: making a long piece of music
/// on the processor can take many minutes.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Arguments the supervisor owns. They may not appear in `extra_args`:
/// where to listen, what to load and how, every option that would open the
/// server to others (its web pages, cross-site access, other listeners),
/// let it fetch or install models, or load more than the one model, and
/// those that make it print and exit instead of serving. The server's only
/// short option is `-h`.
pub const RESERVED_ARGS: &[&str] = &[
    "--host",
    "--port",
    "--config",
    "--model",
    "--model-id",
    "--family",
    "--task",
    "--mode",
    "--backend",
    "--ui",
    "--no-ui",
    "--ui-management",
    "--models-root",
    "--model-spec-override",
    "--cors-origins",
    "--frontend-listener",
    "--frontend-option",
    "--parallel-jobs",
    "--max-loaded-models",
    "--idle-unload-ms",
    "--voice-dir",
    "--log-file",
    "--threads",
    "--help",
    "-h",
    "--version",
    "--list-devices",
];

/// Which kind of model the server runs, as audio.cpp names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// Kokoro: text to speech.
    Kokoro,
    /// ACE-Step: text and lyrics to music.
    AceStep,
}

impl Family {
    /// The `--family` value.
    pub fn name(self) -> &'static str {
        match self {
            Family::Kokoro => "kokoro_tts",
            Family::AceStep => "ace_step",
        }
    }

    /// The `--task` value.
    pub fn task(self) -> &'static str {
        match self {
            Family::Kokoro => "tts",
            Family::AceStep => "gen",
        }
    }

    /// Whether the model speaks text (`/v1/audio/speech`), rather than
    /// makes other sound (`/v1/tasks/run`).
    pub fn speaks(self) -> bool {
        matches!(self, Family::Kokoro)
    }
}

/// Where the server computes. audio.cpp's own default is CUDA, which no Mac
/// has, so the choice is always passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Cpu,
    Metal,
}

impl Backend {
    /// Metal on macOS, the processor elsewhere.
    pub fn for_this_machine() -> Self {
        if cfg!(target_os = "macos") {
            Backend::Metal
        } else {
            Backend::Cpu
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Backend::Cpu => "cpu",
            Backend::Metal => "metal",
        }
    }
}

/// One audio.cpp server and the one model it serves.
///
/// The server takes no secret, so it listens on a Unix socket in
/// `socket_dir`, which the supervisor keeps private. eSpeak, which Kokoro
/// reads text with, must be linked into the server (`AUDIOCPP_STATIC_ESPEAK`)
/// with its data file beside the binary; nothing here points it elsewhere.
#[derive(Debug, Clone)]
pub struct AudioConfig {
    pub binary_path: PathBuf,
    /// The model file: one GGUF holding every part the family needs.
    pub model_path: PathBuf,
    pub family: Family,
    pub socket_dir: PathBuf,
    pub backend: Backend,
    /// Computing threads; `None` leaves the server's default.
    pub threads: Option<u32>,
    /// Appended after the owned arguments; none of [`RESERVED_ARGS`].
    pub extra_args: Vec<String>,
    /// Idle unload timeout; `None` keeps the model loaded.
    pub idle_unload: Option<Duration>,
    /// The longest wait for one answer, from sending the request to the
    /// last byte. A request still waiting then fails, and the model can be
    /// unloaded again.
    pub request_timeout: Duration,
}

impl AudioConfig {
    /// Defaults for this machine: its backend, the server's thread count,
    /// unload after five minutes idle.
    pub fn new(
        binary_path: PathBuf,
        model_path: PathBuf,
        family: Family,
        socket_dir: PathBuf,
    ) -> Self {
        Self {
            binary_path,
            model_path,
            family,
            socket_dir,
            backend: Backend::for_this_machine(),
            threads: None,
            extra_args: Vec::new(),
            idle_unload: Some(Duration::from_secs(5 * 60)),
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
        }
    }

    /// The server command line for a launch on `addr`.
    pub fn server_args(&self, addr: &WorkerAddress) -> Vec<OsString> {
        let mut args = owned_args(
            addr,
            &self.model_path,
            self.family,
            self.backend,
            self.threads,
        );
        args.extend(self.extra_args.iter().map(OsString::from));
        args
    }

    /// This configuration as a worker spec.
    pub fn to_spec(&self) -> WorkerSpec {
        let (model, family, backend, threads) = (
            self.model_path.clone(),
            self.family,
            self.backend,
            self.threads,
        );
        let mut spec = WorkerSpec::new(
            WORKER_NAME,
            self.binary_path.clone(),
            self.model_path.clone(),
            move |addr| owned_args(addr, &model, family, backend, threads),
            HttpProbe::get(HEALTH_PATH),
        );
        spec.listen = ListenOn::UnixSocket {
            dir: self.socket_dir.clone(),
        };
        spec.secret = SecretMode::Disabled;
        spec.extra_args = self.extra_args.clone();
        spec.reserved_args = RESERVED_ARGS.iter().map(|a| a.to_string()).collect();
        spec.idle_unload = self.idle_unload;
        // The server answers its health path on a thread of its own, also
        // during a job, but a job may keep every core busy: a longer wait
        // keeps a slow answer from counting as a hung server.
        spec.probe_timeout = PROBE_TIMEOUT;
        spec
    }
}

fn owned_args(
    addr: &WorkerAddress,
    model: &Path,
    family: Family,
    backend: Backend,
    threads: Option<u32>,
) -> Vec<OsString> {
    // `unix:<path>` for a socket, as the server reads it; the port it would
    // otherwise take is ignored there.
    let mut args: Vec<OsString> = match addr {
        WorkerAddress::Tcp(addr) => vec![
            "--host".into(),
            addr.ip().to_string().into(),
            "--port".into(),
            addr.port().to_string().into(),
        ],
        WorkerAddress::Unix(path) => {
            // Built from the path's own bytes: text would change a name
            // that is not UTF-8.
            let mut host = OsString::from("unix:");
            host.push(path.as_os_str());
            vec!["--host".into(), host]
        }
    };
    args.extend([
        "--no-ui".into(),
        "--backend".into(),
        backend.name().into(),
        "--task".into(),
        family.task().into(),
        "--family".into(),
        family.name().into(),
        "--model".into(),
        model.as_os_str().to_owned(),
        "--model-id".into(),
        MODEL_ID.into(),
        "--max-loaded-models".into(),
        "1".into(),
    ]);
    if let Some(threads) = threads {
        args.extend(["--threads".into(), threads.to_string().into()]);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(args: Vec<OsString>) -> Vec<String> {
        args.into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    fn config(family: Family) -> AudioConfig {
        AudioConfig::new(
            PathBuf::from("/bin/audiocpp_server"),
            PathBuf::from("/models/m.gguf"),
            family,
            PathBuf::from("/run/me/sockets"),
        )
    }

    #[test]
    fn the_server_gets_its_socket_model_family_and_backend() {
        let mut cfg = config(Family::Kokoro);
        cfg.backend = Backend::Cpu;
        cfg.threads = Some(4);
        cfg.extra_args = vec!["--seed".into(), "1".into()];
        let addr = WorkerAddress::Unix(PathBuf::from("/run/me/sockets/a.sock"));
        let args = strings(cfg.server_args(&addr));
        assert_eq!(
            args,
            [
                "--host",
                "unix:/run/me/sockets/a.sock",
                "--no-ui",
                "--backend",
                "cpu",
                "--task",
                "tts",
                "--family",
                "kokoro_tts",
                "--model",
                "/models/m.gguf",
                "--model-id",
                "model",
                "--max-loaded-models",
                "1",
                "--threads",
                "4",
                "--seed",
                "1",
            ]
        );
        assert_eq!(strings((cfg.to_spec().args)(&addr)), args[..17]);
    }

    #[cfg(unix)]
    #[test]
    fn a_socket_path_that_is_not_text_is_passed_as_it_is() {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        let path = PathBuf::from(OsString::from_vec(b"/run/m\xe9/a.sock".to_vec()));
        let args = config(Family::Kokoro).server_args(&WorkerAddress::Unix(path));
        assert_eq!(args[1].as_bytes(), b"unix:/run/m\xe9/a.sock");
    }

    #[test]
    fn music_is_a_generation_task() {
        let args = strings(config(Family::AceStep).server_args(&WorkerAddress::Unix("/s".into())));
        let at = |flag: &str| args[args.iter().position(|a| a == flag).unwrap() + 1].clone();
        assert_eq!(at("--task"), "gen");
        assert_eq!(at("--family"), "ace_step");
        assert!(!Family::AceStep.speaks());
        assert!(Family::Kokoro.speaks());
    }

    #[test]
    fn the_spec_listens_on_a_private_socket_with_no_secret() {
        let spec = config(Family::Kokoro).to_spec();
        assert_eq!(
            spec.listen,
            ListenOn::UnixSocket {
                dir: PathBuf::from("/run/me/sockets")
            }
        );
        assert_eq!(spec.secret, SecretMode::Disabled);
        assert_eq!(spec.idle_unload, Some(Duration::from_secs(300)));
        assert_eq!(spec.probe_timeout, PROBE_TIMEOUT);
        assert!(spec.validate().is_ok());
    }

    #[test]
    fn owned_and_opening_arguments_are_refused_as_extras() {
        for arg in [
            "--host",
            "--ui",
            "--cors-origins=*",
            "--models_root",
            "--config",
            "--threads",
            "-h",
        ] {
            let mut cfg = config(Family::Kokoro);
            cfg.extra_args = vec![arg.to_string()];
            assert!(cfg.to_spec().validate().is_err(), "{arg} was let through");
        }
    }

    #[test]
    fn a_mac_computes_on_metal() {
        let expected = if cfg!(target_os = "macos") {
            "metal"
        } else {
            "cpu"
        };
        assert_eq!(Backend::for_this_machine().name(), expected);
    }
}
