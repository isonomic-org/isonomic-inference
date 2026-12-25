// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The rules that cut, on made-up probabilities.

use super::*;

const LEAD: u64 = 3_200;
const TAIL: u64 = 3_200;

/// (number of frames, probability, level of the sound).
type Run = (usize, f32, f32);

/// Start, end and whether it was cut, in samples.
type Span = (u64, u64, bool);

/// Every segment of the sound these runs describe, given frame by frame.
fn segments(rules: SegmentRules, runs: &[Run]) -> Vec<Segment> {
    let mut segmenter = Segmenter::new(rules);
    let mut out = Vec::new();
    for &(frames, probability, level) in runs {
        for _ in 0..frames {
            out.extend(segmenter.push(&[level; FRAME_SAMPLES], &[probability]));
        }
    }
    out.extend(segmenter.finish());
    out
}

/// The segments as spans.
fn spans(rules: SegmentRules, runs: &[Run]) -> Vec<Span> {
    let segments = segments(rules, runs);
    segments.iter().map(|s| (s.start, s.end(), s.cut)).collect()
}

fn frames(n: u64) -> u64 {
    n * FRAME
}

#[test]
fn when_a_segment_starts_and_ends() {
    let speech = |from: u64, to: u64| (frames(from) - LEAD, frames(to) + TAIL, false);
    let table: &[(&str, &[Run], Vec<Span>)] = &[
        ("silence", &[(100, 0.1, 0.0)], vec![]),
        ("just under the start", &[(100, 0.49, 0.1)], vec![]),
        (
            "two frames are not a start",
            &[
                (20, 0.0, 0.0),
                (2, 0.9, 0.1),
                (1, 0.4, 0.1),
                (2, 0.9, 0.1),
                (40, 0.0, 0.0),
            ],
            vec![],
        ),
        (
            "speech between silences",
            &[(20, 0.0, 0.0), (30, 0.5, 0.1), (40, 0.0, 0.0)],
            vec![speech(20, 50)],
        ),
        (
            "speech from the first sample has no lead",
            &[(30, 0.9, 0.1), (40, 0.0, 0.0)],
            vec![(0, frames(30) + TAIL, false)],
        ),
        (
            "24 silent frames are a pause, 25 an end",
            &[
                (20, 0.0, 0.0),
                (10, 0.9, 0.1),
                (24, 0.34, 0.0),
                (10, 0.9, 0.1),
                (25, 0.34, 0.0),
                (10, 0.9, 0.1),
                (25, 0.0, 0.0),
            ],
            vec![speech(20, 64), speech(89, 99)],
        ),
        (
            "0.35 is not silence",
            &[
                (20, 0.0, 0.0),
                (3, 0.9, 0.1),
                (60, 0.35, 0.1),
                (25, 0.0, 0.0),
            ],
            vec![speech(20, 83)],
        ),
        (
            "7 frames (224 ms) are dropped, 8 (256 ms) kept",
            &[
                (20, 0.0, 0.0),
                (7, 0.9, 0.1),
                (30, 0.0, 0.0),
                (8, 0.9, 0.1),
                (30, 0.0, 0.0),
            ],
            vec![speech(57, 65)],
        ),
        (
            "the key is let go in the middle of a word",
            &[(20, 0.0, 0.0), (30, 0.9, 0.1)],
            vec![(frames(20) - LEAD, frames(50), false)],
        ),
        (
            "the key is let go in a pause",
            &[(20, 0.0, 0.0), (30, 0.9, 0.1), (20, 0.0, 0.0)],
            vec![speech(20, 50)],
        ),
        (
            "a probability that is not a number is silence",
            &[(20, f32::NAN, 0.1), (30, 0.9, 0.1), (25, f32::NAN, 0.0)],
            vec![speech(20, 50)],
        ),
    ];
    for (name, runs, want) in table {
        assert_eq!(&spans(SegmentRules::dictation(), runs), want, "{name}");
    }
}

#[test]
fn a_meeting_ends_a_segment_sooner() {
    let runs = [
        (20, 0.0, 0.0),
        (10, 0.9, 0.1),
        (19, 0.0, 0.0),
        (10, 0.9, 0.1),
    ];
    assert_eq!(spans(SegmentRules::meeting(), &runs).len(), 2);
    assert_eq!(spans(SegmentRules::dictation(), &runs).len(), 1);
    let shorter = [
        (20, 0.0, 0.0),
        (10, 0.9, 0.1),
        (18, 0.0, 0.0),
        (10, 0.9, 0.1),
    ];
    assert_eq!(spans(SegmentRules::meeting(), &shorter).len(), 1);
}

#[test]
fn long_speech_is_cut_at_its_quietest_frame_and_nothing_is_lost() {
    // Loud from the first sample, with one quiet frame at 420 of the 468
    // frames that fit in 15 s, and a quieter one too early to be used.
    let runs = [
        (100, 0.9, 0.5),
        (1, 0.9, 0.0),
        (319, 0.9, 0.5),
        (1, 0.9, 0.01),
        (200, 0.9, 0.5),
        (30, 0.0, 0.0),
    ];
    let got = segments(SegmentRules::dictation(), &runs);
    assert_eq!(got.len(), 2);
    let at = frames(420) + FRAME / 2;
    assert_eq!((got[0].start, got[0].end(), got[0].cut), (0, at, true));
    assert_eq!((got[1].start, got[1].cut), (at, false));
    assert_eq!(got[1].end(), frames(621) + TAIL);
}

#[test]
fn equally_quiet_frames_are_cut_where_speech_is_least_likely() {
    let runs = [(430, 0.9, 0.2), (1, 0.6, 0.2), (100, 0.9, 0.2)];
    let got = spans(SegmentRules::dictation(), &runs);
    assert_eq!(got[0].1, frames(430) + FRAME / 2);
}

#[test]
fn speech_without_a_pause_stays_whole_and_short_enough() {
    let rules = SegmentRules::dictation();
    let longest = samples_in(rules.longest_ms);
    let mut segmenter = Segmenter::new(rules);
    let mut next = 0;
    let mut check = |segment: Segment| {
        assert_eq!(segment.start, next, "a gap or an overlap");
        assert!(segment.pcm.len() as u64 <= longest);
        next = segment.end();
    };
    // Five minutes, in which every sample is its own position.
    let total = 9_375;
    for n in 0..total {
        let pcm: Vec<f32> = (0..FRAME_SAMPLES)
            .map(|i| (n * FRAME_SAMPLES + i) as f32)
            .collect();
        for segment in segmenter.push(&pcm, &[0.9]) {
            assert_eq!(segment.pcm[0] as u64, segment.start);
            check(segment);
        }
        assert!(segmenter.held.len() as u64 <= longest);
    }
    check(segmenter.finish().unwrap());
    assert_eq!(next, frames(total as u64));
}

#[test]
fn the_short_end_of_a_cut_word_is_kept_and_its_silence_is_not() {
    let quiet_at = |n| (n, 0.9, 0.5);
    // The cut falls in frame 460; 6 more frames of speech follow it, fewer
    // than a segment of its own would need.
    let word = [quiet_at(460), (1, 0.9, 0.0), (6, 0.9, 0.5), (40, 0.0, 0.1)];
    let got = spans(SegmentRules::dictation(), &word);
    assert_eq!(got.len(), 2);
    assert_eq!(got[1].1, frames(467) + TAIL);
    // The cut falls in the silence after the last word: nothing remains.
    let silence = [quiet_at(455), (60, 0.0, 0.0)];
    let got = spans(SegmentRules::dictation(), &silence);
    assert_eq!(got.len(), 1);
    assert!(got[0].2);
}

#[test]
fn silence_uses_no_memory() {
    let mut segmenter = Segmenter::new(SegmentRules::dictation());
    for _ in 0..10_000 {
        segmenter.push(&[0.0; FRAME_SAMPLES], &[0.4]);
        assert!(segmenter.held.len() as u64 <= LEAD + FRAME);
    }
}

#[test]
fn sound_without_a_score_is_kept_and_a_score_without_sound_ignored() {
    let mut segmenter = Segmenter::new(SegmentRules::dictation());
    assert!(segmenter.push(&[], &[0.9; 50]).is_empty());
    assert!(!segmenter.speaking());
    segmenter.push(&[0.1; FRAME_SAMPLES * 10], &[0.9; 10]);
    assert!(segmenter.speaking());
    segmenter.push(&[0.1; 300], &[]);
    let last = segmenter.finish().unwrap();
    assert_eq!(last.pcm.len(), FRAME_SAMPLES * 10 + 300);
}

/// Whole frames of speech, then a quiet partial one, as `finish` gets it.
fn ending_in_a_partial_frame(whole: usize, partial: usize) -> Vec<Segment> {
    let mut segmenter = Segmenter::new(SegmentRules::dictation());
    let pcm = vec![0.5; FRAME_SAMPLES * whole];
    let mut out = segmenter.push(&pcm, &vec![0.9; whole]);
    out.extend(segmenter.push(&vec![0.01; partial], &[0.6]));
    out.extend(segmenter.finish());
    out
}

#[test]
fn sound_may_end_anywhere_near_a_cut() {
    let step = 17;
    for whole in (467..470).chain(934..937) {
        for partial in (0..FRAME_SAMPLES).step_by(step) {
            let got = ending_in_a_partial_frame(whole, partial);
            let mut next = 0;
            for segment in &got {
                assert_eq!(segment.start, next, "{whole} frames and {partial}");
                assert!(segment.pcm.len() >= crate::audio::MIN_SAMPLES);
                next = segment.end();
            }
            let total = FRAME_SAMPLES * whole + partial;
            assert_eq!(next, total as u64, "{whole} frames and {partial}");
        }
    }
}

#[test]
fn a_cut_in_the_last_frame_of_speech_loses_nothing_of_it() {
    // Louder silence follows, so the quietest frame is the last with speech.
    let runs = [(460, 0.9, 0.5), (1, 0.9, 0.01), (40, 0.0, 0.1)];
    let got = spans(SegmentRules::dictation(), &runs);
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].1, frames(460) + FRAME / 2);
    assert_eq!(got[1].1, frames(461) + TAIL);
}

#[test]
fn unusual_rules_do_not_panic_or_lose_speech() {
    let never = SegmentRules {
        longest_ms: u64::MAX,
        tail_ms: u64::MAX,
        cut_within_ms: u64::MAX,
        ..SegmentRules::dictation()
    };
    let got = segments(never, &[(1000, 0.9, 0.1), (30, 0.0, 0.0)]);
    assert_eq!(got.len(), 1);
    let at_once = SegmentRules {
        end_silence_ms: 0,
        ..SegmentRules::dictation()
    };
    let got = segments(at_once, &[(200, 0.9, 0.1), (1, 0.0, 0.0)]);
    assert_eq!(got.len(), 1);
    let nothing = SegmentRules {
        longest_ms: 0,
        cut_within_ms: 0,
        ..SegmentRules::dictation()
    };
    segments(nothing, &[(50, 0.9, 0.1), (30, 0.0, 0.0)]);
}
