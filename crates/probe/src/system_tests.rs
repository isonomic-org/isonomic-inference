// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::{Path, PathBuf};

use super::*;
use crate::{AcceleratorApi, AcceleratorMemory, PowerSource};

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[cfg(unix)]
fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn linux_tree(root: &Path) {
    write(
        root,
        "proc/cpuinfo",
        "processor\t: 0\nmodel name\t: Test CPU\nphysical id\t: 0\ncore id\t: 0\n\n\
processor\t: 1\nmodel name\t: Test CPU\nphysical id\t: 0\ncore id\t: 1\n",
    );
    write(
        root,
        "proc/meminfo",
        "MemTotal: 16000000 kB\nMemAvailable: 8000000 kB\n",
    );
    write(root, "proc/loadavg", "1.50 1.00 0.50 1/100 42\n");
    // An Intel GPU first by name, an AMD GPU second, an NVIDIA GPU third,
    // and a connector entry that is not a card.
    write(root, "sys/class/drm/card0/device/vendor", "0x8086\n");
    write(root, "sys/class/drm/card1/device/vendor", "0x1002\n");
    write(
        root,
        "sys/class/drm/card1/device/mem_info_vram_total",
        "8589934592\n",
    );
    write(root, "sys/class/drm/card2/device/vendor", "0x10de\n");
    write(root, "sys/class/drm/card1-DP-1/device/vendor", "0x1002\n");
    write(root, "sys/class/power_supply/AC/type", "Mains\n");
    write(root, "sys/class/power_supply/AC/online", "1\n");
    write(root, "sys/class/power_supply/BAT0/type", "Battery\n");
}

#[test]
fn linux_reports_processor_memory_and_gpus_best_first() {
    let dir = tempfile::tempdir().unwrap();
    linux_tree(dir.path());
    let source = SystemSource::linux_at(dir.path(), None);
    let record = source.record();
    assert_eq!(record.os, Os::Linux);
    assert_eq!(record.cpu.logical_cores, Some(2));
    assert_eq!(record.cpu.physical_cores, Some(2));
    assert_eq!(record.memory_total_bytes, Some(16_000_000 * 1024));
    let apis: Vec<_> = record.accelerators.iter().map(|a| a.api).collect();
    assert_eq!(
        apis,
        [
            AcceleratorApi::Cuda,
            AcceleratorApi::Vulkan,
            AcceleratorApi::Vulkan
        ]
    );
    assert_eq!(
        record.accelerators[1].memory,
        AcceleratorMemory::Dedicated {
            total_bytes: Some(8 << 30)
        }
    );
    let sample = source.sample();
    assert_eq!(sample.memory_available_bytes, Some(8_000_000 * 1024));
    assert_eq!(sample.load_average, Some(1.5));
    assert_eq!(sample.power, Some(PowerSource::External));
    assert!(sample.accelerator_free_bytes.is_empty());
}

#[test]
fn an_empty_linux_tree_reports_nothing_but_the_platform() {
    let dir = tempfile::tempdir().unwrap();
    let source = SystemSource::linux_at(dir.path(), None);
    let record = source.record();
    assert_eq!(record.cpu, Default::default());
    assert_eq!(record.memory_total_bytes, None);
    assert!(record.accelerators.is_empty());
    assert_eq!(source.sample(), Sample::default());
}

#[cfg(unix)]
#[test]
fn the_nvidia_tool_names_its_gpus_and_replaces_the_device_entry() {
    let dir = tempfile::tempdir().unwrap();
    linux_tree(dir.path());
    let bin = tempfile::tempdir().unwrap();
    let tool = script(
        bin.path(),
        "nvidia-smi",
        "[ \"$1\" = --query-gpu=name,memory.total,memory.free ] || exit 2\n\
echo 'Test GPU, 12288, 10240'",
    );
    let source = SystemSource::linux_at(dir.path(), Some(tool));
    let record = source.record();
    let cuda: Vec<_> = record
        .accelerators
        .iter()
        .filter(|a| a.api == AcceleratorApi::Cuda)
        .collect();
    assert_eq!(cuda.len(), 1);
    assert_eq!(cuda[0].name.as_deref(), Some("Test GPU"));
    assert_eq!(record.accelerators[0], *cuda[0]);
    assert_eq!(
        source.sample().accelerator_free_bytes,
        vec![Some(10_240 << 20)]
    );
}

#[cfg(unix)]
#[test]
fn macos_reads_sysctl_vm_stat_and_pmset() {
    let bin = tempfile::tempdir().unwrap();
    let sysctl = script(
        bin.path(),
        "sysctl",
        "if [ \"$1\" = -n ]; then echo '{ 2.00 1.00 0.50 }'; exit 0; fi\n\
printf 'hw.memsize: 17179869184\\nhw.logicalcpu: 8\\nhw.physicalcpu: 8\\n'\n\
printf 'hw.nperflevels: 2\\nhw.perflevel0.physicalcpu: 4\\nmachdep.cpu.brand_string: Apple M1\\n'\n\
echo 'sysctl: unknown oid iogpu.wired_limit_mb' >&2; exit 1",
    );
    let vm_stat = script(
        bin.path(),
        "vm_stat",
        "printf 'Mach Virtual Memory Statistics: (page size of 16384 bytes)\\nPages free: 100.\\n'",
    );
    let pmset = script(
        bin.path(),
        "pmset",
        "echo \"Now drawing from 'Battery Power'\"",
    );
    let commands = MacCommands {
        sysctl,
        vm_stat,
        pmset,
    };
    let source = SystemSource::macos_with(commands.clone(), Arch::Aarch64);
    let record = source.record();
    assert!(record.is_apple_silicon());
    assert_eq!(record.memory_total_bytes, Some(16 << 30));
    assert_eq!(record.cpu.performance_cores, Some(4));
    assert_eq!(record.accelerators.len(), 1);
    assert_eq!(record.accelerators[0].api, AcceleratorApi::Metal);
    assert_eq!(record.accelerators[0].name.as_deref(), Some("Apple M1"));
    let sample = source.sample();
    assert_eq!(sample.memory_available_bytes, Some(100 * 16384));
    assert_eq!(sample.load_average, Some(2.0));
    assert_eq!(sample.power, Some(PowerSource::Battery));

    // An Intel Mac lists no accelerator.
    let intel = SystemSource::macos_with(commands, Arch::X86_64).record();
    assert!(intel.accelerators.is_empty());
}

#[test]
fn a_missing_command_says_nothing() {
    let missing = MacCommands {
        sysctl: "/nonexistent/sysctl".into(),
        vm_stat: "/nonexistent/vm_stat".into(),
        pmset: "/nonexistent/pmset".into(),
    };
    let source = SystemSource::macos_with(missing, Arch::Aarch64);
    let record = source.record();
    assert_eq!(record.memory_total_bytes, None);
    assert!(record.accelerators.is_empty());
    assert_eq!(source.sample(), Sample::default());
}
