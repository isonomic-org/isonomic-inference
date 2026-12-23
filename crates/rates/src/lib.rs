// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! How fast each model runs on a machine.
//!
//! [`table_rate`] looks a model up in a small built-in table of machines
//! somebody measured. [`RateBook`] keeps what this machine measured itself:
//! a short calibration when a model is first loaded, then the figures the
//! server reports with real replies. A measurement always replaces a table
//! figure ([`RateBook::rate`]). Where neither knows, the answer is `None`,
//! never a guess.
//!
//! Spec: docs/spec-rates.md.

mod book;
mod table;

use isonomic_inference_core::WeightsId;
use isonomic_probe::AcceleratorApi;
use serde::{Deserialize, Serialize};

pub use book::{RateBook, MIN_GENERATED_TOKENS, MIN_PROMPT_TOKENS};
pub use table::table_rate;

/// What a load runs on. The same model has a rate for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunsOn {
    /// Every layer on the processor.
    Processor,
    /// Every layer on the accelerator.
    Accelerator(AcceleratorApi),
    /// Some layers on the accelerator and the rest on the processor.
    Both(AcceleratorApi),
}

/// Which rate is asked for: a model and what it runs on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Load {
    pub weights: WeightsId,
    pub runs_on: RunsOn,
}

/// Tokens per second.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rate {
    /// Tokens written per second.
    pub generation: f64,
    /// Prompt tokens read per second, where known.
    pub prompt: Option<f64>,
}

/// Where a rate comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateSource {
    /// Measured on this machine.
    Measured,
    /// The built-in table's figure for a machine of this kind. With
    /// `at_least`, the machine measured was busy, so an idle one is faster.
    Table { at_least: bool },
}

/// A rate and where it comes from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KnownRate {
    pub rate: Rate,
    pub source: RateSource,
}

impl Rate {
    /// Whether every figure is a positive number.
    fn is_valid(&self) -> bool {
        let ok = |r: f64| r.is_finite() && r > 0.0;
        ok(self.generation) && self.prompt.is_none_or(ok)
    }
}
