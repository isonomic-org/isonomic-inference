// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Placing a model on one of the person's devices: the memory kept for
//! the person's own programs there, and whether a plan fits what is left,
//! with the figures a refusal shows.

use isonomic_probe::{ProbeRecord, Sample};

use crate::plan::{Budget, Plan, SYSTEM_RESERVE_BYTES};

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
    /// The budget a device offers its person's other devices, with
    /// `in_use` bytes of system memory already held by the models loaded
    /// there: with unified memory, all they hold; with a separate GPU,
    /// only the part not on the GPU (`Estimate::system_bytes`).
    ///
    /// System memory is the smaller of two figures, each where known: what
    /// is available now less [`SYSTEM_RESERVE_BYTES`] (a live figure, which
    /// already leaves out what is loaded), and the total less the larger of
    /// `reserve` and the system's reserve, less `in_use`. Unified memory's
    /// share for the GPU is fixed, so `in_use` comes off it too, and it is
    /// capped at the same total. A separate GPU's free memory is read live
    /// and is taken as [`Budget::from_probe`] gives it.
    pub fn lending(
        record: &ProbeRecord,
        sample: &Sample,
        reserve: &Reserve,
        in_use: u64,
    ) -> Budget {
        let mut budget = Budget::from_probe(record, sample);
        let live = sample
            .memory_available_bytes
            .map(|m| m.saturating_sub(SYSTEM_RESERVE_BYTES));
        let cap = record.memory_total_bytes.map(|t| {
            t.saturating_sub(reserve.of(t).max(SYSTEM_RESERVE_BYTES))
                .saturating_sub(in_use)
        });
        budget.system_bytes = match (live, cap) {
            (Some(l), Some(c)) => Some(l.min(c)),
            (l, c) => l.or(c),
        };
        if budget.unified {
            budget.accelerator_bytes = budget.accelerator_bytes.map(|a| {
                let a = a.saturating_sub(in_use);
                cap.map_or(a, |c| a.min(c))
            });
        }
        budget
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
