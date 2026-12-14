// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The holder's file failing to read after its reply has started.

use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use async_trait::async_trait;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, ReadBuf};

use crate::download::{ensure_model_from_any, ModelError, ModelSpec};
use crate::options::DownloadOptions;
use crate::serve::{frame_stream, StoreSource, WeightStore};
use crate::source::{SourceReply, WeightSource};

/// Gives `bytes`, then fails every read, like a disk error partway
/// through the holder's file.
struct FailsAfter {
    bytes: Vec<u8>,
    at: usize,
}

impl AsyncRead for FailsAfter {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.at >= self.bytes.len() {
            return Poll::Ready(Err(std::io::Error::other("the disk failed")));
        }
        let n = buf.remaining().min(self.bytes.len() - self.at);
        let at = self.at;
        buf.put_slice(&self.bytes[at..at + n]);
        self.at += n;
        Poll::Ready(Ok(()))
    }
}

/// A holder whose file reads `good` bytes and then fails.
struct FailingHolder {
    good: Vec<u8>,
    total: u64,
    offsets: Arc<Mutex<Vec<u64>>>,
}

#[async_trait]
impl WeightSource for FailingHolder {
    async fn open(&self, spec: &ModelSpec, offset: u64) -> Result<SourceReply, ModelError> {
        self.offsets.lock().unwrap().push(offset);
        let reader = FailsAfter {
            bytes: self.good[offset as usize..].to_vec(),
            at: 0,
        };
        Ok(SourceReply {
            start: offset,
            total: self.total,
            body: frame_stream(reader, self.total - offset, spec.file_name.clone(), 4096),
        })
    }
}

fn patterned(len: usize) -> Vec<u8> {
    (0..len as u32).map(|i| (i % 251) as u8).collect()
}

#[tokio::test]
async fn a_read_error_partway_is_the_sources_failure() {
    let mut frames = frame_stream(
        FailsAfter {
            bytes: patterned(10_000),
            at: 0,
        },
        50_000,
        "model.gguf".into(),
        4096,
    );
    let mut sent = 0;
    let error = loop {
        match frames.next().await {
            Some(Ok(frame)) => sent += frame.len(),
            Some(Err(e)) => break e,
            None => panic!("the stream ended without the error"),
        }
    };
    // Whole frames before the failure are sent; the frame it broke is not.
    assert_eq!(sent, 8192);
    assert!(matches!(error, ModelError::Source { .. }), "{error:?}");
    assert!(error.is_source_failure());
    assert!(frames.next().await.is_none());
}

#[tokio::test]
async fn a_holder_that_fails_partway_hands_over_and_the_next_resumes() {
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let bytes = patterned(80_000);
    let spec = ModelSpec {
        file_name: "model.gguf".into(),
        url: "http://127.0.0.1:9/unused".into(),
        sha256_hex: hex::encode(Sha256::digest(&bytes)),
        size_bytes: bytes.len() as u64,
    };
    std::fs::write(from.path().join(&spec.file_name), &bytes).unwrap();
    let store = WeightStore::new(from.path(), [spec.clone()]);

    let failing = FailingHolder {
        good: bytes[..30_000].to_vec(),
        total: bytes.len() as u64,
        offsets: Arc::default(),
    };
    let next = StoreSource { store: &store };
    let path = ensure_model_from_any(
        &[&failing, &next],
        &spec,
        to.path(),
        &DownloadOptions::default(),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), bytes);
    assert_eq!(*failing.offsets.lock().unwrap(), vec![0]);
}
