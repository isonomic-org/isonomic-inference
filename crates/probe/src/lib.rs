// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The hardware probe: what this device has (the fixed half of the
//! capacity record) and how busy it is (the live half).
//!
//! Spec: docs/spec-compute.md. Status and deviations: docs/status.md.
//!
//! The probe reads files and system values only: it runs no program, opens
//! no connection and loads no driver library. A value the platform does
//! not give is unknown, never guessed. Reading is quick but not free, so a
//! caller never reads it on a model request's path: [`Sampler`] keeps the
//! last sample, and the engine refreshes it on its own schedule.

mod cpu_list;
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod record;
mod sampler;

pub use linux::LinuxProbe;
pub use record::{
    Accelerator, AcceleratorKind, Cpu, CpuTimes, DeviceClass, FixedRecord, LiveRecord, Memory, Os,
    Power, Thermal, RECORD_VERSION,
};
pub use sampler::Sampler;

/// The fixed half of the record for this machine.
pub fn fixed() -> FixedRecord {
    #[cfg(target_os = "macos")]
    {
        macos::fixed()
    }
    #[cfg(not(target_os = "macos"))]
    {
        if cfg!(target_os = "linux") {
            LinuxProbe::system().fixed()
        } else {
            unknown_fixed()
        }
    }
}

/// A record that says nothing but the platform's names.
#[cfg(not(target_os = "macos"))]
fn unknown_fixed() -> FixedRecord {
    FixedRecord {
        v: RECORD_VERSION,
        os: Os {
            family: std::env::consts::OS.into(),
            version: String::new(),
        },
        arch: std::env::consts::ARCH.into(),
        class: DeviceClass::Unknown,
        hardware: String::new(),
        cpu: Cpu::default(),
        memory: Memory::default(),
        accelerators: Vec::new(),
    }
}
