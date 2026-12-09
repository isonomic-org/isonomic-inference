// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The stream encoder's open content part.

use serde_json::{json, Value};

/// One content part of the open message. Text is appended in place, so a
/// reply of many deltas costs time in proportion to its length.
pub(super) enum Part {
    Text {
        text: String,
        annotations: Vec<Value>,
    },
    Refusal {
        text: String,
    },
}

impl Part {
    pub(super) fn new(kind: &str) -> Self {
        if kind == REFUSAL {
            Part::Refusal {
                text: String::new(),
            }
        } else {
            Part::Text {
                text: String::new(),
                annotations: Vec::new(),
            }
        }
    }

    pub(super) fn kind(&self) -> &'static str {
        match self {
            Part::Text { .. } => OUTPUT_TEXT,
            Part::Refusal { .. } => REFUSAL,
        }
    }

    pub(super) fn text(&self) -> &str {
        match self {
            Part::Text { text, .. } | Part::Refusal { text } => text,
        }
    }

    pub(super) fn push(&mut self, delta: &str) {
        match self {
            Part::Text { text, .. } | Part::Refusal { text } => text.push_str(delta),
        }
    }

    pub(super) fn to_value(&self) -> Value {
        match self {
            Part::Text { text, annotations } => {
                json!({ "type": OUTPUT_TEXT, "text": text, "annotations": annotations })
            }
            Part::Refusal { text } => json!({ "type": REFUSAL, "refusal": text }),
        }
    }
}

pub(super) const OUTPUT_TEXT: &str = "output_text";
pub(super) const REFUSAL: &str = "refusal";
