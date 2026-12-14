// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Placing a model on one of the person's devices: the memory kept for
//! the person's own programs there, and whether a plan fits what is left,
//! with the figures a refusal shows.

use isonomic_probe::{ProbeRecord, Sample};

use crate::plan::{Budget, Plan};

const GIB: u64 = 1 << 30;

/// What the person set at a device that runs models for their other
/// devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Reserve {
    /// The device does nothing else: no memory is kept for the person's
    /// own programs beyond the system's own reserve.
    pub dedicated: bool,
    /// Memory kept for the person's own programs. `None`: the larger of
    /// 8 GiB and a quarter of memory.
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

impl Budget {
    /// The budget a device offers its person's other devices: the probe's
    /// budget ([`Budget::from_probe`]), with system memory, and unified
    /// memory's share for the GPU, capped at the total less `reserve`.
    /// Unknown total memory leaves the probe's budget as it is.
    pub fn lending(record: &ProbeRecord, sample: &Sample, reserve: &Reserve) -> Budget {
        let mut budget = Budget::from_probe(record, sample);
        if let Some(total) = record.memory_total_bytes {
            let cap = total.saturating_sub(reserve.of(total));
            budget.system_bytes = Some(budget.system_bytes.map_or(cap, |s| s.min(cap)));
            if budget.unified {
                budget.accelerator_bytes = budget.accelerator_bytes.map(|a| a.min(cap));
            }
        }
        budget
    }

    /// This budget with `bytes` already taken by loaded models: from
    /// system memory, and from the accelerator's share too when memory is
    /// unified. A separate GPU's free memory is read live, so it already
    /// counts what is loaded there.
    pub fn less_in_use(mut self, bytes: u64) -> Budget {
        self.system_bytes = self.system_bytes.map(|s| s.saturating_sub(bytes));
        if self.unified {
            self.accelerator_bytes = self.accelerator_bytes.map(|a| a.saturating_sub(bytes));
        }
        self
    }
}

/// Whether a plan fits its budget, with the figures a refusal shows
/// ("needs 38 GB, 24 GB available").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    Fits {
        need: u64,
        available: u64,
    },
    NoFit {
        need: u64,
        available: u64,
    },
    /// The device does not say how much memory it has.
    Unknown {
        need: u64,
    },
}

impl Fit {
    /// The fit of `plan`, made for `budget` by [`crate::plan`]. The need is
    /// what system memory must hold: the whole load with unified memory,
    /// else the part not on the accelerator.
    pub fn of(plan: &Plan, budget: &Budget) -> Fit {
        let need = if budget.unified {
            plan.estimate.total_bytes()
        } else {
            plan.estimate.system_bytes()
        };
        match budget.system_bytes {
            None => Fit::Unknown { need },
            Some(available) if need <= available => Fit::Fits { need, available },
            Some(available) => Fit::NoFit { need, available },
        }
    }

    pub fn fits(&self) -> bool {
        matches!(self, Fit::Fits { .. })
    }
}
