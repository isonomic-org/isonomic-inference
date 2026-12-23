// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! What a model server says one reply cost it.

use std::time::Duration;

/// A server's own account of one reply: how much of the prompt it reused
/// from the turn before, how much it had to read, and how fast it wrote.
/// The durations are the server's measurements, not a clock's here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReplyTimings {
    /// Prompt tokens kept from an earlier request, which cost nothing.
    pub cached_tokens: u32,
    /// Prompt tokens read for this request.
    pub prompt_tokens: u32,
    pub prompt_time: Duration,
    /// Tokens written.
    pub generated_tokens: u32,
    pub generation_time: Duration,
}

impl ReplyTimings {
    /// Prompt tokens read per second; `None` where nothing was measured.
    pub fn prompt_rate(&self) -> Option<f64> {
        rate(self.prompt_tokens, self.prompt_time)
    }

    /// Tokens written per second; `None` where nothing was measured.
    pub fn generation_rate(&self) -> Option<f64> {
        rate(self.generated_tokens, self.generation_time)
    }

    /// The share of the prompt that was reused, from 0 to 1; `None` for an
    /// empty prompt.
    pub fn reused_share(&self) -> Option<f64> {
        let whole = u64::from(self.cached_tokens) + u64::from(self.prompt_tokens);
        (whole > 0).then(|| f64::from(self.cached_tokens) / whole as f64)
    }
}

fn rate(tokens: u32, time: Duration) -> Option<f64> {
    (tokens > 0 && !time.is_zero()).then(|| f64::from(tokens) / time.as_secs_f64())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_and_the_reused_share() {
        let t = ReplyTimings {
            cached_tokens: 300,
            prompt_tokens: 100,
            prompt_time: Duration::from_millis(500),
            generated_tokens: 40,
            generation_time: Duration::from_secs(2),
        };
        assert_eq!(t.prompt_rate(), Some(200.0));
        assert_eq!(t.generation_rate(), Some(20.0));
        assert_eq!(t.reused_share(), Some(0.75));
        let none = ReplyTimings::default();
        assert_eq!(none.prompt_rate(), None);
        assert_eq!(none.generation_rate(), None);
        assert_eq!(none.reused_share(), None);
    }
}
