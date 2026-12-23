// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! What can go wrong, with a stable code for each kind.

/// Why speech could not be turned into text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SpeechError {
    /// A model file is missing, damaged or of the wrong kind.
    #[error("the speech model could not be loaded: {0}")]
    Model(String),
    /// The loaded model does not know this language.
    #[error("the speech model does not know the language {0:?}")]
    Language(String),
    #[error("the sound is shorter than 20 ms")]
    TooShort,
    /// Longer than 30 minutes, or than the loaded model takes in one call.
    /// Cut it and try again.
    #[error("the sound is too long for one call")]
    TooLong,
    #[error("the sound holds a sample that is not a number")]
    BadAudio,
    /// The caller cancelled it.
    #[error("the transcription was cancelled")]
    Cancelled,
    /// The model failed while it worked.
    #[error("speech recognition failed: {0}")]
    Failed(String),
}

impl SpeechError {
    /// A stable name for the kind of error, for a caller that passes it on.
    pub fn code(&self) -> &'static str {
        match self {
            SpeechError::Model(_) => "speech.model",
            SpeechError::Language(_) => "speech.language",
            SpeechError::TooShort => "speech.too_short",
            SpeechError::TooLong => "speech.too_long",
            SpeechError::BadAudio => "speech.bad_audio",
            SpeechError::Cancelled => "speech.cancelled",
            SpeechError::Failed(_) => "speech.failed",
        }
    }
}
