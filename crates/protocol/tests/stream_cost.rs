// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Encoding and decoding a stream costs work in proportion to its length,
//! however many deltas it has. Work is measured without a clock, as the
//! bytes the encoder or decoder allocates on this thread: a step that
//! rebuilt the reply so far on every delta would allocate in proportion to
//! the square of the length. Built with the `server` feature.
#![cfg(feature = "server")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use isonomic_model_protocol::{
    Chat, Delta, EncodeOptions, Encoder, Limits, Messages, Responses, StopReason, StreamDecoder,
    WireServer,
};

/// The system allocator, counting the bytes each thread asks for.
struct Counting;

thread_local! {
    static ALLOCATED: Cell<u64> = const { Cell::new(0) };
}

fn count(bytes: usize) {
    // `try_with` fails only while the thread is being torn down.
    let _ = ALLOCATED.try_with(|n| n.set(n.get() + bytes as u64));
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        // SAFETY: forwarded unchanged to the system allocator.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded unchanged to the system allocator.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count(new_size);
        // SAFETY: forwarded unchanged to the system allocator.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// Bytes allocated on this thread while `f` runs.
fn allocated<T>(f: impl FnOnce() -> T) -> (u64, T) {
    let before = ALLOCATED.with(Cell::get);
    let out = f();
    (ALLOCATED.with(Cell::get) - before, out)
}

fn opts() -> EncodeOptions {
    EncodeOptions {
        created: 1,
        stream_usage: true,
        fallback_id: "r".into(),
        fallback_model: "m".into(),
    }
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Text,
    Refusal,
    Reasoning,
    ToolArgs,
}

const KINDS: [Kind; 4] = [Kind::Text, Kind::Refusal, Kind::Reasoning, Kind::ToolArgs];

fn deltas(kind: Kind, n: usize) -> Vec<Delta> {
    let mut out = vec![Delta::Start {
        id: None,
        model: None,
    }];
    if let Kind::ToolArgs = kind {
        out.push(Delta::ToolCallStart {
            index: 0,
            id: None,
            name: "f".into(),
        });
    }
    let piece = "abcdefgh".to_string();
    out.extend((0..n).map(|_| match kind {
        Kind::Text => Delta::Text {
            text: piece.clone(),
        },
        Kind::Refusal => Delta::Refusal {
            text: piece.clone(),
        },
        Kind::Reasoning => Delta::Reasoning {
            text: piece.clone(),
        },
        Kind::ToolArgs => Delta::ToolCallArgs {
            index: 0,
            fragment: piece.clone(),
        },
    }));
    out.push(Delta::Stop {
        reason: StopReason::EndTurn,
    });
    out
}

/// Bytes allocated to encode `n` deltas of `kind`, and to decode the
/// stream again.
fn cost<W: WireServer>(kind: Kind, n: usize) -> (u64, u64) {
    let deltas = deltas(kind, n);
    let (encode, stream) = allocated(|| {
        let mut encoder = W::encoder(opts());
        let mut stream = String::new();
        for delta in &deltas {
            stream.push_str(&encoder.encode(delta).unwrap());
        }
        stream.push_str(&encoder.finish());
        stream
    });
    let (decode, decoded) = allocated(|| {
        // The closing events repeat the whole reply in one line.
        let limits = Limits {
            max_line_bytes: 64 << 20,
            max_event_bytes: 64 << 20,
            ..Limits::default()
        };
        let mut decoder = StreamDecoder::<W>::new(limits);
        let mut decoded = 0;
        for piece in stream.as_bytes().chunks(4096) {
            decoded += decoder.push(piece).unwrap().len();
        }
        decoder.finish().unwrap();
        decoded
    });
    assert!(decoded > n, "{kind:?}: {decoded} deltas for {n}");
    (encode, decode)
}

/// Four times the deltas cost about four times the bytes (sixteen times if
/// the cost grew with the square).
fn check_linear<W: WireServer>() {
    const N: usize = 5_000;
    for kind in KINDS {
        let (encode_1, decode_1) = cost::<W>(kind, N);
        let (encode_4, decode_4) = cost::<W>(kind, 4 * N);
        let name = W::NAME;
        assert!(
            encode_4 < 6 * encode_1,
            "{name} {kind:?} encode: {encode_1} then {encode_4} bytes"
        );
        assert!(
            decode_4 < 6 * decode_1,
            "{name} {kind:?} decode: {decode_1} then {decode_4} bytes"
        );
    }
}

#[test]
fn chat_streams_cost_work_in_proportion_to_their_length() {
    check_linear::<Chat>();
}

#[test]
fn messages_streams_cost_work_in_proportion_to_their_length() {
    check_linear::<Messages>();
}

#[test]
fn responses_streams_cost_work_in_proportion_to_their_length() {
    check_linear::<Responses>();
}

#[test]
fn a_responses_stream_of_200k_text_deltas_encodes_in_bounded_work_per_delta() {
    const N: u64 = 200_000;
    let (encode, decode) = cost::<Responses>(Kind::Text, N as usize);
    // Rebuilding the text on every delta would allocate about 160 GB here.
    for (what, bytes) in [("encode", encode), ("decode", decode)] {
        let per_delta = bytes / N;
        assert!(per_delta < 16 * 1024, "{what}: {per_delta} bytes per delta");
    }
}
