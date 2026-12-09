// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Embeddings against the local server: inputs go out in batches of a
//! configurable count, in order, and each reply is read straight into `f32`
//! vectors. A reply that is not a list of finite numbers per input, or whose
//! vectors differ in length, is a protocol error. An input the server
//! refuses (too long for the context, for example) is reported by its index.

use isonomic_inference_core::{EmbedRequest, Embeddings};
use isonomic_llama::Endpoint;
use serde::Deserialize;

use super::LocalLlama;
use crate::provider::GatewayError;

/// Inputs per request unless the provider is told otherwise. The server
/// works through a request one input at a time on one slot; the cap bounds
/// the size of one request and of one reply held in memory.
pub const DEFAULT_EMBEDDING_BATCH: usize = 32;

/// The longest part of a server's refusal that is kept in an error.
const MAX_REFUSAL_LEN: usize = 512;

#[derive(Deserialize)]
struct Reply {
    data: Vec<Item>,
}

#[derive(Deserialize)]
struct Item {
    /// Position within the request; the server sends it, a reply without
    /// it is read in order.
    #[serde(default)]
    index: Option<usize>,
    embedding: Vec<f32>,
}

/// Statuses with which the server refuses what it was sent rather than
/// fails to serve it: an input over the context or batch size comes back as
/// one of these, with the reason in the body.
const REFUSAL_STATUSES: &[u16] = &[400, 413, 500];

impl LocalLlama {
    /// Every input's vector, in input order, one request per batch. The
    /// caller holds the activity guard for the whole call, so the worker
    /// stays loaded between batches; each batch also restarts the idle
    /// timer.
    pub(super) async fn embed_batches(
        &self,
        endpoint: &Endpoint,
        req: &EmbedRequest,
    ) -> Result<Embeddings, GatewayError> {
        let model = req.model.as_deref().unwrap_or(&self.model_name);
        let mut vectors = Vec::with_capacity(req.input.len());
        let mut dimensions = None;
        for (n, batch) in req.input.chunks(self.embedding_batch).enumerate() {
            let offset = n * self.embedding_batch;
            let got = match self.embed_batch(endpoint, model, batch).await? {
                BatchReply::Vectors(got) => got,
                BatchReply::Refused(reason) => {
                    return Err(self
                        .find_refused(endpoint, model, batch, offset, reason)
                        .await)
                }
            };
            check_dimensions(&mut dimensions, &got, offset)?;
            vectors.extend(got);
            self.supervisor.touch();
        }
        Ok(Embeddings { vectors })
    }

    async fn embed_batch(
        &self,
        endpoint: &Endpoint,
        model: &str,
        inputs: &[String],
    ) -> Result<BatchReply, GatewayError> {
        let body = serde_json::json!({ "model": model, "input": inputs });
        let response = self
            .post(endpoint, "/v1/embeddings")
            .json(&body)
            .send()
            .await?;
        if REFUSAL_STATUSES.contains(&response.status().as_u16()) {
            let body = response.bytes().await?;
            return Ok(BatchReply::Refused(refusal_reason(&body)));
        }
        let body = response.error_for_status()?.bytes().await?;
        Ok(BatchReply::Vectors(parse_reply(&body, inputs.len())?))
    }

    /// The server refused a batch, and its reason names no input: send the
    /// batch's inputs one at a time to find the one it refuses.
    async fn find_refused(
        &self,
        endpoint: &Endpoint,
        model: &str,
        batch: &[String],
        offset: usize,
        reason: String,
    ) -> GatewayError {
        if batch.len() == 1 {
            return refused_input(offset, &reason);
        }
        for (i, input) in batch.iter().enumerate() {
            match self
                .embed_batch(endpoint, model, std::slice::from_ref(input))
                .await
            {
                Ok(BatchReply::Refused(reason)) => return refused_input(offset + i, &reason),
                Ok(BatchReply::Vectors(_)) => self.supervisor.touch(),
                Err(error) => return error,
            }
        }
        // Each input alone was accepted: the refusal was of the batch.
        GatewayError::Unavailable(format!(
            "the model server refused embeddings inputs {offset} to {}: {reason}",
            offset + batch.len() - 1
        ))
    }
}

/// What one batch request came back with.
pub(crate) enum BatchReply {
    /// One vector per input, in input order.
    Vectors(Vec<Vec<f32>>),
    /// The server refused the request; its own reason.
    Refused(String),
}

/// Read a reply body for a batch of `count` inputs into vectors in input
/// order.
pub(crate) fn parse_reply(body: &[u8], count: usize) -> Result<Vec<Vec<f32>>, GatewayError> {
    let reply: Reply = serde_json::from_slice(body)
        .map_err(|e| GatewayError::Protocol(format!("embeddings reply: {e}")))?;
    if reply.data.len() != count {
        return Err(GatewayError::Protocol(format!(
            "embeddings reply has {} vectors for {count} inputs",
            reply.data.len()
        )));
    }
    let mut slots: Vec<Option<Vec<f32>>> = vec![None; count];
    for (position, item) in reply.data.into_iter().enumerate() {
        let index = item.index.unwrap_or(position);
        if item.embedding.is_empty() {
            return Err(GatewayError::Protocol(format!(
                "embeddings reply has an empty vector for input {index}"
            )));
        }
        if item.embedding.iter().any(|x| !x.is_finite()) {
            return Err(GatewayError::Protocol(format!(
                "embeddings reply has a value out of range for input {index}"
            )));
        }
        match slots.get_mut(index) {
            Some(slot @ None) => *slot = Some(item.embedding),
            Some(Some(_)) => {
                return Err(GatewayError::Protocol(format!(
                    "embeddings reply has two vectors for input {index}"
                )))
            }
            None => {
                return Err(GatewayError::Protocol(format!(
                    "embeddings reply names input {index} of {count}"
                )))
            }
        }
    }
    // Every slot is filled: `count` items, each in a distinct slot below
    // `count`.
    Ok(slots.into_iter().flatten().collect())
}

/// Check that every vector has the length of the first one seen so far,
/// across batches.
pub(crate) fn check_dimensions(
    dimensions: &mut Option<usize>,
    vectors: &[Vec<f32>],
    offset: usize,
) -> Result<(), GatewayError> {
    for (i, vector) in vectors.iter().enumerate() {
        match *dimensions {
            None => *dimensions = Some(vector.len()),
            Some(expected) if expected != vector.len() => {
                return Err(GatewayError::Protocol(format!(
                    "embedding for input {} has {} dimensions, earlier ones {expected}",
                    offset + i,
                    vector.len()
                )))
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// The server's reason from an error reply body: its `error.message` when
/// the body is the usual JSON error, otherwise the text itself, shortened.
pub(crate) fn refusal_reason(body: &[u8]) -> String {
    #[derive(Deserialize)]
    struct ErrorBody {
        error: ErrorDetail,
    }
    #[derive(Deserialize)]
    struct ErrorDetail {
        message: String,
    }
    let text = match serde_json::from_slice::<ErrorBody>(body) {
        Ok(parsed) => parsed.error.message,
        Err(_) => String::from_utf8_lossy(body).trim().to_string(),
    };
    shorten(text)
}

fn shorten(mut text: String) -> String {
    if text.len() > MAX_REFUSAL_LEN {
        let mut end = MAX_REFUSAL_LEN;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push('…');
    }
    text
}

/// The error for input `index`, refused by the server.
pub(crate) fn refused_input(index: usize, reason: &str) -> GatewayError {
    GatewayError::Unavailable(format!(
        "the model server refused embeddings input {index}: {reason}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn protocol(result: Result<Vec<Vec<f32>>, GatewayError>) -> String {
        match result {
            Err(GatewayError::Protocol(why)) => why,
            other => panic!("expected a protocol error, got {other:?}"),
        }
    }

    #[test]
    fn vectors_come_back_in_input_order_by_their_index() {
        let body =
            br#"{"data":[{"index":1,"embedding":[2.0,2.5]},{"index":0,"embedding":[1,1.5]}]}"#;
        assert_eq!(
            parse_reply(body, 2).unwrap(),
            vec![vec![1.0, 1.5], vec![2.0, 2.5]]
        );
        // Without an index, the reply is read in order.
        let body = br#"{"data":[{"embedding":[1]},{"embedding":[2]}]}"#;
        assert_eq!(parse_reply(body, 2).unwrap(), vec![vec![1.0], vec![2.0]]);
    }

    #[test]
    fn anything_but_one_vector_of_finite_numbers_per_input_is_refused() {
        for (body, count) in [
            (&br#"{"data":[{"embedding":[0.5,"NaN"]}]}"#[..], 1),
            (br#"{"data":[{"embedding":[0.5,null]}]}"#, 1),
            (br#"{"data":[{"embedding":[[0.5]]}]}"#, 1),
            (br#"{"data":[{"embedding":[1e39]}]}"#, 1),
            (br#"{"data":[{"embedding":[]}]}"#, 1),
            (br#"{"data":[{"index":0}]}"#, 1),
            (br#"{"data":[{"embedding":[1]}]}"#, 2),
            (
                br#"{"data":[{"index":0,"embedding":[1]},{"index":0,"embedding":[1]}]}"#,
                2,
            ),
            (br#"{"data":[{"index":5,"embedding":[1]}]}"#, 1),
            (br#"{"vectors":[]}"#, 0),
            (b"not json", 1),
        ] {
            let why = protocol(parse_reply(body, count));
            assert!(why.contains("embeddings reply"), "{why}");
        }
    }

    #[test]
    fn vectors_of_different_lengths_are_refused_across_batches() {
        let mut dimensions = None;
        check_dimensions(&mut dimensions, &[vec![1.0, 2.0], vec![3.0, 4.0]], 0).unwrap();
        let err = check_dimensions(&mut dimensions, &[vec![1.0, 2.0], vec![3.0]], 2).unwrap_err();
        match err {
            GatewayError::Protocol(why) => assert!(why.contains("input 3"), "{why}"),
            other => panic!("expected a protocol error, got {other:?}"),
        }
    }

    #[test]
    fn a_refusal_keeps_the_servers_reason_short() {
        let body = br#"{"error":{"code":400,"message":"input is too large","type":"x"}}"#;
        assert_eq!(refusal_reason(body), "input is too large");
        assert_eq!(refusal_reason(b"  plain text \n"), "plain text");
        let long = "é".repeat(MAX_REFUSAL_LEN);
        let reason = refusal_reason(long.as_bytes());
        assert!(reason.len() <= MAX_REFUSAL_LEN + '…'.len_utf8());
        assert!(reason.ends_with('…'));
    }
}
