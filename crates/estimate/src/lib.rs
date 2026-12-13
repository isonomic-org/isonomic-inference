// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The memory estimate: how much memory one load of a model needs, and how
//! much a device has for it.
//!
//! Spec: docs/spec-compute.md. Status and deviations: docs/status.md.
//!
//! This is the one fit rule. The engine's placement and its memory gate
//! ask [`FitEstimator`]; a device's budget comes from its probe record.
//! The figures are an estimate, checked against measured loads only by
//! hand so far (docs/status.md).

pub mod budget;
pub mod gguf;
pub mod need;

use std::path::{Path, PathBuf};

pub use budget::{Budget, Fit, MemoryKind, Reserve};
pub use gguf::{read_metadata, GgufError, Metadata, MAX_METADATA_BYTES};
pub use need::{Basis, LoadShape, Need};

/// One load to estimate: the model's files (the first is the one the
/// server loads; split files follow) and its context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelLoad {
    pub files: Vec<PathBuf>,
    /// See [`LoadShape::context_tokens`].
    pub context_tokens: Option<u64>,
}

/// Answers how much memory a load needs.
pub trait FitEstimator: Send + Sync {
    /// The need of `load`. It reads files, so call it off the async
    /// threads.
    fn need(&self, load: &ModelLoad) -> std::io::Result<Need>;
}

/// The estimator that reads the metadata at the head of the model's first
/// file. A file that is not readable as GGUF falls back to the label rule;
/// a file that cannot be opened is an error.
#[derive(Debug, Clone, Copy, Default)]
pub struct GgufEstimator;

impl FitEstimator for GgufEstimator {
    fn need(&self, load: &ModelLoad) -> std::io::Result<Need> {
        let mut file_bytes: u64 = 0;
        for path in &load.files {
            file_bytes = file_bytes.saturating_add(std::fs::metadata(path)?.len());
        }
        let shape = LoadShape {
            file_bytes,
            context_tokens: load.context_tokens,
        };
        let Some(first) = load.files.first() else {
            return Ok(Need::label_rule(0));
        };
        Ok(match metadata_of(first) {
            Ok(meta) => Need::estimate(shape, &meta),
            Err(_) => Need::label_rule(file_bytes),
        })
    }
}

/// The metadata of the GGUF file at `path`.
pub fn metadata_of(path: &Path) -> Result<Metadata, GgufError> {
    let file = std::fs::File::open(path)?;
    read_metadata(std::io::BufReader::new(file))
}
