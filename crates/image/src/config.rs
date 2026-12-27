// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! How the stable-diffusion.cpp server is started: one model of three
//! parts, on a private socket, with its scripts, downloads and pages shut.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use isonomic_worker::{HttpProbe, ListenOn, SecretMode, WorkerAddress, WorkerError, WorkerSpec};

/// The name in log lines.
pub const WORKER_NAME: &str = "sd-server";

/// Answers once the server is up and knows its model. The server answers
/// it on an HTTP thread of its own without taking the lock a running job
/// holds, so it is answered during a job too, and the steady health checks
/// do not stop a server that is only busy.
pub const HEALTH_PATH: &str = "/sdcpp/v1/capabilities";

/// The longest wait for one picture or video by default: a video on the
/// processor can take a long time.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// How often a running job is asked about by default.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// The longest wait for a start: the server reads all three files before
/// it listens, which for a video model is many gigabytes.
pub const START_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// The longest wait for one health answer: longer than the worker's
/// default, for a server whose job keeps every core busy.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Arguments the supervisor owns. They may not appear in `extra_args`:
/// where it listens, every file it loads (model parts, inputs, prompts read
/// from files) and every folder it reads or writes, its thread count, and
/// every option that would open it to others (keys, cross-site access,
/// other machines, other pages) or let it fetch models. With those that
/// make it print and exit instead of serving. Short forms are listed with
/// their long ones; the list is checked against the pinned server's option
/// tables (which have no PhotoMaker options). That server matches each
/// option whole and takes its value as the next argument, so a value glued
/// on (`-t8`, `--threads=8`) is never read as one of these.
pub const RESERVED_ARGS: &[&str] = &[
    // Listening and access.
    "--listen-ip",
    "-l",
    "--listen-port",
    "--api-key",
    "--api-key-file",
    "--cors-origins",
    "--rpc-servers",
    "--serve-html-path",
    "--no-media-view",
    // Fetching models.
    "--autodl",
    "--allow-download-dir",
    "--allow-download-host",
    "--download-threads",
    // Model files.
    "--model",
    "-m",
    "--model-args",
    "--diffusion-model",
    "--high-noise-diffusion-model",
    "--uncond-diffusion-model",
    "--llm",
    "--llm_vision",
    "--qwen2vl",
    "--qwen2vl_vision",
    "--t5xxl",
    "--clip_l",
    "--clip_g",
    "--clip_vision",
    "--vae",
    "--tae",
    "--taesd",
    "--tokenizer",
    "--audio-encoder",
    "--audio-vae",
    "--embeddings-connectors",
    "--control-net",
    "--upscale-model",
    "--hires-upscaler",
    "--eager-load",
    // Inputs read from files.
    "--init-img",
    "-i",
    "--end-img",
    "--mask",
    "--ref-image",
    "-r",
    "--ref-audio",
    "--ref-video",
    "--ref-video-audio",
    "--audio",
    "--control-image",
    "--control-video",
    "--prompt-file",
    "--negative-prompt-file",
    // Folders.
    "--model-dir",
    "--lora-model-dir",
    "--hires-upscalers-dir",
    "--embd-dir",
    "--dgl-dir",
    "--output-dir",
    // Output paths of the same project's command-line tool, should its
    // options reach the server.
    "--output",
    "-o",
    "--preview-path",
    // Threads, and print-and-exit.
    "--threads",
    "-t",
    "--help",
    "-h",
    "--version",
    "--list-devices",
];

/// Which model the server runs, and which of its options takes the text
/// encoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// Z-Image Turbo: text to picture.
    ZImage,
    /// FLUX.2 klein: text to picture, and edits.
    Flux2Klein,
    /// Wan 2.2 TI2V 5B: text or picture to video.
    Wan22,
}

/// The jobs a model does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Job {
    TextToImage,
    ImageEdit,
    TextToVideo,
    ImageToVideo,
}

/// How a family is asked by default: its makers' settings, as the
/// server's own scripts use them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Defaults {
    pub steps: u32,
    /// Text guidance; 1 for a distilled model, which takes none.
    pub cfg_scale: f32,
    /// `None` leaves the server's default.
    pub flow_shift: Option<f32>,
    pub width: u32,
    pub height: u32,
    /// Sizes are a multiple of this many pixels.
    pub step: u32,
}

impl Defaults {
    /// The most pixels a job may ask for: four times the usual size.
    pub fn max_pixels(&self) -> u64 {
        4 * u64::from(self.width) * u64::from(self.height)
    }
}

impl Family {
    /// The option that takes the text encoder.
    pub fn text_encoder_arg(self) -> &'static str {
        match self {
            Family::ZImage | Family::Flux2Klein => "--llm",
            Family::Wan22 => "--t5xxl",
        }
    }

    pub fn does(self, job: Job) -> bool {
        match self {
            Family::ZImage => job == Job::TextToImage,
            Family::Flux2Klein => matches!(job, Job::TextToImage | Job::ImageEdit),
            Family::Wan22 => matches!(job, Job::TextToVideo | Job::ImageToVideo),
        }
    }

    pub fn defaults(self) -> Defaults {
        match self {
            Family::ZImage => Defaults {
                steps: 8,
                cfg_scale: 1.0,
                flow_shift: None,
                width: 1024,
                height: 1024,
                step: 16,
            },
            Family::Flux2Klein => Defaults {
                steps: 4,
                cfg_scale: 1.0,
                flow_shift: None,
                width: 1024,
                height: 1024,
                step: 16,
            },
            Family::Wan22 => Defaults {
                steps: 20,
                cfg_scale: 6.0,
                flow_shift: Some(3.0),
                width: 832,
                height: 480,
                // Its decoder shrinks 16 times, then it works on 2 × 2 patches.
                step: 32,
            },
        }
    }
}

/// The three files of a model, as the store links them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFiles {
    pub weights: PathBuf,
    pub text_encoder: PathBuf,
    pub decoder: PathBuf,
}

/// One sd-server and the one model it serves.
///
/// The server listens on a Unix socket in `socket_dir`, which the
/// supervisor keeps private, so no key is needed. Its folders for models,
/// scripts and output are inside `work_dir`, which should be private too;
/// nothing is read from or written to the folder it is started in.
#[derive(Debug, Clone)]
pub struct ImageConfig {
    pub binary_path: PathBuf,
    pub files: ModelFiles,
    pub family: Family,
    pub socket_dir: PathBuf,
    pub work_dir: PathBuf,
    /// Computing threads; `None` leaves the server's default.
    pub threads: Option<u32>,
    /// Appended after the owned arguments; none of [`RESERVED_ARGS`].
    pub extra_args: Vec<String>,
    /// Idle unload timeout; `None` keeps the model loaded.
    pub idle_unload: Option<Duration>,
    /// The longest one job may take once it is its turn.
    pub request_timeout: Duration,
    /// How often a running job is asked about.
    pub poll_interval: Duration,
}

impl ImageConfig {
    /// Defaults: the server's thread count, unload after five minutes idle.
    pub fn new(
        binary_path: PathBuf,
        files: ModelFiles,
        family: Family,
        socket_dir: PathBuf,
        work_dir: PathBuf,
    ) -> Self {
        Self {
            binary_path,
            files,
            family,
            socket_dir,
            work_dir,
            threads: None,
            extra_args: Vec::new(),
            idle_unload: Some(Duration::from_secs(5 * 60)),
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            poll_interval: DEFAULT_POLL_INTERVAL,
        }
    }

    /// The server command line for a launch on `addr`.
    pub fn server_args(&self, addr: &WorkerAddress) -> Vec<OsString> {
        let mut args = Owned::of(self).args(addr);
        args.extend(self.extra_args.iter().map(OsString::from));
        args
    }

    /// This configuration as a worker spec. The memory gate is asked about
    /// all three files.
    pub fn to_spec(&self) -> WorkerSpec {
        let owned = Owned::of(self);
        let resolved = Arc::clone(&owned.checked);
        let mut spec = WorkerSpec::new(
            WORKER_NAME,
            self.binary_path.clone(),
            self.files.weights.clone(),
            move |addr| owned.args(addr),
            HttpProbe::get(HEALTH_PATH),
        );
        spec.model_parts = vec![self.files.text_encoder.clone(), self.files.decoder.clone()];
        spec.listen = ListenOn::UnixSocket {
            dir: self.socket_dir.clone(),
        };
        spec.secret = SecretMode::Disabled;
        spec.extra_args = self.extra_args.clone();
        spec.reserved_args = RESERVED_ARGS.iter().map(|a| a.to_string()).collect();
        spec.idle_unload = self.idle_unload;
        spec.probe_timeout = PROBE_TIMEOUT;
        spec.start_timeout = START_TIMEOUT;
        let work_dir = self.work_dir.clone();
        spec.preflight = Some(Arc::new(move |_clock| {
            let made = make_folders(&work_dir)
                .map(|checked| *resolved.lock().expect("folder lock") = Some(checked))
                .map_err(WorkerError::Io);
            Box::pin(std::future::ready(made))
        }));
        spec
    }
}

/// The server's folders, inside `work_dir`, and the options that name
/// them. Every folder it reads is named, so none is left at its default,
/// the folder it starts in. (A prompt that names a LoRA is refused before
/// the server sees it: the server would load any path it gives.)
const FOLDERS: [(&str, &str); 6] = [
    ("--model-dir", "models"),
    ("--dgl-dir", "scripts"),
    ("--output-dir", "output"),
    ("--lora-model-dir", "loras"),
    ("--embd-dir", "embeddings"),
    ("--hires-upscalers-dir", "upscalers"),
];

/// Make the server's folders before each start. Each one, and `work_dir`,
/// must be a real folder this user owns that no one else can enter; one
/// left from before with wider permissions, or a link, fails the start.
/// Returns `work_dir` as checked, with links resolved.
#[cfg(unix)]
fn make_folders(work_dir: &Path) -> std::io::Result<PathBuf> {
    let work_dir = isonomic_worker::private_dir(work_dir)?;
    for (_, name) in FOLDERS {
        isonomic_worker::private_dir(&work_dir.join(name))?;
    }
    Ok(work_dir)
}

#[cfg(not(unix))]
fn make_folders(work_dir: &Path) -> std::io::Result<PathBuf> {
    for (_, name) in FOLDERS {
        std::fs::create_dir_all(work_dir.join(name))?;
    }
    Ok(work_dir.to_path_buf())
}

/// What the owned arguments are made from.
#[derive(Clone)]
struct Owned {
    files: ModelFiles,
    family: Family,
    work_dir: PathBuf,
    /// `work_dir` as the last start's check resolved it.
    checked: Arc<Mutex<Option<PathBuf>>>,
    threads: Option<u32>,
}

impl Owned {
    fn of(config: &ImageConfig) -> Self {
        Self {
            files: config.files.clone(),
            family: config.family,
            work_dir: config.work_dir.clone(),
            checked: Arc::default(),
            threads: config.threads,
        }
    }

    fn args(&self, addr: &WorkerAddress) -> Vec<OsString> {
        // A path ending in `.sock`, as every socket the supervisor names
        // does, makes the server listen on a socket; the port is then not
        // used. Passed as the path's own bytes.
        let mut args: Vec<OsString> = match addr {
            WorkerAddress::Tcp(addr) => vec![
                "--listen-ip".into(),
                addr.ip().to_string().into(),
                "--listen-port".into(),
                addr.port().to_string().into(),
            ],
            WorkerAddress::Unix(path) => vec!["--listen-ip".into(), path.clone().into()],
        };
        // The folders as checked before this start, which always runs the
        // check first; as configured when only the command line is asked for.
        let checked = self.checked.lock().expect("folder lock").clone();
        let work_dir = checked.unwrap_or_else(|| self.work_dir.clone());
        args.extend([
            "--diffusion-model".into(),
            self.files.weights.clone().into(),
            self.family.text_encoder_arg().into(),
            self.files.text_encoder.clone().into(),
            "--vae".into(),
            self.files.decoder.clone().into(),
        ]);
        for (flag, name) in FOLDERS {
            args.extend([flag.into(), work_dir.join(name).into_os_string()]);
        }
        args.extend([
            "--no-media-view".into(),
            // Read the model before listening, so a server that answers
            // has its model loaded, and a file it cannot use fails the start.
            "--eager-load".into(),
        ]);
        if let Some(threads) = self.threads {
            args.extend(["--threads".into(), threads.to_string().into()]);
        }
        args
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(args: Vec<OsString>) -> Vec<String> {
        args.into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    fn config(family: Family) -> ImageConfig {
        let files = ModelFiles {
            weights: "/store/m/weights.gguf".into(),
            text_encoder: "/store/m/text-encoder.gguf".into(),
            decoder: "/store/m/decoder.safetensors".into(),
        };
        ImageConfig::new(
            "/bin/sd-server".into(),
            files,
            family,
            "/run/me/sockets".into(),
            "/run/me/image".into(),
        )
    }

    #[test]
    fn the_server_gets_its_socket_three_files_and_private_folders() {
        let mut cfg = config(Family::ZImage);
        cfg.threads = Some(6);
        cfg.extra_args = vec!["--offload-to-cpu".into()];
        let addr = WorkerAddress::Unix("/run/me/sockets/a.sock".into());
        let args = strings(cfg.server_args(&addr));
        assert_eq!(
            args,
            [
                "--listen-ip",
                "/run/me/sockets/a.sock",
                "--diffusion-model",
                "/store/m/weights.gguf",
                "--llm",
                "/store/m/text-encoder.gguf",
                "--vae",
                "/store/m/decoder.safetensors",
                "--model-dir",
                "/run/me/image/models",
                "--dgl-dir",
                "/run/me/image/scripts",
                "--output-dir",
                "/run/me/image/output",
                "--lora-model-dir",
                "/run/me/image/loras",
                "--embd-dir",
                "/run/me/image/embeddings",
                "--hires-upscalers-dir",
                "/run/me/image/upscalers",
                "--no-media-view",
                "--eager-load",
                "--threads",
                "6",
                "--offload-to-cpu",
            ]
        );
        assert_eq!(strings((cfg.to_spec().args)(&addr)), args[..24]);
    }

    #[test]
    fn video_takes_its_text_encoder_as_t5() {
        let addr = WorkerAddress::Unix("/s.sock".into());
        let args = strings(config(Family::Wan22).server_args(&addr));
        assert!(args.contains(&"--t5xxl".to_string()));
        assert!(!args.contains(&"--llm".to_string()));
    }

    #[test]
    fn the_spec_gates_all_three_files_on_a_private_socket() {
        let spec = config(Family::Flux2Klein).to_spec();
        assert_eq!(spec.model_path, PathBuf::from("/store/m/weights.gguf"));
        assert_eq!(spec.model_parts.len(), 2);
        assert!(matches!(spec.listen, ListenOn::UnixSocket { .. }));
        assert_eq!(spec.secret, SecretMode::Disabled);
        assert_eq!(spec.probe_timeout, PROBE_TIMEOUT);
        assert_eq!(spec.start_timeout, START_TIMEOUT);
        assert!(spec.validate().is_ok());
    }

    #[test]
    fn opening_and_owned_arguments_are_refused_as_extras() {
        for arg in [
            "--listen-ip",
            "--autodl=on",
            "--rpc-servers",
            "--cors-origins",
            "--serve-html-path",
            "--lora-model-dir",
            "-t",
            "-l",
            "--clip-l",
            "--init-img",
            "--prompt-file",
        ] {
            let mut cfg = config(Family::ZImage);
            cfg.extra_args = vec![arg.to_string()];
            assert!(cfg.to_spec().validate().is_err(), "{arg} was let through");
        }
    }

    #[test]
    fn each_family_does_its_own_jobs() {
        assert!(Family::ZImage.does(Job::TextToImage));
        assert!(!Family::ZImage.does(Job::ImageEdit));
        assert!(Family::Flux2Klein.does(Job::ImageEdit));
        assert!(Family::Wan22.does(Job::ImageToVideo));
        assert!(!Family::Wan22.does(Job::TextToImage));
        assert_eq!(Family::Flux2Klein.defaults().steps, 4);
        assert_eq!(Family::Wan22.defaults().flow_shift, Some(3.0));
    }
}
