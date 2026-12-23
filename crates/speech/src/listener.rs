// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! [`Listener`]: sound in, segments out. Joins the model that tells speech
//! from silence to the rules that cut.

use std::fmt;

use crate::audio;
use crate::engine::Detector;
use crate::error::SpeechError;
use crate::segment::{Segment, SegmentRules, Segmenter};

/// Listens to one source, from its first sample to its last. Make one with
/// [`Speech::listen`](crate::Speech::listen) for every dictation, and one
/// for each side of a call.
pub struct Listener {
    detector: Box<dyn Detector>,
    segmenter: Segmenter,
}

impl fmt::Debug for Listener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Listener")
            .field("speaking", &self.speaking())
            .finish_non_exhaustive()
    }
}

impl Listener {
    pub(crate) fn new(detector: Box<dyn Detector>, rules: SegmentRules) -> Self {
        Self {
            detector,
            segmenter: Segmenter::new(rules),
        }
    }

    /// Add sound of any length and get the segments it completed. Sound
    /// that is refused ([`SpeechError::BadAudio`]) changes nothing. After
    /// any other error call [`finish`](Self::finish), which still returns
    /// what was being said, and make a new listener.
    pub fn feed(&mut self, pcm: &[f32]) -> Result<Vec<Segment>, SpeechError> {
        audio::check_samples(pcm)?;
        match self.detector.feed(pcm) {
            Ok(probabilities) => Ok(self.segmenter.push(pcm, &probabilities)),
            Err(e) => {
                // Keep the sound: it may be the end of what was said.
                self.segmenter.push(pcm, &[]);
                Err(e)
            }
        }
    }

    /// The sound is over (the key was let go): what was being said, if
    /// anything. Two segments when the last frame made one too long.
    pub fn finish(mut self) -> Vec<Segment> {
        // The last, partial frame. Without its score its sound is kept.
        let last = self.detector.flush().unwrap_or_default();
        let mut rest = self.segmenter.push(&[], &last);
        rest.extend(self.segmenter.finish());
        rest
    }

    /// Whether the person is speaking now, or has only just stopped.
    pub fn speaking(&self) -> bool {
        self.segmenter.speaking()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::segment::FRAME_SAMPLES;

    /// Scores a frame as speech when its first sample is not zero, and
    /// fails once it has scored `fail_after` frames.
    struct Fake {
        partial: Vec<f32>,
        scored: usize,
        fail_after: usize,
    }

    fn listener(fail_after: usize) -> Listener {
        let fake = Fake {
            partial: Vec::new(),
            scored: 0,
            fail_after,
        };
        Listener::new(Box::new(fake), SegmentRules::dictation())
    }

    fn score(frame: &[f32]) -> f32 {
        f32::from(u8::from(frame[0] != 0.0))
    }

    impl Detector for Fake {
        fn feed(&mut self, pcm: &[f32]) -> Result<Vec<f32>, SpeechError> {
            if self.scored >= self.fail_after {
                return Err(SpeechError::Failed("stand-in".into()));
            }
            self.partial.extend(pcm);
            let whole = self.partial.len() / FRAME_SAMPLES * FRAME_SAMPLES;
            let frames: Vec<f32> = self.partial.drain(..whole).collect();
            let scores: Vec<f32> = frames.chunks(FRAME_SAMPLES).map(score).collect();
            self.scored += scores.len();
            Ok(scores)
        }

        fn flush(&mut self) -> Result<Vec<f32>, SpeechError> {
            let rest = std::mem::take(&mut self.partial);
            Ok(rest.chunks(FRAME_SAMPLES).map(score).collect())
        }
    }

    /// One second of silence, two of speech, two of silence, one of speech.
    fn sound() -> Vec<f32> {
        let mut pcm = Vec::new();
        for (seconds, level) in [(1, 0.0), (2, 0.5), (2, 0.0), (1, 0.5)] {
            pcm.extend(vec![level; 16_000 * seconds]);
        }
        pcm
    }

    #[test]
    fn the_size_of_the_pieces_does_not_change_the_segments() {
        let whole = {
            let mut l = listener(usize::MAX);
            let mut got = l.feed(&sound()).unwrap();
            assert!(l.speaking());
            got.extend(l.finish());
            got
        };
        assert_eq!(whole.len(), 2);
        assert_eq!(whole[1].end(), sound().len() as u64);
        for size in [1, 320, 511, 513, 4000] {
            let mut l = listener(usize::MAX);
            let mut got = Vec::new();
            for piece in sound().chunks(size) {
                got.extend(l.feed(piece).unwrap());
            }
            got.extend(l.finish());
            assert_eq!(got, whole, "pieces of {size}");
        }
    }

    #[test]
    fn speech_survives_a_detector_that_fails() {
        let mut l = listener(20);
        l.feed(&vec![0.5; FRAME_SAMPLES * 20]).unwrap();
        assert!(l.feed(&vec![0.5; FRAME_SAMPLES * 5]).is_err());
        let rest = l.finish();
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].pcm.len(), FRAME_SAMPLES * 25);
    }

    #[test]
    fn sound_a_failing_detector_never_scored_is_kept_too() {
        // Nothing was scored; then too little for a segment of its own.
        for scored in [0, 5] {
            let mut l = listener(scored);
            let mut fed = 0;
            if scored > 0 {
                fed = FRAME_SAMPLES * scored;
                l.feed(&vec![0.5; fed]).unwrap();
            }
            assert!(l.feed(&vec![0.5; 32_000]).is_err());
            let rest = l.finish();
            assert_eq!(rest.len(), 1);
            assert_eq!(rest[0].pcm.len(), fed + 32_000);
        }
    }

    #[test]
    fn refused_sound_changes_nothing() {
        let mut l = listener(usize::MAX);
        let bad = [0.5, f32::NAN];
        assert_eq!(l.feed(&bad), Err(SpeechError::BadAudio));
        l.feed(&vec![0.5; FRAME_SAMPLES * 20]).unwrap();
        assert_eq!(l.finish()[0].pcm.len(), FRAME_SAMPLES * 20);
    }

    #[test]
    fn silence_gives_nothing() {
        let mut l = listener(usize::MAX);
        assert!(l.feed(&vec![0.0; 160_000]).unwrap().is_empty());
        assert!(!l.speaking());
        assert!(l.finish().is_empty());
    }
}
