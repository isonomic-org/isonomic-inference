// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Where a model file's bytes come from.
//!
//! A download reads from one [`WeightSource`]: the model's published
//! address ([`PublishedSource`]), another of the person's devices (the
//! engine's end of a `weights` stream), or another store on this machine
//! ([`crate::StoreSource`]). Every source feeds the same part file, resume,
//! stall limit and hash check, and the whole-file SHA-256 against the
//! catalogue decides whether the file is ever used: a source is trusted
//! for nothing but bytes.

use std::pin::Pin;

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use reqwest::header::{CONTENT_RANGE, RANGE};
use reqwest::StatusCode;

use crate::download::{ModelError, ModelSpec};

/// The bytes of one reply, in the order they are in the file.
pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, ModelError>> + Send>>;

/// A source's answer to a request for a file from some byte on.
pub struct SourceReply {
    /// Where the bytes start in the file: the offset asked for, or 0 when
    /// the source sends the whole file instead. Any other start is refused.
    pub start: u64,
    /// The size of the whole file; 0 when unknown.
    pub total: u64,
    pub body: ByteStream,
}

impl std::fmt::Debug for SourceReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SourceReply")
            .field("start", &self.start)
            .field("total", &self.total)
            .finish_non_exhaustive()
    }
}

/// Something that can send the bytes of a model file.
#[async_trait]
pub trait WeightSource: Send + Sync {
    /// Ask for the file `spec` names (by its SHA-256) from byte `offset`
    /// on. Waiting for the answer and for each chunk is limited by the
    /// download's stall limit, not by the source.
    async fn open(&self, spec: &ModelSpec, offset: u64) -> Result<SourceReply, ModelError>;
}

/// The model's published address, over HTTP.
///
/// A resumed file is asked for with a range request. A server that ignores
/// the range sends the whole file; one that refuses it, or answers with
/// another range, is asked again for the whole file.
#[derive(Debug, Clone, Copy)]
pub struct PublishedSource<'a> {
    pub client: &'a reqwest::Client,
}

#[async_trait]
impl WeightSource for PublishedSource<'_> {
    async fn open(&self, spec: &ModelSpec, offset: u64) -> Result<SourceReply, ModelError> {
        if offset > 0 {
            let response = self.send(spec, Some(offset)).await?;
            let status = response.status();
            if status != StatusCode::RANGE_NOT_SATISFIABLE {
                let response = response.error_for_status()?;
                if status == StatusCode::PARTIAL_CONTENT {
                    if let Some(total) = resumed_total(&response, offset) {
                        return Ok(reply(response, offset, total));
                    }
                } else if status == StatusCode::OK {
                    return Ok(whole(spec, response));
                }
            }
        }
        let response = self.send(spec, None).await?.error_for_status()?;
        Ok(whole(spec, response))
    }
}

impl PublishedSource<'_> {
    async fn send(
        &self,
        spec: &ModelSpec,
        from: Option<u64>,
    ) -> Result<reqwest::Response, ModelError> {
        let mut request = self.client.get(&spec.url);
        if let Some(from) = from {
            request = request.header(RANGE, format!("bytes={from}-"));
        }
        Ok(request.send().await?)
    }
}

fn reply(response: reqwest::Response, start: u64, total: u64) -> SourceReply {
    SourceReply {
        start,
        total,
        body: response
            .bytes_stream()
            .map(|chunk| chunk.map_err(ModelError::from))
            .boxed(),
    }
}

fn whole(spec: &ModelSpec, response: reqwest::Response) -> SourceReply {
    let total = response.content_length().unwrap_or(spec.size_bytes);
    reply(response, 0, total)
}

/// The file's size from a `Content-Range: bytes <offset>-<last>/<size>`
/// that runs from `offset` to the end of the file; `None` for any other.
fn resumed_total(response: &reqwest::Response, offset: u64) -> Option<u64> {
    let value = response.headers().get(CONTENT_RANGE)?.to_str().ok()?;
    let (range, size) = value.trim().strip_prefix("bytes ")?.split_once('/')?;
    let (first, last) = range.split_once('-')?;
    let (first, last, size): (u64, u64, u64) =
        (first.parse().ok()?, last.parse().ok()?, size.parse().ok()?);
    (first == offset && last.checked_add(1) == Some(size)).then_some(size)
}
