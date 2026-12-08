// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Known conversion gaps that need the `server` feature (accept, emit,
//! encoders and the responses format), one test each, ignored until fixed.
#![cfg(feature = "server")]

use isonomic_model_protocol::wire::responses::Responses;
use isonomic_model_protocol::*;

fn stream<W: WireClient>(s: &str) -> Result<Vec<Delta>, ProtocolError> {
    let mut d = StreamDecoder::<W>::new(Limits::default());
    d.push(s.as_bytes())
}

#[test]
#[ignore = "known defect: messages accept refuses a tool_result whose content is a string (#73)"]
fn messages_accept_takes_a_tool_result_with_string_content() {
    let body = br#"{"model":"m","max_tokens":10,"messages":[
      {"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"f","input":{}}]},
      {"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"42"}]}]}"#;
    let accepted = Messages::accept_body(body, &Limits::default());
    assert!(accepted.is_ok(), "{:?}", accepted.err());
}

#[test]
#[ignore = "known defect: messages emit forwards a citation from another format (#75)"]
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
#[ignore = "known defect: a responses reply with status failed parses as a normal end of turn (#76)"]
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
#[ignore = "known defect: the responses stream decoder refuses a trailing [DONE] and a repeated closing frame (#77)"]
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
#[ignore = "known defect: chat in-stream error kinds are lost on an encode and decode round trip (#78)"]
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
#[ignore = "known defect: a repeated output_index gives two tool calls the same index (#79)"]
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
