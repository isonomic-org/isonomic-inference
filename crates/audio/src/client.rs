// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Asking the running server for speech or music.

use std::sync::Arc;

use base64::Engine as _;
use bytes::Bytes;
use isonomic_inference_core::{Clock, RamGate, SystemClock};
use isonomic_worker::{WorkerError, WorkerSupervisor};
use isonomic_worker_client::{request, Method, StatusCode, TurnError, Turns};
use serde::Serialize;

use crate::config::{AudioConfig, Family};
use crate::wire::{
    ErrorBody, MusicRequest, SpeechBody, SpeechRequest, TaskBody, TaskResult, MAX_MUSIC_SECS,
};

/// The most an answer may hold. The server's API gives sound as 16-bit
/// WAV: ten minutes of 48 kHz stereo is about 154 MB as Base64. The cap
/// leaves room for twice that, so even 32-bit sound of that length fits.
pub const MAX_ANSWER_BYTES: usize = 512 * 1024 * 1024;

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
///
/// Requests take turns, as the server runs one job at a time, so a
/// request's time limit counts only its own job (`Turns`).
pub struct AudioWorker {
    turns: Turns,
    family: Family,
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
            turns: Turns::new(supervisor, config.request_timeout),
            family: config.family,
        }
    }

    /// Its supervisor, for its state and metrics.
    pub fn supervisor(&self) -> &Arc<WorkerSupervisor> {
        self.turns.supervisor()
    }

    /// Speak `request.text`.
    pub async fn speak(&self, request: &SpeechRequest) -> Result<Wav, AudioError> {
        if !self.family.speaks() {
            return Err(AudioError::WrongJob("music"));
        }
        let body = self
            .post("/v1/audio/speech", &SpeechBody::new(request))
            .await?;
        Wav::checked(body)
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
        let body = self
            .post("/v1/tasks/run", &TaskBody::music(request))
            .await?;
        let result: TaskResult = serde_json::from_slice(&body)
            .map_err(|e| AudioError::Failed(format!("unreadable answer: {e}")))?;
        let audio = result
            .audio
            .ok_or_else(|| AudioError::Failed("the answer holds no sound".into()))?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(audio)
            .map_err(|e| AudioError::Failed(format!("the sound is not Base64: {e}")))?;
        Wav::checked(bytes.into())
    }

    /// Send one request in this caller's turn. A 200 answer's body comes
    /// back; any other is turned into an error.
    async fn post(&self, path: &str, body: &impl Serialize) -> Result<Bytes, AudioError> {
        let json = serde_json::to_vec(body).map_err(|e| AudioError::Failed(e.to_string()))?;
        let sent = self.turns.take(|socket| async move {
            request(&socket, Method::POST, path, Some(json), MAX_ANSWER_BYTES).await
        });
        let answer = sent.await?.map_err(|e| AudioError::Failed(e.to_string()))?;
        if answer.status == StatusCode::OK {
            return Ok(answer.body);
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

impl From<TurnError> for AudioError {
    fn from(err: TurnError) -> Self {
        match err {
            TurnError::Start(err) => AudioError::Start(err),
            other => AudioError::Failed(other.to_string()),
        }
    }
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
