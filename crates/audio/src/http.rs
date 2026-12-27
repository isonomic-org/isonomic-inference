// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! One HTTP request to the server over its socket. Nothing is read from the
//! environment, so no proxy setting can send it anywhere else.

use std::path::Path;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::header::{CONTENT_TYPE, HOST};
use hyper::{Method, Request, StatusCode};
#[cfg(unix)]
use hyper_util::rt::TokioIo;
#[cfg(unix)]
use tokio::net::UnixStream;

/// The most an answer may hold. The server's API gives sound as 16-bit
/// WAV: ten minutes of 48 kHz stereo is about 154 MB as Base64. The cap
/// leaves room for twice that, so even 32-bit sound of that length fits.
pub const MAX_ANSWER_BYTES: usize = 512 * 1024 * 1024;

/// An answer's status and body.
#[derive(Debug)]
pub(crate) struct Answer {
    pub status: StatusCode,
    pub body: Bytes,
}

/// `POST {path}` with a JSON body, on the socket at `socket`. Dropping the
/// future part way ends the connection too.
#[cfg(unix)]
pub(crate) async fn post_json(socket: &Path, path: &str, json: Vec<u8>) -> Result<Answer, String> {
    let stream = UnixStream::connect(socket)
        .await
        .map_err(|e| format!("could not reach the audio server: {e}"))?;
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| format!("could not talk to the audio server: {e}"))?;
    // The connection is driven until the answer has been read, or until
    // this future is dropped, then closed.
    let _driving = AbortOnDrop(tokio::spawn(connection));
    let request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(HOST, "localhost")
        .header(CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(json)))
        .map_err(|e| e.to_string())?;
    let result = async {
        let response = sender
            .send_request(request)
            .await
            .map_err(|e| format!("the audio server did not answer: {e}"))?;
        let status = response.status();
        let body = Limited::new(response.into_body(), MAX_ANSWER_BYTES)
            .collect()
            .await
            .map_err(|e| format!("the audio server's answer could not be read: {e}"))?
            .to_bytes();
        Ok(Answer { status, body })
    }
    .await;
    result
}

/// No sockets off Unix, where no worker runs either.
#[cfg(not(unix))]
pub(crate) async fn post_json(
    _socket: &Path,
    _path: &str,
    _json: Vec<u8>,
) -> Result<Answer, String> {
    Err("the audio server needs a Unix system".into())
}

struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}
