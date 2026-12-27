// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! A short run that measures how fast the loaded model writes.

use std::time::Duration;

use futures_util::future::{select, Either};
use futures_util::StreamExt;
use isonomic_inference_core::{Capability, ReplyTimings};
use isonomic_llama::{Endpoint, ServiceState};
use isonomic_model_protocol::sse::SseParser;
use isonomic_model_protocol::Limits;

use super::LocalLlama;
use crate::provider::GatewayError;
use crate::timings::read_timings;

/// How long a calibration writes.
pub const CALIBRATION_TIME: Duration = Duration::from_secs(3);

/// How long a calibration waits for its first token. A machine that needs
/// longer for a nine-word prompt is not worth holding up to measure.
pub const FIRST_TOKEN_LIMIT: Duration = Duration::from_secs(20);

/// How often a calibration looks whether a real request has come in.
const LOOK: Duration = Duration::from_millis(50);

/// Short, so nearly all of the time goes into writing.
const PROMPT: &str = "Count from one to one thousand in English words:";

impl LocalLlama {
    /// Measure how fast the loaded chat model writes, for about
    /// [`CALIBRATION_TIME`]: the tokens between the first and the last one,
    /// and the time between them, as the server reports both. For the
    /// engine to call after a model's first load, once the reply that
    /// loaded it is done.
    ///
    /// `None` when there is no figure: the server is not running (it is not
    /// started for this), a request is in flight, or one came in during the
    /// run. A real request never waits for more than the moment it takes to
    /// notice it; the run then ends.
    pub async fn calibrate(&self) -> Result<Option<ReplyTimings>, GatewayError> {
        self.require(Capability::Chat)?;
        let supervisor = &self.supervisor;
        // Counted as in flight, so the model is not unloaded under it.
        let _activity = supervisor.activity();
        if supervisor.in_flight() > 1 || supervisor.state() != ServiceState::Healthy {
            return Ok(None);
        }
        let Some(endpoint) = supervisor.endpoint().await else {
            return Ok(None);
        };
        let run = std::pin::pin!(self.measure(&endpoint));
        let interrupted = std::pin::pin!(async {
            while supervisor.in_flight() <= 1 {
                supervisor.clock().sleep(LOOK).await;
            }
        });
        // Dropping the run closes its connection, and the server stops
        // writing for it.
        match select(run, interrupted).await {
            Either::Left((measured, _)) if supervisor.in_flight() <= 1 => measured,
            Either::Left((measured, _)) => measured.map(|_| None),
            Either::Right(_) => Ok(None),
        }
    }

    async fn measure(&self, endpoint: &Endpoint) -> Result<Option<ReplyTimings>, GatewayError> {
        let clock = self.supervisor.clock();
        let body = serde_json::json!({
            "prompt": PROMPT,
            "stream": true,
            "timings_per_token": true,
            // Goes on past the model's end marker, until time is up.
            "ignore_eos": true,
            "n_predict": 4096,
            "temperature": 0.0,
            "cache_prompt": false,
        });
        let mut first: Option<ReplyTimings> = None;
        let mut last = None;
        let mut parser = SseParser::new(Limits::default());
        let mut time_is_up = clock.sleep(FIRST_TOKEN_LIMIT);
        let request = Box::pin(self.post(endpoint, "/completion")?.json(&body).send());
        let response = match select(request, time_is_up).await {
            Either::Left((response, rest)) => {
                time_is_up = rest;
                response?.error_for_status()?
            }
            Either::Right(_) => return Ok(None),
        };
        let mut bytes = response.bytes_stream();
        loop {
            let read = match select(bytes.next(), &mut time_is_up).await {
                Either::Left((Some(read), _)) => read?,
                Either::Left((None, _)) | Either::Right(_) => break,
            };
            let frames = parser
                .push(&read)
                .map_err(|e| GatewayError::Protocol(format!("calibration: {e}")))?;
            for timings in frames.iter().filter_map(|f| read_timings(&f.data)) {
                if timings.generated_tokens == 0 {
                    continue;
                }
                if first.is_none() {
                    first = Some(timings);
                    time_is_up = clock.sleep(CALIBRATION_TIME);
                }
                last = Some(timings);
            }
        }
        // The server's time starts at the first token, which it does not
        // cost: only the tokens after it were written in that time.
        let (Some(first), Some(last)) = (first, last) else {
            return Ok(None);
        };
        let measured = ReplyTimings {
            generated_tokens: last.generated_tokens.saturating_sub(first.generated_tokens),
            generation_time: last.generation_time.saturating_sub(first.generation_time),
            ..last
        };
        Ok(measured.generation_rate().map(|_| measured))
    }
}
