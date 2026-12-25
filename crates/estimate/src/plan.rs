// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Fitting a load to a machine: the memory budget the probe allows, and the
//! most layers the accelerator can take within it.

use isonomic_probe::{AcceleratorApi, AcceleratorMemory, ProbeRecord, Sample};

use crate::estimate::{estimate, Estimate, LoadShape, Offload, MICRO_BATCH};
use crate::shape::ModelShape;

/// System memory left to everything else.
pub const SYSTEM_RESERVE_BYTES: u64 = 1 << 30;

/// The share of a separate GPU's free memory a load may take.
pub const ACCELERATOR_SHARE_PERCENT: u64 = 95;

/// The share of unified memory the GPU may hold when the system does not
/// report its limit: two thirds up to 36 GiB of memory, three quarters
/// above. An assumption until the probe reads the system's own figure.
pub fn default_working_set(total: u64) -> u64 {
    if total <= 36 << 30 {
        total / 3 * 2
    } else {
        total / 4 * 3
    }
}

/// How much memory a load may use on a machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    /// What the accelerator may hold. `None`: no accelerator is used.
    pub accelerator_bytes: Option<u64>,
    /// What system memory may hold. For unified memory, the whole load.
    pub system_bytes: Option<u64>,
    /// Memory is shared between the processor and the GPU.
    pub unified: bool,
}

impl Budget {
    /// The budget from the probe. Only Metal, CUDA and GPUs with their own
    /// memory are offloaded to; a GPU that shares system memory on Linux is
    /// not. System memory is what is available now, or else the total, less
    /// [`SYSTEM_RESERVE_BYTES`]; `None` where the probe knows neither.
    pub fn from_probe(record: &ProbeRecord, sample: &Sample) -> Self {
        let system = sample
            .memory_available_bytes
            .or(record.memory_total_bytes)
            .map(|m| m.saturating_sub(SYSTEM_RESERVE_BYTES));
        let accelerator = record.accelerator();
        match accelerator.map(|a| (a.api, a.memory)) {
            Some((
                AcceleratorApi::Metal,
                AcceleratorMemory::Unified {
                    working_set_limit_bytes,
                },
            )) => {
                let limit =
                    working_set_limit_bytes.or(record.memory_total_bytes.map(default_working_set));
                let total = record
                    .memory_total_bytes
                    .map(|t| t.saturating_sub(SYSTEM_RESERVE_BYTES));
                let accelerator = match (limit, total) {
                    (Some(l), Some(t)) => Some(l.min(t)),
                    (l, t) => l.or(t),
                };
                Budget {
                    accelerator_bytes: accelerator,
                    system_bytes: system,
                    unified: true,
                }
            }
            Some((
                AcceleratorApi::Cuda | AcceleratorApi::Vulkan,
                AcceleratorMemory::Dedicated { total_bytes },
            )) => {
                let free = sample
                    .accelerator_free_bytes
                    .first()
                    .copied()
                    .flatten()
                    .or(total_bytes);
                Budget {
                    accelerator_bytes: free.map(|f| f / 100 * ACCELERATOR_SHARE_PERCENT),
                    system_bytes: system,
                    unified: false,
                }
            }
            _ => Budget {
                accelerator_bytes: None,
                system_bytes: system,
                unified: false,
            },
        }
    }
}

/// A load fitted to a machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    pub offload: Offload,
    pub estimate: Estimate,
    /// Whether the load fits the budget; `None` where the budget is unknown.
    pub fits: Option<bool>,
}

/// The most layers on the accelerator that fit `budget`, and whether the
/// load fits at all. Every layer when it all fits; otherwise the largest
/// count whose accelerator part fits, the rest on the processor. With
/// unified memory the whole load must also fit system memory.
pub fn plan(model: &ModelShape, context: u32, slots: u32, budget: Budget) -> Plan {
    plan_with_batch(model, context, slots, MICRO_BATCH, budget)
}

/// [`plan`] for a launch that reads `micro_batch` tokens in one step, as an
/// embedding or reranking launch does with a whole input.
pub fn plan_with_batch(
    model: &ModelShape,
    context: u32,
    slots: u32,
    micro_batch: u32,
    budget: Budget,
) -> Plan {
    let at = |offload| {
        estimate(
            model,
            LoadShape {
                context,
                slots,
                micro_batch,
                offload,
            },
        )
    };
    let system_fits = |e: &Estimate| {
        let need = if budget.unified {
            e.total_bytes()
        } else {
            e.system_bytes()
        };
        budget.system_bytes.map(|b| need <= b)
    };
    let Some(accelerator) = budget.accelerator_bytes else {
        let e = at(Offload::None);
        return Plan {
            offload: Offload::None,
            estimate: e,
            fits: system_fits(&e),
        };
    };
    let all = at(Offload::All);
    if all.accelerator_bytes <= accelerator {
        return Plan {
            offload: Offload::All,
            estimate: all,
            fits: system_fits(&all),
        };
    }
    // The accelerator part grows with the layer count: search for the most.
    let (mut low, mut high) = (0u32, model.layers() as u32);
    while low < high {
        let mid = low + (high - low).div_ceil(2);
        if at(Offload::Layers(mid)).accelerator_bytes <= accelerator {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let offload = if low == 0 {
        Offload::None
    } else {
        Offload::Layers(low)
    };
    let e = at(offload);
    Plan {
        offload,
        estimate: e,
        fits: system_fits(&e),
    }
}
