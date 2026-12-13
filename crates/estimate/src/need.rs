// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The memory one load of a model needs: its weights, its context cache,
//! and the server's working buffers.

use crate::gguf::Metadata;

const GIB: u64 = 1024 * 1024 * 1024;
const MIB: u64 = 1024 * 1024;

/// Tokens the server processes at once (its default physical batch).
pub const MICRO_BATCH_TOKENS: u64 = 512;
/// Bytes per element of the context cache (16-bit, the server's default).
pub const CACHE_ELEMENT_BYTES: u64 = 2;
/// Memory the server takes whatever the model: its own code, the
/// accelerator's context, small buffers.
pub const FIXED_OVERHEAD_BYTES: u64 = 256 * MIB;

/// What is loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadShape {
    /// The bytes of every file of the model.
    pub file_bytes: u64,
    /// The context the server is started with, in tokens, shared by all
    /// its slots. `None`: the model's own trained context.
    pub context_tokens: Option<u64>,
}

/// How a figure was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basis {
    /// From the model file's metadata.
    Metadata,
    /// The metadata did not say enough: the file size plus a fifth plus
    /// half a GiB, the rule the engine labels models with.
    LabelRule,
}

/// The memory a load needs, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Need {
    pub weights: u64,
    /// The context cache for the whole context.
    pub context_cache: u64,
    /// Working buffers and fixed overhead.
    pub working: u64,
    pub basis: Basis,
}

impl Need {
    /// Everything together.
    pub fn total(&self) -> u64 {
        self.weights
            .saturating_add(self.context_cache)
            .saturating_add(self.working)
    }

    /// The label rule, for a model whose metadata is not known.
    pub fn label_rule(file_bytes: u64) -> Need {
        Need {
            weights: file_bytes,
            context_cache: 0,
            working: file_bytes / 5 + GIB / 2,
            basis: Basis::LabelRule,
        }
    }

    /// The need from a model's metadata; the label rule when the metadata
    /// lacks a value the estimate needs.
    pub fn estimate(shape: LoadShape, meta: &Metadata) -> Need {
        from_metadata(shape, meta).unwrap_or_else(|| Need::label_rule(shape.file_bytes))
    }
}

fn from_metadata(shape: LoadShape, meta: &Metadata) -> Option<Need> {
    if meta.architecture.is_empty() {
        return None;
    }
    let layers = meta.arch_number("block_count").filter(|&n| n > 0)?;
    let embedding = meta.arch_number("embedding_length").filter(|&n| n > 0)?;
    let heads = meta.arch_number("attention.head_count").filter(|&n| n > 0);
    let head_dim = heads.map(|h| embedding / h);
    let key_len = meta.arch_number("attention.key_length").or(head_dim)?;
    let value_len = meta.arch_number("attention.value_length").or(head_dim)?;
    let context = shape
        .context_tokens
        .or_else(|| meta.arch_number("context_length"))
        .filter(|&n| n > 0)?;

    // Context-cache heads per layer. A layer with none (a recurrent layer
    // of a hybrid model) holds no cache.
    let per_layer: Vec<u64> = match meta.arch_per_layer("attention.head_count_kv") {
        Some(values) if values.len() as u64 == layers => values.to_vec(),
        Some(_) => return None,
        None => {
            let kv_heads = meta.arch_number("attention.head_count_kv").or(heads)?;
            // A hybrid model whose every n-th layer attends.
            let attending = match meta.arch_number("full_attention_interval") {
                Some(n) if n > 0 => layers / n,
                _ => layers,
            };
            vec![kv_heads; attending as usize]
        }
    };
    let per_token: u64 = per_layer
        .iter()
        .map(|&h| h.saturating_mul(key_len.saturating_add(value_len)))
        .fold(0u64, u64::saturating_add);
    let context_cache = per_token
        .saturating_mul(context)
        .saturating_mul(CACHE_ELEMENT_BYTES);

    // Logits for one batch and the activations of one layer at a time.
    let vocabulary = meta.vocabulary.unwrap_or(0);
    let working = MICRO_BATCH_TOKENS
        .saturating_mul(vocabulary.saturating_add(embedding.saturating_mul(16)))
        .saturating_mul(4)
        .saturating_add(FIXED_OVERHEAD_BYTES);

    Some(Need {
        weights: shape.file_bytes,
        context_cache,
        working,
        basis: Basis::Metadata,
    })
}
