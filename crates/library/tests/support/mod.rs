// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Local HTTP servers for the download tests. Loopback only, no timers.

#![allow(dead_code)]

pub mod range;
pub mod store;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use isonomic_inference_testkit::DeadPort;
use isonomic_model_library::{
    ensure_model_using, ensure_model_with, DownloadOptions, DownloadProgress, FreeSpace,
    ModelError, ModelSpec,
};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Notify};

/// [`ensure_model_with`] with a client that ignores proxy variables.
pub async fn ensure(
    spec: &ModelSpec,
    dir: &Path,
    progress: impl FnMut(DownloadProgress),
) -> Result<PathBuf, ModelError> {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    ensure_model_with(&client, spec, dir, progress).await
}

/// [`ensure_model_using`] with `options` and a client that ignores proxy
/// variables.
pub async fn ensure_using(
    spec: &ModelSpec,
    dir: &Path,
    options: &DownloadOptions,
    progress: impl FnMut(DownloadProgress),
) -> Result<PathBuf, ModelError> {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    ensure_model_using(&client, spec, dir, options, progress).await
}

/// A free-space probe that always gives the same answer.
pub struct FixedSpace(pub Option<u64>);

impl FreeSpace for FixedSpace {
    fn available_bytes(&self, _dir: &Path) -> Option<u64> {
        self.0
    }
}

/// Bytes that differ from position to position, so a misplaced range shows.
pub fn patterned(len: usize) -> Vec<u8> {
    (0..len as u32).map(|i| (i % 251) as u8).collect()
}

/// The part files in `dir`.
pub fn parts_in(dir: &Path) -> Vec<String> {
    names_in(dir)
        .into_iter()
        .filter(|name| name.ends_with(".part"))
        .collect()
}

/// Wait until `ready` holds, yielding to the runtime; real time only as a
/// safety limit.
pub async fn until(mut ready: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !ready() {
        assert!(std::time::Instant::now() < deadline, "gave up waiting");
        tokio::task::yield_now().await;
    }
}

pub fn sha256_hex(body: &[u8]) -> String {
    hex::encode(Sha256::digest(body))
}

/// A spec for `body` served at `url`.
pub fn spec_for(file_name: &str, url: String, body: &[u8]) -> ModelSpec {
    ModelSpec {
        file_name: file_name.to_string(),
        url,
        sha256_hex: sha256_hex(body),
        size_bytes: body.len() as u64,
    }
}

/// A URL nobody listens on. The port stays reserved for the rest of the
/// test run, so no other test's server can take it.
pub fn dead_url() -> String {
    let dead: &'static DeadPort = Box::leak(Box::new(DeadPort::new()));
    format!("http://{}/model.gguf", dead.addr())
}

/// The names in `dir`, sorted.
pub fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        // The lock file of a model stays next to it by design.
        .filter(|name| !name.ends_with(".lock"))
        .collect();
    names.sort();
    names
}

async fn read_request(sock: &mut TcpStream) {
    let mut buf = [0u8; 4096];
    let _ = sock.read(&mut buf).await;
}

/// Serve one response with `head_extra` header lines and `body`, then close.
pub async fn serve_once(head_extra: &'static str, body: Vec<u8>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        read_request(&mut sock).await;
        let head = format!("HTTP/1.1 200 OK\r\n{head_extra}Connection: close\r\n\r\n");
        let _ = sock.write_all(head.as_bytes()).await;
        let _ = sock.write_all(&body).await;
        let _ = sock.shutdown().await;
    });
    format!("http://{addr}/model.gguf")
}

/// Serve `body` once with its Content-Length, then close.
pub async fn serve_body_once(body: Vec<u8>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        read_request(&mut sock).await;
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = sock.write_all(head.as_bytes()).await;
        let _ = sock.write_all(&body).await;
    });
    format!("http://{addr}/model.gguf")
}

/// Serve one response with no Content-Length that sends up to `max_bytes`
/// and ends when the client stops reading. Yields how much it wrote.
pub async fn endless_server(max_bytes: usize) -> (String, tokio::task::JoinHandle<usize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        read_request(&mut sock).await;
        let head = "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n";
        if sock.write_all(head.as_bytes()).await.is_err() {
            return 0;
        }
        let chunk = vec![7u8; 64 * 1024];
        let mut written = 0;
        while written < max_bytes {
            if sock.write_all(&chunk).await.is_err() {
                break;
            }
            written += chunk.len();
        }
        written
    });
    (format!("http://{addr}/model.gguf"), task)
}

/// Serve one response with the length of all `pieces`: the first piece at
/// once, each next one when the step sent through the returned sender
/// reaches its index.
pub async fn stepped_server(pieces: Vec<Vec<u8>>) -> (String, watch::Sender<usize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (step, mut stepped) = watch::channel(0usize);
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        read_request(&mut sock).await;
        let len: usize = pieces.iter().map(Vec::len).sum();
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n");
        let _ = sock.write_all(head.as_bytes()).await;
        for (i, piece) in pieces.iter().enumerate() {
            if stepped.wait_for(|s| *s >= i).await.is_err() {
                return;
            }
            let _ = sock.write_all(piece).await;
        }
        let _ = sock.shutdown().await;
    });
    (format!("http://{addr}/model.gguf"), step)
}

/// A server that answers every request with `body`, sends the first half,
/// and holds the rest until [`HeldServer::release`].
pub struct HeldServer {
    pub url: String,
    requests: Arc<AtomicUsize>,
    first_half_sent: Arc<Notify>,
    release: watch::Sender<bool>,
}

impl HeldServer {
    pub async fn start(body: Vec<u8>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let first_half_sent = Arc::new(Notify::new());
        let (release, released) = watch::channel(false);
        let (count, sent) = (requests.clone(), first_half_sent.clone());
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let (body, sent, mut released) = (body.clone(), sent.clone(), released.clone());
                count.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    read_request(&mut sock).await;
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let half = body.len() / 2;
                    let _ = sock.write_all(head.as_bytes()).await;
                    let _ = sock.write_all(&body[..half]).await;
                    sent.notify_one();
                    let _ = released.wait_for(|r| *r).await;
                    let _ = sock.write_all(&body[half..]).await;
                });
            }
        });
        Self {
            url: format!("http://{addr}/model.gguf"),
            requests,
            first_half_sent,
            release,
        }
    }

    /// Wait until a request has received the first half of the body.
    pub async fn first_half_sent(&self) {
        self.first_half_sent.notified().await;
    }

    /// Let every held response finish.
    pub fn release(&self) {
        self.release.send_replace(true);
    }

    pub fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
}
