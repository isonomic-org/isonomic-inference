// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! A stand-in HTTP server on a Unix socket, for workers that listen on one:
//! each request is handed to a test's function, which says what to answer.

use std::future::Future;
use std::path::Path;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Method, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::net::UnixListener;

/// One request as the stand-in got it.
#[derive(Debug, Clone)]
pub struct SocketRequest {
    pub method: Method,
    pub path: String,
    pub body: Bytes,
}

impl SocketRequest {
    /// The body as JSON; `Null` when it is not.
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap_or_default()
    }
}

/// Serve on `socket` until the test's runtime ends: each request on its
/// own task, answered with what `answer` gives back.
pub fn serve_on_socket<A, Fut>(socket: &Path, answer: A)
where
    A: Fn(SocketRequest) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = (StatusCode, Bytes)> + Send + 'static,
{
    let listener = UnixListener::bind(socket).expect("bind the stand-in's socket");
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let answer = answer.clone();
            tokio::spawn(async move {
                let service = hyper::service::service_fn(
                    move |request: hyper::Request<hyper::body::Incoming>| {
                        let answer = answer.clone();
                        async move {
                            let (parts, body) = request.into_parts();
                            let body = body.collect().await?.to_bytes();
                            let seen = SocketRequest {
                                method: parts.method,
                                path: parts.uri.path().to_string(),
                                body,
                            };
                            let (status, reply) = answer(seen).await;
                            let mut response = Response::new(Full::new(reply));
                            *response.status_mut() = status;
                            Ok::<_, hyper::Error>(response)
                        }
                    },
                );
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
}
