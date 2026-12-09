// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Writing and hashing a download on a blocking thread, off the async
//! runtime's threads.
//!
//! The writer hashes the bytes a resumed part file already has (before the
//! range request goes out, so the connection never waits for it), then
//! appends and hashes what the network delivers, and syncs the file when
//! the stream ends. It holds the file's lock until its last write is on
//! disk: a caller that drops the download future halfway lets go of the
//! lock only once the writer has finished, so the next caller never reads a
//! part file that is still being written.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use bytes::Bytes;
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot};

use crate::lock::FileGuard;

/// Chunks in flight between the network and the disk.
const QUEUE: usize = 16;

/// Bytes read at a time when hashing a file.
const READ_BUFFER: usize = 1024 * 1024;

/// What the writer is sent.
enum Message {
    Chunk(Bytes),
    /// Drop every byte written so far and start the hash again.
    Restart,
}

/// The blocking side of a download into one part file.
pub(crate) struct Writer {
    messages: mpsc::Sender<Message>,
    ready: Option<oneshot::Receiver<()>>,
    done: tokio::task::JoinHandle<std::io::Result<(String, FileGuard)>>,
}

impl Writer {
    /// Start writing into the part file at `path`, keeping and hashing its
    /// first `keep` bytes and dropping any after them. `guard` is held until
    /// the writer ends.
    pub(crate) fn start(path: PathBuf, keep: u64, guard: FileGuard) -> Self {
        let (messages, mut queue) = mpsc::channel::<Message>(QUEUE);
        let (prefix_hashed, ready) = oneshot::channel();
        let done = tokio::task::spawn_blocking(move || {
            // Moved in, so that it is let go only after the last write.
            let guard = guard;
            let mut file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)?;
            let mut hasher = Sha256::new();
            hash_prefix(&mut file, keep, &mut hasher)?;
            file.set_len(keep)?;
            file.seek(SeekFrom::Start(keep))?;
            let _ = prefix_hashed.send(());
            while let Some(message) = queue.blocking_recv() {
                match message {
                    Message::Chunk(chunk) => {
                        file.write_all(&chunk)?;
                        hasher.update(&chunk);
                    }
                    Message::Restart => {
                        file.set_len(0)?;
                        file.seek(SeekFrom::Start(0))?;
                        hasher = Sha256::new();
                    }
                }
            }
            file.flush()?;
            file.sync_all()?;
            Ok((hex::encode(hasher.finalize()), guard))
        });
        Self {
            messages,
            ready: Some(ready),
            done,
        }
    }

    /// Wait until the bytes kept from the part file are hashed. `false` when
    /// the writer stopped on an error, which [`Writer::finish`] returns.
    pub(crate) async fn ready(&mut self) -> bool {
        match self.ready.take() {
            Some(ready) => ready.await.is_ok(),
            None => true,
        }
    }

    /// Drop every byte written so far: the server sends the file from its
    /// start. `false` when the writer has stopped on an error.
    pub(crate) async fn restart(&self) -> bool {
        self.messages.send(Message::Restart).await.is_ok()
    }

    /// Queue `chunk` for writing. `false` when the writer has stopped on an
    /// error, which [`Writer::finish`] returns.
    pub(crate) async fn write(&self, chunk: Bytes) -> bool {
        self.messages.send(Message::Chunk(chunk)).await.is_ok()
    }

    /// End the stream, wait until everything is written and synced, and
    /// return the SHA-256 of the whole file and the lock.
    pub(crate) async fn finish(self) -> std::io::Result<(String, FileGuard)> {
        drop(self.messages);
        match self.done.await {
            Ok(result) => result,
            Err(_) => Err(std::io::Error::other("the download writer stopped")),
        }
    }

    /// The error a writer stopped on.
    pub(crate) async fn failure(self) -> std::io::Error {
        match self.finish().await {
            Err(e) => e,
            Ok(_) => std::io::Error::other("the download writer stopped"),
        }
    }
}

/// Feed the first `len` bytes of `file` to `hasher`.
fn hash_prefix(file: &mut std::fs::File, len: u64, hasher: &mut Sha256) -> std::io::Result<()> {
    let mut limited = Read::by_ref(file).take(len);
    let hashed = copy_into(&mut limited, hasher)?;
    if hashed != len {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "the part file is shorter than it was",
        ));
    }
    Ok(())
}

fn copy_into(reader: &mut impl Read, hasher: &mut Sha256) -> std::io::Result<u64> {
    let mut buf = vec![0u8; READ_BUFFER];
    let mut total = 0u64;
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => return Ok(total),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hasher.update(&buf[..n]);
        total += n as u64;
    }
}

/// The SHA-256 of the file at `path`, lowercase hex, read and hashed on a
/// blocking thread.
pub(crate) async fn file_sha256(path: &Path) -> std::io::Result<String> {
    let path = path.to_path_buf();
    let hashed = tokio::task::spawn_blocking(move || {
        let mut file = std::fs::File::open(path)?;
        let mut hasher = Sha256::new();
        copy_into(&mut file, &mut hasher)?;
        Ok(hex::encode(hasher.finalize()))
    })
    .await;
    match hashed {
        Ok(result) => result,
        Err(_) => Err(std::io::Error::other("hashing the model file stopped")),
    }
}
