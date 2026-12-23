// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! `isonomic-speech-worker --listen <loopback address> --model <gguf>
//! --detection <gguf>`, with the secret in `ISONOMIC_SPEECH_KEY`. Started
//! by the worker supervisor, never by hand.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use isonomic_inference_core::SystemClock;
use isonomic_speech::{silence_library_log, worker, Speech, SpeechModels};
use isonomic_speech_client::wire::KEY_ENV;

struct Args {
    listen: SocketAddr,
    models: SpeechModels,
}

fn main() -> ExitCode {
    let outcome = parse(std::env::args_os().skip(1)).and_then(run);
    match outcome {
        Ok(never) => match never {},
        Err(e) => {
            eprintln!("isonomic-speech-worker: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Args) -> Result<std::convert::Infallible, String> {
    // The library's own log could hold what was said.
    silence_library_log();
    let key = std::env::var(KEY_ENV).map_err(|_| format!("{KEY_ENV} is not set"))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let outcome = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind(args.listen).await;
        let listener = listener.map_err(|e| format!("cannot listen on {}: {e}", args.listen))?;
        let load = move || Speech::load(&args.models);
        let served = worker::serve(listener, key, Arc::new(SystemClock), load);
        served.await.map_err(|e| e.to_string())
    });
    runtime.shutdown_background();
    outcome
}

fn parse(mut args: impl Iterator<Item = std::ffi::OsString>) -> Result<Args, String> {
    let (mut listen, mut text, mut detection) = (None, None, None);
    while let Some(name) = args.next() {
        let name = name.to_string_lossy().into_owned();
        let value = args.next().ok_or_else(|| format!("{name} needs a value"))?;
        match name.as_str() {
            "--listen" => {
                let addr = value.to_string_lossy().parse::<SocketAddr>();
                listen = Some(addr.map_err(|e| format!("--listen: {e}"))?);
            }
            "--model" => text = Some(PathBuf::from(value)),
            "--detection" => detection = Some(PathBuf::from(value)),
            _ => return Err(format!("unknown argument {name}")),
        }
    }
    let text = text.ok_or("--model is missing")?;
    let detection = detection.ok_or("--detection is missing")?;
    Ok(Args {
        listen: listen.ok_or("--listen is missing")?,
        models: SpeechModels::new(text).with_detection(detection),
    })
}
