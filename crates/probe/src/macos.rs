// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Reading the record on macOS through `sysctl`.
//!
//! Not read yet, so reported as unknown: the power source and the thermal
//! state (they need system frameworks this crate does not link), the
//! processor load, and the memory the system lets the accelerator use.

use std::ffi::CString;

use crate::record::{
    Accelerator, AcceleratorKind, Cpu, DeviceClass, FixedRecord, LiveRecord, Memory, Os, Power,
    Thermal, RECORD_VERSION,
};

/// The fixed half of the record for this Mac.
pub fn fixed() -> FixedRecord {
    let model = sysctl_string("hw.model").unwrap_or_default();
    let apple_silicon = std::env::consts::ARCH == "aarch64";
    let levels = sysctl_u64("hw.nperflevels");
    let performance = sysctl_u64("hw.perflevel0.logicalcpu").map(|n| n as u32);
    let efficiency = match levels {
        Some(1) => Some(0),
        _ => sysctl_u64("hw.perflevel1.logicalcpu").map(|n| n as u32),
    };
    let accelerators = if apple_silicon {
        vec![Accelerator {
            kind: AcceleratorKind::Metal,
            name: sysctl_string("machdep.cpu.brand_string").unwrap_or_default(),
            memory_bytes: None,
        }]
    } else {
        Vec::new()
    };
    FixedRecord {
        v: RECORD_VERSION,
        os: Os {
            family: "macos".into(),
            version: sysctl_string("kern.osproductversion").unwrap_or_default(),
        },
        arch: std::env::consts::ARCH.into(),
        class: class_of(&model),
        hardware: model,
        cpu: Cpu {
            logical: sysctl_u64("hw.logicalcpu").map(|n| n as u32),
            performance_cores: performance,
            efficiency_cores: efficiency,
        },
        memory: Memory {
            total_bytes: sysctl_u64("hw.memsize"),
            unified: apple_silicon.then_some(true),
        },
        accelerators,
    }
}

/// The live half of the record for this Mac.
pub fn live() -> LiveRecord {
    // The share of memory the system counts as available, in percent.
    let free = match (
        sysctl_u64("kern.memorystatus_level"),
        sysctl_u64("hw.memsize"),
    ) {
        (Some(level), Some(total)) if level <= 100 => Some(total / 100 * level),
        _ => None,
    };
    LiveRecord {
        power: Power::Unknown,
        thermal: Thermal::Unknown,
        memory_free_bytes: free,
        load_percent: None,
    }
}

/// The class from the model identifier, where it says; newer identifiers
/// (`MacNN,N`) do not.
pub(crate) fn class_of(model: &str) -> DeviceClass {
    if model.starts_with("MacBook") {
        DeviceClass::Laptop
    } else if ["iMac", "Macmini", "MacPro"]
        .iter()
        .any(|p| model.starts_with(p))
    {
        DeviceClass::Desktop
    } else {
        DeviceClass::Unknown
    }
}

/// An integer value of 4 or 8 bytes.
fn sysctl_u64(name: &str) -> Option<u64> {
    let bytes = sysctl_bytes(name)?;
    match bytes.len() {
        4 => Some(u32::from_ne_bytes(bytes.try_into().ok()?) as u64),
        8 => Some(u64::from_ne_bytes(bytes.try_into().ok()?)),
        _ => None,
    }
}

fn sysctl_string(name: &str) -> Option<String> {
    let mut bytes = sysctl_bytes(name)?;
    while bytes.last() == Some(&0) {
        bytes.pop();
    }
    let text = String::from_utf8(bytes).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn sysctl_bytes(name: &str) -> Option<Vec<u8>> {
    let name = CString::new(name).ok()?;
    let mut len: libc::size_t = 0;
    // SAFETY: `name` is NUL-terminated; a null buffer asks for the size.
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || len == 0 || len > 4096 {
        return None;
    }
    let mut buffer = vec![0u8; len];
    // SAFETY: `buffer` has `len` writable bytes and `len` says so.
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            buffer.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return None;
    }
    buffer.truncate(len);
    Some(buffer)
}
