// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! [`Speech`]: the loaded models, and text from sound.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use transcribe_cpp::CancelToken;

use crate::audio;
use crate::engine::{Detection, NativeDetection, NativeRecogniser, Recogniser};
use crate::error::SpeechError;
use crate::language;
use crate::listener::Listener;
use crate::segment::SegmentRules;

/// The model files to load.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SpeechModels {
    /// The model that writes the text.
    pub text: PathBuf,
    /// The model that tells speech from silence. Only
    /// [`Speech::listen`] needs it.
    pub detection: Option<PathBuf>,
}

impl SpeechModels {
    pub fn new(text: impl Into<PathBuf>) -> Self {
        Self {
            text: text.into(),
            detection: None,
        }
    }

    pub fn with_detection(mut self, detection: impl Into<PathBuf>) -> Self {
        self.detection = Some(detection.into());
        self
    }
}

/// What was said.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Text {
    /// As the model wrote it, without the spaces around it. Filler words
    /// are kept when the model has a choice. Empty when nothing was said.
    pub text: String,
    /// The language it was heard in, as the model spells it.
    pub language: String,
    /// False when the model reports that it stopped before the end of the
    /// sound: `text` then holds what came before.
    pub complete: bool,
    /// The length of the sound.
    pub audio_ms: u64,
}

/// Stops a transcription from another thread. Clones stop the same one.
/// Once cancelled it stays so: use a new one for the next call.
#[derive(Debug, Clone, Default)]
pub struct Cancel(CancelToken);

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.is_cancelled()
    }
}

/// The loaded speech models. Loading is slow and is done once; keep it. It
/// transcribes one sound at a time and may move between threads. The calls
/// block, so make them off an async runtime's own threads.
pub struct Speech {
    recogniser: Box<dyn Recogniser>,
    detection: Option<Arc<dyn Detection>>,
}

impl fmt::Debug for Speech {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Speech")
            .field("languages", &self.languages())
            .finish_non_exhaustive()
    }
}

impl Speech {
    /// Load the models into memory.
    pub fn load(models: &SpeechModels) -> Result<Self, SpeechError> {
        // The small one first: a wrong path is found at once.
        let detection = models.detection.as_deref();
        let detection = detection.map(NativeDetection::load).transpose()?;
        Ok(Self {
            recogniser: Box::new(NativeRecogniser::load(&models.text)?),
            detection: detection.map(|d| Arc::new(d) as Arc<dyn Detection>),
        })
    }

    #[cfg(test)]
    pub(crate) fn with_recogniser(recogniser: impl Recogniser + 'static) -> Self {
        Self {
            recogniser: Box::new(recogniser),
            detection: None,
        }
    }

    #[cfg(all(test, feature = "worker"))]
    pub(crate) fn and_detection(mut self, detection: impl Detection + 'static) -> Self {
        self.detection = Some(Arc::new(detection));
        self
    }

    pub(crate) fn detection(&self) -> Result<Arc<dyn Detection>, SpeechError> {
        self.detection.clone().ok_or_else(|| {
            SpeechError::Model("no model that tells speech from silence was loaded".into())
        })
    }

    /// The languages the model knows; empty when it does not say.
    pub fn languages(&self) -> &[String] {
        self.recogniser.languages()
    }

    /// Whether [`transcribe`](Self::transcribe) accepts this language.
    pub fn knows(&self, language: &str) -> bool {
        language::resolve(language, self.languages()).is_ok()
    }

    /// Listen to one source: feed it sound as it arrives, and transcribe
    /// the segments it returns. Listeners are independent of each other and
    /// of `transcribe`, and may run on other threads.
    pub fn listen(&self, rules: SegmentRules) -> Result<Listener, SpeechError> {
        Ok(Listener::new(self.detection()?.detector()?, rules))
    }

    /// The words in `pcm`: 16 kHz mono, -1 to 1, from 20 ms to 30 minutes
    /// (a model may take less in one call: [`SpeechError::TooLong`]).
    /// `language` is always needed (`en`, `ar`, `en-US`): the model is weak
    /// on short sounds when it has to guess.
    pub fn transcribe(&mut self, pcm: &[f32], language: &str) -> Result<Text, SpeechError> {
        self.transcribe_until(pcm, language, &Cancel::new())
    }

    /// Like [`transcribe`](Self::transcribe), until `cancel` is used; it
    /// then returns [`SpeechError::Cancelled`].
    pub fn transcribe_until(
        &mut self,
        pcm: &[f32],
        language: &str,
        cancel: &Cancel,
    ) -> Result<Text, SpeechError> {
        audio::check(pcm)?;
        let language = language::resolve(language, self.languages())?;
        if cancel.is_cancelled() {
            return Err(SpeechError::Cancelled);
        }
        let heard = self.recogniser.run(pcm, &language, &cancel.0)?;
        Ok(Text {
            text: heard.text.trim().to_string(),
            language,
            complete: heard.complete,
            audio_ms: audio::ms_of(pcm.len() as u64),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::engine::Heard;

    type Calls = Arc<Mutex<Vec<(usize, String)>>>;

    /// Answers with fixed text and records what it was given.
    struct Fake {
        languages: Vec<String>,
        calls: Calls,
        heard: Heard,
        /// Used while the model runs, as another thread would.
        cancel_midway: Option<Cancel>,
    }

    impl Recogniser for Fake {
        fn languages(&self) -> &[String] {
            &self.languages
        }

        fn run(
            &mut self,
            pcm: &[f32],
            language: &str,
            cancel: &CancelToken,
        ) -> Result<Heard, SpeechError> {
            let call = (pcm.len(), language.to_string());
            self.calls.lock().unwrap().push(call);
            if let Some(caller) = &self.cancel_midway {
                caller.cancel();
            }
            if cancel.is_cancelled() {
                return Err(SpeechError::Cancelled);
            }
            Ok(self.heard.clone())
        }
    }

    fn speech(text: &str, complete: bool) -> (Speech, Calls) {
        speech_cancelled_by(text, complete, None)
    }

    fn speech_cancelled_by(
        text: &str,
        complete: bool,
        cancel_midway: Option<Cancel>,
    ) -> (Speech, Calls) {
        let calls = Calls::default();
        let speech = Speech::with_recogniser(Fake {
            languages: vec!["en".into(), "ar".into()],
            calls: Arc::clone(&calls),
            heard: Heard {
                text: text.into(),
                complete,
            },
            cancel_midway,
        });
        (speech, calls)
    }

    #[test]
    fn the_text_comes_back_trimmed_with_its_language_and_length() {
        let (mut speech, calls) = speech(" um, hello there \n", true);
        let text = speech.transcribe(&[0.0; 16_000], "en-US").unwrap();
        assert_eq!(text.text, "um, hello there");
        assert_eq!(text.language, "en");
        assert_eq!(text.audio_ms, 1000);
        assert!(text.complete);
        assert_eq!(*calls.lock().unwrap(), [(16_000, "en".to_string())]);
    }

    #[test]
    fn text_the_model_could_not_finish_is_marked() {
        let (mut speech, _) = speech("one two", false);
        let text = speech.transcribe(&[0.0; 320], "ar").unwrap();
        assert_eq!(text.text, "one two");
        assert!(!text.complete);
    }

    #[test]
    fn cancelling_while_the_model_runs_reaches_the_model() {
        let cancel = Cancel::new();
        let (mut speech, calls) = speech_cancelled_by("x", true, Some(cancel.clone()));
        let got = speech.transcribe_until(&[0.0; 320], "en", &cancel);
        assert_eq!(got, Err(SpeechError::Cancelled));
        assert_eq!(calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn nothing_reaches_the_model_when_the_call_is_refused() {
        let (mut speech, calls) = speech("x", true);
        let long = [0.0; 16_000];
        let cancelled = Cancel::new();
        cancelled.clone().cancel();
        for (got, code) in [
            (speech.transcribe(&long[..319], "en"), "speech.too_short"),
            (
                speech.transcribe(&[f32::NAN; 320], "en"),
                "speech.bad_audio",
            ),
            (speech.transcribe(&long, "sv"), "speech.language"),
            (
                speech.transcribe_until(&long, "en", &cancelled),
                "speech.cancelled",
            ),
        ] {
            assert_eq!(got.unwrap_err().code(), code);
        }
        assert!(calls.lock().unwrap().is_empty());
        let listener = speech.listen(SegmentRules::dictation());
        assert_eq!(listener.unwrap_err().code(), "speech.model");
        assert!(speech.knows("ar-EG") && !speech.knows("sv"));
    }

    #[test]
    fn the_loaded_models_can_move_to_a_worker_thread() {
        fn is_send<T: Send>() {}
        is_send::<Speech>();
        is_send::<Cancel>();
        is_send::<Listener>();
    }
}
