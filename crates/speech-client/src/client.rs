// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The engine's side: starts the worker through the supervisor and sends it
//! sound.

use std::path::PathBuf;
use std::sync::Arc;

use isonomic_inference_core::RamGate;
use isonomic_worker::{
    ActivityGuard, Endpoint, HttpProbe, ListenOn, SecretMode, WorkerError, WorkerSpec,
    WorkerSupervisor,
};
use serde::de::DeserializeOwned;

use crate::wire::{
    listening_line, ErrorBody, Heard, Open, Opened, Progress, Rules, KEY_ENV, MAX_AUDIO_BYTES,
};

/// Answers that mean the worker failed, or is not the one that was asked.
const FAILED: [&str; 3] = ["speech.failed", "speech.unauthorized", "speech.loading"];

/// Where the worker and its models are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerFiles {
    /// The `isonomic-speech-worker` binary.
    pub binary: PathBuf,
    /// The model that writes the text.
    pub text: PathBuf,
    /// The model that tells speech from silence.
    pub detection: PathBuf,
}

/// Why speech did not become text.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SpeechFailure {
    /// The worker could not be started: no memory, no model, too many
    /// crashes.
    #[error("the speech worker did not start: {0}")]
    Start(#[from] WorkerError),
    /// The worker ended while it worked, or since the stream was opened. What it had not answered is gone; open a new stream.
    #[error("the speech worker failed: {0}")]
    Failed(String),
    /// The worker refused the request. After `speech.detection` the stream
    /// takes no more sound, but [`SpeechStream::finish`] still returns the
    /// text of what it had.
    #[error("{message}")]
    Refused { code: String, message: String },
}

impl SpeechFailure {
    /// A stable name for the kind of failure.
    pub fn code(&self) -> &str {
        match self {
            SpeechFailure::Start(_) => "speech.unavailable",
            SpeechFailure::Failed(_) => "speech.failed",
            SpeechFailure::Refused { code, .. } => code,
        }
    }
}

/// How the supervisor runs the speech worker. The memory gate is asked
/// about both models.
pub fn worker_spec(files: &WorkerFiles) -> WorkerSpec {
    let (text, detection) = (files.text.clone(), files.detection.clone());
    let mut spec = WorkerSpec::new(
        "speech-worker",
        files.binary.clone(),
        files.text.clone(),
        move |addr| {
            vec![
                "--listen".into(),
                addr.to_string().into(),
                "--model".into(),
                text.clone().into(),
                "--detection".into(),
                detection.clone().into(),
            ]
        },
        HttpProbe::get("/health"),
    );
    spec.model_parts = vec![files.detection.clone()];
    spec.reserved_args = ["--listen", "--model", "--detection"]
        .map(String::from)
        .to_vec();
    spec.secret = SecretMode::PerLaunch {
        env_var: KEY_ENV.to_string(),
    };
    spec.ready_line = Some(Arc::new(|line, addr| {
        addr.tcp().is_some_and(|addr| line == listening_line(addr))
    }));
    spec
}

/// The speech worker, started when first needed and restarted when it
/// crashes.
pub struct SpeechWorker {
    supervisor: Arc<WorkerSupervisor>,
    client: reqwest::Client,
}

impl SpeechWorker {
    pub fn new(files: &WorkerFiles, gate: Arc<dyn RamGate>) -> Self {
        Self::with_supervisor(Arc::new(WorkerSupervisor::new(worker_spec(files), gate)))
    }

    /// With a supervisor made from a changed [`worker_spec`], such as one
    /// with another idle timeout.
    pub fn with_supervisor(supervisor: Arc<WorkerSupervisor>) -> Self {
        Self {
            supervisor,
            // Requests go to loopback only. Neither proxy settings in the
            // environment nor a redirect may route them anywhere else.
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("a client without a proxy always builds"),
        }
    }

    pub fn supervisor(&self) -> &Arc<WorkerSupervisor> {
        &self.supervisor
    }

    /// Load the models now, so that the first words do not wait for them.
    pub async fn prepare(&self) -> Result<(), SpeechFailure> {
        self.supervisor.ensure_running().await?;
        Ok(())
    }

    /// Open a stream for one source of sound. The worker stays loaded while
    /// the stream exists.
    pub async fn open(&self, language: &str, rules: Rules) -> Result<SpeechStream, SpeechFailure> {
        // This client speaks to a port only: refuse before loading anything.
        if self.supervisor.spec().listen != ListenOn::Loopback {
            return Err(SpeechFailure::Failed(
                "the worker listens on a socket".into(),
            ));
        }
        let activity = self.supervisor.activity();
        let endpoint = self.supervisor.ensure_running().await?;
        let base = endpoint
            .base_url()
            .ok_or_else(|| SpeechFailure::Failed("the worker listens on a socket".into()))?;
        let mut stream = SpeechStream {
            url: format!("{base}/v1/streams"),
            endpoint,
            supervisor: Arc::clone(&self.supervisor),
            client: self.client.clone(),
            heard: Vec::new(),
            seen: 0,
            speaking: false,
            _activity: activity,
        };
        let open = Open {
            language: language.to_string(),
            rules,
        };
        let request = stream.client.post(&stream.url).json(&open);
        let opened: Opened = stream.send(request).await?;
        stream.url = format!("{}/{}", stream.url, opened.stream);
        Ok(stream)
    }
}

/// One source of sound, from its first sample to its last. Dropping it
/// without [`finish`](Self::finish) or [`cancel`](Self::cancel) leaves its
/// sound in the worker for about a minute.
pub struct SpeechStream {
    url: String,
    /// The launch the stream was opened on.
    endpoint: Endpoint,
    supervisor: Arc<WorkerSupervisor>,
    client: reqwest::Client,
    /// Received, not yet returned to the caller.
    heard: Vec<Heard>,
    /// How many results were received. The worker sends the others again.
    seen: u64,
    speaking: bool,
    _activity: ActivityGuard,
}

impl SpeechStream {
    /// Add 16 kHz mono sound. Returns at once with what was transcribed
    /// since the last call; it does not wait for this sound's own text.
    /// Without sound it only asks for that. After an error,
    /// [`take_heard`](Self::take_heard) has what arrived before it.
    ///
    /// Results are in the order they became known. Sound reported lost can
    /// come before the text of what was said earlier: sort by `start_ms`.
    ///
    /// When this future is dropped before it is done, no result is lost,
    /// the next call returns it. How much of `pcm` arrives is unknown, and it
    /// can arrive after the sound of the next call.
    pub async fn feed(&mut self, pcm: &[i16]) -> Result<Vec<Heard>, SpeechFailure> {
        let mut pieces = pcm.chunks(MAX_AUDIO_BYTES / 2);
        let mut next = Some(pieces.next().unwrap_or_default());
        while let Some(piece) = next {
            let body: Vec<u8> = piece.iter().flat_map(|s| s.to_le_bytes()).collect();
            let request = self
                .client
                .post(format!("{}/audio?seen={}", self.url, self.seen))
                .body(body);
            let progress: Progress = self.send(request).await?;
            self.speaking = progress.speaking;
            self.receive(progress.heard);
            next = pieces.next();
        }
        Ok(self.take_heard())
    }

    fn receive(&mut self, heard: Vec<Heard>) {
        self.seen += heard.len() as u64;
        self.heard.extend(heard);
    }

    /// What arrived and was not returned yet, because a later part of the
    /// same call failed.
    pub fn take_heard(&mut self) -> Vec<Heard> {
        std::mem::take(&mut self.heard)
    }

    /// Whether the person was speaking at the last [`feed`](Self::feed).
    pub fn speaking(&self) -> bool {
        self.speaking
    }

    /// The sound is over: wait for the text of all that is left.
    /// After a [`feed`](Self::feed) that failed or was dropped, call
    /// [`take_heard`](Self::take_heard) first: when this fails, what was
    /// received is gone too.
    pub async fn finish(mut self) -> Result<Vec<Heard>, SpeechFailure> {
        let request = self
            .client
            .post(format!("{}/finish?seen={}", self.url, self.seen));
        let progress: Progress = self.send(request).await?;
        self.receive(progress.heard);
        Ok(self.take_heard())
    }

    /// Drop the sound and what was not transcribed yet.
    pub async fn cancel(self) -> Result<(), SpeechFailure> {
        self.send(self.client.delete(&self.url)).await
    }

    /// No limit on the time here: a worker whose model hangs reports itself
    /// as not healthy, is ended by the supervisor, and the request with it.
    async fn send<T: DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<T, SpeechFailure> {
        // Another launch has another secret. Never send sound to an address
        // the worker has left: anything may listen there now. The supervisor
        // keeps the address of a launch that has ended, so ask for its
        // process too, and first: a new one comes with a new address.
        let runs = self.supervisor.pid().await.is_some();
        if !runs || self.supervisor.endpoint().await.as_ref() != Some(&self.endpoint) {
            let why = "it ended since the stream was opened";
            return Err(SpeechFailure::Failed(why.into()));
        }
        let failed = |e: reqwest::Error| SpeechFailure::Failed(e.without_url().to_string());
        let key = self.endpoint.api_key.as_deref().unwrap_or_default();
        let reply = request.bearer_auth(key).send().await.map_err(failed)?;
        let status = reply.status();
        let body = reply.bytes().await.map_err(failed)?;
        if status.is_success() {
            return serde_json::from_slice(&body)
                .map_err(|e| SpeechFailure::Failed(format!("unreadable answer: {e}")));
        }
        match serde_json::from_slice::<ErrorBody>(&body) {
            Ok(e) if !FAILED.contains(&e.code.as_str()) => Err(SpeechFailure::Refused {
                code: e.code,
                message: e.message,
            }),
            Ok(e) => Err(SpeechFailure::Failed(e.message)),
            // Not our worker: another process has its port now.
            Err(_) => Err(SpeechFailure::Failed(format!("HTTP {status}"))),
        }
    }
}
