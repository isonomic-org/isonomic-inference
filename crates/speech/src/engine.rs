// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The speech library behind a small trait, so that everything above it is
//! tested without a model. Only this file calls the library; `Cancel` in
//! `speech.rs` wraps its cancel token.

use std::path::Path;

use transcribe_cpp::{
    CancelToken, Error, Feature, Model, RunOptions, Session, Transcript, TranscriptStyle,
};

use crate::error::SpeechError;

/// What a recogniser heard.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Heard {
    pub text: String,
    /// False when the model stopped before the end of the sound.
    pub complete: bool,
}

/// Turns sound that was checked before into text.
pub(crate) trait Recogniser: Send {
    /// The languages it knows; empty when it does not say.
    fn languages(&self) -> &[String];
    fn run(
        &mut self,
        pcm: &[f32],
        language: &str,
        cancel: &CancelToken,
    ) -> Result<Heard, SpeechError>;
}

/// A loaded model with the one session that is kept for its lifetime.
pub(crate) struct NativeRecogniser {
    session: Session,
    languages: Vec<String>,
    style: TranscriptStyle,
}

impl NativeRecogniser {
    pub fn load(path: &Path) -> Result<Self, SpeechError> {
        let model = Model::load(path).map_err(not_loaded)?;
        let languages = model.capabilities().map_err(not_loaded)?.languages;
        // Keep filler words, where the model has the choice.
        let style = if model.supports(Feature::TranscriptStyle) {
            TranscriptStyle::Verbatim
        } else {
            TranscriptStyle::Default
        };
        let session = model.session().map_err(not_loaded)?;
        Ok(Self {
            session,
            languages,
            style,
        })
    }
}

impl Recogniser for NativeRecogniser {
    fn languages(&self) -> &[String] {
        &self.languages
    }

    fn run(
        &mut self,
        pcm: &[f32],
        language: &str,
        cancel: &CancelToken,
    ) -> Result<Heard, SpeechError> {
        self.session.set_cancel_token(cancel);
        let options = RunOptions {
            language: Some(language.to_string()),
            transcript_style: self.style,
            ..Default::default()
        };
        let outcome = self.session.run(pcm, &options);
        self.session.clear_cancel_token();
        heard(outcome)
    }
}

/// A model that stops early has still heard something: that text is kept
/// and marked, never dropped.
fn heard(outcome: Result<Transcript, Error>) -> Result<Heard, SpeechError> {
    match outcome {
        Ok(t) => Ok(Heard {
            text: t.text,
            complete: true,
        }),
        Err(Error::Aborted { .. }) => Err(SpeechError::Cancelled),
        Err(
            Error::OutputTruncated {
                partial: Some(t), ..
            }
            | Error::OutputRepetition {
                partial: Some(t), ..
            },
        ) => Ok(Heard {
            text: t.text,
            complete: false,
        }),
        Err(Error::InputTooLong(_)) => Err(SpeechError::TooLong),
        Err(Error::InputTooShort(_)) => Err(SpeechError::TooShort),
        Err(e) => Err(SpeechError::Failed(e.to_string())),
    }
}

fn not_loaded(e: Error) -> SpeechError {
    SpeechError::Model(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn partial(text: &str) -> Option<Box<Transcript>> {
        Some(Box::new(Transcript {
            text: text.to_string(),
            ..Default::default()
        }))
    }

    #[test]
    fn text_from_a_run_that_stopped_early_is_kept_and_marked() {
        let message = String::new;
        for error in [
            Error::OutputTruncated {
                message: message(),
                partial: partial("half a sent"),
            },
            Error::OutputRepetition {
                message: message(),
                partial: partial("half a sent"),
            },
        ] {
            let got = heard(Err(error)).unwrap();
            assert_eq!(got.text, "half a sent");
            assert!(!got.complete);
        }
        let aborted = Error::Aborted {
            message: message(),
            partial: partial("half"),
        };
        assert_eq!(heard(Err(aborted)), Err(SpeechError::Cancelled));
        let long = Error::InputTooLong("x".into());
        assert_eq!(heard(Err(long)), Err(SpeechError::TooLong));
        let short = Error::InputTooShort("x".into());
        assert_eq!(heard(Err(short)), Err(SpeechError::TooShort));
        assert!(matches!(
            heard(Err(Error::OutOfMemory("x".into()))),
            Err(SpeechError::Failed(_))
        ));
    }

    #[test]
    fn a_missing_or_damaged_model_is_a_model_error() {
        let missing = NativeRecogniser::load(Path::new("/nonexistent/m.gguf"));
        assert!(matches!(missing, Err(SpeechError::Model(_))));
        // A file that is there but is not a model.
        let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        let damaged = NativeRecogniser::load(Path::new(manifest));
        assert!(matches!(damaged, Err(SpeechError::Model(_))));
    }
}
