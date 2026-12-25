// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The messages between the engine and the speech worker: JSON over HTTP on
//! loopback, with the launch secret as a bearer token.
//!
//! | Request | Answer |
//! | --- | --- |
//! | `GET /health` (no secret) | 200 once the models are loaded, 503 before |
//! | `POST /v1/streams`, [`Open`] | [`Opened`] |
//! | `POST /v1/streams/<id>/audio?seen=<n>`, 16-bit little-endian samples | [`Progress`] |
//! | `POST /v1/streams/<id>/finish?seen=<n>` | [`Progress`], once every segment is done |
//! | `DELETE /v1/streams/<id>` | nothing; the sound is dropped |
//!
//! `n` is how many [`Heard`] of the stream the caller has received. An
//! answer has all that come after those, so one that got lost is repeated.
//!
//! Every error is an [`ErrorBody`].

use serde::{Deserialize, Serialize};

/// The variable the launch secret is handed to the worker in.
pub const KEY_ENV: &str = "ISONOMIC_SPEECH_KEY";

/// The most sound one request may carry, in bytes: about 32 s.
pub const MAX_AUDIO_BYTES: usize = 1024 * 1024;

/// The line the worker writes once it listens on `addr`.
pub fn listening_line(addr: std::net::SocketAddr) -> String {
    format!("listening on http://{addr}")
}

/// Which rules cut the sound into segments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Rules {
    Dictation,
    Meeting,
}

/// Open a stream for one source of sound.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Open {
    pub language: String,
    pub rules: Rules,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opened {
    pub stream: String,
}

/// What became known and the caller has not received yet.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Progress {
    pub heard: Vec<Heard>,
    /// Whether the person is speaking now.
    pub speaking: bool,
}

/// What came of one segment. Times count from the start of the stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Heard {
    Text {
        start_ms: u64,
        end_ms: u64,
        /// Empty when the model heard no words.
        text: String,
        language: String,
        /// False when the model stopped before the end of the segment.
        complete: bool,
        /// True when the segment was cut for its length: the next one may
        /// go on in the middle of the sentence.
        cut: bool,
    },
    /// Sound dropped because too much was waiting.
    Lost { start_ms: u64, end_ms: u64 },
    /// The model failed on this segment; the stream goes on.
    Failed {
        start_ms: u64,
        end_ms: u64,
        code: String,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    /// Stable, such as `speech.language`.
    pub code: String,
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_messages_keep_their_shape() {
        let open = Open {
            language: "en".into(),
            rules: Rules::Dictation,
        };
        assert_eq!(
            serde_json::to_string(&open).unwrap(),
            r#"{"language":"en","rules":"dictation"}"#
        );
        let progress = Progress {
            heard: vec![
                Heard::Text {
                    start_ms: 0,
                    end_ms: 900,
                    text: "hello".into(),
                    language: "en".into(),
                    complete: true,
                    cut: false,
                },
                Heard::Lost {
                    start_ms: 900,
                    end_ms: 1000,
                },
            ],
            speaking: true,
        };
        let json = serde_json::to_string(&progress).unwrap();
        assert_eq!(
            json,
            concat!(
                r#"{"heard":[{"type":"text","start_ms":0,"end_ms":900,"text":"hello","#,
                r#""language":"en","complete":true,"cut":false},"#,
                r#"{"type":"lost","start_ms":900,"end_ms":1000}],"speaking":true}"#
            )
        );
        assert_eq!(serde_json::from_str::<Progress>(&json).unwrap(), progress);
    }
}
