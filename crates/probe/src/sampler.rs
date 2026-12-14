// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The last live sample, kept for readers that must not wait for one.

use std::sync::Mutex;

use crate::record::Sample;
use crate::ProbeSource;

/// Takes live samples when asked and hands out the last one.
///
/// [`Sampler::refresh`] reads the source, which may read files or run a
/// system tool: call it off the async threads, on the caller's own
/// schedule. [`Sampler::latest`] only copies the last sample, so a model
/// request can read it at no cost.
#[derive(Debug)]
pub struct Sampler<S> {
    source: S,
    last: Mutex<Option<Sample>>,
}

impl<S: ProbeSource> Sampler<S> {
    pub fn new(source: S) -> Self {
        Self {
            source,
            last: Mutex::new(None),
        }
    }

    /// Take a sample now, keep it, and return it.
    pub fn refresh(&self) -> Sample {
        let sample = self.source.sample();
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = Some(sample.clone());
        sample
    }

    /// The last sample, without reading anything; `None` before the first
    /// refresh.
    pub fn latest(&self) -> Option<Sample> {
        self.last.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The source the samples come from.
    pub fn source(&self) -> &S {
        &self.source
    }
}
