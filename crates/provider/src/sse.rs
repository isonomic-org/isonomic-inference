// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The server's chat stream, decoded by the protocol crate (its bounded
//! event framing and its chat decoder) and mapped to `ChatChunk`s, one per
//! event. What the mapping adds: tool calls without an index are placed by
//! their id (`ToolIndexer`), a last line without an ending still counts,
//! and an error in the stream ends it with `GatewayError::Protocol`.

use isonomic_inference_core::{ChatChunk, ReplyTimings, ToolCallDelta};
use isonomic_model_protocol::sse::{SseFrame, SseParser};
use isonomic_model_protocol::wire::chat::types::Event;
use isonomic_model_protocol::wire::chat::ChatDecoder;
use isonomic_model_protocol::{Chat, Decoder, Delta, Limits, ProtocolError, WireClient};
use serde_json::Value;

use crate::provider::GatewayError;
use crate::timings::read_timings;

/// One stream's decoder: bytes in, chunks out.
pub(crate) struct ChatStreamDecoder {
    parser: SseParser,
    decoder: ChatDecoder,
    limits: Limits,
    indexer: ToolIndexer,
    timings: Option<ReplyTimings>,
}

impl ChatStreamDecoder {
    pub(crate) fn new(limits: Limits) -> Self {
        Self {
            parser: SseParser::new(limits),
            decoder: Chat::decoder(limits),
            limits,
            indexer: ToolIndexer::default(),
            timings: None,
        }
    }

    /// Add bytes; returns a chunk for every event they completed, in
    /// order, ending at the first error. Nothing after the end marker.
    pub(crate) fn push(&mut self, bytes: &[u8]) -> Vec<Result<ChatChunk, GatewayError>> {
        let mut out = Vec::new();
        // A line at a time (at LF or CR), so the events before a line the
        // framing refuses are still delivered, and nothing after the end
        // marker is read.
        for piece in bytes.split_inclusive(|&b| b == b'\n' || b == b'\r') {
            if self.decoder.is_done() {
                return out;
            }
            let frames = match self.parser.push(piece) {
                Ok(frames) => frames,
                Err(error) => {
                    out.push(Err(protocol(error)));
                    return out;
                }
            };
            for frame in frames {
                if self.decoder.is_done() {
                    return out;
                }
                match self.frame(&frame) {
                    Ok(Some(chunk)) => out.push(Ok(chunk)),
                    Ok(None) => {}
                    Err(error) => {
                        out.push(Err(error));
                        return out;
                    }
                }
            }
        }
        out
    }

    /// The end of the bytes. A last line without an ending still counts.
    /// The model server always ends a stream with `[DONE]`; without it the
    /// reply may be cut short, so the end is an error rather than a reply
    /// that looks complete. A server that leaves the marker out is not
    /// supported.
    pub(crate) fn finish(&mut self) -> Vec<Result<ChatChunk, GatewayError>> {
        let mut out = if self.decoder.is_done() {
            Vec::new()
        } else {
            self.push(b"\n\n")
        };
        if !self.decoder.is_done() && !out.iter().any(Result::is_err) {
            out.push(Err(GatewayError::Protocol(
                "the stream ended before the server marked it complete".to_string(),
            )));
        }
        out
    }

    /// What the server says the reply cost, once: it comes with the last
    /// chunk of the reply.
    pub(crate) fn take_timings(&mut self) -> Option<ReplyTimings> {
        self.timings.take()
    }

    /// Whether the end marker (or an error in the stream) has arrived.
    pub(crate) fn is_done(&self) -> bool {
        self.decoder.is_done()
    }

    /// One event: a chunk, nothing (the end marker), or an error.
    fn frame(&mut self, frame: &SseFrame) -> Result<Option<ChatChunk>, GatewayError> {
        let event = match Chat::parse_event(frame, &self.limits) {
            Ok(event) => event,
            Err(error @ ProtocolError::Json(_)) if frame.data.contains("tool_calls") => {
                self.place_unindexed(frame, error)?
            }
            Err(error) => return Err(protocol(error)),
        };
        let mut is_chunk = false;
        let mut finish_reason = None;
        let mut error_detail = None;
        match &event {
            Event::Chunk(chunk) => {
                is_chunk = true;
                self.timings = read_timings(&frame.data).or(self.timings);
                if let Some(first) = chunk.choices.iter().find(|c| c.index == 0) {
                    finish_reason = first.finish_reason.clone();
                    // Learn every id a fragment with an index carries, so a
                    // later fragment with only that id goes to the same call.
                    for call in &first.delta.tool_calls {
                        let id = call.id.as_deref().filter(|s| !s.is_empty());
                        if let (Some(id), Ok(index)) = (id, u32::try_from(call.index)) {
                            self.indexer.place(Some(index), Some(id))?;
                        }
                    }
                }
            }
            // An error without a message: say what it does carry.
            Event::Error(body) if body.message.is_empty() => {
                error_detail = Some(match (&body.code, &body.kind) {
                    (Some(code), _) => match code.as_str() {
                        Some(code) => format!("code {code}"),
                        None => format!("code {code}"),
                    },
                    (None, Some(kind)) => kind.clone(),
                    (None, None) => "no message".to_string(),
                });
            }
            _ => {}
        }
        let mut chunk = ChatChunk {
            finish_reason,
            ..ChatChunk::default()
        };
        for delta in self.decoder.decode(event).map_err(protocol)? {
            match delta {
                Delta::Text { text } => chunk.delta.push_str(&text),
                Delta::Reasoning { text } => {
                    chunk.reasoning.get_or_insert_default().push_str(&text)
                }
                Delta::ToolCallStart { index, id, name } => {
                    let id = id.filter(|s| !s.is_empty());
                    let index = self
                        .indexer
                        .place(Some(tool_index(index)?), id.as_deref())?;
                    chunk.tool_calls.push(ToolCallDelta {
                        index,
                        id,
                        name: Some(name).filter(|s| !s.is_empty()),
                        arguments: String::new(),
                    });
                }
                Delta::ToolCallArgs { index, fragment } => {
                    let index = tool_index(index)?;
                    match chunk.tool_calls.last_mut() {
                        // The first fragment of a call names it and may
                        // carry argument text too: one fragment, as sent.
                        Some(last) if last.index == index => last.arguments.push_str(&fragment),
                        _ => chunk.tool_calls.push(ToolCallDelta {
                            index,
                            arguments: fragment,
                            ..ToolCallDelta::default()
                        }),
                    }
                }
                Delta::Error { error } => {
                    let message = match error_detail {
                        Some(detail) if error.message.is_empty() => detail,
                        _ => error.message,
                    };
                    return Err(GatewayError::Protocol(format!(
                        "the server reported an error in the stream: {message}"
                    )));
                }
                // Not carried by `ChatChunk`.
                Delta::Start { .. }
                | Delta::ReasoningSignature { .. }
                | Delta::ReasoningRedacted { .. }
                | Delta::Citation { .. }
                | Delta::Refusal { .. }
                | Delta::Usage { .. }
                | Delta::Stop { .. }
                | Delta::Notice { .. } => {}
            }
        }
        Ok(is_chunk.then_some(chunk))
    }

    /// An event the chat decoder refused, if the reason is a tool call
    /// without an index: give each such call its place, then read the
    /// event again. Any other event keeps its error.
    fn place_unindexed(
        &mut self,
        frame: &SseFrame,
        error: ProtocolError,
    ) -> Result<Event, GatewayError> {
        let Ok(mut value) = serde_json::from_str::<Value>(&frame.data) else {
            return Err(protocol(error));
        };
        let mut placed = false;
        let choices = value.get_mut("choices").and_then(Value::as_array_mut);
        for choice in choices.into_iter().flatten() {
            let first = choice.get("index").is_none_or(|i| i.is_null() || i == 0);
            let calls = choice
                .pointer_mut("/delta/tool_calls")
                .and_then(Value::as_array_mut);
            for (position, call) in calls.into_iter().flatten().enumerate() {
                let given = match call.get("index") {
                    None | Some(Value::Null) => None,
                    Some(index) => match index.as_u64().and_then(|i| u32::try_from(i).ok()) {
                        Some(index) => Some(index),
                        None => return Err(protocol(error)),
                    },
                };
                if !first {
                    // Only the first choice is decoded; the others need
                    // only a well-formed index.
                    if given.is_none() {
                        call["index"] = Value::from(position);
                        placed = true;
                    }
                    continue;
                }
                let id = call
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                let index = self.indexer.place(given, id)?;
                if given.is_none() {
                    call["index"] = Value::from(index);
                    placed = true;
                }
            }
        }
        if !placed {
            return Err(protocol(error));
        }
        let placed = SseFrame {
            event: frame.event.clone(),
            data: value.to_string(),
        };
        Chat::parse_event(&placed, &self.limits).map_err(protocol)
    }
}

fn protocol(error: ProtocolError) -> GatewayError {
    GatewayError::Protocol(format!("chat stream: {error}"))
}

fn tool_index(index: usize) -> Result<u32, GatewayError> {
    u32::try_from(index)
        .map_err(|_| GatewayError::Protocol(format!("tool call index {index} too large")))
}

/// The most tool-call ids one stream's `ToolIndexer` remembers: the
/// protocol crate's default limit on tool calls in a stream, which the
/// local provider decodes with. Keep the two equal (a test checks it).
const MAX_REMEMBERED_IDS: usize = 512;

/// Where the tool calls of one stream go. A fragment with an index goes
/// there. A fragment without one but with an id goes where that id went
/// before, or else to the next index not yet used, so a server that sends
/// each call in its own event without an index still gets one call each.
#[derive(Debug, Default)]
pub(crate) struct ToolIndexer {
    by_id: std::collections::HashMap<String, u32>,
    /// One past the highest index used so far.
    next: u64,
}

impl ToolIndexer {
    fn place(&mut self, index: Option<u32>, id: Option<&str>) -> Result<u32, GatewayError> {
        let index = match (index, id) {
            (Some(index), _) => index,
            (None, Some(id)) => match self.by_id.get(id) {
                Some(&index) => index,
                None => u32::try_from(self.next).map_err(|_| {
                    GatewayError::Protocol("no tool call index is left for a new call".into())
                })?,
            },
            // A later fragment without an index could belong to any call.
            (None, None) => {
                return Err(GatewayError::Protocol(
                    "a tool call fragment has neither an index nor an id".into(),
                ))
            }
        };
        if let Some(id) = id {
            // Bounded like the calls themselves: past the limit a new id
            // is placed but not remembered.
            if self.by_id.len() < MAX_REMEMBERED_IDS || self.by_id.contains_key(id) {
                self.by_id.entry(id.to_string()).or_insert(index);
            }
        }
        self.next = self.next.max(u64::from(index) + 1);
        Ok(index)
    }
}

#[cfg(test)]
#[path = "sse_tests.rs"]
mod tests;
