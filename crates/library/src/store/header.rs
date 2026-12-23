// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! What a model file says about itself, for one that no catalogue
//! describes. Everything here comes from the file, so it is shown to the
//! person and used to start the model, and trusted for nothing else.

use isonomic_estimate::{GgufHeader, Value};
use isonomic_inference_core::Capability;
use serde::{Deserialize, Serialize};

/// The longest text kept from a file's header, in characters.
const MAX_TEXT: usize = 200;

/// What is known about an imported model, read from its file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Imported {
    /// The name of the file the person gave, without its directory.
    pub file_name: String,
    /// The model's kind, as the file names it (`llama`, `qwen3`).
    pub architecture: String,
    pub capability: Capability,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantisation: Option<String>,
    /// The license the file names, if any; not checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
}

/// The name the file gives the model.
pub(super) fn title(header: &GgufHeader) -> Option<String> {
    text(header, "general.name")
}

/// Read the description, or say why the file is not a model that can be
/// loaded on its own. `header` is the first file's, with the tensors of
/// every file.
pub(super) fn describe(header: &GgufHeader, file_name: &str) -> Result<Imported, String> {
    let kind = text(header, "general.type").unwrap_or_else(|| "model".into());
    if kind != "model" {
        return Err(format!("the file holds a {kind}, not a model"));
    }
    let architecture =
        text(header, "general.architecture").ok_or("the file does not name an architecture")?;
    if architecture == "clip" {
        return Err("the file holds a projector, not a model".into());
    }
    if header.tensors.is_empty() {
        return Err("the file holds no weights".into());
    }
    let context = header.get(&format!("{architecture}.context_length"));
    Ok(Imported {
        file_name: clean(file_name),
        capability: capability(header, &architecture),
        context_length: context
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok()),
        quantisation: header
            .get("general.file_type")
            .and_then(Value::as_u64)
            .and_then(quantisation)
            .map(str::to_string),
        license: text(header, "general.license"),
        architecture,
    })
}

/// What a server started with this model can do. A file that declares a
/// pooling was made for vectors or, with the ranking kind, for scores; so
/// was one with a classifier head, and an encoder makes vectors.
fn capability(header: &GgufHeader, architecture: &str) -> Capability {
    const RANK: u64 = 4;
    const NO_POOLING: u64 = 0;
    let key = |k: &str| header.get(&format!("{architecture}.{k}"));
    let pooling = key("pooling_type").and_then(Value::as_u64);
    let classifies = header.tensors.iter().any(|t| t.name.starts_with("cls."));
    let encodes = matches!(key("attention.causal"), Some(Value::Bool(false)));
    match pooling {
        Some(RANK) => Capability::Rerank,
        _ if classifies => Capability::Rerank,
        Some(n) if n != NO_POOLING => Capability::Embeddings,
        _ if encodes => Capability::Embeddings,
        _ => Capability::Chat,
    }
}

fn text(header: &GgufHeader, key: &str) -> Option<String> {
    let text = clean(header.get(key)?.as_str()?);
    (!text.is_empty()).then_some(text)
}

/// Text fit for one line of a list: no control characters, bounded.
pub(super) fn clean(text: &str) -> String {
    let kept: String = text
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT)
        .collect();
    kept.trim().to_string()
}

/// The quantisation most tensors of a file have, by its number in the
/// format.
fn quantisation(kind: u64) -> Option<&'static str> {
    Some(match kind {
        0 => "F32",
        1 => "F16",
        2 => "Q4_0",
        3 => "Q4_1",
        7 => "Q8_0",
        8 => "Q5_0",
        9 => "Q5_1",
        10 => "Q2_K",
        11 => "Q3_K_S",
        12 => "Q3_K_M",
        13 => "Q3_K_L",
        14 => "Q4_K_S",
        15 => "Q4_K_M",
        16 => "Q5_K_S",
        17 => "Q5_K_M",
        18 => "Q6_K",
        19 => "IQ2_XXS",
        20 => "IQ2_XS",
        21 => "Q2_K_S",
        22 => "IQ3_XS",
        23 => "IQ3_XXS",
        24 => "IQ1_S",
        25 => "IQ4_NL",
        26 => "IQ3_S",
        27 => "IQ3_M",
        28 => "IQ2_S",
        29 => "IQ2_M",
        30 => "IQ4_XS",
        31 => "IQ1_M",
        32 => "BF16",
        36 => "TQ1_0",
        37 => "TQ2_0",
        38 => "MXFP4",
        _ => return None,
    })
}
