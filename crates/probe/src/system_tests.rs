// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::{Path, PathBuf};

use super::*;
use crate::{AcceleratorApi, AcceleratorMemory, DeviceForm, PowerSource, ThermalState};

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
    write(root, "sys/class/dmi/id/chassis_type", "10\n");
    write(root, "sys/class/dmi/id/product_name", "Test Book 14\n");
    let zone = "sys/class/thermal/thermal_zone0";
    write(root, &format!("{zone}/temp"), "82000\n");
    write(root, &format!("{zone}/trip_point_0_type"), "passive\n");
    write(root, &format!("{zone}/trip_point_0_temp"), "80000\n");
    write(root, &format!("{zone}/trip_point_1_type"), "critical\n");
    write(root, &format!("{zone}/trip_point_1_temp"), "100000\n");
    write(root, "sys/class/thermal/cooling_device0/type", "Fan\n");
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
    assert_eq!(sample.thermal, Some(ThermalState::Serious));
    assert_eq!(record.form, Some(DeviceForm::Laptop));
    assert_eq!(record.hardware_model.as_deref(), Some("Test Book 14"));
}

#[test]
fn free_memory_follows_the_order_of_the_accelerators() {
    let dir = tempfile::tempdir().unwrap();
    linux_tree(dir.path());
    let used = "sys/class/drm/card1/device/mem_info_vram_used";
    write(dir.path(), used, "1073741824\n");
    let source = SystemSource::linux_at(dir.path(), None);
    // NVIDIA without its tool, AMD, Intel: only AMD's driver says.
    assert_eq!(
        source.sample().accelerator_free_bytes,
        [None, Some(7 << 30), None]
    );
}

#[test]
fn a_silent_nvidia_tool_leaves_no_figure_on_the_wrong_gpu() {
    let dir = tempfile::tempdir().unwrap();
    linux_tree(dir.path());
    let used = "sys/class/drm/card1/device/mem_info_vram_used";
    write(dir.path(), used, "1073741824\n");
    let source = SystemSource::linux_at(dir.path(), Some("/nonexistent/tool".into()));
    assert!(source.sample().accelerator_free_bytes.is_empty());
}

#[test]
fn zones_that_only_notify_are_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let zone = "sys/class/thermal/thermal_zone0";
    write(dir.path(), &format!("{zone}/type"), "x86_pkg_temp\n");
    write(dir.path(), &format!("{zone}/temp"), "50000\n");
    write(
        dir.path(),
        &format!("{zone}/trip_point_0_type"),
        "passive\n",
    );
    write(dir.path(), &format!("{zone}/trip_point_0_temp"), "40000\n");
    let source = SystemSource::linux_at(dir.path(), None);
    assert_eq!(source.sample().thermal, None);
}

#[test]
fn the_battery_of_a_mouse_is_not_the_machines() {
    let dir = tempfile::tempdir().unwrap();
    let mouse = "sys/class/power_supply/hidpp_battery_0";
    write(dir.path(), &format!("{mouse}/type"), "Battery\n");
    write(dir.path(), &format!("{mouse}/scope"), "Device\n");
    let source = SystemSource::linux_at(dir.path(), None);
    assert_eq!(source.sample().power, None);
}

#[test]
fn a_board_without_firmware_tables_is_named_by_its_device_tree() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "sys/class/dmi/id/product_name",
        "Default string\n",
    );
    write(dir.path(), "proc/device-tree/model", "Test Board Model B\0");
    let record = SystemSource::linux_at(dir.path(), None).record();
    assert_eq!(record.hardware_model.as_deref(), Some("Test Board Model B"));
    assert_eq!(record.form, None);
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
        vec![Some(10_240 << 20), None, None]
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
printf 'hw.nperflevels: 2\\nhw.perflevel0.physicalcpu: 4\\nmachdep.cpu.brand_string: Apple M1\\nhw.model: MacBookAir10,1\\n'\n\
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
        "echo \"Now drawing from 'Battery Power'\"; echo ' -InternalBattery-0 (id=1) 80%;'",
    );
    let notifyutil = script(bin.path(), "notifyutil", "[ \"$1\" = -g ] && echo \"$2 1\"");
    let commands = MacCommands {
        sysctl,
        vm_stat,
        pmset,
        notifyutil,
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
    assert_eq!(sample.thermal, Some(ThermalState::Fair));
    assert_eq!(record.form, Some(DeviceForm::Laptop));
    assert_eq!(record.hardware_model.as_deref(), Some("MacBookAir10,1"));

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
        notifyutil: "/nonexistent/notifyutil".into(),
    };
    let source = SystemSource::macos_with(missing, Arch::Aarch64);
    let record = source.record();
    assert_eq!(record.memory_total_bytes, None);
    assert!(record.accelerators.is_empty());
    assert_eq!(source.sample(), Sample::default());
}
