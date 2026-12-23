// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The probe source that reads this machine.
//!
//! Linux: `/proc/cpuinfo`, `/proc/meminfo`, `/proc/loadavg`, GPU devices
//! under `/sys/class/drm`, power supplies under `/sys/class/power_supply`,
//! thermal zones under `/sys/class/thermal`, the firmware's description of
//! the machine, and the NVIDIA tool where it is installed. macOS: `sysctl`,
//! `vm_stat`, `pmset` and `notifyutil`. Commands are run by absolute path, with an empty
//! environment, and given [`COMMAND_LIMIT`] to answer; one that does not is
//! killed and counts as saying nothing. Elsewhere only the operating system
//! and architecture are known.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use crate::record::{Arch, Os, ProbeRecord, Sample};
use crate::thermal::{self, Trip, Zone};
use crate::{device, linux, macos, Accelerator, ProbeSource};

/// How long a command the probe runs has to answer. A safety limit on
/// waiting for the system, not a policy.
pub const COMMAND_LIMIT: Duration = Duration::from_secs(3);

/// Where the NVIDIA tool is looked for. Never on `PATH`.
const NVIDIA_TOOL: &[&str] = &["/usr/bin/nvidia-smi", "/usr/local/bin/nvidia-smi"];
const NVIDIA_QUERY: &[&str] = &[
    "--query-gpu=name,memory.total,memory.free",
    "--format=csv,noheader,nounits",
];

/// The most trip points read of one thermal zone; the kernel allows no
/// more than this.
const MAX_TRIPS: usize = 12;

/// The commands read on macOS.
#[derive(Debug, Clone)]
pub struct MacCommands {
    pub sysctl: PathBuf,
    pub vm_stat: PathBuf,
    pub pmset: PathBuf,
    pub notifyutil: PathBuf,
}

impl Default for MacCommands {
    fn default() -> Self {
        Self {
            sysctl: "/usr/sbin/sysctl".into(),
            vm_stat: "/usr/bin/vm_stat".into(),
            pmset: "/usr/bin/pmset".into(),
            notifyutil: "/usr/bin/notifyutil".into(),
        }
    }
}

/// Reads this machine.
#[derive(Debug, Clone)]
pub struct SystemSource {
    os: Os,
    arch: Arch,
    /// Where `/proc` and `/sys` are; `/` except in tests.
    root: PathBuf,
    nvidia_tool: Option<PathBuf>,
    mac: MacCommands,
}

impl Default for SystemSource {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemSource {
    /// The source for the machine this program runs on.
    pub fn new() -> Self {
        Self {
            os: Os::this(),
            arch: Arch::this(),
            root: PathBuf::from("/"),
            nvidia_tool: NVIDIA_TOOL.iter().map(PathBuf::from).find(|p| p.is_file()),
            mac: MacCommands::default(),
        }
    }

    /// A Linux source reading `proc` and `sys` under `root`, and the NVIDIA
    /// tool at `nvidia_tool` if given. For tests.
    pub fn linux_at(root: impl Into<PathBuf>, nvidia_tool: Option<PathBuf>) -> Self {
        Self {
            os: Os::Linux,
            arch: Arch::this(),
            root: root.into(),
            nvidia_tool,
            mac: MacCommands::default(),
        }
    }

    /// A macOS source running the given commands, on `arch`. For tests.
    pub fn macos_with(commands: MacCommands, arch: Arch) -> Self {
        Self {
            os: Os::Macos,
            arch,
            root: PathBuf::from("/"),
            nvidia_tool: None,
            mac: commands,
        }
    }

    fn read(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.root.join(path)).ok()
    }

    fn linux_record(&self, record: &mut ProbeRecord) {
        if let Some(text) = self.read("proc/cpuinfo") {
            record.cpu = linux::parse_cpuinfo(&text);
        }
        if let Some(text) = self.read("proc/meminfo") {
            record.memory_total_bytes = linux::parse_meminfo(&text).0;
        }
        record.accelerators = self.linux_gpus().into_iter().map(|(gpu, _)| gpu).collect();
        record.form = self
            .read("sys/class/dmi/id/chassis_type")
            .and_then(|t| device::form_from_chassis(&t));
        // Machines with firmware tables have the first; boards described by
        // a device tree the second.
        record.hardware_model = ["sys/class/dmi/id/product_name", "proc/device-tree/model"]
            .iter()
            .filter_map(|path| self.read(path))
            .find_map(|t| device::hardware_model(&t));
    }

    /// Every GPU, best first, with its free memory where it is known.
    fn linux_gpus(&self) -> Vec<(Accelerator, Option<u64>)> {
        let mut gpus = self.nvidia();
        let have_nvidia = !gpus.is_empty();
        for device in self.drm_devices() {
            let read = |name: &str| std::fs::read_to_string(device.join(name)).ok();
            let Some(vendor) = read("vendor") else {
                continue;
            };
            // The NVIDIA tool names its GPUs and their memory; the device
            // list only says they exist.
            if have_nvidia && vendor.trim() == linux::VENDOR_NVIDIA {
                continue;
            }
            let total = read("mem_info_vram_total");
            let used = read("mem_info_vram_used");
            if let Some(gpu) = linux::drm_accelerator(&vendor, total.as_deref()) {
                gpus.push((gpu, linux::vram_free(total.as_deref(), used.as_deref())));
            }
        }
        gpus.sort_by_key(|(gpu, _)| linux::rank(gpu));
        gpus
    }

    /// The device directory of every `cardN` under `/sys/class/drm`, in
    /// name order.
    fn drm_devices(&self) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(self.root.join("sys/class/drm")) else {
            return Vec::new();
        };
        let mut cards: Vec<_> = entries
            .flatten()
            .filter(|e| {
                let name = e.file_name();
                let name = name.to_string_lossy();
                name.strip_prefix("card")
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            })
            .map(|e| e.path().join("device"))
            .collect();
        cards.sort();
        cards
    }

    fn nvidia(&self) -> Vec<(Accelerator, Option<u64>)> {
        self.nvidia_tool
            .as_deref()
            .and_then(|tool| run(tool, NVIDIA_QUERY))
            .map(|text| linux::parse_nvidia_table(&text))
            .unwrap_or_default()
    }

    fn linux_sample(&self) -> Sample {
        let mut sample = Sample {
            memory_available_bytes: self
                .read("proc/meminfo")
                .and_then(|t| linux::parse_meminfo(&t).1),
            load_average: self
                .read("proc/loadavg")
                .and_then(|t| linux::parse_loadavg(&t)),
            ..Sample::default()
        };
        if let Ok(entries) = std::fs::read_dir(self.root.join("sys/class/power_supply")) {
            let mut supplies = Vec::new();
            for entry in entries.flatten() {
                let path = entry.path();
                let scope = std::fs::read_to_string(path.join("scope")).ok();
                if scope.is_some_and(|s| s.trim() == "Device") {
                    continue;
                }
                if let Ok(kind) = std::fs::read_to_string(path.join("type")) {
                    let online = std::fs::read_to_string(path.join("online")).ok();
                    supplies.push((kind, online));
                }
            }
            sample.power = linux::power_source(&supplies);
        }
        sample.thermal = thermal::from_zones(&self.thermal_zones());
        let gpus = self.linux_gpus();
        // Without the NVIDIA tool's answer this list may lack cards the
        // record has, and a figure would land on the wrong one.
        let same_list =
            self.nvidia_tool.is_none() || gpus.iter().any(|(gpu, _)| gpu.name.is_some());
        if same_list && gpus.iter().any(|(_, free)| free.is_some()) {
            sample.accelerator_free_bytes = gpus.into_iter().map(|(_, free)| free).collect();
        }
        sample
    }

    /// Every zone under `/sys/class/thermal` whose temperature can be read,
    /// with its trip points.
    fn thermal_zones(&self) -> Vec<Zone> {
        let Ok(entries) = std::fs::read_dir(self.root.join("sys/class/thermal")) else {
            return Vec::new();
        };
        let number = |path: &Path| -> Option<i64> {
            std::fs::read_to_string(path).ok()?.trim().parse().ok()
        };
        entries
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("thermal_zone"))
            .filter_map(|e| {
                let zone = e.path();
                let kind = std::fs::read_to_string(zone.join("type")).unwrap_or_default();
                if thermal::only_notifies(&kind) {
                    return None;
                }
                let trips = (0..MAX_TRIPS)
                    .filter_map(|n| {
                        let kind = zone.join(format!("trip_point_{n}_type"));
                        Some(Trip {
                            kind: std::fs::read_to_string(kind).ok()?,
                            millidegrees: number(&zone.join(format!("trip_point_{n}_temp")))?,
                        })
                    })
                    .collect();
                Some(Zone {
                    millidegrees: number(&zone.join("temp"))?,
                    trips,
                })
            })
            .collect()
    }

    fn mac_record(&self, record: &mut ProbeRecord) {
        record.form =
            run(&self.mac.pmset, &["-g", "batt"]).and_then(|t| device::form_from_pmset(&t));
        let Some(text) = run(&self.mac.sysctl, macos::SYSCTL_NAMES) else {
            return;
        };
        let values = macos::parse_sysctl(&text);
        record.cpu = macos::cpu(&values);
        record.memory_total_bytes = macos::memory_total(&values);
        record.hardware_model = macos::hardware_model(&values);
        // Intel Macs run models on the processor: the server's builds for
        // them leave the GPU out.
        if self.arch == Arch::Aarch64 {
            record.accelerators.push(macos::apple_gpu(&values));
        }
    }

    fn mac_sample(&self) -> Sample {
        Sample {
            memory_available_bytes: run(&self.mac.vm_stat, &[])
                .and_then(|t| macos::available_from_vm_stat(&t)),
            load_average: run(&self.mac.sysctl, &["-n", "vm.loadavg"])
                .and_then(|t| macos::load_average(&t)),
            power: run(&self.mac.pmset, &["-g", "batt"]).and_then(|t| macos::power_source(&t)),
            thermal: run(&self.mac.notifyutil, &["-g", thermal::MAC_THERMAL_KEY])
                .and_then(|t| thermal::from_notifyutil(&t)),
            accelerator_free_bytes: Vec::new(),
        }
    }
}

impl ProbeSource for SystemSource {
    fn record(&self) -> ProbeRecord {
        let mut record = ProbeRecord {
            os: self.os.clone(),
            arch: self.arch.clone(),
            ..ProbeRecord::default()
        };
        match self.os {
            Os::Linux => self.linux_record(&mut record),
            Os::Macos => self.mac_record(&mut record),
            _ => {}
        }
        record
    }

    fn sample(&self) -> Sample {
        match self.os {
            Os::Linux => self.linux_sample(),
            Os::Macos => self.mac_sample(),
            _ => Sample::default(),
        }
    }
}

/// Run `program` with `args` and an empty environment; its standard output
/// if it ends within [`COMMAND_LIMIT`]. A command that fails still gives
/// its output: `sysctl` reports a name it does not know and goes on.
fn run(program: &Path, args: &[&str]) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .env_clear()
        .env("LANG", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let read = stdout.read_to_string(&mut text).map(|_| text);
        let _ = tx.send(read);
    });
    match rx.recv_timeout(COMMAND_LIMIT) {
        Ok(read) => {
            let _ = child.wait();
            read.ok()
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            None
        }
    }
}

#[cfg(test)]
#[path = "system_tests.rs"]
mod tests;
