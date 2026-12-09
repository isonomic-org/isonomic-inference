// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! A local HTTP server that answers range requests, or ignores or refuses
//! them, and records what it was asked for.

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// What the server does with a `Range` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ranges {
    /// Answers 206 with the rest of the file.
    Honor,
    /// Answers 200 with the whole file.
    Ignore,
    /// Answers 416.
    Refuse,
}

pub struct RangeServer {
    pub url: String,
    asked: Arc<Mutex<Vec<Option<String>>>>,
    sent: Arc<Mutex<usize>>,
}

impl RangeServer {
    pub async fn start(body: Vec<u8>, ranges: Ranges) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let sent = Arc::new(Mutex::new(0));
        let (log, count) = (asked.clone(), sent.clone());
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let range = read_range(&mut sock).await;
                log.lock().unwrap().push(range.clone());
                let from = range
                    .as_deref()
                    .and_then(|r| r.strip_prefix("bytes="))
                    .and_then(|r| r.strip_suffix('-'))
                    .and_then(|r| r.parse::<usize>().ok());
                let len = body.len();
                let (head, rest) = match (from, ranges) {
                    (Some(from), Ranges::Honor) if from < len => (
                        format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {from}-{}/{len}\r\nContent-Length: {}\r\n",
                            len - 1,
                            len - from
                        ),
                        &body[from..],
                    ),
                    (Some(_), Ranges::Refuse) | (Some(_), Ranges::Honor) => (
                        format!("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{len}\r\nContent-Length: 0\r\n"),
                        &body[..0],
                    ),
                    _ => (
                        format!("HTTP/1.1 200 OK\r\nContent-Length: {len}\r\n"),
                        &body[..],
                    ),
                };
                let head = format!("{head}Connection: close\r\n\r\n");
                let _ = sock.write_all(head.as_bytes()).await;
                if sock.write_all(rest).await.is_ok() {
                    *count.lock().unwrap() += rest.len();
                }
                let _ = sock.shutdown().await;
            }
        });
        Self {
            url: format!("http://{addr}/model.gguf"),
            asked,
            sent,
        }
    }

    /// The `Range` header of each request so far, in order.
    pub fn asked(&self) -> Vec<Option<String>> {
        self.asked.lock().unwrap().clone()
    }

    /// Body bytes sent so far.
    pub fn sent(&self) -> usize {
        *self.sent.lock().unwrap()
    }
}

/// Read a request head and return its `Range` header, if any.
async fn read_range(sock: &mut TcpStream) -> Option<String> {
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match sock.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => head.extend_from_slice(&buf[..n]),
        }
    }
    String::from_utf8_lossy(&head).lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("range")
            .then(|| value.trim().to_string())
    })
}
