// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Transcribe a WAV file with a real model:
//!
//! ```sh
//! cargo run --release -p isonomic-speech --example transcribe -- model.gguf speech.wav en
//! ```
//!
//! The file must hold 16 kHz mono 16-bit samples.

use std::process::ExitCode;
use std::time::Instant;

use isonomic_speech::{audio, Speech, SpeechModels};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [model, wav, language] = args.as_slice() else {
        eprintln!("usage: transcribe <model.gguf> <16 kHz mono .wav> <language>");
        return ExitCode::FAILURE;
    };
    match run(model, wav, language) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn run(model: &str, wav: &str, language: &str) -> Result<(), Box<dyn std::error::Error>> {
    let pcm = read_wav(&std::fs::read(wav)?)?;
    let started = Instant::now();
    let mut speech = Speech::load(&SpeechModels::new(model))?;
    println!("loaded in {} ms", started.elapsed().as_millis());
    let started = Instant::now();
    let text = speech.transcribe(&pcm, language)?;
    println!(
        "{} ms of sound in {} ms, complete: {}",
        text.audio_ms,
        started.elapsed().as_millis(),
        text.complete
    );
    println!("{}", text.text);
    Ok(())
}

/// The samples of a 16 kHz mono 16-bit WAV file.
fn read_wav(bytes: &[u8]) -> Result<Vec<f32>, String> {
    if bytes.get(..4) != Some(b"RIFF") || bytes.get(8..12) != Some(b"WAVE") {
        return Err("not a WAV file".into());
    }
    let mut rest = &bytes[12..];
    let mut right_format = false;
    while let Some((head, body)) = rest.split_at_checked(8) {
        let size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        let chunk = &body[..size.min(body.len())];
        match &head[..4] {
            b"fmt " if chunk.len() >= 16 => {
                let channels = u16::from_le_bytes([chunk[2], chunk[3]]);
                let rate = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
                let bits = u16::from_le_bytes([chunk[14], chunk[15]]);
                right_format = (channels, rate, bits) == (1, audio::SAMPLE_RATE, 16);
            }
            b"data" if right_format => {
                let samples: Vec<i16> = chunk
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| i16::from_le_bytes(*b))
                    .collect();
                return Ok(audio::from_i16(&samples));
            }
            _ => {}
        }
        rest = body.get(size + size % 2..).unwrap_or_default();
    }
    Err("the file must hold 16 kHz mono 16-bit samples".into())
}
