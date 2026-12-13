// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The estimate from metadata written the way GGUF files carry it, the
//! fallback rule, and the budget of a device.

use isonomic_inference_estimate::{
    read_metadata, Basis, Budget, Fit, FitEstimator, GgufError, GgufEstimator, LoadShape,
    MemoryKind, ModelLoad, Need, Reserve,
};
use isonomic_inference_probe::{
    Accelerator, AcceleratorKind, Cpu, DeviceClass, FixedRecord, Memory, Os,
};

const GIB: u64 = 1024 * 1024 * 1024;

/// A GGUF head under construction.
struct Head {
    pairs: Vec<u8>,
    count: u64,
}

impl Head {
    fn new() -> Self {
        Self {
            pairs: Vec::new(),
            count: 0,
        }
    }

    fn key(&mut self, key: &str, kind: u32) {
        self.pairs.extend((key.len() as u64).to_le_bytes());
        self.pairs.extend(key.as_bytes());
        self.pairs.extend(kind.to_le_bytes());
        self.count += 1;
    }

    fn string(mut self, key: &str, value: &str) -> Self {
        self.key(key, 8);
        self.pairs.extend((value.len() as u64).to_le_bytes());
        self.pairs.extend(value.as_bytes());
        self
    }

    fn u32(mut self, key: &str, value: u32) -> Self {
        self.key(key, 4);
        self.pairs.extend(value.to_le_bytes());
        self
    }

    fn f32(mut self, key: &str, value: f32) -> Self {
        self.key(key, 6);
        self.pairs.extend(value.to_le_bytes());
        self
    }

    fn i32s(mut self, key: &str, values: &[i32]) -> Self {
        self.key(key, 9);
        self.pairs.extend(5u32.to_le_bytes());
        self.pairs.extend((values.len() as u64).to_le_bytes());
        for v in values {
            self.pairs.extend(v.to_le_bytes());
        }
        self
    }

    fn strings(mut self, key: &str, values: &[&str]) -> Self {
        self.key(key, 9);
        self.pairs.extend(8u32.to_le_bytes());
        self.pairs.extend((values.len() as u64).to_le_bytes());
        for v in values {
            self.pairs.extend((v.len() as u64).to_le_bytes());
            self.pairs.extend(v.as_bytes());
        }
        self
    }

    fn bytes(&self) -> Vec<u8> {
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend(291u64.to_le_bytes());
        out.extend(self.count.to_le_bytes());
        out.extend(&self.pairs);
        // Tensor information follows; the reader never gets there.
        out.extend([0xAB; 64]);
        out
    }
}

/// A dense model: 32 layers, 4096 wide, 32 heads, 8 of them for the cache.
fn dense() -> Head {
    Head::new()
        .string("general.architecture", "llama")
        .string("general.name", "Test")
        .u32("llama.block_count", 32)
        .u32("llama.context_length", 131072)
        .u32("llama.embedding_length", 4096)
        .u32("llama.attention.head_count", 32)
        .u32("llama.attention.head_count_kv", 8)
        .f32("llama.rope.freq_base", 500000.0)
        .strings("tokenizer.ggml.tokens", &["a", "b", "c", "d"])
}

#[test]
fn metadata_is_read_and_other_values_skipped() {
    let meta = read_metadata(dense().bytes().as_slice()).unwrap();
    assert_eq!(meta.architecture, "llama");
    assert_eq!(meta.arch_number("block_count"), Some(32));
    assert_eq!(meta.arch_number("attention.head_count_kv"), Some(8));
    assert_eq!(meta.vocabulary, Some(4));
    assert_eq!(
        meta.arch_number("rope.freq_base"),
        None,
        "a float is not kept"
    );
}

#[test]
fn the_context_cache_of_a_dense_model() {
    let meta = read_metadata(dense().bytes().as_slice()).unwrap();
    let shape = LoadShape {
        file_bytes: 5 * GIB,
        context_tokens: Some(8192),
    };
    let need = Need::estimate(shape, &meta);
    assert_eq!(need.basis, Basis::Metadata);
    assert_eq!(need.weights, 5 * GIB);
    // 32 layers × 8 heads × (128 + 128) × 8192 tokens × 2 bytes.
    assert_eq!(need.context_cache, GIB);
    assert!(need.working > 256 * 1024 * 1024);
    assert_eq!(
        need.total(),
        need.weights + need.context_cache + need.working
    );

    // With no context asked for, the model's own is used: 16 times more.
    let own = Need::estimate(
        LoadShape {
            context_tokens: None,
            ..shape
        },
        &meta,
    );
    assert_eq!(own.context_cache, 16 * GIB);
}

#[test]
fn a_hybrid_model_caches_only_its_attending_layers() {
    let bytes = Head::new()
        .string("general.architecture", "qwen35")
        .u32("qwen35.block_count", 48)
        .u32("qwen35.embedding_length", 2048)
        .u32("qwen35.attention.head_count", 16)
        .u32("qwen35.attention.head_count_kv", 2)
        .u32("qwen35.attention.key_length", 256)
        .u32("qwen35.attention.value_length", 256)
        .u32("qwen35.full_attention_interval", 4)
        .bytes();
    let meta = read_metadata(bytes.as_slice()).unwrap();
    let need = Need::estimate(
        LoadShape {
            file_bytes: GIB,
            context_tokens: Some(4096),
        },
        &meta,
    );
    // 12 attending layers × 2 heads × 512 × 4096 × 2.
    assert_eq!(need.context_cache, 12 * 2 * 512 * 4096 * 2);
}

#[test]
fn per_layer_heads_are_summed() {
    let bytes = Head::new()
        .string("general.architecture", "mix")
        .u32("mix.block_count", 4)
        .u32("mix.embedding_length", 1024)
        .u32("mix.attention.head_count", 8)
        .i32s("mix.attention.head_count_kv", &[4, 0, 4, 0])
        .bytes();
    let meta = read_metadata(bytes.as_slice()).unwrap();
    let need = Need::estimate(
        LoadShape {
            file_bytes: GIB,
            context_tokens: Some(1000),
        },
        &meta,
    );
    assert_eq!(need.context_cache, 8 * (128 + 128) * 1000 * 2);
}

#[test]
fn missing_metadata_falls_back_to_the_label_rule() {
    let bytes = Head::new().string("general.architecture", "llama").bytes();
    let meta = read_metadata(bytes.as_slice()).unwrap();
    let need = Need::estimate(
        LoadShape {
            file_bytes: 10 * GIB,
            context_tokens: Some(4096),
        },
        &meta,
    );
    assert_eq!(need.basis, Basis::LabelRule);
    assert_eq!(need.total(), 12 * GIB + GIB / 2);
}

#[test]
fn files_that_are_not_gguf_or_break_a_limit_are_refused() {
    assert!(matches!(
        read_metadata(b"GGML....".as_slice()),
        Err(GgufError::NotGguf)
    ));
    let mut old = dense().bytes();
    old[4..8].copy_from_slice(&1u32.to_le_bytes());
    assert!(matches!(
        read_metadata(old.as_slice()),
        Err(GgufError::Version(1))
    ));

    // A string that claims to be longer than any limit allocates nothing.
    let mut huge = b"GGUF".to_vec();
    huge.extend(3u32.to_le_bytes());
    huge.extend(0u64.to_le_bytes());
    huge.extend(1u64.to_le_bytes());
    huge.extend(u64::MAX.to_le_bytes());
    assert!(matches!(
        read_metadata(huge.as_slice()),
        Err(GgufError::Limit(_))
    ));

    // Cut short in the middle of the pairs.
    let whole = dense().bytes();
    let cut = &whole[..60];
    assert!(matches!(read_metadata(cut), Err(GgufError::Io(_))));
}

#[test]
fn the_estimator_reads_the_first_file_and_counts_all() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("m-00001-of-00002.gguf");
    let second = dir.path().join("m-00002-of-00002.gguf");
    std::fs::write(&first, dense().bytes()).unwrap();
    std::fs::write(&second, vec![0u8; 1000]).unwrap();
    let size = std::fs::metadata(&first).unwrap().len() + 1000;

    let load = ModelLoad {
        files: vec![first.clone(), second.clone()],
        context_tokens: Some(8192),
    };
    let need = GgufEstimator.need(&load).unwrap();
    assert_eq!(need.basis, Basis::Metadata);
    assert_eq!(need.weights, size);

    // A file the estimate cannot read gets the label rule.
    std::fs::write(&first, b"not a model").unwrap();
    let need = GgufEstimator.need(&load).unwrap();
    assert_eq!(need.basis, Basis::LabelRule);

    // A file that is not there is an error.
    let missing = ModelLoad {
        files: vec![dir.path().join("gone.gguf")],
        context_tokens: None,
    };
    assert!(GgufEstimator.need(&missing).is_err());
}

fn record(
    total: Option<u64>,
    unified: Option<bool>,
    accelerators: Vec<Accelerator>,
) -> FixedRecord {
    FixedRecord {
        v: 1,
        os: Os {
            family: "linux".into(),
            version: String::new(),
        },
        arch: "x86_64".into(),
        class: DeviceClass::Desktop,
        hardware: String::new(),
        cpu: Cpu::default(),
        memory: Memory {
            total_bytes: total,
            unified,
        },
        accelerators,
    }
}

fn gpu(memory: Option<u64>) -> Accelerator {
    Accelerator {
        kind: AcceleratorKind::Cuda,
        name: "card".into(),
        memory_bytes: memory,
    }
}

#[test]
fn budgets_by_kind_of_memory() {
    let default = Reserve::default();
    // Unified: the reserve is the larger of 8 GiB and a quarter.
    let small = Budget::of(&record(Some(16 * GIB), Some(true), vec![]), &default).unwrap();
    assert_eq!(
        small,
        Budget {
            kind: MemoryKind::Unified,
            bytes: 8 * GIB
        }
    );
    let large = Budget::of(&record(Some(64 * GIB), Some(true), vec![]), &default).unwrap();
    assert_eq!(large.bytes, 48 * GIB);
    let dedicated = Reserve {
        dedicated: true,
        bytes: None,
    };
    let all = Budget::of(&record(Some(64 * GIB), Some(true), vec![]), &dedicated).unwrap();
    assert_eq!(all.bytes, 64 * GIB);

    // An accelerator's own memory, less 5 %.
    let card = Budget::of(
        &record(Some(64 * GIB), Some(false), vec![gpu(Some(20 * GIB))]),
        &default,
    )
    .unwrap();
    assert_eq!(
        card,
        Budget {
            kind: MemoryKind::Accelerator,
            bytes: 19 * GIB
        }
    );
    // Its memory unknown: no budget, rather than a guess.
    assert_eq!(
        Budget::of(
            &record(Some(64 * GIB), Some(false), vec![gpu(None)]),
            &default
        ),
        None
    );

    // No accelerator: system memory less the reserve.
    let cpu = Budget::of(&record(Some(32 * GIB), None, vec![]), &default).unwrap();
    assert_eq!(
        cpu,
        Budget {
            kind: MemoryKind::System,
            bytes: 24 * GIB
        }
    );
    assert_eq!(Budget::of(&record(None, None, vec![]), &default), None);
}

#[test]
fn a_need_fits_what_is_left() {
    let budget = Budget {
        kind: MemoryKind::Unified,
        bytes: 24 * GIB,
    };
    let need = Need::label_rule(10 * GIB);
    assert_eq!(
        budget.fit(&need, 0),
        Fit::Fits {
            need: 12 * GIB + GIB / 2,
            available: 24 * GIB
        }
    );
    assert_eq!(
        budget.fit(&need, 20 * GIB),
        Fit::NoFit {
            need: 12 * GIB + GIB / 2,
            available: 4 * GIB
        }
    );
}
