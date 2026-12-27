// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! A request over a socket: its method, path and body arrive, and an answer
//! longer than the cap fails.
#![cfg(unix)]

use std::convert::Infallible;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use isonomic_worker_client::{request, Method, StatusCode};
use tokio::net::UnixListener;

async fn echo(request: Request<Incoming>) -> Result<Response<Full<Bytes>>, Infallible> {
    let line = format!("{} {} ", request.method(), request.uri().path());
    let body = request.into_body().collect().await.unwrap().to_bytes();
    let reply = [line.as_bytes(), &body].concat();
    Ok(Response::new(Full::new(Bytes::from(reply))))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_is_sent_over_the_socket_and_its_answer_capped() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("w.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), hyper::service::service_fn(echo))
                    .await;
            });
        }
    });

    let json = br#"{"a":1}"#.to_vec();
    let answer = request(&socket, Method::POST, "/jobs", Some(json), 1024)
        .await
        .unwrap();
    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(&answer.body[..], br#"POST /jobs {"a":1}"#);

    let answer = request(&socket, Method::GET, "/jobs/1", None, 1024)
        .await
        .unwrap();
    assert_eq!(&answer.body[..], b"GET /jobs/1 ");

    let err = request(&socket, Method::GET, "/long", None, 4)
        .await
        .unwrap_err();
    assert!(err.contains("could not be read"), "{err}");

    let gone = dir.path().join("none.sock");
    assert!(request(&gone, Method::GET, "/", None, 4).await.is_err());
}
