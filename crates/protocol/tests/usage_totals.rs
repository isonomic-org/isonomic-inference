// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Token counts from the wire are kept as given, at any size; a total the
//! encoder adds up is capped at the largest count instead of wrapping.
//! Built with the `server` feature.
#![cfg(feature = "server")]

use isonomic_model_protocol::{
    Chat, Conversation, Delta, EncodeOptions, Encoder, Limits, Messages, Responses, StopReason,
    StreamDecoder, Turn, Usage, WireClient, WireServer,
};
use serde_json::{json, Value};

const MAX: u64 = u64::MAX;

fn opts() -> EncodeOptions {
    EncodeOptions {
        created: 1,
        stream_usage: true,
        fallback_id: "r".into(),
        fallback_model: "m".into(),
    }
}

fn largest() -> Usage {
    Usage {
        input_tokens: Some(MAX),
        output_tokens: Some(MAX - 1),
        cached_input_tokens: Some(MAX),
        reasoning_tokens: Some(MAX),
    }
}

fn reply() -> Conversation {
    Conversation {
        turns: vec![Turn::assistant_text("hi")],
        usage: Some(largest()),
        stop_reason: Some(StopReason::EndTurn),
        ..Conversation::default()
    }
}

/// Encode a short stream carrying the largest counts; decode it again and
/// return the stream and the usage the decoder reported last.
fn stream<W: WireServer>() -> (String, Usage) {
    let deltas = [
        Delta::Start {
            id: None,
            model: None,
        },
        Delta::Text { text: "hi".into() },
        Delta::Usage { usage: largest() },
        Delta::Stop {
            reason: StopReason::EndTurn,
        },
    ];
    let mut encoder = W::encoder(opts());
    let mut out = String::new();
    for delta in &deltas {
        out.push_str(&encoder.encode(delta).unwrap());
    }
    out.push_str(&encoder.finish());
    let mut decoder = StreamDecoder::<W>::new(Limits::default());
    let deltas = decoder.push(out.as_bytes()).unwrap();
    decoder.finish().unwrap();
    let mut usage = Usage::default();
    for delta in deltas {
        if let Delta::Usage { usage: u } = delta {
            usage.input_tokens = u.input_tokens.or(usage.input_tokens);
            usage.output_tokens = u.output_tokens.or(usage.output_tokens);
            usage.cached_input_tokens = u.cached_input_tokens.or(usage.cached_input_tokens);
            usage.reasoning_tokens = u.reasoning_tokens.or(usage.reasoning_tokens);
        }
    }
    (out, usage)
}

/// The `response` object of the stream's closing event.
fn closing_response(stream: &str) -> Value {
    let data = stream
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .next_back()
        .unwrap();
    serde_json::from_str::<Value>(data).unwrap()["response"].clone()
}

#[test]
fn the_largest_counts_survive_a_responses_stream_and_the_total_is_capped() {
    let (out, usage) = stream::<Responses>();
    assert_eq!(usage, largest());
    assert_eq!(closing_response(&out)["usage"]["total_tokens"], json!(MAX));
}

#[test]
fn a_whole_responses_reply_caps_its_total() {
    let response = Responses::encode_response(&reply(), &opts());
    let body = serde_json::to_value(&response).unwrap();
    assert_eq!(body["usage"]["total_tokens"], json!(MAX));
    assert_eq!(body["usage"]["input_tokens"], json!(MAX));
    let (conv, _) = Responses::parse(response).unwrap();
    assert_eq!(conv.usage, Some(largest()));
}

#[test]
fn the_largest_counts_survive_a_chat_stream_and_reply() {
    let (_, usage) = stream::<Chat>();
    assert_eq!(usage, largest());
    let (conv, _) = Chat::parse(Chat::encode_response(&reply(), &opts())).unwrap();
    assert_eq!(conv.usage, Some(largest()));
}

#[test]
fn the_largest_counts_survive_a_messages_stream_and_reply() {
    // The format has no reasoning count.
    let expected = Usage {
        reasoning_tokens: None,
        ..largest()
    };
    let (_, usage) = stream::<Messages>();
    assert_eq!(usage, expected);
    let (conv, _) = Messages::parse(Messages::encode_response(&reply(), &opts())).unwrap();
    assert_eq!(conv.usage, Some(expected));
}

#[test]
fn a_reply_with_the_largest_counts_parses_in_every_format() {
    let n = MAX;
    let messages = json!({ "id": "m", "type": "message", "role": "assistant", "content": [],
        "usage": { "input_tokens": n, "output_tokens": n, "cache_read_input_tokens": n } });
    let chat = json!({ "id": "c", "choices": [], "usage": { "prompt_tokens": n,
        "completion_tokens": n, "total_tokens": n } });
    let responses = json!({ "id": "r", "status": "completed", "output": [],
        "usage": { "input_tokens": n, "output_tokens": n, "total_tokens": n } });
    let limits = Limits::default();
    let usage = |result: Result<(Conversation, _), _>| result.unwrap().0.usage.unwrap();
    let body = |v: &Value| v.to_string().into_bytes();
    let got = usage(Messages::parse_body(&body(&messages), &limits));
    assert_eq!((got.input_tokens, got.output_tokens), (Some(n), Some(n)));
    let got = usage(Chat::parse_body(&body(&chat), &limits));
    assert_eq!((got.input_tokens, got.output_tokens), (Some(n), Some(n)));
    let got = usage(Responses::parse_body(&body(&responses), &limits));
    assert_eq!((got.input_tokens, got.output_tokens), (Some(n), Some(n)));
}
