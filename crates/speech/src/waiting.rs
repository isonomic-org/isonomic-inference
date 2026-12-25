// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Segments that wait for the recogniser, up to a limit.

use std::collections::VecDeque;

use crate::audio::{ms_of, samples_in};
use crate::segment::Segment;

/// How much sound of one source may wait: 60 s.
pub const MAX_WAITING_MS: u64 = 60_000;

/// Sound that was dropped because too much was waiting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Lost {
    pub start_ms: u64,
    pub end_ms: u64,
}

/// The segments of one source that were not transcribed yet, oldest first.
#[derive(Debug)]
pub struct Waiting {
    limit: u64,
    samples: u64,
    segments: VecDeque<Segment>,
}

impl Default for Waiting {
    fn default() -> Self {
        Self::with_limit_ms(MAX_WAITING_MS)
    }
}

impl Waiting {
    pub fn with_limit_ms(limit_ms: u64) -> Self {
        Self {
            limit: samples_in(limit_ms),
            samples: 0,
            segments: VecDeque::new(),
        }
    }

    /// Add a segment. When more than the limit would wait, the oldest are
    /// dropped and returned, so the caller can say what is missing. The new
    /// segment itself is always kept.
    #[must_use = "lost sound has to be reported"]
    pub fn push(&mut self, segment: Segment) -> Vec<Lost> {
        self.samples += segment.pcm.len() as u64;
        self.segments.push_back(segment);
        let mut lost = Vec::new();
        while self.samples > self.limit && self.segments.len() > 1 {
            if let Some(oldest) = self.pop() {
                lost.push(Lost {
                    start_ms: oldest.start_ms(),
                    end_ms: oldest.end_ms(),
                });
            }
        }
        lost
    }

    /// The oldest segment.
    pub fn pop(&mut self) -> Option<Segment> {
        let segment = self.segments.pop_front()?;
        self.samples -= segment.pcm.len() as u64;
        Some(segment)
    }

    pub fn len(&self) -> usize {
        self.segments.len()
    }

    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    /// How much sound waits.
    pub fn waiting_ms(&self) -> u64 {
        ms_of(self.samples)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::segment::{SegmentRules, Segmenter, FRAME_SAMPLES};

    /// `count` segments of about a second, back to back.
    fn segments(count: usize) -> Vec<Segment> {
        let mut segmenter = Segmenter::new(SegmentRules::dictation());
        let mut out = Vec::new();
        for _ in 0..count {
            let pcm = vec![0.1; FRAME_SAMPLES * 50];
            let mut probabilities = vec![0.9; 20];
            probabilities.extend([0.0; 30]);
            out.extend(segmenter.push(&pcm, &probabilities));
        }
        assert_eq!(out.len(), count);
        out
    }

    #[test]
    fn the_oldest_is_dropped_and_reported_when_too_much_waits() {
        let all = segments(4);
        let one = all[1].end_ms() - all[1].start_ms();
        let mut waiting = Waiting::with_limit_ms(one * 2 + 100);
        assert!(waiting.push(all[0].clone()).is_empty());
        assert!(waiting.push(all[1].clone()).is_empty());
        let lost = waiting.push(all[2].clone());
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0].start_ms, all[0].start_ms());
        assert_eq!(lost[0].end_ms, all[0].end_ms());
        assert_eq!(waiting.len(), 2);
        assert_eq!(waiting.pop().as_ref(), Some(&all[1]));
        assert!(waiting.push(all[3].clone()).is_empty());
        assert_eq!(waiting.pop().as_ref(), Some(&all[2]));
        assert_eq!(waiting.pop().as_ref(), Some(&all[3]));
        assert!(waiting.pop().is_none() && waiting.is_empty());
        assert_eq!(waiting.waiting_ms(), 0);
    }

    #[test]
    fn a_segment_over_the_limit_is_still_kept_when_it_is_the_newest() {
        let all = segments(2);
        let mut waiting = Waiting::with_limit_ms(10);
        assert!(waiting.push(all[0].clone()).is_empty());
        assert_eq!(waiting.push(all[1].clone()).len(), 1);
        assert_eq!(waiting.len(), 1);
    }

    #[test]
    fn a_minute_of_the_longest_segments_may_wait() {
        assert_eq!(Waiting::default().limit, 60 * 16_000);
        assert!(SegmentRules::dictation().longest_ms < MAX_WAITING_MS);
    }
}
