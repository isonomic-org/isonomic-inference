// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Shapes compatible peers send, and edge cases of the responses format,
//! in the parts that need the `server` feature (accept, emit, encoders and
//! the responses format).
#![cfg(feature = "server")]

use isonomic_model_protocol::wire::responses::Responses;
use isonomic_model_protocol::*;

fn stream<W: WireClient>(s: &str) -> Result<Vec<Delta>, ProtocolError> {
    let mut d = StreamDecoder::<W>::new(Limits::default());
    d.push(s.as_bytes())
}

#[test]
fn messages_accept_takes_a_tool_result_with_string_content() {
    let body = br#"{"model":"m","max_tokens":10,"messages":[
      {"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"f","input":{}}]},
      {"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"42"}]}]}"#;
    let accepted = Messages::accept_body(body, &Limits::default());
    assert!(accepted.is_ok(), "{:?}", accepted.err());
}

#[test]
fn messages_emit_drops_a_citation_from_another_format() {
    let body = br#"{"id":"c","model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"see","annotations":[{"type":"url_citation","url_citation":{"url":"https://e.org","title":"t","start_index":0,"end_index":3}}]},"finish_reason":"stop"}]}"#;
    let (mut conv, _) = Chat::parse_body(body, &Limits::default()).unwrap();
    conv.turns.insert(0, Turn::user_text("q"));
    let (req, _) = Messages::emit(&conv, &EmitOptions::default()).unwrap();
    let value = serde_json::to_value(&req).unwrap();
    let citation = &value["messages"][1]["content"][0]["citations"][0]["type"];
    assert_ne!(citation, "url_citation", "{}", value["messages"][1]);
}

#[test]
fn a_failed_responses_reply_is_not_an_end_of_turn() {
    let body = br#"{"id":"r","status":"failed","error":{"code":"server_error","message":"boom"},"output":[]}"#;
    let (conv, diags) = Responses::parse_body(body, &Limits::default()).unwrap();
    assert_ne!(
        conv.stop_reason,
        Some(StopReason::EndTurn),
        "diagnostics: {diags:?}"
    );
}

#[test]
fn the_responses_stream_decoder_accepts_frames_after_the_end() {
    let done = "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\ndata: [DONE]\n\n";
    assert!(
        stream::<Responses>(done).is_ok(),
        "{:?}",
        stream::<Responses>(done)
    );
    let repeated = "data: {\"type\":\"error\",\"message\":\"x\"}\n\ndata: {\"type\":\"response.failed\",\"response\":{}}\n\n";
    assert!(stream::<Responses>(repeated).is_ok());
}

#[test]
fn chat_in_stream_error_kinds_survive_a_round_trip() {
    for kind in [ErrorKind::Timeout, ErrorKind::RequestTooLarge] {
        let mut enc = Chat::encoder(EncodeOptions::default());
        let mut s = enc
            .encode(&Delta::Start {
                id: None,
                model: None,
            })
            .unwrap();
        let error = HubError {
            kind,
            message: "m".into(),
            raw_type: None,
        };
        s += &enc.encode(&Delta::Error { error }).unwrap();
        let got = stream::<Chat>(&s)
            .unwrap()
            .iter()
            .find_map(|d| match d {
                Delta::Error { error } => Some(error.kind),
                _ => None,
            })
            .unwrap();
        assert_eq!(got, kind);
    }
}

#[test]
fn responses_tool_call_indexes_stay_unique() {
    let s = concat!(
        "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"a\",\"name\":\"f\"}}\n\n",
        "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"b\",\"name\":\"g\"}}\n\n",
        "data: {\"type\":\"response.output_item.added\",\"output_index\":1,\"item\":{\"type\":\"function_call\",\"call_id\":\"c\",\"name\":\"h\"}}\n\n"
    );
    // A repeated index may be refused; if it is accepted, indexes stay unique.
    if let Ok(deltas) = stream::<Responses>(s) {
        let mut indexes: Vec<usize> = deltas
            .iter()
            .filter_map(|d| match d {
                Delta::ToolCallStart { index, .. } => Some(*index),
                _ => None,
            })
            .collect();
        let all = indexes.len();
        indexes.dedup();
        assert_eq!(indexes.len(), all, "duplicate tool-call indexes");
    }
}

#[test]
fn messages_accept_reads_a_string_tool_result_as_one_text_block() {
    let body = br#"{"model":"m","max_tokens":10,"messages":[
      {"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"f","input":{}}]},
      {"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"42"},
        {"type":"tool_result","tool_use_id":"t2","content":null}]}]}"#;
    let accepted = Messages::accept_body(body, &Limits::default()).unwrap();
    let blocks = &accepted.conversation.turns[1].blocks;
    assert_eq!(
        blocks[0],
        Block::ToolResult {
            call_id: "t1".into(),
            content: vec![Block::text("42")],
            is_error: false,
        }
    );
    assert!(matches!(&blocks[1], Block::ToolResult { content, .. } if content.is_empty()));
}

#[test]
fn messages_emit_keeps_a_citation_in_its_own_shape() {
    let body = br#"{"content":[{"type":"text","text":"see","citations":[{"type":"char_location","cited_text":"x","document_index":0,"start_char_index":0,"end_char_index":1}]}]}"#;
    let (mut conv, _) = Messages::parse_body(body, &Limits::default()).unwrap();
    conv.turns.insert(0, Turn::user_text("q"));
    let (req, diags) = Messages::emit(&conv, &EmitOptions::default()).unwrap();
    let value = serde_json::to_value(&req).unwrap();
    let citation = &value["messages"][1]["content"][0]["citations"][0]["type"];
    assert_eq!(citation, "char_location", "{diags:?}");
}

#[test]
fn a_foreign_citation_is_dropped_by_messages_emit_with_a_diagnostic() {
    let body = br#"{"id":"c","model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"see","annotations":[{"type":"url_citation","url_citation":{"url":"https://e.org","title":"t","start_index":0,"end_index":3}}]},"finish_reason":"stop"}]}"#;
    let (mut conv, _) = Chat::parse_body(body, &Limits::default()).unwrap();
    conv.turns.insert(0, Turn::user_text("q"));
    let (req, diags) = Messages::emit(&conv, &EmitOptions::default()).unwrap();
    let value = serde_json::to_value(&req).unwrap();
    assert!(value["messages"][1]["content"][0]
        .get("citations")
        .is_none());
    assert!(
        diags.iter().any(|d| d.kind == DiagKind::Dropped),
        "{diags:?}"
    );
}

#[test]
fn a_failed_responses_reply_keeps_its_status_and_reports_the_error() {
    let body = br#"{"id":"r","status":"failed","error":{"code":"server_error","message":"boom"},"output":[]}"#;
    let (conv, diags) = Responses::parse_body(body, &Limits::default()).unwrap();
    assert_eq!(conv.stop_reason, Some(StopReason::Other("failed".into())));
    assert!(
        diags
            .iter()
            .any(|d| d.detail.contains("server_error") && d.detail.contains("boom")),
        "{diags:?}"
    );
}

#[test]
fn responses_replies_that_did_not_complete_are_not_a_normal_end() {
    for status in ["cancelled", "in_progress", "queued"] {
        let body = format!(r#"{{"id":"r","status":"{status}","output":[]}}"#);
        let (conv, _) = Responses::parse_body(body.as_bytes(), &Limits::default()).unwrap();
        assert_eq!(conv.stop_reason, Some(StopReason::Other(status.into())));
    }
    let body = br#"{"id":"r","status":"completed","output":[]}"#;
    let (conv, _) = Responses::parse_body(body, &Limits::default()).unwrap();
    assert_eq!(conv.stop_reason, Some(StopReason::EndTurn));
}

#[test]
fn a_responses_done_marker_before_the_end_is_not_the_end() {
    let mut d = StreamDecoder::<Responses>::new(Limits::default());
    assert!(d.push(b"data: [DONE]\n\n").unwrap().is_empty());
    assert!(!d.is_done());
    assert!(d.finish().is_err());
}

#[test]
fn a_responses_stream_still_refuses_data_after_the_end() {
    let s = "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"x\"}\n\n";
    assert_eq!(stream::<Responses>(s), Err(ProtocolError::AfterEnd));
}

#[test]
fn a_responses_error_after_the_end_is_refused() {
    let s = "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\ndata: {\"type\":\"error\",\"message\":\"x\"}\n\n";
    assert_eq!(stream::<Responses>(s), Err(ProtocolError::AfterEnd));
}

#[test]
fn a_repeated_responses_output_index_is_refused() {
    let s = concat!(
        "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"a\",\"name\":\"f\"}}\n\n",
        "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"b\",\"name\":\"g\"}}\n\n",
    );
    assert!(matches!(
        stream::<Responses>(s),
        Err(ProtocolError::Invalid(_))
    ));
}

#[test]
fn a_responses_function_call_without_an_output_index_is_refused() {
    let s = "data: {\"type\":\"response.output_item.added\",\"item\":{\"type\":\"function_call\",\"call_id\":\"a\",\"name\":\"f\"}}\n\n";
    assert!(matches!(
        stream::<Responses>(s),
        Err(ProtocolError::Invalid(_))
    ));
}
