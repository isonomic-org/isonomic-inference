// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Evidence required from the smoke conversation.

use isonomic_inference_core::ReplyTimings;

pub(crate) fn require_answer(text: &str, turn: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err(format!("the {turn} returned no answer"));
    }
    Ok(())
}

// This supervisor belongs to the serial smoke session. An empty prompt
// cannot demonstrate reuse. Reset the slot before the follow-up so even
// identical reports are valid, but a missing report cannot inherit a pass.
pub(super) fn begin_follow_up(record: impl FnOnce(ReplyTimings)) {
    record(ReplyTimings::default());
}

pub(super) fn follow_up_timings(last: Option<ReplyTimings>) -> Result<ReplyTimings, String> {
    last.filter(|reply| reply.reused_share().is_some())
        .ok_or_else(|| "the second turn reported no usable prompt timings".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report() -> ReplyTimings {
        ReplyTimings {
            cached_tokens: 300,
            prompt_tokens: 100,
            ..ReplyTimings::default()
        }
    }

    #[test]
    fn missing_follow_up_cannot_borrow_a_passing_first_turn() {
        let mut last = Some(report());
        begin_follow_up(|empty| last = Some(empty));
        assert!(follow_up_timings(last).is_err());
        assert!(follow_up_timings(None).is_err());
    }

    #[test]
    fn freshly_reported_identical_counts_are_valid() {
        let mut last = Some(report());
        begin_follow_up(|empty| last = Some(empty));
        assert_ne!(last, Some(report()));
        last = Some(report());
        assert_eq!(follow_up_timings(last), Ok(report()));
    }

    #[test]
    fn zero_reuse_is_measured_when_the_prompt_was_read() {
        let read = ReplyTimings {
            prompt_tokens: 400,
            ..ReplyTimings::default()
        };
        assert_eq!(follow_up_timings(Some(read)), Ok(read));
    }

    #[test]
    fn each_turn_needs_visible_text() {
        for turn in ["greeting", "first turn", "second turn"] {
            assert!(require_answer("", turn).is_err());
            assert!(require_answer(" \n\t", turn).is_err());
            assert!(require_answer("  the keeper  ", turn).is_ok());
        }
    }
}
