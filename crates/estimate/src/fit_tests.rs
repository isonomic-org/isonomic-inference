// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

use isonomic_probe::{Accelerator, AcceleratorApi, AcceleratorMemory, ProbeRecord, Sample};

use crate::{Budget, Estimate, Fit, Offload, Plan, Reserve, SYSTEM_RESERVE_BYTES};

const GIB: u64 = 1 << 30;

fn record(total: Option<u64>, accelerators: Vec<Accelerator>) -> ProbeRecord {
    ProbeRecord {
        memory_total_bytes: total,
        accelerators,
        ..ProbeRecord::default()
    }
}

fn metal() -> Accelerator {
    Accelerator {
        api: AcceleratorApi::Metal,
        name: None,
        memory: AcceleratorMemory::Unified {
            working_set_limit_bytes: None,
        },
    }
}

fn plan_of(weights: u64, accelerator: u64) -> Plan {
    Plan {
        offload: Offload::All,
        estimate: Estimate {
            weights_bytes: weights,
            cache_bytes: 0,
            compute_bytes: 0,
            accelerator_bytes: accelerator,
        },
        fits: None,
    }
}

#[test]
fn the_reserve_is_the_larger_of_8_gib_and_a_quarter_unless_set() {
    let default = Reserve::default();
    assert_eq!(default.of(16 * GIB), 8 * GIB);
    assert_eq!(default.of(64 * GIB), 16 * GIB);
    let set = Reserve {
        dedicated: false,
        bytes: Some(2 * GIB),
    };
    assert_eq!(set.of(64 * GIB), 2 * GIB);
    let dedicated = Reserve {
        dedicated: true,
        bytes: Some(2 * GIB),
    };
    assert_eq!(dedicated.of(64 * GIB), 0);
}

#[test]
fn a_lending_budget_keeps_the_reserve_on_system_and_unified_memory() {
    let mac = record(Some(64 * GIB), vec![metal()]);
    let idle = Sample {
        memory_available_bytes: Some(60 * GIB),
        ..Sample::default()
    };
    let budget = Budget::lending(&mac, &idle, &Reserve::default(), 0);
    assert_eq!(budget.system_bytes, Some(48 * GIB));
    // Three quarters of 64 GiB is 48 GiB, the same as the cap here.
    assert_eq!(budget.accelerator_bytes, Some(48 * GIB));
    assert!(budget.unified);

    let busy = Sample {
        memory_available_bytes: Some(20 * GIB),
        ..Sample::default()
    };
    let budget = Budget::lending(&mac, &busy, &Reserve::default(), 0);
    assert_eq!(budget.system_bytes, Some(20 * GIB - SYSTEM_RESERVE_BYTES));

    let dedicated = Reserve {
        dedicated: true,
        bytes: None,
    };
    let budget = Budget::lending(&mac, &idle, &dedicated, 0);
    assert_eq!(budget.system_bytes, Some(60 * GIB - SYSTEM_RESERVE_BYTES));
}

#[test]
fn unknown_memory_leaves_the_probes_budget() {
    let budget = Budget::lending(
        &record(None, vec![]),
        &Sample::default(),
        &Reserve::default(),
        0,
    );
    assert_eq!(budget.system_bytes, None);
    let fit = Fit::of(&plan_of(4 * GIB, 0), &budget);
    assert_eq!(fit, Fit::Unknown { need: 4 * GIB });
    assert!(!fit.fits());
}

#[test]
fn a_fit_reports_the_need_and_what_is_available() {
    let unified = Budget {
        accelerator_bytes: Some(24 * GIB),
        system_bytes: Some(24 * GIB),
        unified: true,
    };
    let plan = plan_of(38 * GIB, 38 * GIB);
    assert_eq!(
        Fit::of(&plan, &unified),
        Fit::NoFit {
            need: 38 * GIB,
            available: 24 * GIB
        }
    );
    // A separate GPU holds its part: system memory needs only the rest.
    let separate = Budget {
        unified: false,
        ..unified
    };
    let plan = plan_of(30 * GIB, 20 * GIB);
    assert_eq!(
        Fit::of(&plan, &separate),
        Fit::Fits {
            need: 10 * GIB,
            available: 24 * GIB
        }
    );
}

#[test]
fn loaded_models_count_once() {
    let mac = record(Some(64 * GIB), vec![metal()]);
    // 20 GiB loaded: the live figure already leaves it out.
    let sample = Sample {
        memory_available_bytes: Some(40 * GIB),
        ..Sample::default()
    };
    let budget = Budget::lending(&mac, &sample, &Reserve::default(), 20 * GIB);
    // 64 GiB less the 16 GiB reserve, less what is loaded.
    assert_eq!(budget.system_bytes, Some(28 * GIB));
    assert_eq!(budget.accelerator_bytes, Some(28 * GIB));

    let dedicated = Reserve {
        dedicated: true,
        bytes: None,
    };
    let budget = Budget::lending(&mac, &sample, &dedicated, 20 * GIB);
    // The live figure decides and is not lowered again.
    assert_eq!(budget.system_bytes, Some(40 * GIB - SYSTEM_RESERVE_BYTES));
    // The GPU's share is fixed: three quarters of 64 GiB, less what is loaded.
    assert_eq!(budget.accelerator_bytes, Some(28 * GIB));

    // A separate GPU's free memory is live: it is not lowered.
    let pc = record(
        Some(64 * GIB),
        vec![Accelerator {
            api: AcceleratorApi::Cuda,
            name: None,
            memory: AcceleratorMemory::Dedicated {
                total_bytes: Some(24 * GIB),
            },
        }],
    );
    let gpu_sample = Sample {
        memory_available_bytes: Some(40 * GIB),
        accelerator_free_bytes: vec![Some(10 * GIB)],
        ..Sample::default()
    };
    let budget = Budget::lending(&pc, &gpu_sample, &dedicated, 20 * GIB);
    assert_eq!(budget.accelerator_bytes, Some(10 * GIB / 100 * 95));
    assert!(!budget.unified);
}

#[test]
fn without_a_live_figure_the_total_less_what_is_loaded_decides() {
    let linux = record(Some(32 * GIB), vec![]);
    let dedicated = Reserve {
        dedicated: true,
        bytes: None,
    };
    let budget = Budget::lending(&linux, &Sample::default(), &dedicated, 4 * GIB);
    assert_eq!(
        budget.system_bytes,
        Some(32 * GIB - SYSTEM_RESERVE_BYTES - 4 * GIB)
    );
}
