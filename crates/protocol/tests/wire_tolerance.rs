// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Client direction: replies and streams in shapes compatible servers send
//! (explicit nulls, a thinking block without a signature, tool input given
//! at a block's start) decode as the format calls for.

use isonomic_model_protocol::*;

fn stream<W: WireClient>(s: &str) -> Result<Vec<Delta>, ProtocolError> {
    let mut d = StreamDecoder::<W>::new(Limits::default());
    d.push(s.as_bytes())
}

#[test]
fn a_messages_text_block_with_null_citations_is_kept() {
    let body = br#"{"id":"m","model":"x","content":[{"type":"text","text":"hello","citations":null}],"stop_reason":"end_turn"}"#;
    let (conv, diags) = Messages::parse_body(body, &Limits::default()).unwrap();
    assert_eq!(conv.turns[0].blocks.len(), 1, "diagnostics: {diags:?}");
}

#[test]
fn a_messages_thinking_block_without_signature_is_kept() {
    let body = br#"{"content":[{"type":"thinking","thinking":"hmm"},{"type":"text","text":"hi"}]}"#;
    let (conv, diags) = Messages::parse_body(body, &Limits::default()).unwrap();
    assert_eq!(conv.turns[0].blocks.len(), 2, "diagnostics: {diags:?}");
}

#[test]
fn a_chat_chunk_with_null_tool_calls_is_accepted() {
    let s = "data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\",\"tool_calls\":null}}]}\n\n";
    let deltas = stream::<Chat>(s).unwrap();
    assert!(deltas
        .iter()
        .any(|d| matches!(d, Delta::Text { text } if text == "hi")));
}

#[test]
fn a_chat_chunk_with_null_error_is_not_an_error() {
    let s = "data: {\"id\":\"c\",\"error\":null,\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n";
    let mut d = StreamDecoder::<Chat>::new(Limits::default());
    let deltas = d.push(s.as_bytes()).unwrap();
    assert!(
        !deltas.iter().any(|d| matches!(d, Delta::Error { .. })),
        "{deltas:?}"
    );
    assert!(!d.is_done());
}

#[test]
fn messages_tool_input_given_at_start_and_in_deltas_stays_valid_json() {
    let s = concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\"}}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t\",\"name\":\"f\",\"input\":{\"a\":1}}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"b\\\":2}\"}}\n\n"
    );
    let deltas = stream::<Messages>(s).unwrap();
    let args: String = deltas
        .iter()
        .filter_map(|d| match d {
            Delta::ToolCallArgs { fragment, .. } => Some(fragment.clone()),
            _ => None,
        })
        .collect();
    assert!(
        serde_json::from_str::<serde_json::Value>(&args).is_ok(),
        "{args}"
    );
}

fn tool_args(deltas: &[Delta]) -> String {
    deltas
        .iter()
        .filter_map(|d| match d {
            Delta::ToolCallArgs { fragment, .. } => Some(fragment.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn messages_tool_input_given_only_at_start_arrives_when_the_block_stops() {
    let start = concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\"}}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t\",\"name\":\"f\",\"input\":{\"a\":1}}}\n\n",
    );
    let mut d = StreamDecoder::<Messages>::new(Limits::default());
    let deltas = d.push(start.as_bytes()).unwrap();
    assert_eq!(tool_args(&deltas), "");
    let deltas = d
        .push(b"data: {\"type\":\"content_block_stop\",\"index\":0}\n\n")
        .unwrap();
    assert_eq!(tool_args(&deltas), "{\"a\":1}");
}

#[test]
fn messages_tool_input_of_a_block_left_open_arrives_before_the_stop() {
    let s = concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\"}}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t\",\"name\":\"f\",\"input\":{\"a\":1}}}\n\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"}}\n\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    );
    let deltas = stream::<Messages>(s).unwrap();
    assert_eq!(tool_args(&deltas), "{\"a\":1}");
    let args = deltas
        .iter()
        .position(|d| matches!(d, Delta::ToolCallArgs { .. }))
        .unwrap();
    let stop = deltas
        .iter()
        .position(|d| matches!(d, Delta::Stop { .. }))
        .unwrap();
    assert!(args < stop, "{deltas:?}");
}

#[test]
fn a_messages_thinking_block_with_an_empty_signature_has_none() {
    let body = br#"{"content":[{"type":"thinking","thinking":"hmm","signature":""}]}"#;
    let (conv, _) = Messages::parse_body(body, &Limits::default()).unwrap();
    assert_eq!(
        conv.turns[0].blocks[0],
        Block::Reasoning {
            text: "hmm".into(),
            signature: None,
            redacted: None,
        }
    );
}

#[test]
fn null_lists_in_whole_replies_mean_empty() {
    let limits = Limits::default();
    let messages = br#"{"id":"m","content":null}"#;
    let (conv, _) = Messages::parse_body(messages, &limits).unwrap();
    assert!(conv.turns[0].blocks.is_empty());
    let chat = br#"{"id":"c","choices":[{"index":0,"message":{"role":"assistant","content":"hi","tool_calls":null,"annotations":null}}]}"#;
    let (conv, diags) = Chat::parse_body(chat, &limits).unwrap();
    assert_eq!(conv.turns[0].blocks, [Block::text("hi")], "{diags:?}");
}

#[test]
fn a_chat_chunk_with_null_annotations_is_accepted() {
    let s = "data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\",\"annotations\":null}}]}\n\n";
    let deltas = stream::<Chat>(s).unwrap();
    assert!(deltas
        .iter()
        .any(|d| matches!(d, Delta::Text { text } if text == "hi")));
}

#[test]
fn a_chat_chunk_whose_error_is_a_string_is_an_error_with_that_message() {
    let s = "data: {\"error\":\"boom\"}\n\n";
    let deltas = stream::<Chat>(s).unwrap();
    let message = deltas.iter().find_map(|d| match d {
        Delta::Error { error } => Some(error.message.as_str()),
        _ => None,
    });
    assert_eq!(message, Some("boom"));
}

#[test]
fn an_empty_tool_input_fragment_keeps_the_input_given_at_start() {
    let s = concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\"}}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t\",\"name\":\"f\",\"input\":{\"a\":1}}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\"}}\n\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
    );
    assert_eq!(tool_args(&stream::<Messages>(s).unwrap()), "{\"a\":1}");
}

#[test]
fn a_messages_block_stays_open_after_the_stop_reason() {
    let s = concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\"}}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"late\"}}\n\n",
    );
    let deltas = stream::<Messages>(s).unwrap();
    assert!(deltas
        .iter()
        .any(|d| matches!(d, Delta::Text { text } if text == "late")));
}

#[test]
fn a_messages_error_with_a_null_type_keeps_its_message() {
    let error = Messages::decode_error(
        Some(500),
        br#"{"type":"error","error":{"type":null,"message":"m"}}"#,
    );
    assert_eq!(error.message, "m");
}

#[test]
fn tool_input_after_the_start_input_was_given_out_is_left_out() {
    let s = concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\"}}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t\",\"name\":\"f\",\"input\":{\"a\":1}}}\n\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"b\\\":2}\"}}\n\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
    );
    let deltas = stream::<Messages>(s).unwrap();
    assert_eq!(tool_args(&deltas), "{\"a\":1}");
    assert!(deltas.iter().any(|d| matches!(d, Delta::Notice { .. })));
}

#[test]
fn a_chat_error_line_ends_the_stream_with_its_message() {
    // The shape a model server sends on a line of its own, and the same as
    // a named event: an error object, wrapped or not, a string, plain text.
    for (frame, message) in [
        (
            "error: {\"code\":500,\"message\":\"context full\",\"type\":\"server_error\"}\n\n",
            "context full",
        ),
        (
            "event: error\ndata: {\"error\":{\"message\":\"wrapped\"}}\n\n",
            "wrapped",
        ),
        ("error: \"quoted\"\n\n", "quoted"),
        ("error: out of memory\n\n", "out of memory"),
    ] {
        let s = format!(
            "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"hi\"}}}}]}}\n\n{frame}"
        );
        let mut d = StreamDecoder::<Chat>::new(Limits::default());
        let deltas = d.push(s.as_bytes()).unwrap();
        let got = deltas.iter().find_map(|d| match d {
            Delta::Error { error } => Some(error.message.as_str()),
            _ => None,
        });
        assert_eq!(got, Some(message), "{frame}");
        assert!(d.is_done(), "{frame}");
        assert!(d.finish().is_ok());
    }
}
