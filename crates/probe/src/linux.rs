// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Reading the record on Linux, from `/proc`, `/sys` and `/etc/os-release`
//! under a root directory (`/` on a real machine, a prepared tree in tests).
//!
//! Nothing here runs a program or loads a driver library: an accelerator
//! is found from what its kernel driver publishes. An NVIDIA card is named
//! but its memory is unknown without the vendor's management library; an
//! AMD card publishes its memory. The thermal state is unknown: Linux has
//! no four-level state to read.

use std::path::{Path, PathBuf};

use crate::cpu_list::{count_cpus, Capacities};
use crate::record::{
    Accelerator, AcceleratorKind, Cpu, CpuTimes, DeviceClass, FixedRecord, LiveRecord, Memory, Os,
    Power, Thermal, RECORD_VERSION,
};

/// The PCI vendor id of AMD graphics.
const AMD_VENDOR: &str = "0x1002";

/// Reads the record from the files under one root.
#[derive(Debug, Clone)]
pub struct LinuxProbe {
    root: PathBuf,
    arch: String,
}

impl LinuxProbe {
    /// A probe of this machine.
    pub fn system() -> Self {
        Self::at("/", std::env::consts::ARCH)
    }

    /// A probe of the tree under `root`, reporting `arch`.
    pub fn at(root: impl Into<PathBuf>, arch: &str) -> Self {
        Self {
            root: root.into(),
            arch: arch.to_string(),
        }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }

    fn read(&self, relative: &str) -> Option<String> {
        read_trimmed(&self.path(relative))
    }

    /// The fixed half of the record.
    pub fn fixed(&self) -> FixedRecord {
        let accelerators = self.accelerators();
        // Only discrete cards are found, so memory is known not to be
        // shared only when one was.
        let unified = (!accelerators.is_empty()).then_some(false);
        FixedRecord {
            v: RECORD_VERSION,
            os: Os {
                family: "linux".into(),
                version: self.os_version(),
            },
            arch: self.arch.clone(),
            class: self.class(),
            hardware: self
                .read("sys/class/dmi/id/product_name")
                .unwrap_or_default(),
            cpu: self.cpu(),
            memory: Memory {
                total_bytes: self.meminfo("MemTotal"),
                unified,
            },
            accelerators,
        }
    }

    /// The live half of the record; `earlier` is the processor counters of
    /// the previous sample, for the load.
    pub fn live(&self, earlier: Option<CpuTimes>) -> LiveRecord {
        let load_percent = match (earlier, self.cpu_times()) {
            (Some(earlier), Some(now)) => now.load_since(earlier),
            _ => None,
        };
        LiveRecord {
            power: self.power(),
            thermal: Thermal::Unknown,
            memory_free_bytes: self.meminfo("MemAvailable"),
            load_percent,
        }
    }

    /// The processor counters now, from the first line of `/proc/stat`.
    pub fn cpu_times(&self) -> Option<CpuTimes> {
        let stat = self.read("proc/stat")?;
        let line = stat.lines().next()?;
        let mut fields = line.split_whitespace();
        if fields.next()? != "cpu" {
            return None;
        }
        let values: Vec<u64> = fields.map_while(|f| f.parse().ok()).collect();
        if values.len() < 4 {
            return None;
        }
        // user nice system idle iowait irq softirq steal: idle and iowait
        // are not work. Guest time is already counted in user.
        let total: u64 = values.iter().take(8).sum();
        let idle = values[3] + values.get(4).copied().unwrap_or(0);
        Some(CpuTimes {
            busy: total - idle,
            total,
        })
    }

    fn os_version(&self) -> String {
        let Some(text) = self.read("etc/os-release") else {
            return String::new();
        };
        text.lines()
            .find_map(|line| line.strip_prefix("VERSION_ID="))
            .map(|v| v.trim_matches('"').to_string())
            .unwrap_or_default()
    }

    /// A battery makes a laptop; otherwise the firmware's chassis type
    /// decides, where it gives one.
    fn class(&self) -> DeviceClass {
        if self.supplies().iter().any(|s| s.kind == "Battery") {
            return DeviceClass::Laptop;
        }
        // SMBIOS chassis types.
        match self
            .read("sys/class/dmi/id/chassis_type")
            .and_then(|t| t.parse::<u32>().ok())
        {
            Some(8 | 9 | 10 | 14 | 31 | 32) => DeviceClass::Laptop,
            Some(3..=7 | 13 | 15 | 16 | 35 | 36) => DeviceClass::Desktop,
            Some(17 | 23 | 28 | 29) => DeviceClass::Server,
            _ => DeviceClass::Unknown,
        }
    }

    fn cpu(&self) -> Cpu {
        let logical = self
            .read("sys/devices/system/cpu/online")
            .and_then(|l| count_cpus(&l));
        // A hybrid Intel processor lists each kind of core.
        let core = self
            .read("sys/devices/cpu_core/cpus")
            .and_then(|l| count_cpus(&l));
        let atom = self
            .read("sys/devices/cpu_atom/cpus")
            .and_then(|l| count_cpus(&l));
        if let (Some(p), Some(e)) = (core, atom) {
            return Cpu {
                logical,
                performance_cores: Some(p),
                efficiency_cores: Some(e),
            };
        }
        // An Arm processor gives each core a capacity: the largest are the
        // performance cores.
        let capacities = Capacities::read(&self.path("sys/devices/system/cpu"));
        if let Some((p, e)) = capacities.split() {
            return Cpu {
                logical,
                performance_cores: Some(p),
                efficiency_cores: Some(e),
            };
        }
        Cpu {
            logical,
            performance_cores: None,
            efficiency_cores: None,
        }
    }

    /// One value of `/proc/meminfo`, in bytes.
    fn meminfo(&self, key: &str) -> Option<u64> {
        let text = self.read("proc/meminfo")?;
        text.lines().find_map(|line| {
            let rest = line.strip_prefix(key)?.strip_prefix(':')?;
            let mut parts = rest.split_whitespace();
            let value: u64 = parts.next()?.parse().ok()?;
            match parts.next() {
                Some("kB") => value.checked_mul(1024),
                None => Some(value),
                Some(_) => None,
            }
        })
    }

    fn accelerators(&self) -> Vec<Accelerator> {
        let mut found = Vec::new();
        for dir in sorted_entries(&self.path("proc/driver/nvidia/gpus")) {
            let name = read_trimmed(&dir.join("information"))
                .and_then(|info| {
                    info.lines()
                        .find_map(|l| l.strip_prefix("Model:").map(|m| m.trim().to_string()))
                })
                .unwrap_or_default();
            found.push(Accelerator {
                kind: AcceleratorKind::Cuda,
                name,
                memory_bytes: None,
            });
        }
        for card in sorted_entries(&self.path("sys/class/drm")) {
            let file_name = card.file_name().and_then(|n| n.to_str()).unwrap_or("");
            // `card0`, not `card0-DP-1` (a connector) or `renderD128`.
            let is_card = file_name
                .strip_prefix("card")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
            if !is_card {
                continue;
            }
            let device = card.join("device");
            if read_trimmed(&device.join("vendor")).as_deref() != Some(AMD_VENDOR) {
                continue;
            }
            let memory_bytes =
                read_trimmed(&device.join("mem_info_vram_total")).and_then(|v| v.parse().ok());
            let name = read_trimmed(&device.join("product_name")).unwrap_or_default();
            found.push(Accelerator {
                kind: AcceleratorKind::Vulkan,
                name,
                memory_bytes,
            });
        }
        found
    }

    fn supplies(&self) -> Vec<Supply> {
        sorted_entries(&self.path("sys/class/power_supply"))
            .into_iter()
            .filter_map(|dir| {
                Some(Supply {
                    kind: read_trimmed(&dir.join("type"))?,
                    online: read_trimmed(&dir.join("online")).as_deref() == Some("1"),
                    capacity: read_trimmed(&dir.join("capacity")).and_then(|c| c.parse().ok()),
                    discharging: read_trimmed(&dir.join("status")).as_deref()
                        == Some("Discharging"),
                })
            })
            .collect()
    }

    /// Mains when an external supply is online or there is no battery;
    /// battery when a battery is there and no external supply is online.
    fn power(&self) -> Power {
        let supplies = self.supplies();
        let external_online = supplies.iter().any(|s| s.kind != "Battery" && s.online);
        let battery = supplies.iter().find(|s| s.kind == "Battery");
        match battery {
            None => Power::Mains,
            Some(_) if external_online => Power::Mains,
            Some(b) if b.discharging || supplies.iter().any(|s| s.kind != "Battery") => {
                Power::Battery {
                    charge_percent: b.capacity.map(|c| c.min(100)),
                }
            }
            // A battery that is not discharging, and no supply that says
            // whether it is plugged in.
            Some(_) => Power::Unknown,
        }
    }
}

struct Supply {
    kind: String,
    online: bool,
    capacity: Option<u8>,
    discharging: bool,
}

pub(crate) fn read_trimmed(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

pub(crate) fn sorted_entries(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    paths.sort();
    paths
}
