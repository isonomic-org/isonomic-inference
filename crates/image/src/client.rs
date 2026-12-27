// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Asking the running server for a picture or a video: submit a job, then
//! ask after it until it is done.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use bytes::Bytes;
use isonomic_inference_core::{Clock, RamGate, SystemClock};
use isonomic_worker::{WorkerError, WorkerSupervisor};
use isonomic_worker_client::{request, Answer, Method, Settled, StatusCode, TurnError, Turns};
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::config::{Family, ImageConfig, Job};
use crate::wire::{
    names_a_lora, ImageBody, ImageRequest, Job as JobState, JobResult, Refusal, Submitted,
    VideoBody, VideoRequest, MAX_VIDEO_FRAMES,
};

/// The most an answer may hold: a long video, as Base64.
pub const MAX_ANSWER_BYTES: usize = 1024 * 1024 * 1024;

/// How many asks after a job in a row may get no answer before it is given
/// up on.
pub const MAX_POLL_FAILURES: u32 = 5;

/// Why a request got no picture or video.
#[derive(Debug, thiserror::Error)]
pub enum ImageError {
    /// The server could not be started.
    #[error("the picture server could not be started: {0}")]
    Start(#[from] WorkerError),
    /// The model does not do this job, such as an edit from a model that
    /// only makes pictures, or a picture from a video model.
    #[error("this model does not do that")]
    WrongJob,
    /// The server turned the request down, for a reason the caller can fix
    /// (a size it does not take, a picture it cannot read).
    #[error("the picture server refused the request: {message}")]
    Refused { message: String },
    /// Anything else: the job failed, or the answer held nothing usable.
    #[error("{0}")]
    Failed(String),
}

/// A PNG picture the server made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Png(pub Bytes);

/// A video the server made, in the format its build writes: WebM, MP4 or
/// AVI, or an animated WebP picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Video {
    pub bytes: Bytes,
    /// Such as `video/webm`.
    pub mime_type: String,
}

impl Png {
    fn checked(bytes: Bytes) -> Result<Self, ImageError> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Ok(Png(bytes))
        } else {
            Err(ImageError::Failed(
                "the picture server's answer is not a PNG picture".into(),
            ))
        }
    }
}

impl Video {
    fn checked(bytes: Bytes, mime_type: Option<String>) -> Result<Self, ImageError> {
        match mime_type {
            Some(mime_type) if is_video(&mime_type) && !bytes.is_empty() => {
                Ok(Video { bytes, mime_type })
            }
            _ => Err(ImageError::Failed(
                "the picture server's answer is not a video".into(),
            )),
        }
    }
}

/// A kind of file the server writes a video as: WebM, MP4 or AVI, or an
/// animated WebP picture, as its build allows.
fn is_video(mime_type: &str) -> bool {
    mime_type.starts_with("video/") || mime_type == "image/webp"
}

/// The sd-server for one model, started when first asked and restarted
/// when it crashes.
///
/// Jobs take turns, as the server runs one at a time, so a job's time
/// limit counts only its own work (`Turns`). A job that runs past it has
/// its server stopped, which ends the job.
pub struct ImageWorker {
    turns: Turns,
    family: Family,
    poll_interval: Duration,
}

impl ImageWorker {
    pub fn new(config: &ImageConfig, gate: Arc<dyn RamGate>) -> Self {
        Self::with_clock(config, gate, Arc::new(SystemClock))
    }

    /// Like [`new`](Self::new), with an injected clock for every wait. The
    /// worker makes its own supervisor, never shared with another worker.
    pub fn with_clock(config: &ImageConfig, gate: Arc<dyn RamGate>, clock: Arc<dyn Clock>) -> Self {
        let supervisor = Arc::new(WorkerSupervisor::with_clock(config.to_spec(), gate, clock));
        Self {
            turns: Turns::new(supervisor, config.request_timeout),
            family: config.family,
            poll_interval: config.poll_interval,
        }
    }

    /// Its supervisor, for its state and metrics.
    pub fn supervisor(&self) -> &Arc<WorkerSupervisor> {
        self.turns.supervisor()
    }

    /// Make a picture from `request.prompt`, or change `request.image` as
    /// the prompt says.
    pub async fn make_image(&self, request: &ImageRequest) -> Result<Png, ImageError> {
        let job = match request.image {
            Some(_) => Job::ImageEdit,
            None => Job::TextToImage,
        };
        self.check(job)?;
        refuse_loras(&request.prompt, &request.negative_prompt)?;
        let body = ImageBody::new(self.family, request).map_err(refused)?;
        let result = self.run("/sdcpp/v1/img_gen", &body).await?;
        let first = result
            .images
            .into_iter()
            .next()
            .ok_or_else(|| ImageError::Failed("the answer holds no picture".into()))?;
        Png::checked(decode(&first.b64_json)?)
    }

    /// Make a video from `request.prompt`, starting from `request.image`
    /// when it is set.
    pub async fn make_video(&self, request: &VideoRequest) -> Result<Video, ImageError> {
        let job = match request.image {
            Some(_) => Job::ImageToVideo,
            None => Job::TextToVideo,
        };
        self.check(job)?;
        if let Some(frames) = request.frames {
            if frames == 0 || frames > MAX_VIDEO_FRAMES {
                return Err(ImageError::Refused {
                    message: format!(
                        "a video has more than 0 and at most {MAX_VIDEO_FRAMES} frames, not {frames}"
                    ),
                });
            }
        }
        refuse_loras(&request.prompt, &request.negative_prompt)?;
        let body = VideoBody::new(self.family, request).map_err(refused)?;
        let result = self.run("/sdcpp/v1/vid_gen", &body).await?;
        let encoded = result
            .b64_json
            .ok_or_else(|| ImageError::Failed("the answer holds no video".into()))?;
        Video::checked(decode(&encoded)?, result.mime_type)
    }

    fn check(&self, job: Job) -> Result<(), ImageError> {
        if self.family.does(job) {
            Ok(())
        } else {
            Err(ImageError::WrongJob)
        }
    }

    /// Submit one job in this caller's turn and wait for its result.
    async fn run(&self, path: &str, body: &impl Serialize) -> Result<JobResult, ImageError> {
        let json = serde_json::to_vec(body).map_err(|e| ImageError::Failed(e.to_string()))?;
        let clock = Arc::clone(self.supervisor().clock());
        let poll_interval = self.poll_interval;
        let ran = self.turns.take_settled(|socket| async move {
            let id = match submit(&socket, path, json).await {
                Ok(id) => id,
                Err((err, settled)) => return (Err(err), settled),
            };
            match follow(&socket, &id, clock.as_ref(), poll_interval).await {
                Ok(ended) => (ended, Settled::Idle),
                // Taken, but its progress cannot be read: the server may
                // still be at it, and is stopped before the next job.
                Err(err) => (Err(err), Settled::Busy),
            }
        });
        ran.await?
    }
}

/// Submit a job; its id once taken. A failure says whether the server may
/// have taken it all the same: unless it answered with an error status, it
/// may.
async fn submit(socket: &Path, path: &str, json: Vec<u8>) -> Result<String, (ImageError, Settled)> {
    let answer = request(socket, Method::POST, path, Some(json), MAX_ANSWER_BYTES)
        .await
        .map_err(|err| {
            // Never sent, it cannot have been taken.
            let settled = if err.sent {
                Settled::Busy
            } else {
                Settled::Idle
            };
            (ImageError::Failed(err.message), settled)
        })?;
    // Any success may mean it was taken, even one not in the server's API.
    let settled = if answer.status.is_success() {
        Settled::Busy
    } else {
        Settled::Idle
    };
    read::<Submitted>(answer, StatusCode::ACCEPTED)
        .map(|submitted| submitted.id)
        .map_err(|err| (err, settled))
}

/// Ask after job `id` until it ends. The outer error is when its progress
/// could not be read; the inner one is the job's own failure.
async fn follow(
    socket: &Path,
    id: &str,
    clock: &dyn Clock,
    poll_interval: Duration,
) -> Result<Result<JobResult, ImageError>, ImageError> {
    let poll = format!("/sdcpp/v1/jobs/{}", job_id(id)?);
    let mut failures = 0;
    loop {
        // An ask that got no answer is tried again, a few times in a row,
        // so one lost connection does not end a job near its end.
        let job: JobState = match send(socket, Method::GET, &poll).await {
            Ok(answer) => {
                failures = 0;
                read(answer, StatusCode::OK)?
            }
            Err(err) => {
                failures += 1;
                if failures >= MAX_POLL_FAILURES {
                    return Err(err);
                }
                clock.sleep(poll_interval).await;
                continue;
            }
        };
        match job.status.as_str() {
            "completed" => {
                return Ok(job
                    .result
                    .ok_or_else(|| ImageError::Failed("the finished job holds no result".into())))
            }
            "failed" | "cancelled" => {
                let message = job.error.map(|e| e.message).unwrap_or_default();
                let status = job.status;
                return Ok(Err(ImageError::Failed(format!(
                    "the job {status}: {message}"
                ))));
            }
            "queued" | "generating" => clock.sleep(poll_interval).await,
            // Not a state it is known to have: it cannot be followed.
            other => {
                return Err(ImageError::Failed(format!(
                    "the job is in a state not known here: {other:?}"
                )))
            }
        }
    }
}

async fn send(socket: &Path, method: Method, path: &str) -> Result<Answer, ImageError> {
    request(socket, method, path, None, MAX_ANSWER_BYTES)
        .await
        .map_err(|err| ImageError::Failed(err.message))
}

/// An answer's body as `T` when its status is `expected`; otherwise the
/// error it says.
fn read<T: DeserializeOwned>(answer: Answer, expected: StatusCode) -> Result<T, ImageError> {
    if answer.status == expected {
        return serde_json::from_slice(&answer.body)
            .map_err(|e| ImageError::Failed(format!("unreadable answer: {e}")));
    }
    let why = serde_json::from_slice::<Refusal>(&answer.body)
        .map(Refusal::message)
        .unwrap_or_else(|_| format!("HTTP {}", answer.status));
    // A full queue (429) or no model (503) is the server's state, not
    // something the caller can change in the request.
    Err(if answer.status == StatusCode::BAD_REQUEST {
        ImageError::Refused { message: why }
    } else {
        ImageError::Failed(why)
    })
}

fn refused(message: String) -> ImageError {
    ImageError::Refused { message }
}

fn refuse_loras(prompt: &str, negative: &Option<String>) -> Result<(), ImageError> {
    match names_a_lora(&[prompt, negative.as_deref().unwrap_or_default()]) {
        Some(message) => Err(ImageError::Refused { message }),
        None => Ok(()),
    }
}

/// A job id as the server gave it, if it is safe to put in a path.
fn job_id(id: &str) -> Result<&str, ImageError> {
    let safe = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if !id.is_empty() && id.len() <= 128 && id.chars().all(safe) {
        Ok(id)
    } else {
        Err(ImageError::Failed(format!(
            "the server gave an odd job id: {id:?}"
        )))
    }
}

fn decode(encoded: &str) -> Result<Bytes, ImageError> {
    base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map(Bytes::from)
        .map_err(|e| ImageError::Failed(format!("the answer is not Base64: {e}")))
}

impl From<TurnError> for ImageError {
    fn from(err: TurnError) -> Self {
        match err {
            TurnError::Start(err) => ImageError::Start(err),
            other => ImageError::Failed(other.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_png_is_taken_as_a_picture() {
        assert!(Png::checked(Bytes::from_static(b"\x89PNG\r\n\x1a\n\0\0")).is_ok());
        assert!(Png::checked(Bytes::from_static(b"GIF89a")).is_err());
    }

    #[test]
    fn a_job_id_goes_in_a_path_only_when_plain() {
        assert!(job_id("job-12_ab").is_ok());
        for odd in ["", "../models", "a b", "a?x=1"] {
            assert!(job_id(odd).is_err(), "{odd}");
        }
    }

    #[test]
    fn a_video_needs_its_kind_and_some_bytes() {
        let bytes = Bytes::from_static(b"\x1a\x45\xdf\xa3");
        assert!(Video::checked(bytes.clone(), Some("video/webm".into())).is_ok());
        assert!(Video::checked(bytes.clone(), Some("image/webp".into())).is_ok());
        assert!(Video::checked(bytes, Some("image/png".into())).is_err());
        assert!(Video::checked(Bytes::new(), Some("video/webm".into())).is_err());
    }
}
