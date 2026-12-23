// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The probe's records. Plain data: nothing here reads the machine.

use serde::{Deserialize, Serialize};

/// The operating system.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Os {
    Macos,
    Linux,
    Windows,
    /// Any other, by the name the standard library gives it.
    Other(String),
    #[default]
    Unknown,
}

impl Os {
    /// The operating system this program was built for.
    pub fn this() -> Self {
        match std::env::consts::OS {
            "macos" => Os::Macos,
            "linux" => Os::Linux,
            "windows" => Os::Windows,
            other => Os::Other(other.to_string()),
        }
    }
}

/// The processor architecture.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Arch {
    Aarch64,
    X86_64,
    Other(String),
    #[default]
    Unknown,
}

impl Arch {
    /// The architecture this program was built for.
    pub fn this() -> Self {
        match std::env::consts::ARCH {
            "aarch64" => Arch::Aarch64,
            "x86_64" => Arch::X86_64,
            other => Arch::Other(other.to_string()),
        }
    }
}

/// The processor.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Cpu {
    /// The processor's name, as the system reports it.
    pub name: Option<String>,
    /// Threads the system can run at once.
    pub logical_cores: Option<u32>,
    /// Physical cores.
    pub physical_cores: Option<u32>,
    /// Physical cores of the fastest kind, on a processor with more than
    /// one kind (performance and efficiency cores). `None` where every core
    /// is of one kind or the system does not say.
    pub performance_cores: Option<u32>,
}

/// The programming interface a model server would drive an accelerator
/// through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AcceleratorApi {
    /// Apple's GPU interface, on Apple silicon.
    Metal,
    /// NVIDIA GPUs.
    Cuda,
    /// Any GPU with a Vulkan driver; here, AMD and Intel GPUs on Linux.
    Vulkan,
}

/// How an accelerator's memory relates to the system's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum AcceleratorMemory {
    /// Shared with the processor. `working_set_limit_bytes` is the most the
    /// GPU may hold at once, where the system says.
    Unified {
        working_set_limit_bytes: Option<u64>,
    },
    /// The accelerator's own memory.
    Dedicated { total_bytes: Option<u64> },
}

/// One accelerator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accelerator {
    pub api: AcceleratorApi,
    /// The device's name, where the system reports it.
    pub name: Option<String>,
    pub memory: AcceleratorMemory,
}

/// What kind of computer the machine is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceForm {
    /// It runs on its own battery and is carried around.
    Laptop,
    Desktop,
    /// A server chassis.
    Server,
}

/// The fixed half of the probe: what does not change while the program
/// runs.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProbeRecord {
    pub os: Os,
    pub arch: Arch,
    pub cpu: Cpu,
    /// The system's memory.
    pub memory_total_bytes: Option<u64>,
    /// Accelerators a model server could offload to, best first.
    pub accelerators: Vec<Accelerator>,
    /// What kind of computer this is, where the system says.
    #[serde(default)]
    pub form: Option<DeviceForm>,
    /// What the maker calls this model of computer (`MacBookPro18,3`), for
    /// a name or a picture only: nothing is decided by it.
    #[serde(default)]
    pub hardware_model: Option<String>,
}

impl ProbeRecord {
    /// The best accelerator, if any.
    pub fn accelerator(&self) -> Option<&Accelerator> {
        self.accelerators.first()
    }

    /// Whether this is a Mac with Apple silicon: memory is unified and the
    /// GPU takes the whole model.
    pub fn is_apple_silicon(&self) -> bool {
        self.os == Os::Macos && self.arch == Arch::Aarch64
    }

    /// The word a sentence about this machine uses for it: "Mac" on macOS,
    /// "computer" everywhere else.
    pub fn machine_noun(&self) -> &'static str {
        match self.os {
            Os::Macos => "Mac",
            _ => "computer",
        }
    }
}

/// Where the machine's power comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PowerSource {
    Battery,
    External,
}

/// How hot the machine is, coolest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThermalState {
    Nominal,
    /// Warm: fans run.
    Fair,
    /// Hot: the system slows the processor down.
    Serious,
    /// The system is about to protect itself by stopping.
    Critical,
}

/// The live half of the probe, read on demand.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Sample {
    /// Memory a new load could use without pushing other programs out.
    pub memory_available_bytes: Option<u64>,
    /// The one-minute load average, where the system has one.
    pub load_average: Option<f64>,
    pub power: Option<PowerSource>,
    #[serde(default)]
    pub thermal: Option<ThermalState>,
    /// Free memory of each accelerator of the record, in its order; `None`
    /// where the system does not say. Empty when nothing was read.
    pub accelerator_free_bytes: Vec<Option<u64>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_noun_follows_the_operating_system() {
        let mut record = ProbeRecord {
            os: Os::Macos,
            ..ProbeRecord::default()
        };
        assert_eq!(record.machine_noun(), "Mac");
        record.os = Os::Linux;
        assert_eq!(record.machine_noun(), "computer");
        record.os = Os::Unknown;
        assert_eq!(record.machine_noun(), "computer");
    }

    #[test]
    fn apple_silicon_is_macos_on_arm() {
        let mut record = ProbeRecord {
            os: Os::Macos,
            arch: Arch::Aarch64,
            ..ProbeRecord::default()
        };
        assert!(record.is_apple_silicon());
        record.arch = Arch::X86_64;
        assert!(!record.is_apple_silicon());
    }

    #[test]
    fn a_record_round_trips_through_json() {
        let record = ProbeRecord {
            os: Os::Linux,
            arch: Arch::X86_64,
            cpu: Cpu {
                name: Some("Test CPU".into()),
                logical_cores: Some(16),
                physical_cores: Some(8),
                performance_cores: None,
            },
            memory_total_bytes: Some(32 << 30),
            accelerators: vec![Accelerator {
                api: AcceleratorApi::Cuda,
                name: Some("Test GPU".into()),
                memory: AcceleratorMemory::Dedicated {
                    total_bytes: Some(12 << 30),
                },
            }],
            form: Some(DeviceForm::Laptop),
            hardware_model: Some("Test Book".into()),
        };
        let json = serde_json::to_string(&record).unwrap();
        assert!(json.contains(r#""api":"cuda""#), "{json}");
        assert!(json.contains(r#""kind":"dedicated""#), "{json}");
        let back: ProbeRecord = serde_json::from_str(&json).unwrap();
        assert_eq!(back, record);
        // A record written before these fields existed is still read.
        let mut old: serde_json::Value = serde_json::from_str(&json).unwrap();
        let fields = old.as_object_mut().unwrap();
        fields.remove("form");
        fields.remove("hardware_model");
        let old: ProbeRecord = serde_json::from_value(old).unwrap();
        assert_eq!((old.form, old.hardware_model), (None, None));
    }

    #[test]
    fn this_machine_has_a_known_os_and_arch() {
        assert_ne!(Os::this(), Os::Unknown);
        assert_ne!(Arch::this(), Arch::Unknown);
    }
}
