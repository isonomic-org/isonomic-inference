// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The server's chat event stream, decoded into `ChatChunk`s.
//!
//! Framing, limits and event parsing are the protocol crate's chat format:
//! only the current line and event are held, each under a limit, and every
//! event is parsed straight into its typed shape. This module maps a typed
//! event to the frozen `ChatChunk`. Tool-call fragments keep their id and
//! name on every event, so `ToolCallAssembler` can still refuse fragments
//! that contradict each other.

use isonomic_inference_core::{ChatChunk, ToolCallDelta};
use isonomic_model_protocol::sse::SseParser;
use isonomic_model_protocol::wire::chat::types::{Chunk, Event};
use isonomic_model_protocol::{Chat, Limits, ProtocolError, WireClient};

use crate::provider::GatewayError;

fn protocol(error: ProtocolError) -> GatewayError {
    GatewayError::Protocol(error.to_string())
}

/// Bytes of the server's event stream in, chunks out.
pub(crate) struct ChatStreamDecoder {
    parser: SseParser,
    limits: Limits,
    /// The closing frame arrived; everything after it is ignored.
    done: bool,
    /// A chunk carried a finish reason: the reply is whole.
    finished: bool,
}

impl ChatStreamDecoder {
    pub(crate) fn new() -> Self {
        let limits = Limits::default();
        Self {
            parser: SseParser::new(limits),
            limits,
            done: false,
            finished: false,
        }
    }

    /// Add bytes. Returns the chunks they completed, in order, and the
    /// error that ended the stream, if one did: chunks decoded before the
    /// error are still delivered.
    pub(crate) fn push(&mut self, bytes: &[u8]) -> (Vec<ChatChunk>, Result<(), GatewayError>) {
        let mut chunks = Vec::new();
        if self.done {
            return (chunks, Ok(()));
        }
        let frames = match self.parser.push(bytes) {
            Ok(frames) => frames,
            Err(e) => return (chunks, Err(protocol(e))),
        };
        for frame in frames {
            let event = match Chat::parse_event(&frame, &self.limits) {
                Ok(event) => event,
                Err(e) => return (chunks, Err(protocol(e))),
            };
            match event {
                Event::Chunk(chunk) => match chat_chunk(chunk) {
                    Ok(Some(chunk)) => {
                        self.finished |= chunk.finish_reason.is_some();
                        chunks.push(chunk);
                    }
                    Ok(None) => {}
                    Err(e) => return (chunks, Err(e)),
                },
                Event::Done => {
                    self.done = true;
                    break;
                }
                Event::Error(body) => {
                    self.done = true;
                    let error = GatewayError::Unavailable(format!(
                        "the model server reported an error: {}",
                        body.message
                    ));
                    return (chunks, Err(error));
                }
            }
        }
        (chunks, Ok(()))
    }

    /// Whether the closing frame (or an error) has arrived.
    pub(crate) fn is_done(&self) -> bool {
        self.done
    }

    /// Call when the byte stream ends. A reply that ended with neither a
    /// finish reason nor the closing frame was cut short.
    pub(crate) fn finish(&self) -> Result<(), GatewayError> {
        if self.done || self.finished {
            Ok(())
        } else {
            Err(protocol(ProtocolError::Truncated))
        }
    }
}

/// One typed stream chunk → `ChatChunk`. Only the first choice is read; an
/// event without one (usage only, for example) yields nothing.
fn chat_chunk(chunk: Chunk) -> Result<Option<ChatChunk>, GatewayError> {
    let Some(choice) = chunk.choices.into_iter().find(|c| c.index == 0) else {
        return Ok(None);
    };
    let delta = choice.delta;
    let text = |s: Option<String>| s.filter(|s| !s.is_empty());
    // The server names the field `reasoning_content`; some others name it
    // `reasoning`.
    let reasoning = text(delta.reasoning_content.or(delta.reasoning));
    // The first fragment of a call carries its id and name; later ones carry
    // its index and more argument text. An empty id or name counts as
    // absent, as some servers repeat them empty on later fragments.
    let tool_calls = delta
        .tool_calls
        .into_iter()
        .map(|call| {
            let index = u32::try_from(call.index).map_err(|_| {
                GatewayError::Protocol(format!("tool call index {} too large", call.index))
            })?;
            let function = call.function.unwrap_or_default();
            Ok(ToolCallDelta {
                index,
                id: text(call.id),
                name: text(function.name),
                arguments: function.arguments.unwrap_or_default(),
            })
        })
        .collect::<Result<Vec<_>, GatewayError>>()?;
    Ok(Some(ChatChunk {
        delta: delta.content.unwrap_or_default(),
        reasoning,
        finish_reason: choice.finish_reason,
        tool_calls,
    }))
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
