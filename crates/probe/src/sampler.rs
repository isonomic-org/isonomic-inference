// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The last live sample, kept for readers that must not wait for one.

use std::sync::Mutex;

use crate::linux::LinuxProbe;
use crate::record::{CpuTimes, LiveRecord};

/// Takes live samples when asked and hands out the last one.
///
/// [`Sampler::refresh`] reads the system (a few small files or system
/// values; call it off the async threads). [`Sampler::latest`] only copies
/// the last sample, so a model request can read it at no cost. How often
/// to refresh is the caller's schedule: the processor load is the use
/// between two refreshes.
#[derive(Debug)]
pub struct Sampler {
    source: Source,
    state: Mutex<State>,
}

#[derive(Debug)]
enum Source {
    Linux(LinuxProbe),
    #[cfg(target_os = "macos")]
    Mac,
    #[cfg(not(target_os = "macos"))]
    Unknown,
}

#[derive(Debug, Default)]
struct State {
    last: Option<LiveRecord>,
    times: Option<CpuTimes>,
}

impl Sampler {
    /// A sampler of this machine.
    pub fn system() -> Self {
        #[cfg(target_os = "macos")]
        let source = Source::Mac;
        #[cfg(not(target_os = "macos"))]
        let source = if cfg!(target_os = "linux") {
            Source::Linux(LinuxProbe::system())
        } else {
            Source::Unknown
        };
        Self::from_source(source)
    }

    /// A sampler that reads through `probe`.
    pub fn linux(probe: LinuxProbe) -> Self {
        Self::from_source(Source::Linux(probe))
    }

    fn from_source(source: Source) -> Self {
        Self {
            source,
            state: Mutex::new(State::default()),
        }
    }

    /// Take a sample now, keep it, and return it.
    pub fn refresh(&self) -> LiveRecord {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let sample = match &self.source {
            Source::Linux(probe) => {
                let sample = probe.live(state.times);
                state.times = probe.cpu_times();
                sample
            }
            #[cfg(target_os = "macos")]
            Source::Mac => crate::macos::live(),
            #[cfg(not(target_os = "macos"))]
            Source::Unknown => LiveRecord {
                // Nothing is read on this platform.
                power: crate::record::Power::Unknown,
                thermal: crate::record::Thermal::Unknown,
                memory_free_bytes: None,
                load_percent: None,
            },
        };
        state.last = Some(sample);
        sample
    }

    /// The last sample, without reading anything; `None` before the first
    /// refresh.
    pub fn latest(&self) -> Option<LiveRecord> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).last
    }
}
