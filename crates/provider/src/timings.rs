// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! What the server says a reply cost, read from its last stream chunk.

use std::time::Duration;

use isonomic_inference_core::ReplyTimings;
use serde_json::Value;

/// The server's `timings` object, which its last chunk carries beside the
/// fields of the chat format. Told apart from reply text by its quotes, so
/// the other chunks are not read twice. Anything malformed is no timings:
/// a reply does not fail over them.
pub(crate) fn read_timings(data: &str) -> Option<ReplyTimings> {
    if !data.contains("\"timings\"") {
        return None;
    }
    let value: Value = serde_json::from_str(data).ok()?;
    let timings = value.get("timings")?;
    let count = |name: &str| {
        let n = timings.get(name)?.as_u64()?;
        u32::try_from(n).ok()
    };
    let time = |name: &str| {
        let ms = timings.get(name)?.as_f64()?;
        Duration::try_from_secs_f64(ms / 1000.0).ok()
    };
    Some(ReplyTimings {
        // Absent on builds that do not reuse prompts.
        cached_tokens: count("cache_n").unwrap_or(0),
        prompt_tokens: count("prompt_n")?,
        prompt_time: time("prompt_ms")?,
        generated_tokens: count("predicted_n")?,
        generation_time: time("predicted_ms")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sse::ChatStreamDecoder;
    use isonomic_model_protocol::Limits;

    #[test]
    fn the_servers_timings_are_kept_beside_the_chunks() {
        let mut d = ChatStreamDecoder::new(Limits::default());
        // The word in the reply's own text is not the server's object.
        let text = r#"data: {"choices":[{"delta":{"content":"a \"timings\" b"}}]}"#;
        assert!(d.push(format!("{text}\n\n").as_bytes())[0].is_ok());
        assert_eq!(d.take_timings(), None);
        let last = r#"data: {"choices":[{"delta":{},"finish_reason":"stop"}],"timings":{"cache_n":507,"prompt_n":44,"prompt_ms":125.5,"predicted_n":8,"predicted_ms":400}}"#;
        let chunks = d.push(format!("{last}\n\n").as_bytes());
        assert_eq!(
            chunks[0].as_ref().unwrap().finish_reason.as_deref(),
            Some("stop")
        );
        let timings = d.take_timings().unwrap();
        assert_eq!((timings.cached_tokens, timings.prompt_tokens), (507, 44));
        assert_eq!(timings.prompt_time, Duration::from_micros(125_500));
        assert_eq!(timings.generation_rate(), Some(20.0));
        assert_eq!(d.take_timings(), None);
    }

    #[test]
    fn malformed_timings_do_not_fail_the_reply() {
        for timings in [
            "null",
            "7",
            r#"{"prompt_n":1}"#,
            r#"{"prompt_n":-1,"prompt_ms":1,"predicted_n":1,"predicted_ms":1}"#,
            r#"{"prompt_n":1,"prompt_ms":-5,"predicted_n":1,"predicted_ms":1}"#,
            r#"{"prompt_n":1,"prompt_ms":1e300,"predicted_n":1,"predicted_ms":1}"#,
        ] {
            let mut d = ChatStreamDecoder::new(Limits::default());
            let line = format!(
                r#"data: {{"choices":[{{"delta":{{"content":"x"}}}}],"timings":{timings}}}"#
            );
            let chunks = d.push(format!("{line}\n\n").as_bytes());
            assert_eq!(chunks[0].as_ref().unwrap().delta, "x", "{timings}");
            assert_eq!(d.take_timings(), None, "{timings}");
        }
    }
}
