// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Dictate a WAV file through the worker process, as the engine does:
//!
//! ```sh
//! cargo build --release -p isonomic-speech --bin isonomic-speech-worker --example dictate
//! target/release/examples/dictate target/release/isonomic-speech-worker \
//!     text.gguf detection.gguf speech.wav en
//! ```
//!
//! The sound is sent 20 ms at a time, at the speed it was spoken. The file
//! must hold 16 kHz mono 16-bit samples.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use isonomic_inference_core::FixedGate;
use isonomic_speech_client::wire::{Heard, Rules};
use isonomic_speech_client::{SpeechWorker, WorkerFiles};

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [binary, text, detection, wav, language] = args.as_slice() else {
        eprintln!("usage: dictate <worker> <text.gguf> <detection.gguf> <.wav> <language>");
        return ExitCode::FAILURE;
    };
    let files = WorkerFiles {
        binary: PathBuf::from(binary),
        text: PathBuf::from(text),
        detection: PathBuf::from(detection),
    };
    match run(&files, wav, language).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

async fn run(
    files: &WorkerFiles,
    wav: &str,
    language: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let pcm = samples(&std::fs::read(wav)?)?;
    let worker = SpeechWorker::new(files, Arc::new(FixedGate::unlimited()));
    let started = Instant::now();
    worker.prepare().await?;
    println!("worker ready in {} ms", started.elapsed().as_millis());
    let mut stream = worker.open(language, Rules::Dictation).await?;
    let mut heard = Vec::new();
    let mut ticks = tokio::time::interval(Duration::from_millis(20));
    for piece in pcm.chunks(320) {
        ticks.tick().await;
        heard.extend(stream.feed(piece).await?);
    }
    let spoken = Instant::now();
    heard.extend(stream.finish().await?);
    println!(
        "last text {} ms after the sound ended",
        spoken.elapsed().as_millis()
    );
    for item in heard {
        match item {
            Heard::Text {
                start_ms,
                end_ms,
                text,
                ..
            } => println!("{start_ms} to {end_ms} ms: {text}"),
            other => println!("{other:?}"),
        }
    }
    worker.supervisor().stop().await;
    Ok(())
}

/// The samples of a 16 kHz mono 16-bit WAV file.
fn samples(file: &[u8]) -> Result<Vec<i16>, String> {
    let wrong = || "not a 16 kHz mono 16-bit WAV file".to_string();
    if file.get(..4) != Some(b"RIFF") || file.get(8..12) != Some(b"WAVE") {
        return Err(wrong());
    }
    let mut at = 12;
    let mut format_ok = false;
    while at + 8 <= file.len() {
        let id = &file[at..at + 4];
        let size =
            u32::from_le_bytes(file[at + 4..at + 8].try_into().map_err(|_| wrong())?) as usize;
        let body = file.get(at + 8..at + 8 + size).ok_or_else(wrong)?;
        match id {
            b"fmt " if body.len() >= 16 => {
                let field = |i: usize| u16::from_le_bytes([body[i], body[i + 1]]);
                let rate = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
                format_ok = field(0) == 1 && field(2) == 1 && rate == 16_000 && field(14) == 16;
            }
            b"data" if format_ok => {
                return Ok(body
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| i16::from_le_bytes(*b))
                    .collect());
            }
            _ => {}
        }
        at += 8 + size + size % 2;
    }
    Err(wrong())
}
