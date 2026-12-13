// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The parts of the capacity record this crate fills in.
//!
//! A field the platform does not report is `None` or an `Unknown` value,
//! never a guess. The engine adds what only it knows (store, limits,
//! measured rates, residents, queue, sandboxes) and maps the whole record
//! onto the SDK's wire types; nothing here is a wire format.

/// The version of the record's shape that this crate fills in.
pub const RECORD_VERSION: u32 = 1;

/// The half of the record that changes rarely: sent on connection and when
/// it changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixedRecord {
    /// [`RECORD_VERSION`].
    pub v: u32,
    pub os: Os,
    /// The processor architecture, as Rust names it (`aarch64`, `x86_64`).
    pub arch: String,
    pub class: DeviceClass,
    /// The maker's model identifier, used only to choose a picture. Empty
    /// when unknown.
    pub hardware: String,
    pub cpu: Cpu,
    pub memory: Memory,
    /// Accelerators found; empty when none was found, which on Linux may
    /// also mean the driver says nothing this crate reads.
    pub accelerators: Vec<Accelerator>,
}

/// The operating system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Os {
    /// `macos`, `linux`, or another family as Rust names it.
    pub family: String,
    /// The release, for example `15.2` or `24.04`. Empty when unknown.
    pub version: String,
}

/// What kind of device this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceClass {
    Desktop,
    Laptop,
    Server,
    Phone,
    Unknown,
}

impl DeviceClass {
    /// The record's word for it.
    pub fn as_str(self) -> &'static str {
        match self {
            DeviceClass::Desktop => "desktop",
            DeviceClass::Laptop => "laptop",
            DeviceClass::Server => "server",
            DeviceClass::Phone => "phone",
            DeviceClass::Unknown => "unknown",
        }
    }
}

/// Processor cores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Cpu {
    /// Logical processors the system schedules on.
    pub logical: Option<u32>,
    /// Logical processors on performance cores. `None` where the platform
    /// does not tell the kinds of core apart.
    pub performance_cores: Option<u32>,
    /// Logical processors on efficiency cores; zero when every core is of
    /// one kind and the platform says so.
    pub efficiency_cores: Option<u32>,
}

/// System memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Memory {
    pub total_bytes: Option<u64>,
    /// True when the accelerator shares this memory.
    pub unified: Option<bool>,
}

/// The family of an accelerator, as the model server's builds name them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcceleratorKind {
    Cuda,
    Metal,
    Vulkan,
}

impl AcceleratorKind {
    /// The record's word for it.
    pub fn as_str(self) -> &'static str {
        match self {
            AcceleratorKind::Cuda => "cuda",
            AcceleratorKind::Metal => "metal",
            AcceleratorKind::Vulkan => "vulkan",
        }
    }
}

impl AcceleratorKind {
    /// The kind of a model server backend, by the backend's name (`CUDA`,
    /// `MTL` or `Metal`, `Vulkan`); `None` for any other.
    pub fn from_backend(backend: &str) -> Option<Self> {
        match backend {
            "CUDA" => Some(AcceleratorKind::Cuda),
            "MTL" | "Metal" => Some(AcceleratorKind::Metal),
            "Vulkan" => Some(AcceleratorKind::Vulkan),
            _ => None,
        }
    }
}

/// One accelerator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accelerator {
    pub kind: AcceleratorKind,
    /// The name the driver gives. Empty when unknown.
    pub name: String,
    /// Its own memory; for unified memory, the share the system lets it
    /// use. `None` when the platform does not say.
    pub memory_bytes: Option<u64>,
}

impl FixedRecord {
    /// Add what the model server says about one of its devices: its memory
    /// fills in the accelerator of the same name (or, failing that, the
    /// first of the same kind) whose memory the probe could not read. A
    /// device the probe did not find is added. A figure the probe read
    /// stays.
    pub fn add_runtime_device(&mut self, kind: AcceleratorKind, name: &str, memory_bytes: u64) {
        let same_name = self
            .accelerators
            .iter()
            .position(|a| !name.is_empty() && a.name.eq_ignore_ascii_case(name));
        let index = same_name.or_else(|| {
            self.accelerators
                .iter()
                .position(|a| a.kind == kind && a.memory_bytes.is_none())
        });
        match index {
            Some(i) => {
                let found = &mut self.accelerators[i];
                if found.memory_bytes.is_none() {
                    found.memory_bytes = Some(memory_bytes);
                }
                if found.name.is_empty() {
                    found.name = name.to_string();
                }
            }
            None => self.accelerators.push(Accelerator {
                kind,
                name: name.to_string(),
                memory_bytes: Some(memory_bytes),
            }),
        }
    }
}

/// The half of the record that moves: sampled, never waited for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveRecord {
    pub power: Power,
    pub thermal: Thermal,
    pub memory_free_bytes: Option<u64>,
    /// Processor use since the previous sample, 0 to 100. `None` for the
    /// first sample and where the platform does not say.
    pub load_percent: Option<u8>,
}

/// The power source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    Mains,
    /// On battery, with the charge in percent when known.
    Battery {
        charge_percent: Option<u8>,
    },
    /// The planner treats it as battery.
    Unknown,
}

/// The system's thermal state, in four levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Thermal {
    Nominal,
    Fair,
    Serious,
    Critical,
    /// The planner treats it as nominal.
    Unknown,
}

impl Thermal {
    /// The record's word for it.
    pub fn as_str(self) -> &'static str {
        match self {
            Thermal::Nominal => "nominal",
            Thermal::Fair => "fair",
            Thermal::Serious => "serious",
            Thermal::Critical => "critical",
            Thermal::Unknown => "unknown",
        }
    }
}

/// Processor time counters, for the load between two samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CpuTimes {
    /// Ticks spent working.
    pub busy: u64,
    /// Ticks in total.
    pub total: u64,
}

impl CpuTimes {
    /// Processor use from `earlier` to `self`, 0 to 100; `None` when no
    /// time passed or a counter went back.
    pub fn load_since(self, earlier: CpuTimes) -> Option<u8> {
        let total = self.total.checked_sub(earlier.total)?;
        let busy = self.busy.checked_sub(earlier.busy)?;
        if total == 0 || busy > total {
            return None;
        }
        Some(((busy * 100 + total / 2) / total) as u8)
    }
}
