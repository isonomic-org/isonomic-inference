// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The model server reports a failure part-way through a chat stream on a
//! line of its own, `error: {...}`. It reaches the caller as a stream error
//! with the server's message, not as a stream that just ends.

use isonomic_model_protocol::*;

fn errors(s: &str) -> Vec<String> {
    let mut d = StreamDecoder::<Chat>::new(Limits::default());
    d.push(s.as_bytes())
        .unwrap()
        .into_iter()
        .filter_map(|d| match d {
            Delta::Error { error } => Some(error.message),
            _ => None,
        })
        .collect()
}

const FIRST: &str =
    "data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hel\"}}]}\n\n";

#[test]
fn an_error_line_after_some_text_is_a_stream_error() {
    let s = format!(
        "{FIRST}error: {{\"error\":{{\"code\":500,\"message\":\"output does not match the expected format\",\"type\":\"server_error\"}}}}\n\n"
    );
    assert_eq!(errors(&s), ["output does not match the expected format"]);
}

#[test]
fn an_error_line_holding_the_error_object_or_plain_text_is_read_too() {
    let object = "error: {\"code\":500,\"message\":\"context full\"}\n\n";
    assert_eq!(errors(object), ["context full"]);
    let text = "error: the server stopped\n\n";
    assert_eq!(errors(text), ["the server stopped"]);
}

#[test]
fn an_error_line_as_the_first_line_is_a_stream_error() {
    let s = "error: {\"error\":{\"code\":400,\"message\":\"bad request\"}}\n\n";
    assert_eq!(errors(s), ["bad request"]);
}
