// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! What this machine has for running models.
//!
//! Two halves: a [`ProbeRecord`] that does not change while the program runs
//! (operating system, processor, memory, accelerators, the kind of computer),
//! and a [`Sample`] taken on demand (memory available, load, power source,
//! thermal state, free accelerator memory). Every field the platform does not report is `None` or empty,
//! never a guess.
//!
//! [`ProbeSource`] is the seam: [`SystemSource`] reads the machine,
//! [`FixedSource`] answers with fixed values for tests and tools.
//!
//! Spec: docs/spec-local.md, "probe"; what the model server adds and
//! [`Sampler`]: docs/spec-compute.md.

mod device;
mod linux;
mod macos;
mod record;
mod runtime;
#[cfg(test)]
mod runtime_tests;
mod sampler;
mod system;
mod thermal;

pub use record::{
    Accelerator, AcceleratorApi, AcceleratorMemory, Arch, Cpu, DeviceForm, Os, PowerSource,
    ProbeRecord, Sample, ThermalState,
};
pub use sampler::Sampler;
pub use system::{MacCommands, SystemSource, COMMAND_LIMIT};

/// Where probe values come from.
pub trait ProbeSource: Send + Sync {
    /// The fixed half. Read once and kept by the caller.
    fn record(&self) -> ProbeRecord;
    /// The live half, read now.
    fn sample(&self) -> Sample;
}

/// A source that always answers with the values it was given.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FixedSource {
    pub record: ProbeRecord,
    pub sample: Sample,
}

impl FixedSource {
    pub fn new(record: ProbeRecord, sample: Sample) -> Self {
        Self { record, sample }
    }
}

impl ProbeSource for FixedSource {
    fn record(&self) -> ProbeRecord {
        self.record.clone()
    }

    fn sample(&self) -> Sample {
        self.sample.clone()
    }
}
