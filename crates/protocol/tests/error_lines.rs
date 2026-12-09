// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! A failure reported on a line of its own, `error: ...`, in every format:
//! it ends the stream with the server's message, and an error that says
//! nothing still carries what the server sent.

use isonomic_model_protocol::*;

fn errors<W: WireClient>(s: &str) -> Vec<HubError> {
    let mut d = StreamDecoder::<W>::new(Limits::default());
    d.push(s.as_bytes())
        .unwrap()
        .into_iter()
        .filter_map(|d| match d {
            Delta::Error { error } => Some(error),
            _ => None,
        })
        .collect()
}

fn messages_of<W: WireClient>(s: &str) -> Vec<String> {
    errors::<W>(s).into_iter().map(|e| e.message).collect()
}

const NESTED: &str =
    "error: {\"error\":{\"code\":500,\"message\":\"context full\",\"type\":\"server_error\"}}\n\n";
const BARE: &str = "error: {\"code\":500,\"message\":\"context full\"}\n\n";
const TEXT: &str = "error: context full\n\n";
const TYPED: &str =
    "error: {\"code\":500,\"message\":\"context full\",\"type\":\"server_error\"}\n\n";

#[test]
fn chat_keeps_the_kind_of_a_nested_server_error() {
    let got = errors::<Chat>(NESTED);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].message, "context full");
    assert_eq!(got[0].kind, ErrorKind::Server);
    assert_eq!(got[0].raw_type.as_deref(), Some("server_error"));
}

#[test]
fn messages_streams_read_error_lines_in_every_shape() {
    for line in [NESTED, BARE, TYPED, TEXT] {
        assert_eq!(messages_of::<Messages>(line), ["context full"], "{line}");
    }
    // The format has no server_error kind of its own.
    let nested = errors::<Messages>(NESTED);
    assert_eq!(nested[0].kind, ErrorKind::Other);
    assert_eq!(nested[0].raw_type.as_deref(), Some("server_error"));
    // The format's own error event is read as before.
    let own = "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"busy\"}}\n\n";
    assert_eq!(messages_of::<Messages>(own), ["busy"]);
}

#[cfg(feature = "server")]
#[test]
fn responses_streams_read_error_lines_in_every_shape() {
    for line in [NESTED, BARE, TYPED, TEXT] {
        assert_eq!(messages_of::<Responses>(line), ["context full"], "{line}");
    }
    for line in [NESTED, TYPED] {
        let got = errors::<Responses>(line);
        assert_eq!(got[0].kind, ErrorKind::Server, "{line}");
        assert_eq!(got[0].raw_type.as_deref(), Some("server_error"), "{line}");
    }
}

#[test]
fn an_error_without_a_message_keeps_what_the_server_sent() {
    for line in [
        "error: {\"code\":500}\n\n",
        "error: 42\n\n",
        "error: {\"error\":null}\n\n",
    ] {
        let got = messages_of::<Chat>(line);
        assert_eq!(got.len(), 1, "{line}");
        assert!(!got[0].is_empty(), "{line}: {got:?}");
    }
    assert_eq!(
        messages_of::<Messages>("error: {\"code\":500}\n\n"),
        ["{\"code\":500}"]
    );
}

#[test]
fn an_event_line_after_an_error_line_does_not_rename_it() {
    let s = "error: {\"message\":\"boom\"}\nevent: message\n\n";
    assert_eq!(messages_of::<Chat>(s), ["boom"]);
}
