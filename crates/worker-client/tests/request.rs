// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! A request over a socket: its method, path and body arrive, and an answer
//! longer than the cap fails.
#![cfg(unix)]

use bytes::Bytes;
use isonomic_inference_testkit::{serve_on_socket, SocketRequest};
use isonomic_worker_client::{request, Method, StatusCode};

async fn echo(request: SocketRequest) -> (StatusCode, Bytes) {
    let line = format!("{} {} ", request.method, request.path);
    let reply = [line.as_bytes(), &request.body].concat();
    (StatusCode::OK, Bytes::from(reply))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_is_sent_over_the_socket_and_its_answer_capped() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("w.sock");
    serve_on_socket(&socket, echo);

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
    assert!(
        err.message.contains("could not be read") && err.sent,
        "{err}"
    );

    let gone = dir.path().join("none.sock");
    let err = request(&gone, Method::GET, "/", None, 4).await.unwrap_err();
    assert!(!err.sent, "a request to no server was taken as sent");
}
