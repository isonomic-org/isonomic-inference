// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The memory a device has for models, and whether a need fits it.

use isonomic_inference_probe::FixedRecord;

use crate::need::Need;

const GIB: u64 = 1024 * 1024 * 1024;

/// What the person set at this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Reserve {
    /// The device does nothing else: no memory is kept for the person's
    /// own programs.
    pub dedicated: bool,
    /// Memory kept for the person's own programs, in bytes. `None`: the
    /// larger of 8 GiB and a quarter of memory.
    pub bytes: Option<u64>,
}

impl Reserve {
    /// The bytes kept back from `total`.
    pub fn of(&self, total: u64) -> u64 {
        if self.dedicated {
            return 0;
        }
        self.bytes.unwrap_or_else(|| (8 * GIB).max(total / 4))
    }
}

/// Which memory models are placed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryKind {
    /// Memory the processor and the accelerator share.
    Unified,
    /// An accelerator's own memory.
    Accelerator,
    /// System memory, with no accelerator.
    System,
}

/// The memory a device has for models, before what is loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    pub kind: MemoryKind,
    pub bytes: u64,
}

/// Whether a need fits what is left of a budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    Fits {
        need: u64,
        available: u64,
    },
    /// "Needs 38 GB, 24 GB available."
    NoFit {
        need: u64,
        available: u64,
    },
}

impl Budget {
    /// The budget of the device `record` describes; `None` when the
    /// record does not give the memory it would be taken from.
    ///
    /// Unified memory: all of it less the reserve. An accelerator with its
    /// own memory: the largest one's memory less 5 %, kept for its driver.
    /// No accelerator: system memory less the reserve.
    pub fn of(record: &FixedRecord, reserve: &Reserve) -> Option<Budget> {
        let total = record.memory.total_bytes;
        if record.memory.unified == Some(true) {
            let total = total?;
            return Some(Budget {
                kind: MemoryKind::Unified,
                bytes: total.saturating_sub(reserve.of(total)),
            });
        }
        if !record.accelerators.is_empty() {
            let largest = record
                .accelerators
                .iter()
                .map(|a| a.memory_bytes)
                .collect::<Option<Vec<_>>>()?
                .into_iter()
                .max()?;
            return Some(Budget {
                kind: MemoryKind::Accelerator,
                bytes: largest - largest / 20,
            });
        }
        let total = total?;
        Some(Budget {
            kind: MemoryKind::System,
            bytes: total.saturating_sub(reserve.of(total)),
        })
    }

    /// Whether `need` fits with `in_use` bytes of this budget already taken.
    pub fn fit(&self, need: &Need, in_use: u64) -> Fit {
        let available = self.bytes.saturating_sub(in_use);
        let need = need.total();
        if need <= available {
            Fit::Fits { need, available }
        } else {
            Fit::NoFit { need, available }
        }
    }
}
