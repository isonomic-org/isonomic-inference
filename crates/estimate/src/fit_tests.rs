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
    let budget = Budget::lending(&mac, &idle, &Reserve::default());
    assert_eq!(budget.system_bytes, Some(48 * GIB));
    // Three quarters of 64 GiB is 48 GiB, the same as the cap here.
    assert_eq!(budget.accelerator_bytes, Some(48 * GIB));
    assert!(budget.unified);

    let busy = Sample {
        memory_available_bytes: Some(20 * GIB),
        ..Sample::default()
    };
    let budget = Budget::lending(&mac, &busy, &Reserve::default());
    assert_eq!(budget.system_bytes, Some(20 * GIB - SYSTEM_RESERVE_BYTES));

    let dedicated = Reserve {
        dedicated: true,
        bytes: None,
    };
    let budget = Budget::lending(&mac, &idle, &dedicated);
    assert_eq!(budget.system_bytes, Some(60 * GIB - SYSTEM_RESERVE_BYTES));
}

#[test]
fn unknown_memory_leaves_the_probes_budget() {
    let budget = Budget::lending(
        &record(None, vec![]),
        &Sample::default(),
        &Reserve::default(),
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
fn memory_in_use_comes_off_the_budget() {
    let unified = Budget {
        accelerator_bytes: Some(24 * GIB),
        system_bytes: Some(30 * GIB),
        unified: true,
    };
    let less = unified.less_in_use(10 * GIB);
    assert_eq!(less.system_bytes, Some(20 * GIB));
    assert_eq!(less.accelerator_bytes, Some(14 * GIB));
    let separate = Budget {
        unified: false,
        ..unified
    }
    .less_in_use(10 * GIB);
    assert_eq!(separate.accelerator_bytes, Some(24 * GIB));
    assert_eq!(separate.system_bytes, Some(20 * GIB));
}
