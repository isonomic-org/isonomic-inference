// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! One HTTP request to a worker over its socket. Nothing is read from the
//! environment, so no proxy setting can send it anywhere else.

use std::path::Path;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::header::{CONTENT_TYPE, HOST};
use hyper::Request;
pub use hyper::{Method, StatusCode};
#[cfg(unix)]
use hyper_util::rt::TokioIo;
#[cfg(unix)]
use tokio::net::UnixStream;

/// An answer's status and body.
#[derive(Debug)]
pub struct Answer {
    pub status: StatusCode,
    pub body: Bytes,
}

/// One request: `method path`, with a JSON body when one is given, on the
/// socket at `socket`. An answer longer than `max_bytes` fails. Dropping
/// the future part way ends the connection too.
#[cfg(unix)]
pub async fn request(
    socket: &Path,
    method: Method,
    path: &str,
    json: Option<Vec<u8>>,
    max_bytes: usize,
) -> Result<Answer, String> {
    let stream = UnixStream::connect(socket)
        .await
        .map_err(|e| format!("could not reach the server: {e}"))?;
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| format!("could not talk to the server: {e}"))?;
    // The connection is driven until the answer has been read, or until
    // this future is dropped, then closed.
    let _driving = AbortOnDrop(tokio::spawn(connection));
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(HOST, "localhost");
    if json.is_some() {
        builder = builder.header(CONTENT_TYPE, "application/json");
    }
    let body = Full::new(json.map(Bytes::from).unwrap_or_default());
    let request = builder.body(body).map_err(|e| e.to_string())?;
    let response = sender
        .send_request(request)
        .await
        .map_err(|e| format!("the server did not answer: {e}"))?;
    let status = response.status();
    let body = Limited::new(response.into_body(), max_bytes)
        .collect()
        .await
        .map_err(|e| format!("the server's answer could not be read: {e}"))?
        .to_bytes();
    Ok(Answer { status, body })
}

/// No sockets off Unix, where no worker runs either.
#[cfg(not(unix))]
pub async fn request(
    _socket: &Path,
    _method: Method,
    _path: &str,
    _json: Option<Vec<u8>>,
    _max_bytes: usize,
) -> Result<Answer, String> {
    Err("a worker's socket needs a Unix system".into())
}

#[cfg(unix)]
struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

#[cfg(unix)]
impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}
