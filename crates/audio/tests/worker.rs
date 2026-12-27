// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The audio worker against a stand-in for the audio.cpp server: started on
//! a private socket when first asked, sent speech and music requests in the
//! server's own shapes, and its answers read back as WAV files.
#![cfg(unix)]

use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use isonomic_audio::{
    AudioConfig, AudioError, AudioWorker, Backend, Family, MusicRequest, SpeechRequest,
    DEFAULT_REQUEST_TIMEOUT,
};
use isonomic_inference_core::FixedGate;
use isonomic_inference_testkit::{
    process_gone, read_lines, wait_until, write_model, write_script, RECORDING_STANDIN,
};
use tokio::net::UnixListener;

const WAV: &[u8] = b"RIFF\x24\0\0\0WAVEfmt \x10\0\0\0";

/// What the stand-in server was asked: path and JSON body.
type Seen = Arc<Mutex<Vec<(String, serde_json::Value)>>>;

async fn answer(
    request: Request<Incoming>,
    seen: Seen,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let path = request.uri().path().to_string();
    let body = request.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
    seen.lock().unwrap().push((path.clone(), json.clone()));
    let (status, reply) = match path.as_str() {
        "/health" => (StatusCode::OK, Bytes::from_static(b"{\"status\":\"ok\"}")),
        "/v1/audio/speech" if json["voice"] == "silent" => {
            std::future::pending::<()>().await;
            unreachable!()
        }
        "/v1/audio/speech" if json["voice"] == "slow" => {
            tokio::time::sleep(Duration::from_millis(400)).await;
            (StatusCode::OK, Bytes::from_static(WAV))
        }
        "/v1/audio/speech" if json["voice"] == "nobody" => (
            StatusCode::BAD_REQUEST,
            Bytes::from_static(
                b"{\"error\":{\"message\":\"unknown voice nobody\",\"type\":\"invalid_request_error\"}}",
            ),
        ),
        "/v1/audio/speech" => (StatusCode::OK, Bytes::from_static(WAV)),
        "/v1/tasks/run" => {
            let audio = base64::engine::general_purpose::STANDARD.encode(WAV);
            let reply = serde_json::json!({ "audio": audio, "timing": null });
            (StatusCode::OK, Bytes::from(reply.to_string()))
        }
        _ => (StatusCode::NOT_FOUND, Bytes::new()),
    };
    Ok(Response::builder()
        .status(status)
        .body(Full::new(reply))
        .unwrap())
}

/// Serve as audio.cpp would on `socket`.
fn serve(socket: &Path, seen: Seen) {
    let listener = UnixListener::bind(socket).unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let seen = Arc::clone(&seen);
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |r| answer(r, Arc::clone(&seen)));
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
}

struct Rig {
    _dir: tempfile::TempDir,
    worker: AudioWorker,
    seen: Seen,
    args: Vec<String>,
}

/// A worker for `family` whose first request has started the stand-in;
/// the test then serves on the socket it was told to use.
async fn rig(family: Family, request_timeout: Duration) -> (Rig, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let bin = write_script(dir.path(), "audiocpp_server", RECORDING_STANDIN);
    let mut config = AudioConfig::new(bin, write_model(dir.path()), family, dir.path().join("s"));
    config.backend = Backend::Cpu;
    config.request_timeout = request_timeout;
    let worker = AudioWorker::new(&config, Arc::new(FixedGate::unlimited()));
    let starting = tokio::spawn({
        let supervisor = Arc::clone(worker.supervisor());
        async move { supervisor.ensure_running().await }
    });
    let args_file = dir.path().join("args.txt");
    wait_until("the stand-in to record its start", || args_file.exists()).await;
    let args = read_lines(&args_file);
    let socket = PathBuf::from(args[1].strip_prefix("unix:").unwrap());
    let seen = Seen::default();
    serve(&socket, Arc::clone(&seen));
    starting.await.unwrap().unwrap();
    let rig = Rig {
        _dir: dir,
        worker,
        seen,
        args,
    };
    (rig, socket)
}

fn last_request(seen: &Seen) -> (String, serde_json::Value) {
    seen.lock().unwrap().last().cloned().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn speech_is_asked_for_over_the_socket_and_comes_back_as_a_wav_file() {
    let (rig, socket) = rig(Family::Kokoro, Duration::from_millis(600)).await;
    let at = |flag: &str| rig.args[rig.args.iter().position(|a| a == flag).unwrap() + 1].clone();
    assert_eq!(at("--family"), "kokoro_tts");
    assert_eq!(at("--backend"), "cpu");

    let request = SpeechRequest {
        text: "Hello there.".into(),
        voice: Some("af_heart".into()),
        language: Some("en-us".into()),
        speed: None,
    };
    let wav = rig.worker.speak(&request).await.unwrap();
    assert_eq!(&wav.0[..], WAV);
    let (path, body) = last_request(&rig.seen);
    assert_eq!(path, "/v1/audio/speech");
    assert_eq!(body["model"], "model");
    assert_eq!(body["input"], "Hello there.");
    assert_eq!(body["voice"], "af_heart");

    // A voice the model does not have is the caller's to fix.
    let unknown = SpeechRequest {
        voice: Some("nobody".into()),
        ..request
    };
    let err = rig.worker.speak(&unknown).await.unwrap_err();
    assert!(
        matches!(&err, AudioError::Refused { message } if message.contains("nobody")),
        "{err}"
    );

    // Requests take turns, and the time limit counts only a request's own
    // turn: the second of two slow ones waits longer than the limit in all,
    // and is still answered.
    let slow = SpeechRequest {
        voice: Some("slow".into()),
        ..Default::default()
    };
    let (one, two) = tokio::join!(rig.worker.speak(&slow), rig.worker.speak(&slow));
    assert!(one.is_ok() && two.is_ok(), "{one:?} {two:?}");

    // A server that never answers is given up on and stopped, so the next
    // request does not wait behind its job.
    let pid = rig.worker.supervisor().pid().await.unwrap();
    let silent = SpeechRequest {
        voice: Some("silent".into()),
        ..Default::default()
    };
    let err = rig.worker.speak(&silent).await.unwrap_err();
    assert!(err.to_string().contains("no answer within"), "{err}");
    assert_eq!(rig.worker.supervisor().in_flight(), 0);
    assert!(process_gone(pid), "the hung server was left running");
    assert!(!socket.exists());

    // A voice does not make music.
    let music = MusicRequest::default();
    assert!(matches!(
        rig.worker.make_music(&music).await,
        Err(AudioError::WrongJob(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn music_is_a_task_whose_sound_comes_back_in_base64() {
    let (rig, _) = rig(Family::AceStep, DEFAULT_REQUEST_TIMEOUT).await;
    let request = MusicRequest {
        prompt: "warm lo-fi hip hop".into(),
        lyrics: None,
        duration_secs: Some(30.0),
        seed: Some(7),
    };
    let wav = rig.worker.make_music(&request).await.unwrap();
    assert_eq!(&wav.0[..], WAV);
    let (path, body) = last_request(&rig.seen);
    assert_eq!(path, "/v1/tasks/run");
    // Too long, or no length at all, is turned down before the server.
    for secs in [0.0, -1.0, 601.0, f32::NAN] {
        let long = MusicRequest {
            duration_secs: Some(secs),
            ..request.clone()
        };
        let err = rig.worker.make_music(&long).await.unwrap_err();
        assert!(matches!(err, AudioError::Refused { .. }), "{secs}: {err}");
    }
    assert_eq!(last_request(&rig.seen).0, "/v1/tasks/run");
    assert_eq!(
        rig.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| p == "/v1/tasks/run")
            .count(),
        1
    );
    assert_eq!(body["request"]["task_route"], "text2music");
    assert_eq!(body["request"]["seed"], "7");
    assert!(matches!(
        rig.worker.speak(&SpeechRequest::default()).await,
        Err(AudioError::WrongJob(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_given_up_on_has_its_server_stopped() {
    let (rig, socket) = rig(Family::Kokoro, DEFAULT_REQUEST_TIMEOUT).await;
    let pid = rig.worker.supervisor().pid().await.unwrap();
    let worker = Arc::new(rig.worker);
    let asking = tokio::spawn({
        let worker = Arc::clone(&worker);
        async move {
            let silent = SpeechRequest {
                voice: Some("silent".into()),
                ..Default::default()
            };
            worker.speak(&silent).await
        }
    });
    let seen = Arc::clone(&rig.seen);
    wait_until("the request to reach the server", || {
        seen.lock()
            .unwrap()
            .iter()
            .any(|(path, _)| path == "/v1/audio/speech")
    })
    .await;
    asking.abort();
    wait_until("the server to be stopped", || process_gone(pid)).await;
    wait_until("its socket to be removed", || !socket.exists()).await;
}
