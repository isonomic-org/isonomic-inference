// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Asking the running server for speech or music.

use std::sync::Arc;

use base64::Engine as _;
use bytes::Bytes;
use hyper::StatusCode;
use std::time::Duration;

use isonomic_inference_core::{timeout, Clock, RamGate, SystemClock};
use isonomic_worker::{Endpoint, WorkerError, WorkerSupervisor};
use serde::Serialize;

use crate::config::{AudioConfig, Family};
use crate::http::{post_json, Answer};
use crate::turn::Turn;
use crate::wire::{
    ErrorBody, MusicRequest, SpeechBody, SpeechRequest, TaskBody, TaskResult, MAX_MUSIC_SECS,
};

/// Why a request got no sound.
#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    /// The server could not be started.
    #[error("the audio server could not be started: {0}")]
    Start(#[from] WorkerError),
    /// The model does not do this job: speech from a music model, or music
    /// from a voice.
    #[error("this model does not do that: it is a {0} model")]
    WrongJob(&'static str),
    /// The server turned the request down, for a reason the caller can fix
    /// (an unknown voice, an option the model does not take).
    #[error("the audio server refused the request: {message}")]
    Refused { message: String },
    /// Anything else: the server failed, or answered with no sound.
    #[error("{0}")]
    Failed(String),
}

/// A WAV file the server made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wav(pub Bytes);

impl Wav {
    /// Accept only what starts as a WAV file does.
    fn checked(bytes: Bytes) -> Result<Self, AudioError> {
        if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
            Ok(Wav(bytes))
        } else {
            Err(AudioError::Failed(
                "the audio server's answer is not a WAV file".into(),
            ))
        }
    }
}

/// The audio.cpp server for one model, started when first asked and
/// restarted when it crashes.
pub struct AudioWorker {
    supervisor: Arc<WorkerSupervisor>,
    family: Family,
    request_timeout: Duration,
    /// One request at a time: the server runs one job at a time anyway, so
    /// a request's time limit counts only its own job, and stopping a hung
    /// server ends no other request's job.
    one_at_a_time: Arc<tokio::sync::Mutex<()>>,
}

impl AudioWorker {
    pub fn new(config: &AudioConfig, gate: Arc<dyn RamGate>) -> Self {
        Self::with_clock(config, gate, Arc::new(SystemClock))
    }

    /// Like [`new`](Self::new), with an injected clock for every wait. The
    /// worker makes its own supervisor, never shared with another worker,
    /// so its requests are the only ones its server runs.
    pub fn with_clock(config: &AudioConfig, gate: Arc<dyn RamGate>, clock: Arc<dyn Clock>) -> Self {
        let supervisor = Arc::new(WorkerSupervisor::with_clock(config.to_spec(), gate, clock));
        Self {
            supervisor,
            family: config.family,
            request_timeout: config.request_timeout,
            one_at_a_time: Arc::default(),
        }
    }

    /// Its supervisor, for its state and metrics.
    pub fn supervisor(&self) -> &Arc<WorkerSupervisor> {
        &self.supervisor
    }

    /// Speak `request.text`.
    pub async fn speak(&self, request: &SpeechRequest) -> Result<Wav, AudioError> {
        if !self.family.speaks() {
            return Err(AudioError::WrongJob("music"));
        }
        let answer = self
            .post("/v1/audio/speech", &SpeechBody::new(request))
            .await?;
        Wav::checked(answer.body)
    }

    /// Make music from `request.prompt`.
    pub async fn make_music(&self, request: &MusicRequest) -> Result<Wav, AudioError> {
        if self.family.speaks() {
            return Err(AudioError::WrongJob("voice"));
        }
        if let Some(secs) = request.duration_secs {
            if !(secs > 0.0 && secs <= MAX_MUSIC_SECS) {
                return Err(AudioError::Refused {
                    message: format!(
                        "music lasts more than 0 and at most {MAX_MUSIC_SECS} seconds, not {secs}"
                    ),
                });
            }
        }
        let answer = self
            .post("/v1/tasks/run", &TaskBody::music(request))
            .await?;
        let result: TaskResult = serde_json::from_slice(&answer.body)
            .map_err(|e| AudioError::Failed(format!("unreadable answer: {e}")))?;
        let audio = result
            .audio
            .ok_or_else(|| AudioError::Failed("the answer holds no sound".into()))?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(audio)
            .map_err(|e| AudioError::Failed(format!("the sound is not Base64: {e}")))?;
        Wav::checked(bytes.into())
    }

    /// Start the server if needed and send one request, keeping the model
    /// loaded until the answer is in. A 200 answer comes back; any other is
    /// turned into an error.
    async fn post(&self, path: &str, body: &impl Serialize) -> Result<Answer, AudioError> {
        let json = serde_json::to_vec(body).map_err(|e| AudioError::Failed(e.to_string()))?;
        let activity = self.supervisor.activity();
        let turn = Arc::clone(&self.one_at_a_time).lock_owned().await;
        let endpoint = self.supervisor.ensure_running().await?;
        let socket = socket_of(&endpoint)?.to_path_buf();
        // From here the server may be busy with this job: a request that is
        // dropped or runs out of time has the server stopped, so no later
        // request waits behind a job no one wants.
        let turn = Turn::new(turn, Arc::clone(&self.supervisor), endpoint);
        let sent = post_json(&socket, path, json);
        let Some(answer) =
            timeout(self.supervisor.clock().as_ref(), self.request_timeout, sent).await
        else {
            drop(activity);
            turn.abandon().await;
            return Err(AudioError::Failed(format!(
                "the audio server gave no answer within {:?}; it was stopped",
                self.request_timeout
            )));
        };
        turn.finish();
        drop(activity);
        let answer = answer.map_err(AudioError::Failed)?;
        if answer.status == StatusCode::OK {
            return Ok(answer);
        }
        let error = serde_json::from_slice::<ErrorBody>(&answer.body).ok();
        Err(match error {
            Some(e)
                if answer.status.is_client_error() && e.error.kind == "invalid_request_error" =>
            {
                AudioError::Refused {
                    message: e.error.message,
                }
            }
            Some(e) => AudioError::Failed(e.error.message),
            None => AudioError::Failed(format!("HTTP {}", answer.status)),
        })
    }
}

fn socket_of(endpoint: &Endpoint) -> Result<&std::path::Path, AudioError> {
    endpoint
        .addr
        .socket_path()
        .ok_or_else(|| AudioError::Failed("the audio server is not on a socket".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_wav_file_is_taken_as_sound() {
        let wav = Bytes::from_static(b"RIFF\x24\0\0\0WAVEfmt ");
        assert!(Wav::checked(wav).is_ok());
        for not in [&b"{\"audio\":1}"[..], b"RIFF", b"RIFF\0\0\0\0AVI "] {
            assert!(Wav::checked(Bytes::copy_from_slice(not)).is_err());
        }
    }
}
