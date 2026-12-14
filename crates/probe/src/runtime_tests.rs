// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{
    Accelerator, AcceleratorApi, AcceleratorMemory, FixedSource, ProbeRecord, Sample, Sampler,
};

const GIB: u64 = 1 << 30;

fn gpu(api: AcceleratorApi, name: Option<&str>, memory: AcceleratorMemory) -> Accelerator {
    Accelerator {
        api,
        name: name.map(str::to_string),
        memory,
    }
}

fn dedicated(bytes: Option<u64>) -> AcceleratorMemory {
    AcceleratorMemory::Dedicated { total_bytes: bytes }
}

#[test]
fn backend_names_map_to_interfaces() {
    assert_eq!(
        AcceleratorApi::from_backend("CUDA"),
        Some(AcceleratorApi::Cuda)
    );
    assert_eq!(
        AcceleratorApi::from_backend("MTL"),
        Some(AcceleratorApi::Metal)
    );
    assert_eq!(
        AcceleratorApi::from_backend("Vulkan"),
        Some(AcceleratorApi::Vulkan)
    );
    assert_eq!(AcceleratorApi::from_backend("CPU"), None);
}

#[test]
fn the_server_fills_an_unknown_memory_and_keeps_a_known_one() {
    let mut record = ProbeRecord {
        accelerators: vec![
            gpu(AcceleratorApi::Vulkan, Some("Radeon"), dedicated(None)),
            gpu(
                AcceleratorApi::Cuda,
                Some("RTX A"),
                dedicated(Some(24 * GIB)),
            ),
        ],
        ..ProbeRecord::default()
    };
    record.add_runtime_devices([
        (AcceleratorApi::Vulkan, "radeon", 16 * GIB),
        (AcceleratorApi::Cuda, "RTX A", 23 * GIB),
    ]);
    assert_eq!(record.accelerators[0].memory, dedicated(Some(16 * GIB)));
    assert_eq!(record.accelerators[1].memory, dedicated(Some(24 * GIB)));
    assert_eq!(record.accelerators.len(), 2);
}

#[test]
fn an_unnamed_match_takes_the_first_unknown_of_its_interface() {
    let mut record = ProbeRecord {
        accelerators: vec![
            gpu(AcceleratorApi::Cuda, None, dedicated(Some(8 * GIB))),
            gpu(AcceleratorApi::Cuda, None, dedicated(None)),
        ],
        ..ProbeRecord::default()
    };
    record.add_runtime_devices([(AcceleratorApi::Cuda, "GPU B", 12 * GIB)]);
    assert_eq!(record.accelerators[1].memory, dedicated(Some(12 * GIB)));
    assert_eq!(record.accelerators[1].name.as_deref(), Some("GPU B"));
    assert_eq!(record.accelerators[0].name, None);
}

#[test]
fn the_unified_share_fills_the_working_set_limit() {
    let mut record = ProbeRecord {
        accelerators: vec![gpu(
            AcceleratorApi::Metal,
            Some("Apple M"),
            AcceleratorMemory::Unified {
                working_set_limit_bytes: None,
            },
        )],
        ..ProbeRecord::default()
    };
    record.add_runtime_devices([(AcceleratorApi::Metal, "Apple M", 21 * GIB)]);
    assert_eq!(
        record.accelerators[0].memory,
        AcceleratorMemory::Unified {
            working_set_limit_bytes: Some(21 * GIB)
        }
    );
}

#[test]
fn a_device_the_probe_missed_is_added() {
    let mut record = ProbeRecord::default();
    record.add_runtime_devices([
        (AcceleratorApi::Cuda, "RTX B", 10 * GIB),
        (AcceleratorApi::Metal, "", 5 * GIB),
    ]);
    assert_eq!(
        record.accelerators,
        vec![
            gpu(
                AcceleratorApi::Cuda,
                Some("RTX B"),
                dedicated(Some(10 * GIB))
            ),
            gpu(
                AcceleratorApi::Metal,
                None,
                AcceleratorMemory::Unified {
                    working_set_limit_bytes: Some(5 * GIB)
                }
            ),
        ]
    );
}

#[test]
fn two_cards_of_one_name_stay_two() {
    let card = "NVIDIA RTX";
    // The probe found neither.
    let mut record = ProbeRecord::default();
    record.add_runtime_devices([
        (AcceleratorApi::Cuda, card, 24 * GIB),
        (AcceleratorApi::Cuda, card, 24 * GIB),
    ]);
    assert_eq!(record.accelerators.len(), 2);
    // The probe found both, without their memory.
    let mut record = ProbeRecord {
        accelerators: vec![
            gpu(AcceleratorApi::Cuda, Some(card), dedicated(None)),
            gpu(AcceleratorApi::Cuda, Some(card), dedicated(None)),
        ],
        ..ProbeRecord::default()
    };
    record.add_runtime_devices([
        (AcceleratorApi::Cuda, card, 24 * GIB),
        (AcceleratorApi::Cuda, card, 12 * GIB),
    ]);
    assert_eq!(record.accelerators[0].memory, dedicated(Some(24 * GIB)));
    assert_eq!(record.accelerators[1].memory, dedicated(Some(12 * GIB)));
}

#[test]
fn names_are_matched_before_the_fallback() {
    let mut record = ProbeRecord {
        accelerators: vec![
            gpu(AcceleratorApi::Cuda, Some("RTX 4090"), dedicated(None)),
            gpu(AcceleratorApi::Cuda, None, dedicated(None)),
        ],
        ..ProbeRecord::default()
    };
    record.add_runtime_devices([
        (AcceleratorApi::Cuda, "RTX 3060", 12 * GIB),
        (AcceleratorApi::Cuda, "RTX 4090", 24 * GIB),
    ]);
    assert_eq!(
        record.accelerators,
        vec![
            gpu(
                AcceleratorApi::Cuda,
                Some("RTX 4090"),
                dedicated(Some(24 * GIB))
            ),
            gpu(
                AcceleratorApi::Cuda,
                Some("RTX 3060"),
                dedicated(Some(12 * GIB))
            ),
        ]
    );
}

#[test]
fn a_named_entry_takes_a_left_over_device_of_its_interface() {
    // The probe and the server name one card differently.
    let mut record = ProbeRecord {
        accelerators: vec![gpu(AcceleratorApi::Vulkan, Some("card0"), dedicated(None))],
        ..ProbeRecord::default()
    };
    record.add_runtime_devices([(AcceleratorApi::Vulkan, "Radeon RX", 16 * GIB)]);
    assert_eq!(record.accelerators.len(), 1);
    assert_eq!(record.accelerators[0].memory, dedicated(Some(16 * GIB)));
    assert_eq!(record.accelerators[0].name.as_deref(), Some("card0"));
}

#[test]
fn the_sampler_hands_out_the_last_sample() {
    let sample = Sample {
        memory_available_bytes: Some(3 * GIB),
        ..Sample::default()
    };
    let sampler = Sampler::new(FixedSource::new(ProbeRecord::default(), sample.clone()));
    assert_eq!(sampler.latest(), None);
    assert_eq!(sampler.refresh(), sample);
    assert_eq!(sampler.latest(), Some(sample));
}
