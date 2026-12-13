// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! One transfer of a model file from one source: the request (from the
//! part file's length when one is resumed), the free-space check, the stall
//! limit, coalesced progress, and the verified rename.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use isonomic_inference_core::{timeout, Clock, Sleep};

use crate::download::{DownloadProgress, ModelError, ModelSpec};
use crate::lock::FileGuard;
use crate::options::DownloadOptions;
use crate::part_file::PartFile;
use crate::source::{SourceReply, WeightSource};
use crate::writer::Writer;

/// What one download works with.
pub(crate) struct Job<'a> {
    pub(crate) source: &'a dyn WeightSource,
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

/// Fetch the file, resuming `stale` when there is one, verify the whole
/// file and rename it to `dest`. Bytes that are wrong or too many are
/// removed; an interrupted transfer keeps its part file when the job is
/// resumable. A resumed file whose hash does not match is fetched once
/// more from zero.
pub(crate) async fn download(
    job: &Job<'_>,
    stale: Option<PartFile>,
    guard: FileGuard,
    progress: &mut impl FnMut(DownloadProgress),
) -> Result<(), ModelError> {
    let mut stale = stale;
    let mut guard = guard;
    loop {
        match attempt(job, stale.take(), guard, progress).await? {
            Attempt::Done => return Ok(()),
            // The part file is gone, so this cannot happen twice.
            Attempt::FromZero(held) => guard = held,
        }
    }
}

enum Attempt {
    Done,
    /// The resumed bytes were wrong and are removed: start again.
    FromZero(FileGuard),
}

/// Where an attempt starts: a part file whose bytes are hashed, or nothing.
enum Start {
    Resume(PartFile, Writer, u64),
    Fresh(FileGuard),
}

async fn attempt(
    job: &Job<'_>,
    stale: Option<PartFile>,
    guard: FileGuard,
    progress: &mut impl FnMut(DownloadProgress),
) -> Result<Attempt, ModelError> {
    let start = match stale {
        Some(part) => {
            let have = part.len().await?;
            // Hash what is there before asking for the rest, so the
            // connection never waits for it.
            let mut writer = Writer::start(part.path().to_path_buf(), have, guard);
            if !writer.ready().await {
                // A part file that cannot be read would fail every call
                // after this one too: it goes, and the next starts afresh.
                let failure = writer.failure().await;
                part.discard();
                return Err(failure.into());
            }
            if have == job.spec.size_bytes {
                // Interrupted after its last byte: perhaps complete already.
                progress(DownloadProgress::Verifying);
                let (actual, held) = writer.finish().await?;
                return finish(job, part, actual, held, have);
            }
            Start::Resume(part, writer, have)
        }
        None => Start::Fresh(guard),
    };
    let have = match &start {
        Start::Resume(_, _, have) => *have,
        Start::Fresh(_) => 0,
    };

    let reply = request(job, have).await?;
    if reply.total > job.limit_bytes {
        if let Start::Resume(part, _, _) = start {
            part.discard();
        }
        return Err(job.too_large());
    }
    // Resumed or read from zero, the part file grows to the whole file.
    check_space(job, reply.total.saturating_sub(have)).await?;
    let (part, writer) = match start {
        Start::Resume(part, writer, _) => {
            if reply.start == 0 && !writer.restart().await {
                return Err(writer.failure().await.into());
            }
            (part, writer)
        }
        Start::Fresh(guard) => {
            let part = PartFile::create(job.dir, &job.spec.file_name, job.resumable).await?;
            let writer = Writer::start(part.path().to_path_buf(), 0, guard);
            (part, writer)
        }
    };
    progress(DownloadProgress::Started {
        total_bytes: reply.total,
    });

    let resumed = reply.start;
    if let Err(e) = receive(job, reply, &writer, progress).await {
        if matches!(e, ModelError::TooLarge { .. }) {
            part.discard();
        }
        // Dropping the writer lets it finish what it has; it lets go of
        // the lock once that is on disk.
        return Err(e);
    }
    let (actual, guard) = writer.finish().await?;
    progress(DownloadProgress::Verifying);
    finish(job, part, actual, guard, resumed)
}

/// Rename the part file into place if `actual` is the expected hash. If not,
/// remove it; when it held resumed bytes (`resumed` above zero), ask for
/// another attempt from zero.
fn finish(
    job: &Job<'_>,
    part: PartFile,
    actual: String,
    guard: FileGuard,
    resumed: u64,
) -> Result<Attempt, ModelError> {
    if actual == job.spec.sha256_hex {
        part.persist(job.dest)?;
        // The lock is let go only after the rename.
        drop(guard);
        return Ok(Attempt::Done);
    }
    part.discard();
    if resumed > 0 {
        return Ok(Attempt::FromZero(guard));
    }
    Err(ModelError::ChecksumMismatch {
        name: job.spec.file_name.clone(),
        expected: job.spec.sha256_hex.clone(),
        actual,
    })
}

/// Ask the source for the file from `offset` on, within the stall limit.
/// A reply that starts anywhere but there or at zero is refused.
async fn request(job: &Job<'_>, offset: u64) -> Result<SourceReply, ModelError> {
    let open = job.source.open(job.spec, offset);
    let reply = if job.options.stall_limit.is_zero() {
        open.await?
    } else {
        match timeout(&*job.options.clock, job.options.stall_limit, open).await {
            Some(reply) => reply?,
            None => return Err(job.stalled()),
        }
    };
    if reply.start != 0 && reply.start != offset {
        return Err(ModelError::Source {
            name: job.spec.file_name.clone(),
            reason: format!("asked from byte {offset}, sent from byte {}", reply.start),
        });
    }
    Ok(reply)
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
    reply: SourceReply,
    writer: &Writer,
    progress: &mut impl FnMut(DownloadProgress),
) -> Result<(), ModelError> {
    let clock = &*job.options.clock;
    let stall = job.options.stall_limit;
    let total_bytes = reply.total;
    let mut received = reply.start;
    let mut reported: Option<(Instant, u64)> = None;
    let mut stream = reply.body;
    let mut last_byte = clock.now();
    let mut timer = stall_timer(clock, stall);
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
            // The writer stopped on an error; finishing it returns that,
            // and the bytes it did not write are not reported.
            return Ok(());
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

/// A sleep for the stall limit; a zero limit never ends.
fn stall_timer(clock: &dyn Clock, stall: Duration) -> Sleep {
    if stall.is_zero() {
        return Box::pin(std::future::pending());
    }
    clock.sleep(stall)
}
