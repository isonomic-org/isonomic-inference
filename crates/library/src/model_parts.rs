// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Models made of several different files, each with its own role.
//!
//! A picture model is a diffusion model, a text encoder that reads the
//! prompt, and a decoder that turns the result into pixels: three files,
//! often in different formats, that an engine is given one by one. Such an
//! entry lists them in `parts`, the model's own weights first. With parts,
//! the entry's `file_name`, `source_url`, `sha256` and `format` are those
//! of the first part, and its size is that of all of them, as with a split
//! model's `files` ([`crate::model_files`]). An entry has `files` or
//! `parts`, never both.
//!
//! The store keeps every file once, by its hash, so two models that share
//! a text encoder download it once, and removing one keeps it for the
//! other. An engine finds each part under [`ModelPart::link_name`].

use serde::{Deserialize, Serialize};

use crate::describe::ModelFormat;
use crate::download::ModelSpec;
use crate::manifest::ModelEntry;
use crate::model_files::ModelFile;

/// What a part is for, as the engine is told it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PartRole {
    /// The model's own weights: the diffusion model, or the voice or music
    /// model. Always the first part.
    Weights,
    /// Reads the prompt for the weights (often a small language model).
    TextEncoder,
    /// Turns the weights' output into pixels or sound.
    Decoder,
    /// Named voices a speech model can read in.
    Voices,
}

impl PartRole {
    /// The word used in a part's link name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Weights => "weights",
            Self::TextEncoder => "text-encoder",
            Self::Decoder => "decoder",
            Self::Voices => "voices",
        }
    }
}

/// One part of a model made of several files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelPart {
    pub role: PartRole,
    #[serde(flatten)]
    pub file: ModelFile,
    #[serde(default)]
    pub format: ModelFormat,
}

impl ModelPart {
    /// The name the engine is given the part under: its role and the
    /// ending its format needs (`text-encoder.safetensors`). The file
    /// itself is kept by its hash.
    pub fn link_name(&self) -> String {
        format!("{}.{}", self.role.as_str(), self.format.extension())
    }

    /// What the downloader needs to fetch and verify this part.
    pub fn spec(&self) -> ModelSpec {
        self.file.spec()
    }
}

/// What is wrong with the `parts` of `entry`, if anything.
pub(crate) fn parts_problem(entry: &ModelEntry) -> Option<String> {
    let parts = &entry.parts;
    if parts.is_empty() {
        return None;
    }
    if parts.len() < 2 {
        return Some("parts lists one part; leave it out for a model of one file".into());
    }
    let first = &parts[0];
    if first.role != PartRole::Weights {
        return Some("the first part must be the model's own weights".into());
    }
    if first.file.file_name != entry.file_name
        || first.file.source_url != entry.source_url
        || first.file.sha256 != entry.sha256
        || first.format != entry.format
    {
        return Some("the first part must be the entry's own file".into());
    }
    let mut total: u64 = 0;
    for (i, part) in parts.iter().enumerate() {
        let file = &part.file;
        let name = &file.file_name;
        if parts[..i].iter().any(|p| p.role == part.role) {
            return Some(format!("two parts are {}", part.role.as_str()));
        }
        if let Some(problem) = file.problem() {
            return Some(format!("part {name:?}: {problem}"));
        }
        if !part.format.names(name) {
            return Some(format!("part {name:?} does not end as its format does"));
        }
        let earlier = &parts[..i];
        if earlier.iter().any(|p| p.file.sha256 == file.sha256) {
            return Some(format!("part {name:?} is the same file as another part"));
        }
        if earlier
            .iter()
            .any(|p| p.file.file_name.eq_ignore_ascii_case(name))
        {
            return Some(format!("part {name:?} has another part's name"));
        }
        let Some(sum) = total.checked_add(file.size_bytes) else {
            return Some("the part sizes add up to more than a 64-bit size".into());
        };
        total = sum;
    }
    if total != entry.meta.size_bytes {
        return Some(format!(
            "the parts add up to {total} bytes, the entry says {}",
            entry.meta.size_bytes
        ));
    }
    None
}
