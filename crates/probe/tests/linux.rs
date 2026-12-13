// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The Linux probe against prepared trees: what it reads, and that what it
//! cannot read is unknown.

use std::path::Path;

use isonomic_inference_probe::{
    AcceleratorKind, CpuTimes, DeviceClass, LinuxProbe, Power, Sampler, Thermal,
};

fn put(root: &Path, relative: &str, text: &str) {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

const MEMINFO: &str =
    "MemTotal:       65536000 kB\nMemFree:         1000 kB\nMemAvailable:   32768000 kB\n";

/// A desktop with one NVIDIA and one AMD card, a hybrid Intel processor,
/// and no battery.
fn desktop(root: &Path) {
    put(root, "proc/meminfo", MEMINFO);
    put(
        root,
        "etc/os-release",
        "NAME=\"Ubuntu\"\nVERSION_ID=\"24.04\"\n",
    );
    put(root, "sys/class/dmi/id/product_name", "Tower 7\n");
    put(root, "sys/class/dmi/id/chassis_type", "3\n");
    put(root, "sys/devices/system/cpu/online", "0-23\n");
    put(root, "sys/devices/cpu_core/cpus", "0-15\n");
    put(root, "sys/devices/cpu_atom/cpus", "16-23\n");
    put(
        root,
        "proc/driver/nvidia/gpus/0000:01:00.0/information",
        "Model: \t\t NVIDIA GeForce RTX 4090\nIRQ:   140\n",
    );
    put(root, "sys/class/drm/card1/device/vendor", "0x1002\n");
    put(
        root,
        "sys/class/drm/card1/device/mem_info_vram_total",
        "17163091968\n",
    );
    put(root, "sys/class/drm/card1-DP-1/device/vendor", "0x1002\n");
    put(root, "sys/class/drm/card0/device/vendor", "0x10de\n");
    put(root, "sys/class/power_supply/AC/type", "Mains\n");
    put(root, "sys/class/power_supply/AC/online", "1\n");
}

#[test]
fn a_desktop_reports_what_its_files_say() {
    let dir = tempfile::tempdir().unwrap();
    desktop(dir.path());
    let record = LinuxProbe::at(dir.path(), "x86_64").fixed();

    assert_eq!(record.v, 1);
    assert_eq!(record.os.family, "linux");
    assert_eq!(record.os.version, "24.04");
    assert_eq!(record.arch, "x86_64");
    assert_eq!(record.class, DeviceClass::Desktop);
    assert_eq!(record.hardware, "Tower 7");
    assert_eq!(record.cpu.logical, Some(24));
    assert_eq!(record.cpu.performance_cores, Some(16));
    assert_eq!(record.cpu.efficiency_cores, Some(8));
    assert_eq!(record.memory.total_bytes, Some(65_536_000 * 1024));
    assert_eq!(record.memory.unified, Some(false));

    assert_eq!(record.accelerators.len(), 2);
    let nvidia = &record.accelerators[0];
    assert_eq!(nvidia.kind, AcceleratorKind::Cuda);
    assert_eq!(nvidia.name, "NVIDIA GeForce RTX 4090");
    assert_eq!(
        nvidia.memory_bytes, None,
        "unknown without the vendor library"
    );
    let amd = &record.accelerators[1];
    assert_eq!(amd.kind, AcceleratorKind::Vulkan);
    assert_eq!(amd.memory_bytes, Some(17_163_091_968));
}

#[test]
fn an_empty_tree_is_unknown_everywhere() {
    let dir = tempfile::tempdir().unwrap();
    let probe = LinuxProbe::at(dir.path(), "aarch64");
    let record = probe.fixed();
    assert_eq!(record.os.version, "");
    assert_eq!(record.class, DeviceClass::Unknown);
    assert_eq!(record.hardware, "");
    assert_eq!(record.cpu.logical, None);
    assert_eq!(record.cpu.performance_cores, None);
    assert_eq!(record.cpu.efficiency_cores, None);
    assert_eq!(record.memory.total_bytes, None);
    assert_eq!(record.memory.unified, None);
    assert!(record.accelerators.is_empty());

    let live = probe.live(None);
    // No supply at all: a machine without a battery runs on mains.
    assert_eq!(live.power, Power::Mains);
    assert_eq!(live.thermal, Thermal::Unknown);
    assert_eq!(live.memory_free_bytes, None);
    assert_eq!(live.load_percent, None);
}

#[test]
fn an_arm_processor_is_split_by_core_capacity() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root, "sys/devices/system/cpu/online", "0-7\n");
    for (cpu, capacity) in [(0, 446), (1, 446), (2, 446), (3, 446)].into_iter().chain([
        (4, 1024),
        (5, 1024),
        (6, 1024),
        (7, 1024),
    ]) {
        put(
            root,
            &format!("sys/devices/system/cpu/cpu{cpu}/cpu_capacity"),
            &format!("{capacity}\n"),
        );
    }
    put(root, "sys/devices/system/cpu/cpufreq/policy0/x", "");
    let cpu = LinuxProbe::at(root, "aarch64").fixed().cpu;
    assert_eq!(cpu.logical, Some(8));
    assert_eq!(cpu.performance_cores, Some(4));
    assert_eq!(cpu.efficiency_cores, Some(4));
}

#[test]
fn a_laptop_on_battery_and_on_mains() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root, "sys/class/power_supply/BAT0/type", "Battery\n");
    put(root, "sys/class/power_supply/BAT0/capacity", "57\n");
    put(root, "sys/class/power_supply/BAT0/status", "Discharging\n");
    put(root, "sys/class/power_supply/ADP1/type", "Mains\n");
    put(root, "sys/class/power_supply/ADP1/online", "0\n");
    let probe = LinuxProbe::at(root, "x86_64");
    assert_eq!(probe.fixed().class, DeviceClass::Laptop);
    assert_eq!(
        probe.live(None).power,
        Power::Battery {
            charge_percent: Some(57)
        }
    );

    put(root, "sys/class/power_supply/ADP1/online", "1\n");
    put(root, "sys/class/power_supply/BAT0/status", "Charging\n");
    assert_eq!(probe.live(None).power, Power::Mains);
}

#[test]
fn a_battery_alone_that_is_not_discharging_is_unknown_power() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root, "sys/class/power_supply/BAT0/type", "Battery\n");
    put(root, "sys/class/power_supply/BAT0/status", "Full\n");
    assert_eq!(
        LinuxProbe::at(root, "x86_64").live(None).power,
        Power::Unknown
    );
}

#[test]
fn load_is_the_use_between_two_samples() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root, "proc/meminfo", MEMINFO);
    // user nice system idle iowait irq softirq steal guest guest_nice
    put(
        root,
        "proc/stat",
        "cpu  100 0 100 700 100 0 0 0 0 0\ncpu0 1 2 3 4\n",
    );
    let sampler = Sampler::linux(LinuxProbe::at(root, "x86_64"));
    assert_eq!(sampler.latest(), None);

    let first = sampler.refresh();
    assert_eq!(
        first.load_percent, None,
        "the first sample has nothing to compare"
    );
    assert_eq!(first.memory_free_bytes, Some(32_768_000 * 1024));

    // 100 more ticks, 75 of them working.
    put(root, "proc/stat", "cpu  150 0 125 720 105 0 0 0 0 0\n");
    let second = sampler.refresh();
    assert_eq!(second.load_percent, Some(75));
    assert_eq!(sampler.latest(), Some(second));

    // A file that changes is not read again until the next refresh.
    put(root, "proc/meminfo", "MemAvailable: 1 kB\n");
    assert_eq!(
        sampler.latest().unwrap().memory_free_bytes,
        Some(32_768_000 * 1024)
    );
}

#[test]
fn counters_that_go_back_give_no_load() {
    let later = CpuTimes {
        busy: 10,
        total: 100,
    };
    let earlier = CpuTimes {
        busy: 20,
        total: 50,
    };
    assert_eq!(later.load_since(earlier), None);
    assert_eq!(later.load_since(later), None);
}

#[test]
fn the_model_server_fills_in_accelerator_memory() {
    let dir = tempfile::tempdir().unwrap();
    desktop(dir.path());
    let mut record = LinuxProbe::at(dir.path(), "x86_64").fixed();

    // By name, whatever backend the build uses.
    record.add_runtime_device(AcceleratorKind::Vulkan, "NVIDIA GeForce RTX 4090", 24 << 30);
    assert_eq!(record.accelerators[0].memory_bytes, Some(24 << 30));
    // A figure the probe read stays.
    record.add_runtime_device(AcceleratorKind::Vulkan, "", 1);
    assert_eq!(record.accelerators[1].memory_bytes, Some(17_163_091_968));
    assert_eq!(record.accelerators.len(), 3, "an unmatched device is added");
    assert_eq!(record.accelerators[2].memory_bytes, Some(1));
    assert_eq!(
        AcceleratorKind::from_backend("MTL"),
        Some(AcceleratorKind::Metal)
    );
    assert_eq!(AcceleratorKind::from_backend("SYCL"), None);
}
