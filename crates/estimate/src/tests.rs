// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

use isonomic_probe::{
    Accelerator, AcceleratorApi, AcceleratorMemory, Arch, Os, ProbeRecord, Sample,
};

use crate::writer::{Gguf, W};
use crate::*;

const F32: u32 = 0;
const F16: u32 = 1;

/// A two-layer model: 64 wide, 4 heads, 2 of them for keys and values,
/// 100 tokens.
fn small() -> Gguf {
    let tokens: Vec<&str> = (0..100).map(|_| "t").collect();
    Gguf::default()
        .kv("general.architecture", W::Str("llama"))
        .kv("general.name", W::Str("Small"))
        .kv("llama.block_count", W::U32(2))
        .kv("llama.context_length", W::U32(1024))
        .kv("llama.embedding_length", W::U32(64))
        .kv("llama.attention.head_count", W::U32(4))
        .kv("llama.attention.head_count_kv", W::U32(2))
        .kv("llama.feed_forward_length", W::U32(128))
        .kv("llama.rope.freq_base", W::F32(10000.0))
        .kv("tokenizer.ggml.add_bos_token", W::Bool(true))
        .kv("tokenizer.ggml.tokens", W::Strs(&tokens))
        .tensor("token_embd.weight", &[64, 100], F32)
        .tensor("blk.0.attn_q.weight", &[64, 64], F16)
        .tensor("blk.1.attn_q.weight", &[64, 64], F16)
        .tensor("output.weight", &[64, 100], F16)
        .tensor("output_norm.weight", &[64], F32)
}

fn shape(g: &Gguf) -> ModelShape {
    let header = GgufHeader::read(&g.bytes()[..]).unwrap();
    ModelShape::from_headers(&[header]).unwrap()
}

const COMPUTE: u64 = 512 * 4 * (4 * 64 + 2 * 128) + 4 * 100 + FIXED_OVERHEAD_BYTES;

#[test]
fn the_header_is_read_without_keeping_the_vocabulary() {
    let header = GgufHeader::read(&small().bytes()[..]).unwrap();
    assert_eq!(header.version, 3);
    assert_eq!(header.get("general.name").unwrap().as_str(), Some("Small"));
    assert_eq!(
        header.get("tokenizer.ggml.tokens"),
        Some(&Value::Array(100))
    );
    assert_eq!(
        header.get("tokenizer.ggml.add_bos_token"),
        Some(&Value::Bool(true))
    );
    assert_eq!(header.tensors.len(), 5);
    assert_eq!(header.tensors[0].bytes, 64 * 100 * 4);
}

#[test]
fn a_file_that_is_not_a_good_header_is_refused() {
    assert!(matches!(
        GgufHeader::read(&b"GGML0000"[..]),
        Err(GgufError::NotGguf)
    ));
    assert!(matches!(
        GgufHeader::read(&b""[..]),
        Err(GgufError::NotGguf)
    ));
    let mut old = small().bytes();
    old[4] = 1;
    assert!(matches!(
        GgufHeader::read(&old[..]),
        Err(GgufError::Version(1))
    ));
    let bytes = small().bytes();
    for cut in [10, 30, bytes.len() - 3] {
        assert!(matches!(
            GgufHeader::read(&bytes[..cut]),
            Err(GgufError::Malformed(_))
        ));
    }
    // A string longer than the limit is refused before anything is
    // allocated for it.
    let mut huge = b"GGUF".to_vec();
    huge.extend(3u32.to_le_bytes());
    huge.extend(0u64.to_le_bytes());
    huge.extend(1u64.to_le_bytes());
    huge.extend(u64::MAX.to_le_bytes());
    assert!(matches!(
        GgufHeader::read(&huge[..]),
        Err(GgufError::Malformed(_))
    ));
    let unknown = Gguf::default().tensor("x", &[32], 4).bytes();
    assert!(matches!(
        GgufHeader::read(&unknown[..]),
        Err(GgufError::UnknownType { kind: 4, .. })
    ));
}

#[test]
fn the_shape_has_layers_their_cache_and_the_vocabulary() {
    let s = shape(&small());
    assert_eq!(s.architecture, "llama");
    assert_eq!(s.trained_context, Some(1024));
    assert_eq!(s.vocabulary, 100);
    assert_eq!(s.feed_forward_length, 128);
    assert_eq!(s.layer_bytes, vec![8192, 8192]);
    assert_eq!(s.input_bytes, 25_600);
    assert_eq!(s.output_bytes, 12_800 + 256);
    // 2 heads x (16 + 16) per token.
    assert_eq!(s.layer_cache, vec![LayerCache::Full { per_token: 64 }; 2]);
    let missing = Gguf::default().kv("general.architecture", W::Str("llama"));
    let header = GgufHeader::read(&missing.bytes()[..]).unwrap();
    assert!(ModelShape::from_headers(&[header]).is_err());
    assert!(ModelShape::from_headers(&[]).is_err());
}

#[test]
fn tied_embeddings_count_the_output_copy() {
    let g = Gguf::default()
        .kv("general.architecture", W::Str("llama"))
        .kv("llama.block_count", W::U32(1))
        .kv("llama.embedding_length", W::U32(64))
        .tensor("token_embd.weight", &[64, 50], F16);
    let s = shape(&g);
    assert_eq!(s.output_bytes, 64 * 50 * 2);
    assert_eq!(s.vocabulary, 50);
}

#[test]
fn an_encoder_keeps_no_cache_and_copies_no_table() {
    let g = Gguf::default()
        .kv("general.architecture", W::Str("bert"))
        .kv("bert.block_count", W::U32(2))
        .kv("bert.embedding_length", W::U32(64))
        .kv("bert.attention.head_count", W::U32(4))
        .kv("bert.attention.causal", W::Bool(false))
        .tensor("token_embd.weight", &[64, 50], F16)
        .tensor("blk.0.attn_q.weight", &[64, 64], F16)
        .tensor("cls.weight", &[64, 1], F32);
    let s = shape(&g);
    assert_eq!(s.layer_cache, vec![LayerCache::None; 2]);
    assert_eq!(s.output_bytes, 64 * 4);
    assert_eq!(s.file_weight_bytes(), 64 * 50 * 2 + 8192 + 64 * 4);
}

#[test]
fn a_scoring_model_copies_no_table_but_keeps_its_cache() {
    let base = || {
        Gguf::default()
            .kv("general.architecture", W::Str("qwen3"))
            .kv("qwen3.block_count", W::U32(1))
            .kv("qwen3.embedding_length", W::U32(64))
            .kv("qwen3.attention.head_count", W::U32(4))
            .tensor("token_embd.weight", &[64, 50], F16)
    };
    let pooled = shape(&base().kv("qwen3.pooling_type", W::U32(4)));
    assert_eq!(pooled.output_bytes, 0);
    assert_eq!(
        pooled.layer_cache,
        vec![LayerCache::Full { per_token: 128 }]
    );
    let head = shape(&base().tensor("cls.output.weight", &[64, 1], F32));
    assert_eq!(head.output_bytes, 64 * 4);
    // Without either, the tied table is copied for the output layer.
    assert_eq!(shape(&base()).output_bytes, 64 * 50 * 2);
}

#[test]
fn an_estimate_adds_weights_cache_and_scratch() {
    let s = shape(&small());
    let load = |offload| LoadShape {
        context: 1000,
        slots: 2,
        micro_batch: MICRO_BATCH,
        offload,
    };
    let cpu = estimate(&s, load(Offload::None));
    assert_eq!(cpu.weights_bytes, 25_600 + 2 * 8192 + 12_800 + 256);
    assert_eq!(cpu.cache_bytes, 2 * 64 * 1000 * 2);
    assert_eq!(cpu.compute_bytes, COMPUTE);
    assert_eq!(cpu.accelerator_bytes, 0);
    assert_eq!(cpu.system_bytes(), cpu.total_bytes());

    let one = estimate(&s, load(Offload::Layers(1)));
    assert_eq!(one.accelerator_bytes, 8192 + 64 * 1000 * 2 + COMPUTE);
    let all = estimate(&s, load(Offload::All));
    assert_eq!(
        all.accelerator_bytes,
        2 * 8192 + 2 * 64 * 1000 * 2 + COMPUTE + 13_056
    );
    // The embedding table stays in system memory.
    assert_eq!(all.system_bytes(), 25_600);
    // More layers than the model has is every repeating layer, without the
    // output layer.
    let every = estimate(&s, load(Offload::Layers(9)));
    assert_eq!(every, estimate(&s, load(Offload::Layers(2))));
    assert_eq!(every.accelerator_bytes, all.accelerator_bytes - 13_056);
}

#[test]
fn hybrid_and_windowed_layers_keep_less() {
    let g = Gguf::default()
        .kv("general.architecture", W::Str("hy"))
        .kv("hy.block_count", W::U32(4))
        .kv("hy.embedding_length", W::U32(64))
        .kv("hy.attention.head_count", W::U32(4))
        .kv("hy.attention.head_count_kv", W::U32(1))
        .kv("hy.full_attention_interval", W::U32(2))
        .kv("hy.ssm.inner_size", W::U32(8))
        .kv("hy.ssm.state_size", W::U32(4))
        .kv("hy.ssm.conv_kernel", W::U32(4))
        .kv("hy.ssm.group_count", W::U32(1));
    let s = shape(&g);
    // State: 3 x (8 + 2 x 4) + 4 x 8 cells of 4 bytes.
    let state = LayerCache::State {
        per_slot_bytes: (3 * 16 + 32) * 4,
    };
    let full = LayerCache::Full { per_token: 32 };
    assert_eq!(s.layer_cache, vec![state, full, state, full]);
    let e = estimate(
        &s,
        LoadShape {
            context: 100,
            slots: 2,
            micro_batch: MICRO_BATCH,
            offload: Offload::None,
        },
    );
    assert_eq!(e.cache_bytes, 2 * 2 * 320 + 2 * 32 * 100 * 2);

    let g = Gguf::default()
        .kv("general.architecture", W::Str("sw"))
        .kv("sw.block_count", W::U32(3))
        .kv("sw.embedding_length", W::U32(64))
        .kv("sw.attention.head_count", W::U32(4))
        .kv("sw.attention.head_count_kv", W::U32s(&[1, 0, 1]))
        .kv("sw.attention.sliding_window", W::U32(64))
        .kv(
            "sw.attention.sliding_window_pattern",
            W::Bools(&[true, false, false]),
        );
    let s = shape(&g);
    assert_eq!(
        s.layer_cache,
        vec![
            LayerCache::Window {
                per_token: 32,
                window: 64
            },
            LayerCache::None,
            LayerCache::Full { per_token: 32 },
        ]
    );
    let e = estimate(
        &s,
        LoadShape {
            context: 4096,
            slots: 1,
            micro_batch: MICRO_BATCH,
            offload: Offload::None,
        },
    );
    assert_eq!(e.cache_bytes, 32 * (64 + 512) * 2 + 32 * 4096 * 2);

    // A window with no pattern is priced as full attention.
    let g = Gguf::default()
        .kv("general.architecture", W::Str("sw"))
        .kv("sw.block_count", W::U32(1))
        .kv("sw.embedding_length", W::U32(64))
        .kv("sw.attention.head_count", W::U32(4))
        .kv("sw.attention.sliding_window", W::U32(64));
    assert_eq!(
        shape(&g).layer_cache,
        vec![LayerCache::Full { per_token: 128 }]
    );
}

#[test]
fn reading_a_whole_input_in_one_step_takes_more_scratch() {
    let s = shape(&small());
    let load = |micro_batch| LoadShape {
        context: 4096,
        slots: 1,
        micro_batch,
        offload: Offload::None,
    };
    let per_token = 4 * (4 * 64 + 2 * 128);
    let usual = estimate(&s, load(MICRO_BATCH));
    let whole = estimate(&s, load(4096));
    assert_eq!(
        whole.compute_bytes - usual.compute_bytes,
        (4096 - 512) * per_token
    );
    // A step is never longer than the context.
    assert_eq!(estimate(&s, load(100_000)), whole);
    let budget = Budget {
        accelerator_bytes: None,
        system_bytes: Some(usual.total_bytes()),
        unified: false,
    };
    assert_eq!(plan(&s, 4096, 1, budget).fits, Some(true));
    let fitted = plan_with_batch(&s, 4096, 1, 4096, budget);
    assert_eq!((fitted.estimate, fitted.fits), (whole, Some(false)));
}

#[test]
fn split_files_add_their_tensors() {
    let first = small();
    let second = Gguf::default().tensor("blk.1.ffn_up.weight", &[64, 64], F16);
    let headers = [first, second]
        .iter()
        .map(|g| GgufHeader::read(&g.bytes()[..]).unwrap())
        .collect::<Vec<_>>();
    let s = ModelShape::from_headers(&headers).unwrap();
    assert_eq!(s.layer_bytes, vec![8192, 2 * 8192]);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.gguf");
    std::fs::write(&path, small().bytes()).unwrap();
    assert_eq!(read_model(&[path]).unwrap(), shape(&small()));
    assert!(read_model(&[dir.path().join("missing.gguf")]).is_err());
}

fn mac(total: u64, available: u64) -> (ProbeRecord, Sample) {
    let record = ProbeRecord {
        os: Os::Macos,
        arch: Arch::Aarch64,
        memory_total_bytes: Some(total),
        accelerators: vec![Accelerator {
            api: AcceleratorApi::Metal,
            name: None,
            memory: AcceleratorMemory::Unified {
                working_set_limit_bytes: None,
            },
        }],
        ..ProbeRecord::default()
    };
    let sample = Sample {
        memory_available_bytes: Some(available),
        ..Sample::default()
    };
    (record, sample)
}

#[test]
fn budgets_follow_the_kind_of_memory() {
    let gib = 1u64 << 30;
    let (record, sample) = mac(16 * gib, 10 * gib);
    let b = Budget::from_probe(&record, &sample);
    assert!(b.unified);
    assert_eq!(b.accelerator_bytes, Some(16 * gib / 3 * 2));
    assert_eq!(b.system_bytes, Some(9 * gib));
    assert_eq!(default_working_set(64 * gib), 48 * gib);

    let gpu = ProbeRecord {
        os: Os::Linux,
        accelerators: vec![Accelerator {
            api: AcceleratorApi::Cuda,
            name: None,
            memory: AcceleratorMemory::Dedicated {
                total_bytes: Some(12 * gib),
            },
        }],
        memory_total_bytes: Some(32 * gib),
        ..ProbeRecord::default()
    };
    let b = Budget::from_probe(&gpu, &Sample::default());
    assert!(!b.unified);
    assert_eq!(b.accelerator_bytes, Some(12 * gib / 100 * 95));
    assert_eq!(b.system_bytes, Some(31 * gib));
    let free = Sample {
        accelerator_free_bytes: vec![Some(4 * gib)],
        ..Sample::default()
    };
    assert_eq!(
        Budget::from_probe(&gpu, &free).accelerator_bytes,
        Some(4 * gib / 100 * 95)
    );

    // A GPU that shares memory on Linux, or none, is not offloaded to.
    let mut shared = gpu.clone();
    shared.accelerators[0] = Accelerator {
        api: AcceleratorApi::Vulkan,
        name: None,
        memory: AcceleratorMemory::Unified {
            working_set_limit_bytes: None,
        },
    };
    assert_eq!(
        Budget::from_probe(&shared, &Sample::default()).accelerator_bytes,
        None
    );
    let nothing = Budget::from_probe(&ProbeRecord::default(), &Sample::default());
    assert_eq!(nothing.accelerator_bytes, None);
    assert_eq!(nothing.system_bytes, None);
}

#[test]
fn a_plan_puts_as_many_layers_on_the_accelerator_as_fit() {
    let s = shape(&small());
    let all = estimate(
        &s,
        LoadShape {
            context: 1000,
            slots: 1,
            micro_batch: MICRO_BATCH,
            offload: Offload::All,
        },
    );
    let budget = |accelerator, system| Budget {
        accelerator_bytes: accelerator,
        system_bytes: system,
        unified: false,
    };
    let p = plan(
        &s,
        1000,
        1,
        budget(Some(all.accelerator_bytes), Some(u64::MAX)),
    );
    assert_eq!(p.offload, Offload::All);
    assert_eq!(p.fits, Some(true));
    // One byte short of everything: every repeating layer, not the output.
    let p = plan(
        &s,
        1000,
        1,
        budget(Some(all.accelerator_bytes - 1), Some(u64::MAX)),
    );
    assert_eq!(p.offload, Offload::Layers(2));
    let one = 8192 + 64 * 1000 * 2 + COMPUTE;
    let p = plan(&s, 1000, 1, budget(Some(one), Some(u64::MAX)));
    assert_eq!(p.offload, Offload::Layers(1));
    let p = plan(&s, 1000, 1, budget(Some(one - 1), Some(1)));
    assert_eq!(p.offload, Offload::None);
    assert_eq!(p.fits, Some(false));
    let p = plan(&s, 1000, 1, budget(None, None));
    assert_eq!(p.offload, Offload::None);
    assert_eq!(p.fits, None);

    // Unified memory: the whole load must fit system memory too.
    let unified = Budget {
        accelerator_bytes: Some(u64::MAX),
        system_bytes: Some(all.total_bytes() - 1),
        unified: true,
    };
    let p = plan(&s, 1000, 1, unified);
    assert_eq!(p.offload, Offload::All);
    assert_eq!(p.fits, Some(false));
}
