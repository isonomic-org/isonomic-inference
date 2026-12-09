// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Tests of the chat stream mapping: one event at a time, line endings and
//! limits, errors in the stream, reasoning and tool-call fragments.

use super::*;

/// What one event became.
#[derive(Debug, Clone, PartialEq)]
enum SseEvent {
    Chunk(ChatChunk),
    Done,
    Ignore,
}

/// One event, as the next of the stream `decoder` has read so far.
fn parse_stream_line(
    line: &str,
    decoder: &mut ChatStreamDecoder,
) -> Result<SseEvent, GatewayError> {
    let mut items = decoder.push(format!("{line}\n\n").as_bytes());
    assert!(items.len() <= 1, "one event, one chunk at most: {items:?}");
    match items.pop() {
        Some(item) => item.map(SseEvent::Chunk),
        None if decoder.is_done() => Ok(SseEvent::Done),
        None => Ok(SseEvent::Ignore),
    }
}

/// One event, as the first of a stream.
fn parse_sse_line(line: &str) -> Result<SseEvent, GatewayError> {
    parse_stream_line(line, &mut ChatStreamDecoder::new(Limits::default()))
}

fn texts(items: Vec<Result<ChatChunk, GatewayError>>) -> Vec<String> {
    items.into_iter().map(|i| i.unwrap().delta).collect()
}

fn content(text: &str) -> String {
    format!(r#"data: {{"choices":[{{"delta":{{"content":"{text}"}},"finish_reason":null}}]}}"#)
}

#[test]
fn every_line_ending_ends_a_line_and_the_last_line_is_kept() {
    let mut d = ChatStreamDecoder::new(Limits::default());
    let stream = format!(
        "{}\r\n\r\n{}\r\r{}\n\n",
        content("a"),
        content("b"),
        content("c")
    );
    assert_eq!(texts(d.push(stream.as_bytes())), ["a", "b", "c"]);
    // A CRLF split across two reads is one line ending.
    let first = format!("{}\r", content("d"));
    assert!(d.push(first.as_bytes()).is_empty());
    assert_eq!(texts(d.push(b"\n\r\n")), ["d"]);
    // The end marker without a line ending still ends the reply.
    assert!(d.push(b"data: [DONE]").is_empty());
    assert!(!d.is_done());
    assert!(d.finish().is_empty());
    assert!(d.is_done());
}

#[test]
fn a_stream_without_the_end_marker_ends_with_an_error() {
    let mut d = ChatStreamDecoder::new(Limits::default());
    // The last event has no line ending: it is delivered, then the error.
    let items = d.finish_after(content("Hel").as_bytes());
    assert_eq!(items[0].as_ref().unwrap().delta, "Hel");
    assert!(matches!(
        &items[1],
        Err(GatewayError::Protocol(m)) if m.contains("before the server marked it complete")
    ));
    assert_eq!(items.len(), 2);
}

#[test]
fn nothing_after_the_end_marker_is_read() {
    let mut d = ChatStreamDecoder::new(Limits::default());
    let stream = format!(
        "{}\n\ndata: [DONE]\n\n{}\n\ndata: {{bad\n\n",
        content("a"),
        content("b")
    );
    assert_eq!(texts(d.push(stream.as_bytes())), ["a"]);
    assert!(d.is_done());
    assert!(d.push(b"data: more\n\n").is_empty());
    assert!(d.finish().is_empty());
}

#[test]
fn the_events_before_an_error_are_delivered() {
    let mut d = ChatStreamDecoder::new(Limits::default());
    let stream = format!(
        "{}\n\nerror: {{\"message\":\"context full\"}}\n\n{}\n\n",
        content("Hel"),
        content("lo")
    );
    let items = d.push(stream.as_bytes());
    assert_eq!(items.len(), 2, "{items:?}");
    assert_eq!(items[0].as_ref().unwrap().delta, "Hel");
    assert!(matches!(&items[1], Err(GatewayError::Protocol(m)) if m.ends_with(": context full")));
    // An error in the stream ends it: no second error at the end.
    assert!(d.finish().is_empty());
}

#[test]
fn a_line_or_an_event_over_the_limit_is_a_protocol_error() {
    let limits = Limits {
        max_line_bytes: 128,
        max_event_bytes: 160,
        ..Limits::default()
    };
    let mut d = ChatStreamDecoder::new(limits);
    let line = format!("{}\n\ndata: {}\n", content("ok"), "x".repeat(200));
    let items = d.push(line.as_bytes());
    assert_eq!(items[0].as_ref().unwrap().delta, "ok");
    assert!(
        matches!(&items[1], Err(GatewayError::Protocol(m)) if m.contains("stream line bytes")),
        "{items:?}"
    );
    // Lines each under the limit that add up to an event over it.
    let mut d = ChatStreamDecoder::new(limits);
    let event = format!("data: {}\ndata: {}\n", "y".repeat(100), "y".repeat(100));
    assert!(matches!(
        &d.push(event.as_bytes())[0],
        Err(GatewayError::Protocol(m)) if m.contains("stream event bytes")
    ));
}

#[test]
fn lines_are_emitted_as_they_complete() {
    let mut d = ChatStreamDecoder::new(Limits::default());
    let event = content("ab");
    let (first, second) = event.split_at(20);
    assert!(d.push(first.as_bytes()).is_empty());
    assert!(d.push(second.as_bytes()).is_empty());
    assert_eq!(texts(d.push(b"\n\n")), ["ab"]);
}

#[test]
fn a_character_split_across_two_reads_survives() {
    let text = format!("{}\n\n", content("caf\u{e9} \u{1f600}"));
    let bytes = text.as_bytes();
    let at = |c: &str| text.find(c).unwrap();
    // Cut inside the two-byte and inside the four-byte character.
    for cut in [at("\u{e9}") + 1, at("\u{1f600}") + 2] {
        let mut d = ChatStreamDecoder::new(Limits::default());
        assert!(d.push(&bytes[..cut]).is_empty());
        assert_eq!(texts(d.push(&bytes[cut..])), ["caf\u{e9} \u{1f600}"]);
    }
}

#[test]
fn reasoning_and_answer_in_one_event_are_one_chunk() {
    let line = r#"data: {"choices":[{"delta":{"reasoning_content":"Hm.","content":"Hi"},"finish_reason":"stop"}]}"#;
    match parse_sse_line(line).unwrap() {
        SseEvent::Chunk(c) => {
            assert_eq!(c.delta, "Hi");
            assert_eq!(c.reasoning.as_deref(), Some("Hm."));
            assert_eq!(c.finish_reason.as_deref(), Some("stop"));
        }
        other => panic!("expected chunk, got {other:?}"),
    }
    // An event that carries nothing is still one (empty) chunk.
    let line = r#"data: {"choices":[{"delta":{"role":"assistant"},"finish_reason":null}]}"#;
    assert_eq!(
        parse_sse_line(line).unwrap(),
        SseEvent::Chunk(ChatChunk::default())
    );
}

#[test]
fn an_error_in_the_stream_is_an_error() {
    let event = r#"data: {"error":{"code":500,"message":"generation failed"}}"#;
    match parse_sse_line(event) {
        Err(GatewayError::Protocol(m)) => assert!(m.contains("generation failed"), "{m}"),
        other => panic!("expected an error, got {other:?}"),
    }
    assert!(matches!(
        parse_sse_line("error: out of memory"),
        Err(GatewayError::Protocol(m)) if m.contains("out of memory")
    ));
    // The shape the model server sends, and a plain string.
    assert!(matches!(
        parse_sse_line(r#"error: {"code":500,"message":"context full","type":"server_error"}"#),
        Err(GatewayError::Protocol(m)) if m.ends_with(": context full")
    ));
    assert!(matches!(
        parse_sse_line(r#"data: {"error":"boom"}"#),
        Err(GatewayError::Protocol(m)) if m.ends_with(": boom")
    ));
    // A null error field is not an error.
    assert!(matches!(
        parse_sse_line(r#"data: {"error":null,"choices":[{"delta":{"content":"x"}}]}"#),
        Ok(SseEvent::Chunk(_))
    ));
}

#[test]
fn parses_a_content_delta() {
    let line = r#"data: {"choices":[{"delta":{"content":"Hi"},"finish_reason":null}]}"#;
    match parse_sse_line(line).unwrap() {
        SseEvent::Chunk(c) => {
            assert_eq!(c.delta, "Hi");
            assert_eq!(c.finish_reason, None);
        }
        other => panic!("expected chunk, got {other:?}"),
    }
}

#[test]
fn parses_a_reasoning_delta_apart_from_the_answer() {
    for field in ["reasoning_content", "reasoning"] {
        let line = format!(
            r#"data: {{"choices":[{{"delta":{{"{field}":"Let me think."}},"finish_reason":null}}]}}"#
        );
        match parse_sse_line(&line).unwrap() {
            SseEvent::Chunk(c) => {
                assert_eq!(c.delta, "");
                assert_eq!(c.reasoning.as_deref(), Some("Let me think."));
            }
            other => panic!("expected chunk, got {other:?}"),
        }
    }
    let line = r#"data: {"choices":[{"delta":{"content":"Hi"},"finish_reason":null}]}"#;
    match parse_sse_line(line).unwrap() {
        SseEvent::Chunk(c) => assert_eq!(c.reasoning, None),
        other => panic!("expected chunk, got {other:?}"),
    }
}

#[test]
fn parses_finish_reason_and_done_marker() {
    let line = r#"data: {"choices":[{"delta":{},"finish_reason":"stop"}]}"#;
    match parse_sse_line(line).unwrap() {
        SseEvent::Chunk(c) => {
            assert_eq!(c.delta, "");
            assert_eq!(c.finish_reason.as_deref(), Some("stop"));
        }
        other => panic!("expected chunk, got {other:?}"),
    }
    assert_eq!(parse_sse_line("data: [DONE]").unwrap(), SseEvent::Done);
}

fn chunk(line: &str) -> ChatChunk {
    match parse_sse_line(line).unwrap() {
        SseEvent::Chunk(c) => c,
        other => panic!("expected chunk, got {other:?}"),
    }
}

#[test]
fn two_streamed_tool_calls_with_interleaved_arguments_reassemble() {
    // Two calls, as a server streams them: each first fragment names the
    // call, then argument text arrives for either call in any order.
    let lines = [
        r#"data: {"choices":[{"delta":{"role":"assistant","content":null,"tool_calls":[{"index":0,"id":"call_a","type":"function","function":{"name":"read_file","arguments":""}}]},"finish_reason":null}]}"#,
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"pa"}}]},"finish_reason":null}]}"#,
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_b","type":"function","function":{"name":"list_dir","arguments":"{\"dir"}}]},"finish_reason":null}]}"#,
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\":\"a.txt\"}"}}]},"finish_reason":null}]}"#,
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"id":"","function":{"name":"","arguments":"\":\".\"}"}}]},"finish_reason":null}]}"#,
        r#"data: {"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
    ];
    let chunks: Vec<ChatChunk> = lines.iter().map(|l| chunk(l)).collect();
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

    // Reassemble as a caller would: by index, appending arguments.
    let mut calls: Vec<(String, String, String)> = Vec::new();
    for delta in chunks.iter().flat_map(|c| &c.tool_calls) {
        let i = delta.index as usize;
        if calls.len() <= i {
            calls.resize(i + 1, Default::default());
        }
        if let Some(id) = &delta.id {
            calls[i].0 = id.clone();
        }
        if let Some(name) = &delta.name {
            calls[i].1 = name.clone();
        }
        calls[i].2.push_str(&delta.arguments);
    }
    assert_eq!(
        calls,
        [
            (
                "call_a".into(),
                "read_file".into(),
                r#"{"path":"a.txt"}"#.into()
            ),
            ("call_b".into(), "list_dir".into(), r#"{"dir":"."}"#.into()),
        ]
    );
    let last = chunks.last().unwrap();
    assert_eq!(last.finish_reason.as_deref(), Some("tool_calls"));
    assert!(last.tool_calls.is_empty());
    assert!(chunks.iter().take(5).all(|c| c.finish_reason.is_none()));
}

#[test]
fn several_calls_in_one_event_and_a_missing_index_take_their_position() {
    let line = r#"data: {"choices":[{"delta":{"tool_calls":[{"id":"x","function":{"name":"f"}},{"id":"y","function":{"name":"g"}}]},"finish_reason":null}]}"#;
    let c = chunk(line);
    assert_eq!(c.tool_calls.len(), 2);
    assert_eq!((c.tool_calls[0].index, c.tool_calls[1].index), (0, 1));
    assert_eq!(c.tool_calls[1].id.as_deref(), Some("y"));
    assert_eq!(c.tool_calls[1].arguments, "");
}

#[test]
fn calls_without_an_index_in_their_own_events_each_get_one() {
    let mut decoder = ChatStreamDecoder::new(Limits::default());
    let event = |id: &str, args: &str| {
        format!(
            r#"data: {{"choices":[{{"delta":{{"tool_calls":[{{"id":"{id}","function":{{"name":"f","arguments":"{args}"}}}}]}}}}]}}"#
        )
    };
    let mut indexes = Vec::new();
    // A fragment with no new text carries nothing, so the last one has some.
    for (id, args) in [("a", "{"), ("b", "{}"), ("a", "}")] {
        match parse_stream_line(&event(id, args), &mut decoder).unwrap() {
            SseEvent::Chunk(c) => indexes.push(c.tool_calls[0].index),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(
        indexes,
        [0, 1, 0],
        "a new id takes the next index, a known one its own"
    );
}

#[test]
fn explicit_and_missing_indexes_mix() {
    let mut indexer = ToolIndexer::default();
    assert_eq!(indexer.place(Some(0), Some("a")).unwrap(), 0);
    assert_eq!(indexer.place(None, Some("b")).unwrap(), 1);
    assert_eq!(indexer.place(None, Some("a")).unwrap(), 0);
    assert_eq!(indexer.place(Some(5), None).unwrap(), 5);
    assert_eq!(indexer.place(None, Some("c")).unwrap(), 6);
    // Past the highest index there is no room for a new call.
    assert_eq!(indexer.place(Some(u32::MAX), Some("d")).unwrap(), u32::MAX);
    assert!(indexer.place(None, Some("e")).is_err());
    assert_eq!(indexer.place(None, Some("d")).unwrap(), u32::MAX);
}

#[test]
fn a_fragment_with_neither_index_nor_id_is_refused() {
    let line = r#"data: {"choices":[{"delta":{"tool_calls":[{"function":{"arguments":"{}"}}]},"finish_reason":null}]}"#;
    assert!(parse_sse_line(line).is_err());
}

#[test]
fn a_bad_tool_call_index_is_a_protocol_error() {
    // The last is over the limit on tool calls in a stream (512) before it
    // is over the range of an index.
    for index in ["-1", "\"0\"", "4294967296"] {
        let line =
            format!(r#"data: {{"choices":[{{"delta":{{"tool_calls":[{{"index":{index}}}]}}}}]}}"#);
        assert!(parse_sse_line(&line).is_err(), "index {index}");
    }
}

#[test]
fn a_plain_text_chunk_has_no_tool_calls() {
    let line = r#"data: {"choices":[{"delta":{"content":"Hi"},"finish_reason":null}]}"#;
    assert!(chunk(line).tool_calls.is_empty());
}

#[test]
fn ignores_keepalives_and_rejects_bad_json() {
    assert_eq!(parse_sse_line("").unwrap(), SseEvent::Ignore);
    assert_eq!(parse_sse_line(": keep-alive").unwrap(), SseEvent::Ignore);
    assert_eq!(parse_sse_line("event: message").unwrap(), SseEvent::Ignore);
    assert!(parse_sse_line("data: {not json").is_err());
}

#[test]
fn a_bad_line_after_the_end_marker_is_not_read() {
    let limits = Limits {
        max_line_bytes: 128,
        ..Limits::default()
    };
    let over = format!("data: {}\n", "x".repeat(200));
    for after in [&b"\xff\xfe\n"[..], over.as_bytes()] {
        let mut d = ChatStreamDecoder::new(limits);
        let mut stream = format!("{}\n\ndata: [DONE]\n\n", content("a")).into_bytes();
        stream.extend_from_slice(after);
        assert_eq!(texts(d.push(&stream)), ["a"]);
        assert!(d.finish().is_empty());
    }
}

#[test]
fn with_bare_cr_endings_the_events_before_a_refused_line_are_delivered() {
    let limits = Limits {
        max_line_bytes: 128,
        ..Limits::default()
    };
    let mut d = ChatStreamDecoder::new(limits);
    let stream = format!("{}\r\rdata: {}\r", content("ok"), "x".repeat(200));
    let items = d.push(stream.as_bytes());
    assert_eq!(items[0].as_ref().unwrap().delta, "ok");
    assert!(matches!(&items[1], Err(GatewayError::Protocol(m)) if m.contains("stream line bytes")));
}

#[test]
fn an_error_without_a_message_says_what_it_carries() {
    match parse_sse_line(r#"data: {"error":{"code":500}}"#) {
        Err(GatewayError::Protocol(m)) => assert!(m.ends_with(": code 500"), "{m}"),
        other => panic!("expected an error, got {other:?}"),
    }
    match parse_sse_line(r#"data: {"error":{"code":"busy"}}"#) {
        Err(GatewayError::Protocol(m)) => assert!(m.ends_with(": code busy"), "{m}"),
        other => panic!("expected an error, got {other:?}"),
    }
}

fn indexes_of(item: Result<SseEvent, GatewayError>) -> Vec<u32> {
    match item.unwrap() {
        SseEvent::Chunk(c) => c.tool_calls.iter().map(|t| t.index).collect(),
        other => panic!("expected chunk, got {other:?}"),
    }
}

#[test]
fn explicit_and_missing_indexes_mix_in_one_event() {
    let mut d = ChatStreamDecoder::new(Limits::default());
    let line = r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"f"}},{"id":"b","function":{"name":"g"}}]}},{"index":1,"delta":{"tool_calls":[{"id":"z","function":{"name":"h"}}]}}]}"#;
    assert_eq!(indexes_of(parse_stream_line(line, &mut d)), [0, 1]);
    // The call in the second choice took no place: the next new id gets 2.
    let line =
        r#"data: {"choices":[{"delta":{"tool_calls":[{"id":"c","function":{"name":"k"}}]}}]}"#;
    assert_eq!(indexes_of(parse_stream_line(line, &mut d)), [2]);
}

#[test]
fn an_id_first_sent_on_a_later_fragment_is_remembered() {
    let mut d = ChatStreamDecoder::new(Limits::default());
    for line in [
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"f"}}]}}]}"#,
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"late","function":{"arguments":"{"}}]}}]}"#,
    ] {
        parse_stream_line(line, &mut d).unwrap();
    }
    let line = r#"data: {"choices":[{"delta":{"tool_calls":[{"id":"late","function":{"arguments":"}"}}]}}]}"#;
    assert_eq!(indexes_of(parse_stream_line(line, &mut d)), [0]);
}

#[test]
fn remembered_ids_are_bounded() {
    let mut indexer = ToolIndexer::default();
    for n in 0..MAX_REMEMBERED_IDS as u32 + 10 {
        assert_eq!(indexer.place(None, Some(&format!("id{n}"))).unwrap(), n);
    }
    assert_eq!(indexer.by_id.len(), MAX_REMEMBERED_IDS);
    assert_eq!(MAX_REMEMBERED_IDS, Limits::default().max_stream_tool_calls);
    // A remembered id keeps its place.
    assert_eq!(indexer.place(None, Some("id3")).unwrap(), 3);
}

impl ChatStreamDecoder {
    /// Push `bytes`, then end the stream.
    fn finish_after(&mut self, bytes: &[u8]) -> Vec<Result<ChatChunk, GatewayError>> {
        let mut items = self.push(bytes);
        items.extend(self.finish());
        items
    }
}
