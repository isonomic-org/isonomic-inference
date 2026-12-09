// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! One transfer of a model file: the request (a range request when a part
//! file is resumed), the free-space check, the stall limit, coalesced
//! progress, and the verified rename.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use futures_util::StreamExt;
use isonomic_inference_core::timeout;
use reqwest::header::{CONTENT_RANGE, RANGE};
use reqwest::StatusCode;

use crate::download::{DownloadProgress, ModelError, ModelSpec};
use crate::lock::FileGuard;
use crate::options::DownloadOptions;
use crate::part_file::PartFile;
use crate::writer::Writer;

/// What one download works with.
pub(crate) struct Job<'a> {
    pub(crate) client: &'a reqwest::Client,
    pub(crate) spec: &'a ModelSpec,
    pub(crate) options: &'a DownloadOptions,
    pub(crate) dir: &'a Path,
    pub(crate) dest: &'a Path,
    pub(crate) limit_bytes: u64,
    /// Whether an interrupted download keeps its part file.
    pub(crate) resumable: bool,
}

impl Job<'_> {
    fn too_large(&self) -> ModelError {
        ModelError::TooLarge {
            name: self.spec.file_name.clone(),
            limit_bytes: self.limit_bytes,
        }
    }

    fn stalled(&self) -> ModelError {
        ModelError::Stalled {
            name: self.spec.file_name.clone(),
            limit: self.options.stall_limit,
        }
    }
}

/// The server's answer and where its body starts in the file.
struct Reply {
    response: reqwest::Response,
    start: u64,
    /// The size of the whole file, or 0 when unknown.
    total: u64,
}

/// Fetch the file, resuming `stale` when there is one, verify the whole
/// file and rename it to `dest`. Bytes that are wrong or too many are
/// removed; an interrupted transfer keeps its part file when the job is
/// resumable.
pub(crate) async fn download(
    job: &Job<'_>,
    stale: Option<PartFile>,
    guard: FileGuard,
    progress: &mut impl FnMut(DownloadProgress),
) -> Result<(), ModelError> {
    let mut guard = guard;
    let mut stale = stale;
    if let Some(part) = stale.take() {
        let have = part.len().await?;
        if have > 0 && have == job.spec.size_bytes {
            // Interrupted after its last byte: perhaps complete already.
            progress(DownloadProgress::Verifying);
            let (actual, held) = Writer::start(part.path().to_path_buf(), have, guard)
                .finish()
                .await?;
            guard = held;
            if actual == job.spec.sha256_hex {
                part.persist(job.dest).await?;
                return Ok(());
            }
            part.discard();
        } else {
            stale = Some(part);
        }
    }
    let offset = match &stale {
        Some(part) => part.len().await?,
        None => 0,
    };

    let reply = request(job, offset).await?;
    if reply.total > job.limit_bytes {
        if let Some(part) = stale {
            part.discard();
        }
        return Err(job.too_large());
    }
    check_space(job, reply.total.saturating_sub(reply.start)).await?;
    progress(DownloadProgress::Started {
        total_bytes: reply.total,
    });

    let part = match stale {
        Some(part) => part,
        None => PartFile::create(job.dir, &job.spec.file_name, job.resumable).await?,
    };
    let writer = Writer::start(part.path().to_path_buf(), reply.start, guard);
    if let Err(e) = receive(job, reply, &writer, progress).await {
        if matches!(e, ModelError::TooLarge { .. }) {
            part.discard();
        }
        // Dropping the writer lets it finish what it has; it lets go of
        // the lock once that is on disk.
        return Err(e);
    }
    let (actual, _guard) = writer.finish().await?;

    progress(DownloadProgress::Verifying);
    if actual != job.spec.sha256_hex {
        part.discard();
        return Err(ModelError::ChecksumMismatch {
            name: job.spec.file_name.clone(),
            expected: job.spec.sha256_hex.clone(),
            actual,
        });
    }
    part.persist(job.dest).await?;
    Ok(())
}

/// Ask for the file from `offset` on. A server that ignores the range sends
/// the whole file; one that refuses it, or answers with another range, is
/// asked again for the whole file.
async fn request(job: &Job<'_>, offset: u64) -> Result<Reply, ModelError> {
    if offset > 0 {
        let response = send(job, Some(offset)).await?;
        let status = response.status();
        if status != StatusCode::RANGE_NOT_SATISFIABLE {
            let response = response.error_for_status()?;
            if status == StatusCode::PARTIAL_CONTENT {
                if let Some(total) = resumed_total(&response, offset) {
                    return Ok(Reply {
                        response,
                        start: offset,
                        total,
                    });
                }
            } else if status == StatusCode::OK {
                return Ok(whole(job, response));
            }
        }
    }
    let response = send(job, None).await?.error_for_status()?;
    Ok(whole(job, response))
}

fn whole(job: &Job<'_>, response: reqwest::Response) -> Reply {
    let total = response.content_length().unwrap_or(job.spec.size_bytes);
    Reply {
        response,
        start: 0,
        total,
    }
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

async fn send(job: &Job<'_>, from: Option<u64>) -> Result<reqwest::Response, ModelError> {
    let mut request = job.client.get(&job.spec.url);
    if let Some(from) = from {
        request = request.header(RANGE, format!("bytes={from}-"));
    }
    let clock = &*job.options.clock;
    match timeout(clock, job.options.stall_limit, request.send()).await {
        Some(response) => Ok(response?),
        None => Err(job.stalled()),
    }
}

/// Refuse to start when the probe knows there is less room than `required`.
async fn check_space(job: &Job<'_>, required: u64) -> Result<(), ModelError> {
    if required == 0 {
        return Ok(());
    }
    let probe = Arc::clone(&job.options.free_space);
    let dir = job.dir.to_path_buf();
    let available = tokio::task::spawn_blocking(move || probe.available_bytes(&dir))
        .await
        .ok()
        .flatten();
    match available {
        Some(available_bytes) if available_bytes < required => Err(ModelError::NotEnoughSpace {
            name: job.spec.file_name.clone(),
            required_bytes: required,
            available_bytes,
        }),
        _ => Ok(()),
    }
}

/// Read the body into `writer`, giving up when no byte arrives for the
/// stall limit, and report progress at most once per interval (and once
/// more for the last byte).
async fn receive(
    job: &Job<'_>,
    reply: Reply,
    writer: &Writer,
    progress: &mut impl FnMut(DownloadProgress),
) -> Result<(), ModelError> {
    let clock = &*job.options.clock;
    let stall = job.options.stall_limit;
    let total_bytes = reply.total;
    let mut received = reply.start;
    let mut reported: Option<(Instant, u64)> = None;
    let mut stream = reply.response.bytes_stream();
    let mut last_byte = clock.now();
    let mut timer = clock.sleep(stall);
    loop {
        let next = tokio::select! {
            next = stream.next() => next,
            () = &mut timer => {
                let idle = clock.now().saturating_duration_since(last_byte);
                if idle >= stall {
                    // Dropping the stream closes the connection.
                    return Err(job.stalled());
                }
                timer = clock.sleep(stall - idle);
                continue;
            }
        };
        let Some(chunk) = next else { break };
        let chunk = chunk?;
        received += chunk.len() as u64;
        if received > job.limit_bytes {
            return Err(job.too_large());
        }
        if !writer.write(chunk).await {
            // The writer stopped on an error; finishing it returns that.
            break;
        }
        // Waiting for the disk is not the server stalling.
        let now = clock.now();
        last_byte = now;
        if reported.is_none_or(|(at, _)| {
            now.saturating_duration_since(at) >= job.options.progress_interval
        }) {
            progress(DownloadProgress::Received {
                bytes: received,
                total_bytes,
            });
            reported = Some((now, received));
        }
    }
    if reported.is_some_and(|(_, bytes)| bytes != received) {
        progress(DownloadProgress::Received {
            bytes: received,
            total_bytes,
        });
    }
    Ok(())
}
