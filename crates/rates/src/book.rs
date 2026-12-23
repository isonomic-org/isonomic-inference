// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! What this machine measured itself.

use std::io;
use std::path::{Path, PathBuf};

use isonomic_inference_core::ReplyTimings;
use isonomic_probe::ProbeRecord;
use serde::{Deserialize, Serialize};

use crate::{table_rate, KnownRate, Load, Rate, RateSource};

/// A reply shorter than this says too little about the writing speed.
pub const MIN_GENERATED_TOKENS: u32 = 32;

/// A prompt shorter than this says too little about the reading speed: the
/// server reads hundreds of tokens in one step.
pub const MIN_PROMPT_TOKENS: u32 = 256;

/// How much a new reply moves a figure that is already known. One slow
/// reply on a busy machine must not halve it.
const NEW_SHARE: f64 = 0.25;

/// The rates measured on this machine, kept in one small file.
#[derive(Debug)]
pub struct RateBook {
    path: PathBuf,
    contents: Contents,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Contents {
    /// The machine that was measured: a file carried to another one, or a
    /// machine with a new graphics card, starts again.
    machine: String,
    rates: Vec<Entry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Entry {
    #[serde(flatten)]
    load: Load,
    /// The model server's build. Another build may be faster or slower.
    server_build: Option<u32>,
    #[serde(flatten)]
    rate: Rate,
}

impl RateBook {
    /// The book at `path` for the machine `record` describes. A file that
    /// is missing, unreadable, damaged or another machine's is an empty
    /// book: the figures are measured again.
    pub fn open(path: impl Into<PathBuf>, record: &ProbeRecord) -> Self {
        let path = path.into();
        let machine = machine(record);
        let mut contents = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Contents>(&bytes).ok())
            .filter(|c| c.machine == machine)
            .unwrap_or_default();
        contents.machine = machine;
        contents.rates.retain(|e| e.rate.is_valid());
        Self { path, contents }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The best figure for `load`: this machine's own, or else the built-in
    /// table's for a machine like it.
    pub fn rate(&self, record: &ProbeRecord, load: &Load) -> Option<KnownRate> {
        match self.entry(load) {
            Some(entry) => Some(KnownRate {
                rate: entry.rate,
                source: RateSource::Measured,
            }),
            None => table_rate(record, load),
        }
    }

    /// Whether `load` should be calibrated: it was never measured here, or
    /// only with another build of the model server.
    pub fn needs_calibration(&self, load: &Load, server_build: Option<u32>) -> bool {
        self.entry(load)
            .is_none_or(|e| e.server_build != server_build)
    }

    /// Take in a calibration's timings: they replace what was known about
    /// the writing speed. Returns whether they said anything.
    pub fn calibrated(
        &mut self,
        load: &Load,
        server_build: Option<u32>,
        timings: &ReplyTimings,
    ) -> bool {
        let Some(generation) = timings.generation_rate() else {
            return false;
        };
        let prompt = match self.entry(load) {
            Some(e) if e.server_build == server_build => e.rate.prompt,
            _ => None,
        };
        self.put(load, server_build, Rate { generation, prompt })
    }

    /// Take in what the server said a real reply cost. Short replies and
    /// short prompts say nothing; the others move the known figure a
    /// quarter of the way, or are the first figure. Returns whether
    /// anything changed.
    pub fn observe(
        &mut self,
        load: &Load,
        server_build: Option<u32>,
        timings: &ReplyTimings,
    ) -> bool {
        let known = self
            .entry(load)
            .filter(|e| e.server_build == server_build)
            .map(|e| e.rate);
        let mix = |old: Option<f64>, new: Option<f64>| match (old, new) {
            (Some(old), Some(new)) => Some(old + (new - old) * NEW_SHARE),
            (old, new) => new.or(old),
        };
        let written = timings
            .generation_rate()
            .filter(|_| timings.generated_tokens >= MIN_GENERATED_TOKENS);
        let read = timings
            .prompt_rate()
            .filter(|_| timings.prompt_tokens >= MIN_PROMPT_TOKENS);
        if written.is_none() && read.is_none() {
            return false;
        }
        let Some(generation) = mix(known.map(|k| k.generation), written) else {
            return false;
        };
        let prompt = mix(known.and_then(|k| k.prompt), read);
        self.put(load, server_build, Rate { generation, prompt })
    }

    /// Write the book to its file, whole or not at all.
    pub fn save(&self) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(&self.contents)?;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut name = self.path.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".{}.tmp", std::process::id()));
        let temporary = self.path.with_file_name(name);
        std::fs::write(&temporary, bytes)?;
        std::fs::rename(&temporary, &self.path)
            .inspect_err(|_| drop(std::fs::remove_file(&temporary)))
    }

    fn entry(&self, load: &Load) -> Option<&Entry> {
        self.contents.rates.iter().find(|e| e.load == *load)
    }

    fn put(&mut self, load: &Load, server_build: Option<u32>, rate: Rate) -> bool {
        if !rate.is_valid() {
            return false;
        }
        self.contents.rates.retain(|e| e.load != *load);
        self.contents.rates.push(Entry {
            load: load.clone(),
            server_build,
            rate,
        });
        true
    }
}

/// What decides a machine's speed, as one line.
fn machine(record: &ProbeRecord) -> String {
    let unnamed = "unnamed";
    let mut parts = vec![record.cpu.name.as_deref().unwrap_or(unnamed)];
    for accelerator in &record.accelerators {
        parts.push(accelerator.name.as_deref().unwrap_or(unnamed));
    }
    parts.join(" + ")
}
