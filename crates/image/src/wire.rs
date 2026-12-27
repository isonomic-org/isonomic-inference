// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! What is sent to sd-server's own job API and read back.

use base64::Engine as _;
use bytes::Bytes;
use serde::{Deserialize, Serialize};

use crate::config::{Defaults, Family};
use crate::size::{fit, matching, picture_size};

/// The longest video asked for, in frames: ten seconds at 16 a second.
pub const MAX_VIDEO_FRAMES: u32 = 161;

/// The most sampling steps a job may ask for.
pub const MAX_STEPS: u32 = 100;

/// The fastest frame rate a video may ask for.
pub const MAX_FPS: u32 = 60;

/// A picture to make, or to edit when `image` is set.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImageRequest {
    pub prompt: String,
    pub negative_prompt: Option<String>,
    /// Size in pixels; `None` for the model's usual size, or, starting from
    /// a picture, its shape at no more pixels than that.
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Sampling steps; `None` for the model's usual count.
    pub steps: Option<u32>,
    /// The same seed and request make the same picture; `None` for a new
    /// one each time.
    pub seed: Option<u32>,
    /// For an edit: the picture to change, as PNG or JPEG bytes.
    pub image: Option<Bytes>,
}

/// A video to make, from a first frame when `image` is set.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VideoRequest {
    pub prompt: String,
    pub negative_prompt: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Length in frames, at most [`MAX_VIDEO_FRAMES`]; `None` for 33. The
    /// model may round it up.
    pub frames: Option<u32>,
    /// Frames a second; `None` for 16.
    pub fps: Option<u32>,
    pub steps: Option<u32>,
    pub seed: Option<u32>,
    /// The first frame, as PNG or JPEG bytes.
    pub image: Option<Bytes>,
}

#[derive(Debug, Serialize)]
struct Guidance {
    txt_cfg: f32,
}

#[derive(Debug, Serialize)]
struct SampleParams {
    sample_method: &'static str,
    sample_steps: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    flow_shift: Option<f32>,
    guidance: Guidance,
}

impl SampleParams {
    fn of(defaults: &Defaults, steps: Option<u32>) -> Result<Self, String> {
        let sample_steps = within("steps", steps.unwrap_or(defaults.steps), MAX_STEPS)?;
        Ok(Self {
            sample_method: "euler",
            sample_steps,
            flow_shift: defaults.flow_shift,
            guidance: Guidance {
                txt_cfg: defaults.cfg_scale,
            },
        })
    }
}

/// `value`, if it is from 1 to `most`.
fn within(what: &str, value: u32, most: u32) -> Result<u32, String> {
    if (1..=most).contains(&value) {
        Ok(value)
    } else {
        Err(format!("{what} are from 1 to {most}, not {value}"))
    }
}

/// `POST /sdcpp/v1/img_gen`.
#[derive(Debug, Serialize)]
pub(crate) struct ImageBody {
    prompt: String,
    negative_prompt: String,
    width: u32,
    height: u32,
    /// -1 for a new seed.
    seed: i64,
    batch_count: u32,
    ref_images: Vec<String>,
    sample_params: SampleParams,
    preview: &'static str,
    output_format: &'static str,
}

impl ImageBody {
    pub fn new(family: Family, request: &ImageRequest) -> Result<Self, String> {
        let defaults = family.defaults();
        let (width, height) = size(&defaults, request.width, request.height, &request.image)?;
        Ok(Self {
            prompt: request.prompt.clone(),
            negative_prompt: request.negative_prompt.clone().unwrap_or_default(),
            width,
            height,
            seed: seed(request.seed),
            batch_count: 1,
            // An edit's picture is a reference the model follows.
            ref_images: request.image.iter().map(|b| base64(b)).collect(),
            sample_params: SampleParams::of(&defaults, request.steps)?,
            preview: "none",
            output_format: "png",
        })
    }
}

/// `POST /sdcpp/v1/vid_gen`.
#[derive(Debug, Serialize)]
pub(crate) struct VideoBody {
    prompt: String,
    negative_prompt: String,
    width: u32,
    height: u32,
    seed: i64,
    video_frames: u32,
    fps: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    init_image: Option<String>,
    sample_params: SampleParams,
    preview: &'static str,
}

impl VideoBody {
    pub fn new(family: Family, request: &VideoRequest) -> Result<Self, String> {
        let defaults = family.defaults();
        let (width, height) = size(&defaults, request.width, request.height, &request.image)?;
        Ok(Self {
            prompt: request.prompt.clone(),
            negative_prompt: request.negative_prompt.clone().unwrap_or_default(),
            width,
            height,
            seed: seed(request.seed),
            video_frames: request.frames.unwrap_or(33),
            fps: within("frames a second", request.fps.unwrap_or(16), MAX_FPS)?,
            init_image: request.image.as_deref().map(base64),
            // The video format is left to the server: which ones it can
            // write depends on how it was built, and the answer names it.
            sample_params: SampleParams::of(&defaults, request.steps)?,
            preview: "none",
        })
    }
}

/// The size asked for. Starting from a picture whose size can be read:
/// both sides as set; one side as set and the other in the picture's
/// shape; or, with neither, the picture's shape within the model's usual
/// size. Otherwise each side as set, or the usual one. A side that is not a
/// multiple of the model's step, or more pixels than it takes, is refused.
fn size(
    defaults: &Defaults,
    width: Option<u32>,
    height: Option<u32>,
    image: &Option<Bytes>,
) -> Result<(u32, u32), String> {
    let usual = (defaults.width, defaults.height);
    let step = defaults.step;
    let (w, h) = match image.as_deref().and_then(picture_size) {
        None => (width.unwrap_or(usual.0), height.unwrap_or(usual.1)),
        Some((pw, ph)) => match (width, height) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, matching(w, pw, ph, step)),
            (None, Some(h)) => (matching(h, ph, pw, step), h),
            (None, None) => fit((pw, ph), usual, step),
        },
    };
    if w == 0 || h == 0 || w % step != 0 || h % step != 0 {
        return Err(format!(
            "a size is a multiple of {step} pixels on each side, not {w} × {h}"
        ));
    }
    if u64::from(w) * u64::from(h) > defaults.max_pixels() {
        return Err(format!(
            "{w} × {h} is more than this model's {} pixels",
            defaults.max_pixels()
        ));
    }
    Ok((w, h))
}

/// Why a prompt is not sent, if it names a LoRA. The server reads
/// `<lora:NAME:weight>` from a prompt and loads NAME as a file, an absolute
/// path included; LoRAs are not offered, so no prompt may name one.
pub(crate) fn names_a_lora(prompts: &[&str]) -> Option<String> {
    prompts
        .iter()
        .any(|p| p.to_ascii_lowercase().contains("<lora:"))
        .then(|| "a prompt may not name a LoRA (<lora:...>)".to_string())
}

fn seed(seed: Option<u32>) -> i64 {
    seed.map_or(-1, i64::from)
}

fn base64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// The answer to a submission.
#[derive(Debug, Deserialize)]
pub(crate) struct Submitted {
    pub id: String,
}

/// A job as `GET /sdcpp/v1/jobs/{id}` tells it.
#[derive(Debug, Deserialize)]
pub(crate) struct Job {
    pub status: String,
    #[serde(default)]
    pub result: Option<JobResult>,
    #[serde(default)]
    pub error: Option<JobError>,
}

/// A finished job's output: pictures, or one video file.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct JobResult {
    #[serde(default)]
    pub images: Vec<Encoded>,
    #[serde(default)]
    pub b64_json: Option<String>,
    #[serde(default)]
    pub mime_type: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Encoded {
    pub b64_json: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct JobError {
    #[serde(default)]
    pub message: String,
}

/// A turned-down submission: `{"error": "<why>"}`, or, as the server
/// gives a job's failure, `{"error": {"code", "message"}}`.
#[derive(Debug, Deserialize)]
pub(crate) struct Refusal {
    error: Why,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Why {
    Said(String),
    Detailed(JobError),
}

impl Refusal {
    pub fn message(self) -> String {
        match self.error {
            Why::Said(message) => message,
            Why::Detailed(error) => error.message,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_takes_the_family_defaults_unless_asked_otherwise() {
        let request = ImageRequest {
            prompt: "a red fox".into(),
            steps: Some(6),
            ..Default::default()
        };
        let body = serde_json::to_value(ImageBody::new(Family::ZImage, &request).unwrap()).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "prompt": "a red fox",
                "negative_prompt": "",
                "width": 1024,
                "height": 1024,
                "seed": -1,
                "batch_count": 1,
                "ref_images": [],
                "sample_params": {
                    "sample_method": "euler",
                    "sample_steps": 6,
                    "guidance": {"txt_cfg": 1.0},
                },
                "preview": "none",
                "output_format": "png",
            })
        );
    }

    #[test]
    fn an_edit_sends_its_picture_as_a_reference() {
        let request = ImageRequest {
            prompt: "make it blue".into(),
            image: Some(Bytes::from_static(b"png")),
            seed: Some(9),
            ..Default::default()
        };
        let body =
            serde_json::to_value(ImageBody::new(Family::Flux2Klein, &request).unwrap()).unwrap();
        assert_eq!(body["ref_images"], serde_json::json!(["cG5n"]));
        assert_eq!(body["seed"], 9);
        assert_eq!(body["sample_params"]["sample_steps"], 4);
    }

    #[test]
    fn a_refusal_is_read_in_either_shape() {
        for body in [
            r#"{"error":"width must be a multiple of 16"}"#,
            r#"{"error":{"code":"invalid","message":"width must be a multiple of 16"}}"#,
        ] {
            let refusal: Refusal = serde_json::from_str(body).unwrap();
            assert_eq!(refusal.message(), "width must be a multiple of 16");
        }
    }

    #[test]
    fn a_job_from_a_picture_keeps_its_shape() {
        let mut photo = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        photo.extend(1920u32.to_be_bytes());
        photo.extend(1080u32.to_be_bytes());
        let edit = ImageRequest {
            image: Some(photo.clone().into()),
            ..Default::default()
        };
        let body =
            serde_json::to_value(ImageBody::new(Family::Flux2Klein, &edit).unwrap()).unwrap();
        assert_eq!(
            (body["width"].clone(), body["height"].clone()),
            (1360.into(), 768.into())
        );
        let frame = VideoRequest {
            image: Some(photo.into()),
            ..Default::default()
        };
        let body = serde_json::to_value(VideoBody::new(Family::Wan22, &frame).unwrap()).unwrap();
        assert_eq!(
            (body["width"].clone(), body["height"].clone()),
            (832.into(), 448.into())
        );
        let narrower = ImageRequest {
            width: Some(512),
            ..edit
        };
        let body =
            serde_json::to_value(ImageBody::new(Family::Flux2Klein, &narrower).unwrap()).unwrap();
        assert_eq!(body["height"], 288);
    }

    #[test]
    fn a_size_off_the_step_or_too_large_is_refused() {
        let ask = |width, height| ImageRequest {
            width: Some(width),
            height: Some(height),
            ..Default::default()
        };
        assert!(ImageBody::new(Family::ZImage, &ask(2048, 2048)).is_ok());
        for (w, h) in [(0, 512), (1000, 512), (4096, 4096)] {
            assert!(
                ImageBody::new(Family::ZImage, &ask(w, h)).is_err(),
                "{w} × {h}"
            );
        }
        let video = VideoRequest {
            width: Some(848),
            ..Default::default()
        };
        assert!(
            VideoBody::new(Family::Wan22, &video).is_err(),
            "not a step of 32"
        );
        for (steps, fps) in [
            (Some(0), None),
            (Some(101), None),
            (None, Some(0)),
            (None, Some(61)),
        ] {
            let video = VideoRequest {
                steps,
                fps,
                ..Default::default()
            };
            assert!(
                VideoBody::new(Family::Wan22, &video).is_err(),
                "{steps:?} {fps:?}"
            );
        }
    }

    #[test]
    fn a_prompt_naming_a_lora_is_caught() {
        assert!(names_a_lora(&["a cat", ""]).is_none());
        for p in ["a cat <lora:/home/u/x:1>", "<LoRA:y:0.5>"] {
            assert!(names_a_lora(&["fine", p]).is_some(), "{p}");
        }
    }

    #[test]
    fn a_video_starts_from_its_first_frame_with_the_family_shift() {
        let request = VideoRequest {
            prompt: "waves".into(),
            image: Some(Bytes::from_static(b"png")),
            ..Default::default()
        };
        let body = serde_json::to_value(VideoBody::new(Family::Wan22, &request).unwrap()).unwrap();
        assert_eq!(body["init_image"], "cG5n");
        assert_eq!(body["video_frames"], 33);
        assert_eq!(body["fps"], 16);
        assert_eq!(body["width"], 832);
        assert_eq!(body["sample_params"]["flow_shift"], 3.0);
        assert_eq!(body["sample_params"]["guidance"]["txt_cfg"], 6.0);
        assert!(body.get("output_format").is_none());
    }
}
