// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

use isonomic_inference_core::{ChatChunk, ToolCallAssembler, ToolCallDelta};

use super::ChatStreamDecoder;
use crate::provider::GatewayError;

/// Decode whole events; every one must decode.
fn chunks(events: &[&str]) -> Vec<ChatChunk> {
    let mut decoder = ChatStreamDecoder::new();
    let mut out = Vec::new();
    for event in events {
        let (chunks, result) = decoder.push(format!("data: {event}\n\n").as_bytes());
        result.unwrap();
        out.extend(chunks);
    }
    out
}

fn chunk(event: &str) -> ChatChunk {
    let mut all = chunks(&[event]);
    assert_eq!(all.len(), 1, "one chunk from {event}");
    all.remove(0)
}

fn error(event: &str) -> GatewayError {
    let mut decoder = ChatStreamDecoder::new();
    let (_, result) = decoder.push(format!("data: {event}\n\n").as_bytes());
    result.expect_err("the event is refused")
}

#[test]
fn chunks_are_emitted_as_their_events_complete() {
    let mut decoder = ChatStreamDecoder::new();
    let (got, result) = decoder.push(br#"data: {"choices":[{"delta":{"content":"a"#);
    assert!(got.is_empty() && result.is_ok());
    let (got, _) = decoder.push(b"b\"}}]}\n");
    assert!(got.is_empty(), "an event ends at its blank line");
    let (got, _) = decoder.push(b"\n: keep-alive\n\nevent: message\n\n");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].delta, "ab");
}

#[test]
fn a_character_split_across_two_reads_survives() {
    let text = "data: {\"choices\":[{\"delta\":{\"content\":\"caf\u{e9} \u{1f600}\"}}]}\n\n";
    let bytes = text.as_bytes();
    let accent = text.find('\u{e9}').unwrap() + 1;
    let face = text.find('\u{1f600}').unwrap() + 2;
    for cut in [accent, face] {
        let mut decoder = ChatStreamDecoder::new();
        let (first, _) = decoder.push(&bytes[..cut]);
        assert!(first.is_empty());
        let (second, result) = decoder.push(&bytes[cut..]);
        result.unwrap();
        assert_eq!(second[0].delta, "caf\u{e9} \u{1f600}");
    }
}

#[test]
fn a_content_delta_and_a_reasoning_delta_stay_apart() {
    let c = chunk(r#"{"choices":[{"delta":{"content":"Hi"},"finish_reason":null}]}"#);
    assert_eq!(c.delta, "Hi");
    assert_eq!(c.reasoning, None);
    assert_eq!(c.finish_reason, None);
    assert!(c.tool_calls.is_empty());
    for field in ["reasoning_content", "reasoning"] {
        let c = chunk(&format!(
            r#"{{"choices":[{{"delta":{{"{field}":"Let me think."}},"finish_reason":null}}]}}"#
        ));
        assert_eq!(c.delta, "");
        assert_eq!(c.reasoning.as_deref(), Some("Let me think."));
    }
}

#[test]
fn the_finish_reason_is_kept_as_sent_and_the_done_marker_ends_the_stream() {
    let mut decoder = ChatStreamDecoder::new();
    let (got, _) = decoder.push(
        b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
    );
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].delta, "");
    assert_eq!(got[0].finish_reason.as_deref(), Some("stop"));
    assert!(decoder.is_done());
    decoder.finish().unwrap();
    // Anything after the closing frame is ignored.
    let (got, result) = decoder.push(b"data: {not json\n\n");
    assert!(got.is_empty() && result.is_ok());
}

#[test]
fn a_reply_cut_before_its_end_is_an_error_and_one_with_a_finish_reason_is_not() {
    let mut decoder = ChatStreamDecoder::new();
    let (got, _) = decoder.push(b"data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n");
    assert_eq!(got.len(), 1);
    assert!(matches!(decoder.finish(), Err(GatewayError::Protocol(_))));
    // A server that closes after the finish reason, without the marker.
    let (_, _) =
        decoder.push(b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n");
    assert!(!decoder.is_done());
    decoder.finish().unwrap();
}

#[test]
fn an_error_event_ends_the_stream_after_the_chunks_before_it() {
    let mut decoder = ChatStreamDecoder::new();
    let (got, result) = decoder.push(
        concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n",
            "data: {\"error\":{\"message\":\"slot failed\",\"type\":\"server_error\"}}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n",
        )
        .as_bytes(),
    );
    assert_eq!(got.len(), 1, "the chunk before the error is delivered");
    match result {
        Err(GatewayError::Unavailable(message)) => assert!(message.contains("slot failed")),
        other => panic!("expected the server's error, got {other:?}"),
    }
    assert!(decoder.is_done());
}

#[test]
fn two_streamed_tool_calls_with_interleaved_arguments_reassemble() {
    // Two calls, as a server streams them: each first fragment names the
    // call, then argument text arrives for either call in any order.
    let events = [
        r#"{"choices":[{"delta":{"role":"assistant","content":null,"tool_calls":[{"index":0,"id":"call_a","type":"function","function":{"name":"read_file","arguments":""}}]},"finish_reason":null}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"pa"}}]},"finish_reason":null}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_b","type":"function","function":{"name":"list_dir","arguments":"{\"dir"}}]},"finish_reason":null}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\":\"a.txt\"}"}}]},"finish_reason":null}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"","function":{"name":"","arguments":"\":\".\"}"}}]},"finish_reason":null}]}"#,
        r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
    ];
    let chunks = chunks(&events);
    assert_eq!(chunks[0].delta, "", "null content is no text");
    assert_eq!(
        chunks[0].tool_calls,
        [ToolCallDelta {
            index: 0,
            id: Some("call_a".to_string()),
            name: Some("read_file".to_string()),
            arguments: String::new(),
        }]
    );
    assert_eq!(
        chunks[1].tool_calls,
        [ToolCallDelta {
            index: 0,
            arguments: "{\"pa".to_string(),
            ..ToolCallDelta::default()
        }]
    );
    assert_eq!(chunks[4].tool_calls[0].id, None, "empty id is absent");
    assert_eq!(chunks[4].tool_calls[0].name, None, "empty name is absent");

    let mut assembler = ToolCallAssembler::default();
    for chunk in &chunks {
        assembler.push(&chunk.tool_calls).unwrap();
    }
    let calls = assembler.finish().unwrap();
    let got: Vec<(&str, &str, &str)> = calls
        .iter()
        .map(|c| (c.id.as_str(), c.name.as_str(), c.arguments.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("call_a", "read_file", r#"{"path":"a.txt"}"#),
            ("call_b", "list_dir", r#"{"dir":"."}"#),
        ]
    );
    let last = chunks.last().unwrap();
    assert_eq!(last.finish_reason.as_deref(), Some("tool_calls"));
    assert!(last.tool_calls.is_empty());
    assert!(chunks.iter().take(5).all(|c| c.finish_reason.is_none()));
}

#[test]
fn a_later_fragment_keeps_its_id_so_a_spliced_call_is_still_refused() {
    let chunks = chunks(&[
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_a","function":{"name":"f","arguments":"{"}}]}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_b","function":{"arguments":"}"}}]}}]}"#,
    ]);
    assert_eq!(chunks[1].tool_calls[0].id.as_deref(), Some("call_b"));
    let mut assembler = ToolCallAssembler::default();
    assembler.push(&chunks[0].tool_calls).unwrap();
    assert!(assembler.push(&chunks[1].tool_calls).is_err());
}

#[test]
fn a_fragment_without_a_usable_index_is_a_protocol_error() {
    for call in [
        r#"{"function":{"arguments":"{}"}}"#,
        r#"{"id":"x","function":{"name":"f"}}"#,
        r#"{"index":-1}"#,
        r#"{"index":"0"}"#,
        r#"{"index":4294967296}"#,
    ] {
        let event = format!(r#"{{"choices":[{{"delta":{{"tool_calls":[{call}]}}}}]}}"#);
        assert!(
            matches!(error(&event), GatewayError::Protocol(_)),
            "fragment {call}"
        );
    }
}

#[test]
fn bad_json_and_a_line_over_the_limit_are_protocol_errors() {
    assert!(matches!(error("{not json"), GatewayError::Protocol(_)));
    let mut decoder = ChatStreamDecoder::new();
    let long = vec![b'x'; (1 << 20) + 16];
    let (_, result) = decoder.push(&long);
    match result {
        Err(GatewayError::Protocol(message)) => assert!(message.contains("limit")),
        other => panic!("expected a limit error, got {other:?}"),
    }
}

#[test]
fn an_event_without_a_first_choice_yields_nothing() {
    let got = chunks(&[
        r#"{"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":2}}"#,
        r#"{"choices":[{"index":1,"delta":{"content":"other"}}]}"#,
    ]);
    assert!(got.is_empty());
}
