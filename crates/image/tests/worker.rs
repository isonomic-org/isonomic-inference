// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The picture worker against a stand-in for sd-server: started on a
//! private socket when first asked, jobs submitted in the server's own
//! shapes and asked after until done, and pictures and videos read back.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use bytes::Bytes;
use isonomic_image::{
    Family, ImageConfig, ImageError, ImageRequest, ImageWorker, ModelFiles, VideoRequest,
};
use isonomic_inference_core::FixedGate;
use isonomic_inference_testkit::{
    process_gone, read_lines, serve_on_socket, wait_until, write_model, write_script,
    SocketRequest, RECORDING_STANDIN,
};
use isonomic_worker_client::{Method, StatusCode};
use serde_json::json;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
const WEBM: &[u8] = b"\x1a\x45\xdf\xa3\x01\0\0\0";

/// What the stand-in was asked: the submitted bodies, and how many times
/// it was asked after a job.
#[derive(Default)]
struct Seen {
    submitted: Vec<(String, serde_json::Value)>,
    polls: usize,
}

type Shared = Arc<Mutex<Seen>>;

fn reply(status: StatusCode, body: serde_json::Value) -> (StatusCode, Bytes) {
    (status, Bytes::from(body.to_string()))
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// sd-server's job API. A job's id is its prompt's first word, which says
/// how it ends; each one is still running when first asked after.
async fn answer(request: SocketRequest, seen: Shared) -> (StatusCode, Bytes) {
    let path = request.path.clone();
    if request.method == Method::GET && path == "/sdcpp/v1/capabilities" {
        return reply(StatusCode::OK, json!({ "model": {} }));
    }
    if request.method == Method::POST {
        let body = request.json();
        let prompt = body["prompt"].as_str().unwrap_or_default();
        let prompt = prompt.split(' ').next().unwrap_or_default().to_string();
        seen.lock().unwrap().submitted.push((path, body));
        return match prompt.as_str() {
            "bad" => reply(
                StatusCode::BAD_REQUEST,
                json!({ "error": "width must be a multiple of 16" }),
            ),
            "busy" => reply(
                StatusCode::TOO_MANY_REQUESTS,
                json!({ "error": "job queue is full" }),
            ),
            "lost" => reply(StatusCode::ACCEPTED, json!({})),
            _ => reply(
                StatusCode::ACCEPTED,
                json!({ "id": prompt, "poll_url": "" }),
            ),
        };
    }
    let Some(id) = path.strip_prefix("/sdcpp/v1/jobs/") else {
        return (StatusCode::NOT_FOUND, Bytes::new());
    };
    let first = {
        let mut seen = seen.lock().unwrap();
        seen.polls += 1;
        seen.polls % 2 == 1
    };
    if id == "vanish" {
        return (StatusCode::NOT_FOUND, Bytes::new());
    }
    if id == "odd" {
        return reply(StatusCode::OK, json!({ "id": id, "status": "paused" }));
    }
    if first || id == "forever" {
        return reply(StatusCode::OK, json!({ "id": id, "status": "generating" }));
    }
    let job = match id {
        "melt" => json!({ "id": id, "status": "failed",
            "error": { "code": "generation_failed", "message": "out of memory" } }),
        "waves" => json!({ "id": id, "status": "completed", "result": {
            "output_format": "webm", "mime_type": "video/webm", "fps": 16,
            "frame_count": 33, "b64_json": b64(WEBM) } }),
        _ => json!({ "id": id, "status": "completed", "result": {
            "output_format": "png", "images": [{ "index": 0, "b64_json": b64(PNG) }] } }),
    };
    reply(StatusCode::OK, job)
}

struct Rig {
    dir: tempfile::TempDir,
    worker: ImageWorker,
    seen: Shared,
    args: Vec<String>,
    socket: PathBuf,
}

fn config(dir: &std::path::Path, family: Family) -> ImageConfig {
    let bin = write_script(dir, "sd-server", RECORDING_STANDIN);
    let weights = write_model(dir);
    let files = ModelFiles {
        text_encoder: weights.clone(),
        decoder: weights.clone(),
        weights,
    };
    let mut config = ImageConfig::new(bin, files, family, dir.join("s"), dir.join("work"));
    config.poll_interval = Duration::from_millis(10);
    config
}

/// A worker for `family` whose server has started; the test serves on the
/// socket it was told to use.
async fn rig(family: Family, request_timeout: Duration) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(dir.path(), family);
    config.request_timeout = request_timeout;
    let worker = ImageWorker::new(&config, Arc::new(FixedGate::unlimited()));
    let starting = tokio::spawn({
        let supervisor = Arc::clone(worker.supervisor());
        async move { supervisor.ensure_running().await }
    });
    let args_file = dir.path().join("args.txt");
    wait_until("the stand-in to record its start", || args_file.exists()).await;
    let args = read_lines(&args_file);
    assert_eq!(args[0], "--listen-ip");
    let socket = PathBuf::from(&args[1]);
    let seen = Shared::default();
    let shared = Arc::clone(&seen);
    serve_on_socket(&socket, move |request| answer(request, Arc::clone(&shared)));
    starting.await.unwrap().unwrap();
    Rig {
        dir,
        worker,
        seen,
        args,
        socket,
    }
}

fn last_submitted(rig: &Rig) -> (String, serde_json::Value) {
    rig.seen.lock().unwrap().submitted.last().cloned().unwrap()
}

fn prompt(text: &str) -> ImageRequest {
    ImageRequest {
        prompt: text.into(),
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_is_submitted_asked_after_and_read_back_as_png() {
    let rig = rig(Family::Flux2Klein, Duration::from_secs(30)).await;
    assert!(rig.socket.to_string_lossy().ends_with(".sock"));
    // Its folders were made, private, before it started.
    // Links resolved: on macOS the temporary folder is under one.
    let work = rig.dir.path().canonicalize().unwrap().join("work");
    for name in [
        "models",
        "scripts",
        "output",
        "loras",
        "embeddings",
        "upscalers",
    ] {
        let folder = work.join(name);
        let named = folder.to_string_lossy().into_owned();
        assert!(rig.args.contains(&named), "{name}");
        let mode = folder.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "{name}");
    }

    let request = ImageRequest {
        seed: Some(3),
        ..prompt("a lighthouse at dusk")
    };
    let png = rig.worker.make_image(&request).await.unwrap();
    assert_eq!(&png.0[..], PNG);
    let (path, body) = last_submitted(&rig);
    assert_eq!(path, "/sdcpp/v1/img_gen");
    assert_eq!(body["seed"], 3);
    assert_eq!(body["sample_params"]["sample_steps"], 4);
    assert!(
        rig.seen.lock().unwrap().polls >= 2,
        "not asked after until done"
    );

    // An edit sends its picture along.
    let edit = ImageRequest {
        image: Some(Bytes::from_static(PNG)),
        ..prompt("make it snow")
    };
    rig.worker.make_image(&edit).await.unwrap();
    assert_eq!(last_submitted(&rig).1["ref_images"], json!([b64(PNG)]));

    // A request the server turns down is the caller's to fix; a full queue
    // or a failed job is not.
    let err = rig.worker.make_image(&prompt("bad")).await.unwrap_err();
    assert!(
        matches!(&err, ImageError::Refused { message } if message.contains("16")),
        "{err}"
    );
    for (text, says) in [("busy", "queue is full"), ("melt", "out of memory")] {
        let err = rig.worker.make_image(&prompt(text)).await.unwrap_err();
        assert!(
            matches!(&err, ImageError::Failed(m) if m.contains(says)),
            "{text}: {err}"
        );
    }

    // A prompt that names a LoRA, which the server would load as a file,
    // is turned down before the server is asked.
    let asked = rig.seen.lock().unwrap().submitted.len();
    let err = rig
        .worker
        .make_image(&prompt("x <lora:/etc/y:1>"))
        .await
        .unwrap_err();
    assert!(matches!(err, ImageError::Refused { .. }), "{err}");
    assert_eq!(rig.seen.lock().unwrap().submitted.len(), asked);

    // A picture model makes no video.
    assert!(matches!(
        rig.worker.make_video(&VideoRequest::default()).await,
        Err(ImageError::WrongJob)
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_video_comes_back_in_the_format_the_server_names() {
    let rig = rig(Family::Wan22, Duration::from_secs(30)).await;
    assert!(rig.args.contains(&"--t5xxl".to_string()));
    let request = VideoRequest {
        prompt: "waves".into(),
        image: Some(Bytes::from_static(PNG)),
        ..Default::default()
    };
    let video = rig.worker.make_video(&request).await.unwrap();
    assert_eq!(&video.bytes[..], WEBM);
    assert_eq!(video.mime_type, "video/webm");
    let (path, body) = last_submitted(&rig);
    assert_eq!(path, "/sdcpp/v1/vid_gen");
    assert_eq!(body["init_image"], b64(PNG));
    assert_eq!(body["video_frames"], 33);

    // Too long a video is turned down before the server is asked.
    let long = VideoRequest {
        frames: Some(1000),
        ..request
    };
    assert!(matches!(
        rig.worker.make_video(&long).await,
        Err(ImageError::Refused { .. })
    ));
    assert_eq!(rig.seen.lock().unwrap().submitted.len(), 1);
    // A video model neither makes nor edits pictures.
    assert!(matches!(
        rig.worker.make_image(&ImageRequest::default()).await,
        Err(ImageError::WrongJob)
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_past_its_time_limit_has_its_server_stopped() {
    let rig = rig(Family::ZImage, Duration::from_millis(300)).await;
    let pid = rig.worker.supervisor().pid().await.unwrap();
    let err = rig.worker.make_image(&prompt("forever")).await.unwrap_err();
    assert!(err.to_string().contains("no answer within"), "{err}");
    assert!(process_gone(pid), "the server was left running its job");
    assert!(!rig.socket.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_taken_but_lost_has_its_server_stopped() {
    // Its progress cannot be read, its id never came back, or it is in a
    // state not known here.
    for text in ["vanish", "lost", "odd"] {
        let rig = rig(Family::ZImage, Duration::from_secs(30)).await;
        let pid = rig.worker.supervisor().pid().await.unwrap();
        let err = rig.worker.make_image(&prompt(text)).await.unwrap_err();
        assert!(matches!(err, ImageError::Failed(_)), "{text}: {err}");
        assert!(process_gone(pid), "{text}: the server was left running");
        assert!(!rig.socket.exists());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_others_can_enter_fails_the_start() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("work").join("output");
    std::fs::create_dir_all(&output).unwrap();
    std::fs::set_permissions(&output, std::fs::Permissions::from_mode(0o755)).unwrap();
    let worker = ImageWorker::new(
        &config(dir.path(), Family::ZImage),
        Arc::new(FixedGate::unlimited()),
    );
    let err = worker.make_image(&prompt("a")).await.unwrap_err();
    assert!(matches!(err, ImageError::Start(_)), "{err}");
    assert!(
        !dir.path().join("args.txt").exists(),
        "the server was started"
    );
}
