// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Reading what macOS reports: `sysctl` names, `vm_stat` and `pmset`
//! output. Pure parsers; `system.rs` runs the commands.

use std::collections::HashMap;

use crate::record::{Accelerator, AcceleratorApi, AcceleratorMemory, Cpu, PowerSource};

/// The `sysctl` names the probe asks for, in one call. A name an older
/// system does not know is reported on the error stream and skipped.
pub(crate) const SYSCTL_NAMES: &[&str] = &[
    "hw.memsize",
    "hw.logicalcpu",
    "hw.physicalcpu",
    "hw.nperflevels",
    "hw.perflevel0.physicalcpu",
    "machdep.cpu.brand_string",
    "iogpu.wired_limit_mb",
    "hw.model",
];

/// `name: value` lines, as `sysctl` prints them without `-n`.
pub(crate) fn parse_sysctl(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            Some((name.trim().to_string(), value.trim().to_string()))
        })
        .collect()
}

fn number(values: &HashMap<String, String>, name: &str) -> Option<u64> {
    values.get(name)?.parse().ok()
}

/// Memory, in bytes.
pub(crate) fn memory_total(values: &HashMap<String, String>) -> Option<u64> {
    number(values, "hw.memsize").filter(|&n| n > 0)
}

/// The maker's name for this model of Mac.
pub(crate) fn hardware_model(values: &HashMap<String, String>) -> Option<String> {
    crate::device::hardware_model(values.get("hw.model")?)
}

/// The processor. Performance cores are reported only on a processor with
/// more than one kind of core, where level 0 is the fastest.
pub(crate) fn cpu(values: &HashMap<String, String>) -> Cpu {
    let count = |name| number(values, name).and_then(|n| u32::try_from(n).ok());
    let levels = count("hw.nperflevels").unwrap_or(1);
    Cpu {
        name: values
            .get("machdep.cpu.brand_string")
            .filter(|s| !s.is_empty())
            .cloned(),
        logical_cores: count("hw.logicalcpu"),
        physical_cores: count("hw.physicalcpu"),
        performance_cores: (levels > 1)
            .then(|| count("hw.perflevel0.physicalcpu"))
            .flatten(),
    }
}

/// The GPU of Apple silicon. Its working-set limit is reported only when it
/// has been set (`iogpu.wired_limit_mb` above zero); the system's own
/// default is not a `sysctl` value.
pub(crate) fn apple_gpu(values: &HashMap<String, String>) -> Accelerator {
    let limit = number(values, "iogpu.wired_limit_mb")
        .filter(|&mb| mb > 0)
        .and_then(|mb| mb.checked_mul(1 << 20));
    Accelerator {
        api: AcceleratorApi::Metal,
        name: values
            .get("machdep.cpu.brand_string")
            .filter(|s| !s.is_empty())
            .cloned(),
        memory: AcceleratorMemory::Unified {
            working_set_limit_bytes: limit,
        },
    }
}

/// The one-minute load average from `vm.loadavg` (`{ 1.23 1.10 1.02 }`).
pub(crate) fn load_average(text: &str) -> Option<f64> {
    let value = text.trim().trim_start_matches(['{', ' ']);
    let first: f64 = value.split_whitespace().next()?.parse().ok()?;
    first.is_finite().then_some(first)
}

/// Memory a load could take from `vm_stat`: free, inactive and speculative
/// pages, which the system gives up without writing anything out.
pub(crate) fn available_from_vm_stat(text: &str) -> Option<u64> {
    let page_size = text
        .lines()
        .next()?
        .split("page size of ")
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()?;
    let mut pages = 0u64;
    let mut seen = false;
    for line in text.lines().skip(1) {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if matches!(
            name.trim(),
            "Pages free" | "Pages inactive" | "Pages speculative"
        ) {
            let count: u64 = value.trim().trim_end_matches('.').parse().ok()?;
            pages = pages.checked_add(count)?;
            seen = true;
        }
    }
    seen.then(|| pages.checked_mul(page_size)).flatten()
}

/// The power source from `pmset -g batt`.
pub(crate) fn power_source(text: &str) -> Option<PowerSource> {
    let line = text.lines().next()?;
    if line.contains("'AC Power'") {
        Some(PowerSource::External)
    } else if line.contains("'Battery Power'") {
        Some(PowerSource::Battery)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const M2_PRO: &str = "hw.memsize: 34359738368\nhw.logicalcpu: 12\nhw.physicalcpu: 12\n\
hw.nperflevels: 2\nhw.perflevel0.physicalcpu: 8\nmachdep.cpu.brand_string: Apple M2 Pro\n\
iogpu.wired_limit_mb: 0\n";

    #[test]
    fn apple_silicon_reports_its_kinds_of_core() {
        let values = parse_sysctl(M2_PRO);
        assert_eq!(memory_total(&values), Some(32 << 30));
        let cpu = cpu(&values);
        assert_eq!(cpu.name.as_deref(), Some("Apple M2 Pro"));
        assert_eq!(cpu.logical_cores, Some(12));
        assert_eq!(cpu.physical_cores, Some(12));
        assert_eq!(cpu.performance_cores, Some(8));
        let gpu = apple_gpu(&values);
        assert_eq!(gpu.api, AcceleratorApi::Metal);
        assert_eq!(
            gpu.memory,
            AcceleratorMemory::Unified {
                working_set_limit_bytes: None
            }
        );
    }

    #[test]
    fn a_set_working_set_limit_is_reported() {
        let values = parse_sysctl("iogpu.wired_limit_mb: 28672\n");
        assert_eq!(
            apple_gpu(&values).memory,
            AcceleratorMemory::Unified {
                working_set_limit_bytes: Some(28_672 << 20)
            }
        );
    }

    #[test]
    fn an_intel_mac_has_one_kind_of_core() {
        let text = "hw.memsize: 17179869184\nhw.logicalcpu: 8\nhw.physicalcpu: 4\n\
machdep.cpu.brand_string: Intel(R) Core(TM) i5-8257U CPU @ 1.40GHz\n";
        let cpu = cpu(&parse_sysctl(text));
        assert_eq!(cpu.physical_cores, Some(4));
        assert_eq!(cpu.performance_cores, None);
    }

    #[test]
    fn vm_stat_gives_free_inactive_and_speculative_pages() {
        let text = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\n\
Pages free:                               10.\nPages active:                            999.\n\
Pages inactive:                            20.\nPages speculative:                          5.\n";
        assert_eq!(available_from_vm_stat(text), Some(35 * 16384));
        assert_eq!(available_from_vm_stat("nonsense"), None);
    }

    #[test]
    fn load_and_power_are_read() {
        assert_eq!(load_average("{ 1.23 1.10 1.02 }\n"), Some(1.23));
        assert_eq!(load_average(""), None);
        let ac = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t100%; charged;\n";
        assert_eq!(power_source(ac), Some(PowerSource::External));
        let batt = "Now drawing from 'Battery Power'\n";
        assert_eq!(power_source(batt), Some(PowerSource::Battery));
        assert_eq!(power_source(""), None);
    }
}
