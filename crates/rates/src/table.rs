// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The built-in table: rates somebody measured, by machine and model.
//! `cargo xtask bench` prints new lines for it.

use isonomic_inference_core::WeightsId;
use isonomic_probe::ProbeRecord;
use serde::Deserialize;

use crate::{KnownRate, Load, Rate, RateSource, RunsOn};

const TABLE: &str = include_str!("../table.json");

#[derive(Debug, Deserialize)]
struct Table {
    figures: Vec<Figure>,
}

/// One measured figure.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Figure {
    /// Part of the processor's name.
    #[serde(default)]
    processor: Option<String>,
    /// Part of the accelerator's name.
    #[serde(default)]
    accelerator: Option<String>,
    runs_on: RunsOn,
    /// The catalogue's name for the model, for the reader of the table.
    #[allow(dead_code)]
    model: String,
    weights: WeightsId,
    generation: f64,
    #[serde(default)]
    prompt: Option<f64>,
    /// The machine was busy during the run.
    #[serde(default)]
    at_least: bool,
    #[allow(dead_code)]
    server_build: u32,
    #[allow(dead_code)]
    measured: String,
}

impl Figure {
    fn rate(&self) -> Rate {
        Rate {
            generation: self.generation,
            prompt: self.prompt,
        }
    }

    /// Whether the figure is for a machine like this one: the part that
    /// does the work has the figure's name.
    fn is_for(&self, record: &ProbeRecord) -> bool {
        let named = |part: &Option<String>, name: Option<&str>| match part {
            None => true,
            Some(part) => name.is_some_and(|name| has_words(name, part)),
        };
        let accelerator = record.accelerator().and_then(|a| a.name.as_deref());
        (self.processor.is_some() || self.accelerator.is_some())
            && named(&self.processor, record.cpu.name.as_deref())
            && named(&self.accelerator, accelerator)
    }
}

/// Whether `name` has `part` in it as whole words, not followed by a word
/// that makes it a faster product: a figure for "M4" is not one for
/// "M4 Pro".
fn has_words(name: &str, part: &str) -> bool {
    let words = |text: &str| -> Vec<String> {
        text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
            .filter(|w| !w.is_empty())
            .map(str::to_ascii_lowercase)
            .collect()
    };
    const VARIANTS: &[&str] = &["pro", "max", "ultra", "ti", "super", "xt", "xtx", "laptop"];
    let (name, part) = (words(name), words(part));
    if part.is_empty() {
        return false;
    }
    name.windows(part.len()).enumerate().any(|(at, window)| {
        let next = name.get(at + part.len());
        window == part && !next.is_some_and(|w| VARIANTS.contains(&w.as_str()))
    })
}

fn figures() -> Vec<Figure> {
    let table: Table = serde_json::from_str(TABLE).expect("the built-in table is valid");
    table.figures
}

/// The table's figure for `load` on a machine like `record`.
pub fn table_rate(record: &ProbeRecord, load: &Load) -> Option<KnownRate> {
    figures()
        .iter()
        .find(|f| f.weights == load.weights && f.runs_on == load.runs_on && f.is_for(record))
        .map(|f| KnownRate {
            rate: f.rate(),
            source: RateSource::Table {
                at_least: f.at_least,
            },
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_figure_is_a_rate_of_a_catalogue_model_on_a_named_machine() {
        let manifest = isonomic_model_library::Manifest::builtin();
        for f in figures() {
            assert!(f.rate().is_valid(), "{}", f.model);
            assert!(f.processor.is_some() || f.accelerator.is_some());
            if f.runs_on != RunsOn::Processor {
                assert!(f.accelerator.is_some(), "{}", f.model);
            }
            let entry = manifest.by_weights(&f.weights).expect("in the catalogue");
            assert_eq!(entry.meta.id.as_str(), f.model);
        }
    }

    #[test]
    fn a_name_matches_whole_words_of_the_same_variant() {
        let intel = "Intel(R) Core(TM) i7-8850H CPU @ 2.60GHz";
        assert!(has_words(intel, "i7-8850H"));
        assert!(!has_words(intel, "i7-8850"));
        assert!(has_words("Apple M4", "M4"));
        assert!(!has_words("Apple M4 Pro", "M4"));
        assert!(has_words("Apple M4 Pro", "m4 pro"));
        assert!(!has_words("NVIDIA GeForce RTX 4070 Ti", "RTX 4070"));
        assert!(!has_words("Apple M4", ""));
    }
}
