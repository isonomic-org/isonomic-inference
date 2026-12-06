// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Capturing a worker's output: the last lines, each under a size cap.
//!
//! The pump must outlive anything the worker prints. If it stopped reading,
//! the pipe would fill and the worker would block on its next write. So a
//! line that is not UTF-8 is decoded lossily, and a line over the cap is cut
//! without ever being held in full.

use std::sync::Arc;

use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

use crate::supervisor::Shared;

/// How many log lines are retained (last 50).
pub const LOG_RING_CAPACITY: usize = 50;

/// The most bytes kept of one captured line; the rest is dropped.
pub const LOG_LINE_MAX_BYTES: usize = 4096;

/// What a cut line ends with.
const CUT_MARK: &str = " [line cut]";

pub(crate) fn push_log(shared: &Shared, line: String) {
    let mut logs = shared.logs.lock().expect("logs lock");
    if logs.len() == LOG_RING_CAPACITY {
        logs.pop_front();
    }
    logs.push_back(line);
}

pub(crate) fn spawn_log_pump<R>(shared: Arc<Shared>, reader: R, label: &'static str)
where
    R: AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        pump_lines(reader, |line| {
            push_log(&shared, format!("[{label}] {line}"))
        })
        .await;
    });
}

/// Read `reader` to its end, handing each line to `sink`. Holds at most
/// `LOG_LINE_MAX_BYTES` of a line, whatever its length.
async fn pump_lines<R>(reader: R, mut sink: impl FnMut(String))
where
    R: AsyncRead + Unpin,
{
    let mut reader = BufReader::new(reader);
    let mut line: Vec<u8> = Vec::new();
    let mut cut = false;
    loop {
        let buf = match reader.fill_buf().await {
            Ok(buf) if !buf.is_empty() => buf,
            // The end of the output, or a read error: nothing more to read.
            _ => break,
        };
        let newline = buf.iter().position(|b| *b == b'\n');
        let text = &buf[..newline.unwrap_or(buf.len())];
        let room = LOG_LINE_MAX_BYTES - line.len();
        cut |= text.len() > room;
        line.extend_from_slice(&text[..text.len().min(room)]);
        let used = newline.map_or(buf.len(), |at| at + 1);
        reader.consume(used);
        if newline.is_some() {
            sink(finish_line(&mut line, cut));
            cut = false;
        }
    }
    if !line.is_empty() || cut {
        sink(finish_line(&mut line, cut));
    }
}

fn finish_line(line: &mut Vec<u8>, cut: bool) -> String {
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    let mut text = String::from_utf8_lossy(line).into_owned();
    if cut {
        text.push_str(CUT_MARK);
    }
    line.clear();
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn lines_of(input: &[u8]) -> Vec<String> {
        let mut lines = Vec::new();
        pump_lines(input, |line| lines.push(line)).await;
        lines
    }

    #[tokio::test]
    async fn lines_are_split_and_a_last_line_without_a_newline_is_kept() {
        assert_eq!(
            lines_of(b"one\r\n\ntwo\nlast").await,
            ["one", "", "two", "last"]
        );
        assert!(lines_of(b"").await.is_empty());
    }

    #[tokio::test]
    async fn bytes_that_are_not_text_do_not_stop_the_pump() {
        let lines = lines_of(b"\xff\xfe bad\nafter\n").await;
        assert_eq!(lines, ["\u{fffd}\u{fffd} bad", "after"]);
    }

    #[tokio::test]
    async fn a_long_line_is_cut_and_the_next_line_is_whole() {
        let mut input = vec![b'x'; 1 << 20];
        input.extend_from_slice(b"\nafter\n");
        let lines = lines_of(&input).await;
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].len(), LOG_LINE_MAX_BYTES + CUT_MARK.len());
        assert!(lines[0].ends_with(CUT_MARK));
        assert_eq!(lines[1], "after");
        // Exactly at the cap is not cut.
        let mut input = vec![b'y'; LOG_LINE_MAX_BYTES];
        input.push(b'\n');
        assert_eq!(lines_of(&input).await[0].len(), LOG_LINE_MAX_BYTES);
    }
}
