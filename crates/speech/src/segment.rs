// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Cutting a stream of sound into segments, from one speech probability
//! per frame. Pure: no model, no clock.

use std::collections::VecDeque;

use crate::audio::{ms_of, samples_in};

/// Samples per speech probability: 32 ms.
pub const FRAME_SAMPLES: usize = 512;

const FRAME: u64 = FRAME_SAMPLES as u64;

/// When a segment starts and ends. Times are in milliseconds.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct SegmentRules {
    /// A frame at or above this may start speech.
    pub start_probability: f32,
    /// This many such frames in a row start a segment.
    pub start_frames: u32,
    /// The segment begins this long before the first of them.
    pub lead_ms: u64,
    /// A frame below this is silence.
    pub end_probability: f32,
    /// Silence this long ends the segment.
    pub end_silence_ms: u64,
    /// How much of that silence stays in the segment.
    pub tail_ms: u64,
    /// No segment is longer; a longer one is cut. Only sound that was
    /// never scored, because the scoring failed, may come out longer.
    pub longest_ms: u64,
    /// The cut is at the quietest frame of the last part, this long.
    pub cut_within_ms: u64,
    /// Speech shorter than this, lead and tail not counted, is dropped.
    pub shortest_ms: u64,
}

impl SegmentRules {
    /// For one person dictating: a pause for thought does not end it.
    pub fn dictation() -> Self {
        Self {
            start_probability: 0.5,
            start_frames: 3,
            lead_ms: 200,
            end_probability: 0.35,
            end_silence_ms: 800,
            tail_ms: 200,
            longest_ms: 15_000,
            cut_within_ms: 3_000,
            shortest_ms: 250,
        }
    }

    /// For a conversation, where turns follow each other faster.
    pub fn meeting() -> Self {
        Self {
            end_silence_ms: 600,
            ..Self::dictation()
        }
    }
}

/// A stretch of sound with speech in it.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Segment {
    pub pcm: Vec<f32>,
    /// Position of the first sample in the stream.
    pub start: u64,
    /// True when it was cut for its length: the next segment goes on where
    /// this one ends, perhaps in the middle of a sentence.
    pub cut: bool,
}

impl Segment {
    /// Position just after the last sample.
    pub fn end(&self) -> u64 {
        self.start + self.pcm.len() as u64
    }

    pub fn start_ms(&self) -> u64 {
        ms_of(self.start)
    }

    pub fn end_ms(&self) -> u64 {
        ms_of(self.end())
    }
}

/// One scored frame inside the current segment.
struct Frame {
    start: u64,
    probability: f32,
    /// Mean square of its samples.
    loudness: f32,
}

/// The segment that is open.
struct Open {
    start: u64,
    /// Start of the first frame with speech, if any.
    first_speech: Option<u64>,
    /// End of the last frame with speech.
    last_speech: u64,
    silent_frames: u64,
    /// It goes on from a segment that was cut.
    continued: bool,
    /// Its latest frames, as many as a cut looks at.
    recent: VecDeque<Frame>,
}

/// Cuts one stream into segments. Memory stays below the longest segment
/// and its lead.
pub struct Segmenter {
    rules: SegmentRules,
    /// Sound that may still belong to a segment.
    held: VecDeque<f32>,
    /// Position of the first held sample.
    base: u64,
    /// Position up to which frames were scored.
    scored: u64,
    /// Frames in a row that may start speech, while no segment is open.
    rising: u32,
    open: Option<Open>,
}

impl Segmenter {
    pub fn new(rules: SegmentRules) -> Self {
        Self {
            rules,
            held: VecDeque::new(),
            base: 0,
            scored: 0,
            rising: 0,
            open: None,
        }
    }

    /// Whether a segment is open: the person is speaking, or has only just
    /// stopped.
    pub fn speaking(&self) -> bool {
        self.open.is_some()
    }

    /// Add sound and the probabilities of the frames it completed, in
    /// order. Sound may run ahead of its probabilities. A probability
    /// without sound is ignored; one that is not a number counts as silence.
    pub fn push(&mut self, pcm: &[f32], probabilities: &[f32]) -> Vec<Segment> {
        self.held.extend(pcm);
        let mut done = Vec::new();
        for &p in probabilities {
            let end = (self.scored + FRAME).min(self.total());
            if end == self.scored {
                break;
            }
            let frame = Frame {
                start: self.scored,
                probability: if p.is_finite() { p } else { 0.0 },
                loudness: self.loudness(self.scored, end),
            };
            self.scored = end;
            done.extend(self.step(frame, end));
        }
        done
    }

    /// The sound is over: what is left of the open segment, if it holds
    /// speech. When whole frames were never scored, because the scoring
    /// failed, they count as speech, whether or not a segment was open.
    pub fn finish(mut self) -> Option<Segment> {
        if self.total() - self.scored >= FRAME {
            return self.finish_unscored();
        }
        let open = self.open.take()?;
        let unscored = self.total() > self.scored;
        let end = if unscored {
            self.total()
        } else {
            self.tail_end(&open)
        };
        self.close(open, end)
    }

    fn finish_unscored(&mut self) -> Option<Segment> {
        let start = self.open.take().map_or(self.base, |open| open.start);
        let pcm = self.take(start, self.total());
        Some(Segment {
            pcm,
            start,
            cut: false,
        })
    }

    fn total(&self) -> u64 {
        self.base + self.held.len() as u64
    }

    fn step(&mut self, frame: Frame, end: u64) -> Option<Segment> {
        let Some(mut open) = self.open.take() else {
            self.wait_for_speech(&frame, end);
            return None;
        };
        if frame.probability < self.rules.end_probability {
            open.silent_frames += 1;
        } else {
            open.silent_frames = 0;
            open.first_speech.get_or_insert(frame.start);
            open.last_speech = end;
        }
        let window = samples_in(self.rules.cut_within_ms);
        open.recent.push_back(frame);
        while open
            .recent
            .front()
            .is_some_and(|f| f.start.saturating_add(window) < end)
        {
            open.recent.pop_front();
        }
        if open.silent_frames > 0
            && open.silent_frames * FRAME >= samples_in(self.rules.end_silence_ms)
        {
            let to = self.tail_end(&open);
            return self.close(open, to);
        }
        // Cut before the next frame would make it too long.
        if end - open.start + FRAME > samples_in(self.rules.longest_ms) {
            return Some(self.cut(open));
        }
        self.open = Some(open);
        None
    }

    fn wait_for_speech(&mut self, frame: &Frame, end: u64) {
        let lead = samples_in(self.rules.lead_ms);
        if frame.probability < self.rules.start_probability {
            self.rising = 0;
        } else {
            self.rising += 1;
        }
        let first = end.saturating_sub(u64::from(self.rising) * FRAME);
        // Sound before the lead can no longer be part of a segment.
        self.drop_before(first.saturating_sub(lead));
        if self.rising > 0 && self.rising >= self.rules.start_frames {
            self.rising = 0;
            self.open = Some(Open {
                start: self.base,
                first_speech: Some(first),
                last_speech: end,
                silent_frames: 0,
                continued: false,
                recent: VecDeque::new(),
            });
        }
    }

    /// Where a segment that ends in silence ends.
    fn tail_end(&self, open: &Open) -> u64 {
        let tail = samples_in(self.rules.tail_ms);
        open.last_speech.saturating_add(tail).min(self.scored)
    }

    /// End the segment at `end`; `None` if it holds too little speech.
    fn close(&mut self, open: Open, end: u64) -> Option<Segment> {
        let pcm = self.take(open.start, end);
        // What goes on from a cut may be the short end of a word: any
        // speech at all keeps it.
        let speech = open.last_speech - open.first_speech?;
        let enough = open.continued || speech >= samples_in(self.rules.shortest_ms);
        enough.then_some(Segment {
            pcm,
            start: open.start,
            cut: false,
        })
    }

    /// Cut at the middle of the quietest recent frame; the rest stays open.
    /// Never in the very last frame: it may be a partial one, and what
    /// remains has to be long enough to transcribe if the sound ends here.
    fn cut(&mut self, open: Open) -> Segment {
        let before_last = open.recent.iter().rev().skip(1);
        let quietest = before_last.min_by(|a, b| {
            let loudness = a.loudness.total_cmp(&b.loudness);
            // Equally quiet: the least like speech, then the latest.
            loudness
                .then(a.probability.total_cmp(&b.probability))
                .then(b.start.cmp(&a.start))
        });
        let at = quietest.map_or(self.scored, |f| f.start + FRAME / 2);
        // The second half of the cut frame is the first sound of the rest.
        let in_speech = quietest.is_some_and(|f| f.probability >= self.rules.end_probability);
        let pcm = self.take(open.start, at);
        let recent: VecDeque<Frame> = open.recent.into_iter().filter(|f| f.start >= at).collect();
        let is_speech = |f: &&Frame| f.probability >= self.rules.end_probability;
        let first_speech = if in_speech {
            Some(at)
        } else {
            recent.iter().find(is_speech).map(|f| f.start)
        };
        let last = recent.iter().rev().find(is_speech);
        self.open = Some(Open {
            start: at,
            first_speech,
            last_speech: last.map_or(at + if in_speech { FRAME / 2 } else { 0 }, |f| {
                f.start + FRAME
            }),
            silent_frames: open.silent_frames,
            continued: true,
            recent,
        });
        Segment {
            pcm,
            start: open.start,
            cut: true,
        }
    }

    /// Remove and return `[start, end)`, and drop what is before it.
    fn take(&mut self, start: u64, end: u64) -> Vec<f32> {
        self.drop_before(start);
        let count = (end - start) as usize;
        self.base = end;
        self.held.drain(..count).collect()
    }

    fn drop_before(&mut self, position: u64) {
        if position > self.base {
            self.held.drain(..(position - self.base) as usize);
            self.base = position;
        }
    }

    fn loudness(&self, start: u64, end: u64) -> f32 {
        let range = (start - self.base) as usize..(end - self.base) as usize;
        let count = range.len() as f32;
        self.held.range(range).map(|s| s * s).sum::<f32>() / count
    }
}

#[cfg(test)]
#[path = "segment_tests.rs"]
mod tests;
