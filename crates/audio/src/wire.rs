// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! What is sent to the audio.cpp server and read back.

use serde::{Deserialize, Serialize};

use crate::config::MODEL_ID;

/// Text to speak.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpeechRequest {
    pub text: String,
    /// One of the model's voices, such as Kokoro's `af_heart`; `None` for
    /// its default.
    pub voice: Option<String>,
    /// A language code the model reads, such as `en-us`; `None` lets the
    /// voice decide.
    pub language: Option<String>,
    /// Speaking rate, 1 for normal; `None` for the model's default.
    pub speed: Option<f32>,
}

/// The longest music asked for, in seconds: ten minutes. Its answer, a
/// 48 kHz stereo WAV file as Base64, then stays under the answer cap
/// whether its samples are 16-bit (as the server's API says) or 32-bit.
pub const MAX_MUSIC_SECS: f32 = 600.0;

/// Music to make.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MusicRequest {
    /// What it should sound like.
    pub prompt: String,
    /// Words to sing; `None` for music without them.
    pub lyrics: Option<String>,
    /// Length in seconds, more than 0 and at most [`MAX_MUSIC_SECS`];
    /// `None` lets the model choose.
    pub duration_secs: Option<f32>,
    /// The same seed and request make the same music.
    pub seed: Option<u64>,
}

/// `POST /v1/audio/speech`, answered with a WAV file.
#[derive(Debug, Serialize)]
pub(crate) struct SpeechBody<'a> {
    model: &'static str,
    input: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    voice: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    language: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    speed: Option<f32>,
    response_format: &'static str,
}

impl<'a> SpeechBody<'a> {
    pub fn new(request: &'a SpeechRequest) -> Self {
        Self {
            model: MODEL_ID,
            input: &request.text,
            voice: request.voice.as_deref(),
            language: request.language.as_deref(),
            speed: request.speed,
            response_format: "wav",
        }
    }
}

/// `POST /v1/tasks/run`, answered with a [`TaskResult`].
#[derive(Debug, Serialize)]
pub(crate) struct TaskBody<'a> {
    model: &'static str,
    request: MusicTask<'a>,
}

#[derive(Debug, Serialize)]
struct MusicTask<'a> {
    text: &'a str,
    task_route: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    lyrics: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_sec: Option<f32>,
    /// As text, as the server's API asks for the whole range: a JSON number
    /// would lose a large seed's low digits.
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<String>,
}

impl<'a> TaskBody<'a> {
    pub fn music(request: &'a MusicRequest) -> Self {
        Self {
            model: MODEL_ID,
            request: MusicTask {
                text: &request.prompt,
                task_route: "text2music",
                lyrics: request.lyrics.as_deref(),
                duration_sec: request.duration_secs,
                seed: request.seed.map(|seed| seed.to_string()),
            },
        }
    }
}

/// The part of a task's result read here: its sound, a WAV file as Base64.
#[derive(Debug, Deserialize)]
pub(crate) struct TaskResult {
    #[serde(default)]
    pub audio: Option<String>,
}

/// The server's error answer.
#[derive(Debug, Deserialize)]
pub(crate) struct ErrorBody {
    pub error: ErrorDetail,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ErrorDetail {
    pub message: String,
    #[serde(rename = "type", default)]
    pub kind: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speech_names_the_model_and_leaves_out_what_is_unset() {
        let request = SpeechRequest {
            text: "Hello".into(),
            voice: Some("af_heart".into()),
            ..Default::default()
        };
        let body = serde_json::to_value(SpeechBody::new(&request)).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "model": "model",
                "input": "Hello",
                "voice": "af_heart",
                "response_format": "wav",
            })
        );
    }

    #[test]
    fn music_is_a_text_to_music_task_with_its_seed_as_text() {
        let request = MusicRequest {
            prompt: "warm lo-fi".into(),
            lyrics: Some("la la".into()),
            duration_secs: Some(30.0),
            seed: Some(u64::MAX),
        };
        let body = serde_json::to_value(TaskBody::music(&request)).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "model": "model",
                "request": {
                    "text": "warm lo-fi",
                    "task_route": "text2music",
                    "lyrics": "la la",
                    "duration_sec": 30.0,
                    "seed": "18446744073709551615",
                },
            })
        );
    }
}
