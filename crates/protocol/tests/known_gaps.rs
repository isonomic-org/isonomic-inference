// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Known conversion gaps in the client direction, one test each, ignored
//! until fixed. Each asserts the behavior the format calls for.

use isonomic_model_protocol::*;

fn stream<W: WireClient>(s: &str) -> Result<Vec<Delta>, ProtocolError> {
    let mut d = StreamDecoder::<W>::new(Limits::default());
    d.push(s.as_bytes())
}

#[test]
#[ignore = "known defect: a messages text block with \"citations\": null is dropped (#72)"]
fn a_messages_text_block_with_null_citations_is_kept() {
    let body = br#"{"id":"m","model":"x","content":[{"type":"text","text":"hello","citations":null}],"stop_reason":"end_turn"}"#;
    let (conv, diags) = Messages::parse_body(body, &Limits::default()).unwrap();
    assert_eq!(conv.turns[0].blocks.len(), 1, "diagnostics: {diags:?}");
}

#[test]
#[ignore = "known defect: a messages thinking block without a signature is dropped (#74)"]
fn a_messages_thinking_block_without_signature_is_kept() {
    let body = br#"{"content":[{"type":"thinking","thinking":"hmm"},{"type":"text","text":"hi"}]}"#;
    let (conv, diags) = Messages::parse_body(body, &Limits::default()).unwrap();
    assert_eq!(conv.turns[0].blocks.len(), 2, "diagnostics: {diags:?}");
}

#[test]
#[ignore = "known defect: a chat chunk with \"tool_calls\": null fails the stream (#72)"]
fn a_chat_chunk_with_null_tool_calls_is_accepted() {
    let s = "data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\",\"tool_calls\":null}}]}\n\n";
    let deltas = stream::<Chat>(s).unwrap();
    assert!(deltas
        .iter()
        .any(|d| matches!(d, Delta::Text { text } if text == "hi")));
}

#[test]
#[ignore = "known defect: a chat chunk with \"error\": null ends the stream as an error (#72)"]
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
#[ignore = "known defect: tool input in content_block_start plus input_json_delta gives invalid JSON (#79)"]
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
