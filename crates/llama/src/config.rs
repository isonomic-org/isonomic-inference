// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Configuration for the llama.cpp server worker, and its translation into
//! a worker spec.

use std::ffi::OsString;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::build::{self, DEFAULT_VERSION_TIMEOUT};
use crate::reserved::RESERVED_ARGS;
use crate::tuning::LaunchTuning;
use isonomic_worker::{
    restart_backoff_secs, HttpProbe, SecretMode, WorkerAddress, WorkerError, WorkerSpec,
};

/// Name of the worker in log lines.
pub const WORKER_NAME: &str = "llama-server";

/// The server's health endpoint. It answers 503 while the model is loading
/// and 200 once it is ready, and is public even when an API key is set.
pub const HEALTH_PATH: &str = "/health";

/// Environment variable the llama.cpp server reads its API key from. Passing
/// the key this way keeps it out of the process list.
pub const API_KEY_ENV: &str = "LLAMA_API_KEY";

/// The variable that tells the server where to look for its settings file.
/// The supervisor sets it itself; see [`LlamaConfig::to_spec`].
pub const SETTINGS_DIR_ENV: &str = "XDG_CONFIG_HOME";

/// The only environment variables a worker may be started with. The worker's
/// environment is built from this list; nothing is inherited from the parent
/// process. Values come from [`LlamaConfig::env`]. The API key is not on it:
/// only the supervisor sets it, with the secret it chose for the launch, so
/// a configuration can never supply one, with or without a secret.
pub const ENV_ALLOW_LIST: &[&str] = &["HOME", "TMPDIR", "LANG"];

/// Default context window per launch, in tokens. The server's own default is
/// the model's full trained context, which for recent models (262K for
/// Qwen3.5) costs minutes of load time and gigabytes of memory on a laptop.
/// The engine sets the real value per hardware profile.
pub const DEFAULT_CONTEXT_SIZE: u32 = 8192;

/// Whether the model may think before it answers.
///
/// This is the launch default. A request can override it per call
/// (`ChatRequest::reasoning`, sent as the chat template's `enable_thinking`),
/// except where the provider's policy keeps it off, as on Intel Macs. Off by
/// default, because reasoning delays the answer and small models on slow
/// machines can spend the whole reply on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Reasoning {
    #[default]
    Off,
    On,
    /// Let the server decide from the model's chat template.
    Auto,
}

impl Reasoning {
    fn as_arg(self) -> &'static str {
        match self {
            Reasoning::Off => "off",
            Reasoning::On => "on",
            Reasoning::Auto => "auto",
        }
    }
}

/// What one server instance is started to do. The llama.cpp server restricts
/// an instance to embeddings when started with `--embeddings`, and refuses
/// embeddings otherwise, so chat and embeddings need separate instances. A
/// reranking instance (`--reranking`) scores passages against a query, with
/// a model made for it, and does nothing else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ServerMode {
    #[default]
    Chat,
    Embedding,
    Rerank,
}

/// How an embedding launch pools the model's token vectors into one vector
/// per input (`--pooling`). Unset, the server uses the pooling the model
/// file declares. The embeddings route the provider uses serves pooled
/// vectors only, so there is no "none" here; reranking ("rank") is its own
/// mode, [`ServerMode::Rerank`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pooling {
    /// The average of all token vectors.
    Mean,
    /// The vector of the first (classification) token.
    Cls,
    /// The vector of the last token.
    Last,
}

impl Pooling {
    fn as_arg(self) -> &'static str {
        match self {
            Pooling::Mean => "mean",
            Pooling::Cls => "cls",
            Pooling::Last => "last",
        }
    }
}

/// Whether the server is started with a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ApiKeyMode {
    /// A fresh random secret for every launch, sent on every request.
    #[default]
    PerLaunch,
    /// No secret. Only for a server build without an API key option.
    Disabled,
}

/// Configuration for the llama.cpp server worker. All timings are injectable
/// so the state machine is testable; the defaults are the production values.
#[derive(Debug, Clone)]
pub struct LlamaConfig {
    /// Path to the model server binary. Supplied by the caller; this crate
    /// knows nothing about where binaries are bundled.
    pub binary_path: PathBuf,
    /// Path to the GGUF model to serve. For a model split into several
    /// files, the first one; the server finds the others next to it by
    /// their names (see [`LlamaConfig::for_model_files`]).
    pub model_path: PathBuf,
    /// The other files of a split model, after `model_path`: the memory
    /// gate is asked about all of them.
    pub model_parts: Vec<PathBuf>,
    /// What this instance is for.
    pub mode: ServerMode,
    /// Context window per launch, in tokens (`-c`).
    pub context_size: u32,
    /// Request slots (`-np`). One person uses a desktop at a time, and every
    /// slot reserves its own share of memory.
    pub parallel: u32,
    /// Thinking before answering, for chat launches (`-rea`).
    pub reasoning: Reasoning,
    /// GPU layers, threads, batch sizes, set-aside conversations and memory
    /// locking. Unset by default: the server's own defaults apply and
    /// nothing is sent, except that an embedding or reranking launch always
    /// gets batch sizes that take a whole input.
    pub tuning: LaunchTuning,
    /// Pooling for embedding launches (`--pooling`); `None` keeps the
    /// model's own. Ignored for chat and reranking launches.
    pub pooling: Option<Pooling>,
    /// `None` (production): a free loopback port is chosen at every launch.
    /// `Some` is a seam for tests, where a fake server already owns a port.
    pub port: Option<u16>,
    pub api_key: ApiKeyMode,
    /// Idle unload timeout; `None` disables idle unload.
    pub idle_unload: Option<Duration>,
    /// How long to wait for the server to become healthy after spawn.
    pub start_timeout: Duration,
    /// The longest wait between health probes while starting (5 s). The
    /// waits start at 100 ms and double up to it.
    pub probe_interval: Duration,
    /// Interval between health probes at steady state (30 s).
    pub steady_probe_interval: Duration,
    /// Per-probe timeout.
    pub probe_timeout: Duration,
    /// Grace between asking the worker to stop and killing it.
    pub stop_grace: Duration,
    /// Backoff schedule between restarts.
    pub backoff: fn(u32) -> Duration,
    /// Extra args appended to the server command line. Reserved arguments
    /// (host, port, model, API key, mode) are refused.
    pub extra_args: Vec<String>,
    /// Environment for the worker. Every name must be on [`ENV_ALLOW_LIST`].
    pub env: Vec<(String, String)>,
    /// The oldest server build a start accepts. `Some`: before the first
    /// start asks the memory gate, the binary's build is read from its
    /// version output, and an older or unreadable build fails the start
    /// with `BuildTooOld` or `BuildUnreadable`. `None` (default): no check.
    /// [`TESTED_BUILD`](crate::TESTED_BUILD) is the build this crate was
    /// checked against.
    pub minimum_build: Option<u32>,
    /// A healthy answer counts only after the server logs
    /// `listening on http://<its address>`, so another process that took
    /// the port first is not taken for it. On by default; while on,
    /// `extra_args` may not turn the server's log off or down.
    pub wait_for_listening_line: bool,
    /// How long the binary has to print its version for that check.
    pub version_timeout: Duration,
}

impl LlamaConfig {
    pub fn new(binary_path: PathBuf, model_path: PathBuf) -> Self {
        Self {
            binary_path,
            model_path,
            model_parts: Vec::new(),
            mode: ServerMode::Chat,
            context_size: DEFAULT_CONTEXT_SIZE,
            parallel: 1,
            reasoning: Reasoning::Off,
            tuning: LaunchTuning::default(),
            pooling: None,
            port: None,
            api_key: ApiKeyMode::PerLaunch,
            idle_unload: Some(Duration::from_secs(5 * 60)),
            start_timeout: Duration::from_secs(120),
            probe_interval: Duration::from_secs(5),
            steady_probe_interval: Duration::from_secs(30),
            probe_timeout: Duration::from_secs(2),
            stop_grace: Duration::from_secs(5),
            backoff: default_backoff,
            extra_args: Vec::new(),
            env: Vec::new(),
            minimum_build: None,
            wait_for_listening_line: true,
            version_timeout: DEFAULT_VERSION_TIMEOUT,
        }
    }

    /// [`LlamaConfig::new`] for a model given as all of its files in order,
    /// as the model library returns them: the server is pointed at the
    /// first, and the memory gate is asked about all. `None` when there is
    /// no file.
    pub fn for_model_files(binary_path: PathBuf, files: &[PathBuf]) -> Option<Self> {
        let (first, rest) = files.split_first()?;
        let mut config = Self::new(binary_path, first.clone());
        config.model_parts = rest.to_vec();
        Some(config)
    }

    /// The server command line for a launch on `addr`.
    pub fn server_args(&self, addr: &WorkerAddress) -> Vec<OsString> {
        let mut args = owned_args(addr, &self.model_path, &self.server_options());
        args.extend(self.extra_args.iter().map(OsString::from));
        args
    }

    /// This configuration as a worker spec.
    pub fn to_spec(&self) -> WorkerSpec {
        let model = self.model_path.clone();
        let options = self.server_options();
        let mut spec = WorkerSpec::new(
            WORKER_NAME,
            self.binary_path.clone(),
            self.model_path.clone(),
            move |addr| owned_args(addr, &model, &options),
            HttpProbe::get(HEALTH_PATH),
        );
        spec.model_parts = self.model_parts.clone();
        spec.extra_args = self.extra_args.clone();
        spec.reserved_args = RESERVED_ARGS.iter().map(|a| a.to_string()).collect();
        spec.secret = match self.api_key {
            ApiKeyMode::PerLaunch => SecretMode::PerLaunch {
                env_var: API_KEY_ENV.to_string(),
            },
            ApiKeyMode::Disabled => SecretMode::Disabled,
        };
        spec.preflight = build::preflight(self);
        if self.wait_for_listening_line {
            spec.ready_line = Some(std::sync::Arc::new(says_it_listens));
            // These would keep the line from being logged.
            let quiet = crate::reserved::LOG_SILENCING_ARGS.iter();
            spec.reserved_args.extend(quiet.map(|a| a.to_string()));
        }
        spec.env = self.env.clone();
        spec.env_allow_list = ENV_ALLOW_LIST.iter().map(|n| n.to_string()).collect();
        // The server reads settings from a file under this directory; one
        // under `/dev/null` can never exist, so it reads none of them and
        // runs with the command line it is given.
        spec.owned_env = vec![(SETTINGS_DIR_ENV.to_string(), "/dev/null".to_string())];
        spec.port = self.port;
        spec.idle_unload = self.idle_unload;
        spec.start_timeout = self.start_timeout;
        spec.probe_interval = self.probe_interval;
        spec.steady_probe_interval = self.steady_probe_interval;
        spec.probe_timeout = self.probe_timeout;
        spec.stop_grace = self.stop_grace;
        spec.backoff = self.backoff;
        spec
    }

    /// Refuse a configuration that would widen the worker's environment or
    /// take over an argument the supervisor owns.
    pub fn validate(&self) -> Result<(), WorkerError> {
        self.to_spec().validate()
    }
}

/// The settings the supervisor owns besides where to listen and what to load.
#[derive(Debug, Clone, Copy)]
struct ServerOptions {
    mode: ServerMode,
    context_size: u32,
    parallel: u32,
    reasoning: Reasoning,
    tuning: LaunchTuning,
    pooling: Option<Pooling>,
}

impl ServerOptions {
    /// The tuning as this mode sends it. Embedding and reranking read each
    /// input in one step, so both batch sizes are the context one slot has
    /// unless set: at the server's defaults an input over 512 tokens is
    /// refused, and raising the physical size alone stops at 2,048. They
    /// keep no conversations, so nothing is said about setting those aside.
    fn launch_tuning(&self) -> LaunchTuning {
        let mut tuning = self.tuning;
        if self.mode != ServerMode::Chat {
            let whole = NonZeroU32::new(self.context_size / self.parallel.max(1));
            tuning.micro_batch = tuning.micro_batch.or(tuning.batch_size).or(whole);
            tuning.batch_size = tuning.batch_size.or(tuning.micro_batch);
            tuning.prompt_cache_mib = None;
        }
        tuning
    }
}

impl LlamaConfig {
    /// The tokens a launch of this configuration reads in one step, for its
    /// memory estimate; `None` is the server's default.
    pub fn micro_batch(&self) -> Option<NonZeroU32> {
        self.server_options().launch_tuning().micro_batch
    }

    fn server_options(&self) -> ServerOptions {
        ServerOptions {
            mode: self.mode,
            context_size: self.context_size,
            parallel: self.parallel,
            reasoning: self.reasoning,
            tuning: self.tuning,
            pooling: self.pooling,
        }
    }
}

/// The arguments the supervisor owns: where to listen, what to load, what
/// the instance is for, how much memory it may reserve, and how it uses the
/// machine.
fn owned_args(addr: &WorkerAddress, model: &Path, options: &ServerOptions) -> Vec<OsString> {
    let mut args: Vec<OsString> = match addr {
        WorkerAddress::Tcp(addr) => vec![
            "--host".into(),
            addr.ip().to_string().into(),
            "--port".into(),
            addr.port().to_string().into(),
        ],
        // The server listens on a socket when its host ends in `.sock`,
        // as every socket the supervisor names does.
        WorkerAddress::Unix(path) => vec!["--host".into(), path.as_os_str().to_owned()],
    };
    args.extend(["-m".into(), model.as_os_str().to_owned()]);
    match options.mode {
        ServerMode::Embedding => {
            args.push("--embeddings".into());
            if let Some(pooling) = options.pooling {
                args.push("--pooling".into());
                args.push(pooling.as_arg().into());
            }
        }
        // The reranking switch sets the pooling the scores need itself.
        ServerMode::Rerank => args.push("--reranking".into()),
        ServerMode::Chat => {}
    }
    args.push("-c".into());
    args.push(options.context_size.to_string().into());
    args.push("-np".into());
    args.push(options.parallel.to_string().into());
    if options.mode == ServerMode::Chat {
        args.push("-rea".into());
        args.push(options.reasoning.as_arg().into());
        // Tool calling needs the model's own chat template, run by the
        // server's template engine: without it the server refuses `tools`
        // and any `tool_choice` but "auto". The tested server build already
        // defaults to it; passing it keeps tools working on a build that
        // does not.
        args.push("--jinja".into());
    }
    options.launch_tuning().push_args(&mut args);
    args
}

fn default_backoff(attempt: u32) -> Duration {
    Duration::from_secs(restart_backoff_secs(attempt))
}

#[cfg(test)]
#[path = "config_tests.rs"]
mod tests;

/// Whether `line` is the server saying it listens on `addr`, and not on a
/// longer port that starts with the same digits.
fn says_it_listens(line: &str, addr: &WorkerAddress) -> bool {
    // Never asked for a socket: the supervisor waits for no line there.
    let Some(addr) = addr.tcp() else {
        return false;
    };
    let needle = format!("listening on http://{addr}");
    line.match_indices(&needle)
        .any(|(at, _)| !line[at + needle.len()..].starts_with(|c: char| c.is_ascii_digit()))
}
