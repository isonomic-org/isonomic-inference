// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Reranking against a local server started in `ServerMode::Rerank`: one
//! score per document against a query, higher is a better answer, in
//! document order. Documents go out in batches of the provider's batch
//! count. A reply that is not one finite score per document is a protocol
//! error; a document the server refuses is named by its index.

use isonomic_inference_core::Capability;
use isonomic_llama::Endpoint;
use serde::Deserialize;

use super::embed::{refusal_reason, BatchReply, SIZE_WORDS};
use super::LocalLlama;
use crate::provider::GatewayError;

#[derive(Deserialize)]
struct Reply {
    results: Vec<Item>,
}

#[derive(Deserialize)]
struct Item {
    index: usize,
    relevance_score: f64,
}

impl LocalLlama {
    /// Score every document against `query`, in document order. The
    /// scores are the model's own: comparable within one model, not across
    /// models. No documents need no server.
    pub async fn rerank(
        &self,
        query: &str,
        documents: &[String],
    ) -> Result<Vec<f32>, GatewayError> {
        self.require(Capability::Rerank)?;
        if documents.is_empty() {
            return Ok(Vec::new());
        }
        // In flight, and the worker kept loaded, until every batch is in.
        let _activity = self.ensure_endpoint().await?.1;
        let mut scores = Vec::with_capacity(documents.len());
        for (n, batch) in documents.chunks(self.embedding_batch).enumerate() {
            let offset = n * self.embedding_batch;
            let endpoint = self
                .supervisor
                .ensure_running()
                .await
                .map_err(|e| self.typed_error(e))?;
            match self.rerank_batch(&endpoint, query, batch).await? {
                BatchReply::Vectors(got) => scores.extend(got.into_iter().flatten()),
                // The batch was refused as a whole: send its documents one at
                // a time, so the one refused is named.
                BatchReply::Refused(_) => {
                    for (i, document) in batch.iter().enumerate() {
                        let one = std::slice::from_ref(document);
                        match self.rerank_batch(&endpoint, query, one).await? {
                            BatchReply::Vectors(got) => scores.extend(got.into_iter().flatten()),
                            BatchReply::Refused(why) => {
                                return Err(refused_document(offset + i, &why))
                            }
                        }
                        self.supervisor.touch();
                    }
                }
            }
            self.supervisor.touch();
        }
        Ok(scores)
    }

    async fn rerank_batch(
        &self,
        endpoint: &Endpoint,
        query: &str,
        documents: &[String],
    ) -> Result<BatchReply, GatewayError> {
        let body = serde_json::json!({
            "model": self.model_name,
            "query": query,
            "documents": documents,
            "top_n": documents.len(),
        });
        let response = self
            .post(endpoint, "/v1/rerank")?
            .json(&body)
            .send()
            .await?;
        let status = response.status().as_u16();
        if matches!(status, 400 | 413 | 500) {
            let http_error = response.error_for_status_ref().err();
            let reason = refusal_reason(&response.bytes().await?);
            let lower = reason.to_ascii_lowercase();
            if status == 413 || SIZE_WORDS.iter().any(|w| lower.contains(w)) {
                return Ok(BatchReply::Refused(reason));
            }
            return Err(http_error.map_or(GatewayError::Unavailable(reason), GatewayError::from));
        }
        let body = response.error_for_status()?.bytes().await?;
        let scores = parse_scores(&body, documents.len())?;
        // One "vector" of one score per document, to share the batch reply.
        Ok(BatchReply::Vectors(
            scores.into_iter().map(|s| vec![s]).collect(),
        ))
    }
}

/// Read a rerank reply for `count` documents into scores in document order.
pub(crate) fn parse_scores(body: &[u8], count: usize) -> Result<Vec<f32>, GatewayError> {
    let reply: Reply = serde_json::from_slice(body)
        .map_err(|e| GatewayError::Protocol(format!("rerank reply: {e}")))?;
    if reply.results.len() != count {
        return Err(GatewayError::Protocol(format!(
            "rerank reply has {} scores for {count} documents",
            reply.results.len()
        )));
    }
    let mut slots: Vec<Option<f32>> = vec![None; count];
    for item in reply.results {
        let score = item.relevance_score as f32;
        if !score.is_finite() {
            return Err(GatewayError::Protocol(format!(
                "rerank reply has a score out of range for document {}",
                item.index
            )));
        }
        match slots.get_mut(item.index) {
            Some(slot @ None) => *slot = Some(score),
            Some(Some(_)) => {
                return Err(GatewayError::Protocol(format!(
                    "rerank reply has two scores for document {}",
                    item.index
                )))
            }
            None => {
                return Err(GatewayError::Protocol(format!(
                    "rerank reply names document {} of {count}",
                    item.index
                )))
            }
        }
    }
    Ok(slots.into_iter().flatten().collect())
}

fn refused_document(index: usize, reason: &str) -> GatewayError {
    GatewayError::Unavailable(format!(
        "the model server refused rerank document {index}: {reason}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores_come_back_in_document_order() {
        let body = br#"{"results":[{"index":1,"relevance_score":-0.3},{"index":0,"relevance_score":-8.4}]}"#;
        assert_eq!(parse_scores(body, 2).unwrap(), vec![-8.4f32, -0.3]);
    }

    #[test]
    fn anything_but_one_finite_score_per_document_is_refused() {
        for (body, count) in [
            (
                &br#"{"results":[{"index":0,"relevance_score":1e39}]}"#[..],
                1,
            ),
            (br#"{"results":[{"index":0}]}"#, 1),
            (br#"{"results":[{"relevance_score":1}]}"#, 1),
            (br#"{"results":[{"index":0,"relevance_score":1}]}"#, 2),
            (
                br#"{"results":[{"index":0,"relevance_score":1},{"index":0,"relevance_score":2}]}"#,
                2,
            ),
            (br#"{"results":[{"index":3,"relevance_score":1}]}"#, 1),
            (b"not json", 1),
        ] {
            match parse_scores(body, count) {
                Err(GatewayError::Protocol(why)) => assert!(why.contains("rerank reply"), "{why}"),
                other => panic!("expected a protocol error, got {other:?}"),
            }
        }
    }
}
