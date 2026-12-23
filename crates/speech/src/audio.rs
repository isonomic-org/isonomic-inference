// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The one format sound has here: 16 kHz, one channel, `f32` from -1 to 1.

use crate::error::SpeechError;

/// Samples per second of all sound given to this crate.
pub const SAMPLE_RATE: u32 = 16_000;

/// The shortest sound accepted: 20 ms. A model may need a little more.
pub const MIN_SAMPLES: usize = SAMPLE_RATE as usize / 50;

/// The longest sound accepted in one call: 30 minutes.
pub const MAX_SAMPLES: usize = SAMPLE_RATE as usize * 60 * 30;

const PER_MS: u64 = SAMPLE_RATE as u64 / 1000;

/// Samples in `ms` milliseconds.
pub const fn samples_in(ms: u64) -> u64 {
    ms.saturating_mul(PER_MS)
}

/// The length of `samples` in milliseconds, rounded down.
pub const fn ms_of(samples: u64) -> u64 {
    samples / PER_MS
}

/// Convert 16-bit samples, as a microphone gives them.
pub fn from_i16(samples: &[i16]) -> Vec<f32> {
    samples.iter().map(|&s| f32::from(s) / 32_768.0).collect()
}

/// Refuse sound the model cannot be given: too short, too long, or with a
/// sample that is not a number.
pub(crate) fn check(pcm: &[f32]) -> Result<(), SpeechError> {
    if pcm.len() < MIN_SAMPLES {
        return Err(SpeechError::TooShort);
    }
    if pcm.len() > MAX_SAMPLES {
        return Err(SpeechError::TooLong);
    }
    check_samples(pcm)
}

/// Refuse a sample that is not a finite number.
pub(crate) fn check_samples(pcm: &[f32]) -> Result<(), SpeechError> {
    if pcm.iter().all(|s| s.is_finite()) {
        Ok(())
    } else {
        Err(SpeechError::BadAudio)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_convert_both_ways() {
        assert_eq!(samples_in(20), MIN_SAMPLES as u64);
        assert_eq!(samples_in(1000), 16_000);
        assert_eq!(ms_of(16_000), 1000);
        assert_eq!(ms_of(15), 0);
    }

    #[test]
    fn sixteen_bit_samples_stay_inside_the_range() {
        assert_eq!(from_i16(&[0, i16::MIN, 16_384]), [0.0, -1.0, 0.5].to_vec());
        assert!(from_i16(&[i16::MAX])[0] < 1.0);
    }

    #[test]
    fn sound_is_checked_for_length_and_for_numbers() {
        assert_eq!(check(&vec![0.0; MIN_SAMPLES]), Ok(()));
        assert_eq!(
            check(&vec![0.0; MIN_SAMPLES - 1]),
            Err(SpeechError::TooShort)
        );
        assert_eq!(
            check(&vec![0.0; MAX_SAMPLES + 1]),
            Err(SpeechError::TooLong)
        );
        for bad in [f32::NAN, f32::INFINITY] {
            let mut pcm = vec![0.0; MIN_SAMPLES];
            pcm[7] = bad;
            assert_eq!(check(&pcm), Err(SpeechError::BadAudio));
        }
    }
}
