// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Reading what Linux reports: `/proc` files, GPU devices under `/sys` and
//! the NVIDIA tool's table. Pure parsers; `system.rs` does the reading.

use std::collections::HashSet;

use crate::record::{Accelerator, AcceleratorApi, AcceleratorMemory, Cpu, PowerSource};

/// PCI vendor ids of GPU makers.
pub(crate) const VENDOR_NVIDIA: &str = "0x10de";
const VENDOR_AMD: &str = "0x1002";
const VENDOR_INTEL: &str = "0x8086";

/// The processor from `/proc/cpuinfo`. Physical cores are counted as
/// distinct (package, core) pairs, which the file lists on x86 only.
pub(crate) fn parse_cpuinfo(text: &str) -> Cpu {
    let mut logical = 0u32;
    let mut name = None;
    let mut cores = HashSet::new();
    let mut package = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        match key {
            "processor" => logical += 1,
            "model name" if name.is_none() && !value.is_empty() => name = Some(value.to_string()),
            "physical id" => package = Some(value.to_string()),
            "core id" => {
                cores.insert((package.clone(), value.to_string()));
            }
            _ => {}
        }
    }
    Cpu {
        name,
        logical_cores: (logical > 0).then_some(logical),
        physical_cores: (!cores.is_empty()).then_some(cores.len() as u32),
        performance_cores: None,
    }
}

/// Total and available memory from `/proc/meminfo`, in bytes.
pub(crate) fn parse_meminfo(text: &str) -> (Option<u64>, Option<u64>) {
    let mut total = None;
    let mut available = None;
    for line in text.lines() {
        let mut words = line.split_whitespace();
        let key = words.next();
        let kib = words.next().and_then(|n| n.parse::<u64>().ok());
        let bytes = kib.and_then(|k| k.checked_mul(1024));
        match key {
            Some("MemTotal:") => total = bytes,
            Some("MemAvailable:") => available = bytes,
            _ => {}
        }
    }
    (total, available)
}

/// The one-minute load average from `/proc/loadavg`.
pub(crate) fn parse_loadavg(text: &str) -> Option<f64> {
    let value: f64 = text.split_whitespace().next()?.parse().ok()?;
    value.is_finite().then_some(value)
}

/// One GPU device under `/sys/class/drm`, by its PCI vendor id and, for
/// AMD, the size of its own memory. NVIDIA devices are left to the NVIDIA
/// tool when it answers. An Intel GPU shares the system's memory.
pub(crate) fn drm_accelerator(vendor: &str, vram_total: Option<&str>) -> Option<Accelerator> {
    let total = vram_total.and_then(|t| t.trim().parse::<u64>().ok());
    let (api, memory) = match vendor.trim() {
        VENDOR_NVIDIA => (
            AcceleratorApi::Cuda,
            AcceleratorMemory::Dedicated { total_bytes: total },
        ),
        VENDOR_AMD => (
            AcceleratorApi::Vulkan,
            AcceleratorMemory::Dedicated { total_bytes: total },
        ),
        VENDOR_INTEL => (
            AcceleratorApi::Vulkan,
            AcceleratorMemory::Unified {
                working_set_limit_bytes: None,
            },
        ),
        _ => return None,
    };
    Some(Accelerator {
        api,
        name: None,
        memory,
    })
}

/// The NVIDIA tool's table
/// (`--query-gpu=name,memory.total,memory.free --format=csv,noheader,nounits`):
/// one GPU per line, sizes in MiB. Each GPU with its free memory.
pub(crate) fn parse_nvidia_table(text: &str) -> Vec<(Accelerator, Option<u64>)> {
    let mib = |s: &str| s.trim().parse::<u64>().ok().map(|m| m << 20);
    text.lines()
        .filter_map(|line| {
            let mut cells = line.split(',');
            let name = cells.next()?.trim();
            if name.is_empty() {
                return None;
            }
            let total = cells.next().and_then(mib);
            let free = cells.next().and_then(mib);
            let gpu = Accelerator {
                api: AcceleratorApi::Cuda,
                name: Some(name.to_string()),
                memory: AcceleratorMemory::Dedicated { total_bytes: total },
            };
            Some((gpu, free))
        })
        .collect()
}

/// Free memory of an AMD GPU, from its driver's total and used figures.
pub(crate) fn vram_free(total: Option<&str>, used: Option<&str>) -> Option<u64> {
    let bytes = |t: Option<&str>| t.and_then(|t| t.trim().parse::<u64>().ok());
    bytes(total)?.checked_sub(bytes(used)?)
}

/// The power source from `/sys/class/power_supply`: each supply's `type`
/// and `online` files, for the supplies of the machine itself (not those of
/// a mouse or a headset, whose `scope` is `Device`). Mains online means external power; otherwise a
/// battery means battery power; no supply at all says nothing.
pub(crate) fn power_source(supplies: &[(String, Option<String>)]) -> Option<PowerSource> {
    let online = |o: &Option<String>| o.as_deref().map(str::trim) == Some("1");
    if supplies
        .iter()
        .any(|(kind, on)| kind.trim() == "Mains" && online(on))
    {
        return Some(PowerSource::External);
    }
    if supplies.iter().any(|(kind, _)| kind.trim() == "Battery") {
        return Some(PowerSource::Battery);
    }
    // Mains supplies that are all offline, with no battery: say nothing.
    None
}

/// Best first: NVIDIA, then other GPUs with their own memory, then GPUs
/// that share the system's.
pub(crate) fn rank(accelerator: &Accelerator) -> u8 {
    match (accelerator.api, accelerator.memory) {
        (AcceleratorApi::Cuda, _) => 0,
        (_, AcceleratorMemory::Dedicated { .. }) => 1,
        _ => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const X86_CPUINFO: &str =
        "processor\t: 0\nmodel name\t: Test CPU 9000\nphysical id\t: 0\ncore id\t\t: 0\n\n\
processor\t: 1\nmodel name\t: Test CPU 9000\nphysical id\t: 0\ncore id\t\t: 0\n\n\
processor\t: 2\nmodel name\t: Test CPU 9000\nphysical id\t: 0\ncore id\t\t: 1\n\n\
processor\t: 3\nmodel name\t: Test CPU 9000\nphysical id\t: 0\ncore id\t\t: 1\n";

    #[test]
    fn cpuinfo_counts_threads_and_cores() {
        let cpu = parse_cpuinfo(X86_CPUINFO);
        assert_eq!(cpu.logical_cores, Some(4));
        assert_eq!(cpu.physical_cores, Some(2));
        assert_eq!(cpu.name.as_deref(), Some("Test CPU 9000"));
        assert_eq!(cpu.performance_cores, None);
    }

    #[test]
    fn arm_cpuinfo_has_no_core_ids_and_no_name() {
        let text = "processor\t: 0\nBogoMIPS\t: 243.75\nCPU part\t: 0xd40\n\nprocessor\t: 1\n";
        let cpu = parse_cpuinfo(text);
        assert_eq!(cpu.logical_cores, Some(2));
        assert_eq!(cpu.physical_cores, None);
        assert_eq!(cpu.name, None);
        assert_eq!(parse_cpuinfo(""), Cpu::default());
    }

    #[test]
    fn meminfo_is_read_in_bytes() {
        let text = "MemTotal:       32768000 kB\nMemFree:  100 kB\nMemAvailable:   16384000 kB\n";
        assert_eq!(
            parse_meminfo(text),
            (Some(32_768_000 * 1024), Some(16_384_000 * 1024))
        );
        assert_eq!(parse_meminfo("MemTotal: lots kB\n"), (None, None));
    }

    #[test]
    fn loadavg_takes_the_first_figure() {
        assert_eq!(parse_loadavg("0.52 0.58 0.59 1/389 12345\n"), Some(0.52));
        assert_eq!(parse_loadavg(""), None);
        assert_eq!(parse_loadavg("nan 1 1"), None);
    }

    #[test]
    fn gpu_devices_are_known_by_vendor() {
        let amd = drm_accelerator("0x1002\n", Some("17163091968\n")).unwrap();
        assert_eq!(amd.api, AcceleratorApi::Vulkan);
        assert_eq!(
            amd.memory,
            AcceleratorMemory::Dedicated {
                total_bytes: Some(17_163_091_968)
            }
        );
        let intel = drm_accelerator("0x8086", None).unwrap();
        assert!(matches!(intel.memory, AcceleratorMemory::Unified { .. }));
        let nvidia = drm_accelerator("0x10de", None).unwrap();
        assert_eq!(nvidia.api, AcceleratorApi::Cuda);
        assert_eq!(drm_accelerator("0x1af4", None), None);
        assert!(rank(&nvidia) < rank(&amd) && rank(&amd) < rank(&intel));
    }

    #[test]
    fn free_gpu_memory_is_total_less_used() {
        assert_eq!(vram_free(Some("100\n"), Some("30\n")), Some(70));
        assert_eq!(vram_free(Some("100"), None), None);
        assert_eq!(vram_free(None, Some("30")), None);
        assert_eq!(vram_free(Some("30"), Some("100")), None);
    }

    #[test]
    fn the_nvidia_table_gives_names_and_sizes() {
        let text = "NVIDIA GeForce RTX 4090, 24564, 23000\nTest GPU, [N/A], [N/A]\n\n";
        let gpus = parse_nvidia_table(text);
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].0.name.as_deref(), Some("NVIDIA GeForce RTX 4090"));
        assert_eq!(
            gpus[0].0.memory,
            AcceleratorMemory::Dedicated {
                total_bytes: Some(24_564 << 20)
            }
        );
        assert_eq!(gpus[0].1, Some(23_000 << 20));
        assert_eq!(
            gpus[1].0.memory,
            AcceleratorMemory::Dedicated { total_bytes: None }
        );
        assert_eq!(gpus[1].1, None);
    }

    #[test]
    fn power_comes_from_mains_or_battery() {
        let s = |k: &str, o: Option<&str>| (k.to_string(), o.map(str::to_string));
        assert_eq!(
            power_source(&[s("Mains", Some("1\n")), s("Battery", None)]),
            Some(PowerSource::External)
        );
        assert_eq!(
            power_source(&[s("Mains", Some("0")), s("Battery", None)]),
            Some(PowerSource::Battery)
        );
        assert_eq!(power_source(&[s("Mains", Some("0"))]), None);
        assert_eq!(power_source(&[]), None);
    }
}
