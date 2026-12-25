// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The memory a load needs: weights, the per-token cache, and scratch for
//! one batch, with the part that goes to the accelerator.

use crate::ggml::CACHE_ELEMENT_BYTES;
use crate::shape::{LayerCache, ModelShape};

/// Tokens the server works through in one step of prompt reading. Its
/// default.
pub const MICRO_BATCH: u32 = 512;

/// Scratch the server keeps besides the per-batch buffers.
pub const FIXED_OVERHEAD_BYTES: u64 = 32 << 20;

/// How many of the repeating layers run on the accelerator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offload {
    /// None: the whole model on the processor.
    None,
    /// The last `n` repeating layers; the output layer stays on the
    /// processor.
    Layers(u32),
    /// Every layer and the output layer.
    All,
}

/// What a launch asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadShape {
    /// The context window of the launch (`-c`), shared by all its slots.
    pub context: u32,
    /// Request slots (`-np`).
    pub slots: u32,
    /// Tokens read in one step (`-ub`); [`MICRO_BATCH`] unless the launch
    /// says otherwise, as embedding and reranking launches do.
    pub micro_batch: u32,
    pub offload: Offload,
}

/// The memory a launch needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Estimate {
    /// The model's weights.
    pub weights_bytes: u64,
    /// The per-token cache and any per-slot state.
    pub cache_bytes: u64,
    /// Scratch for one batch and the server's own.
    pub compute_bytes: u64,
    /// The part of the three above that is held by the accelerator.
    pub accelerator_bytes: u64,
}

impl Estimate {
    /// Everything the launch needs, wherever it is held.
    pub fn total_bytes(&self) -> u64 {
        self.weights_bytes
            .saturating_add(self.cache_bytes)
            .saturating_add(self.compute_bytes)
    }

    /// The part held in system memory.
    pub fn system_bytes(&self) -> u64 {
        self.total_bytes().saturating_sub(self.accelerator_bytes)
    }
}

/// The estimate for `load` of `model`.
///
/// Weights: the file's tensors. Cache: for each layer, what it keeps per
/// token times the context (a windowed layer at most its window per slot
/// plus one batch), or its state per slot, at 16 bits per element. Compute:
/// one batch of activations and one row of logits in 32-bit floats, plus
/// [`FIXED_OVERHEAD_BYTES`]. With `Offload::Layers(n)` the last `n` layers'
/// weights and cache are on the accelerator, with the batch scratch; with
/// `Offload::All` the output layer too. The token embedding table stays in
/// system memory.
pub fn estimate(model: &ModelShape, load: LoadShape) -> Estimate {
    let layers = model.layers();
    let on_accelerator = match load.offload {
        Offload::None => 0,
        Offload::Layers(n) => (n as usize).min(layers),
        Offload::All => layers,
    };
    let first_offloaded = layers - on_accelerator;
    let context = u64::from(load.context.max(1));
    let slots = u64::from(load.slots.max(1));
    let batch = u64::from(load.micro_batch.max(1)).min(context);

    let mut cache = 0u64;
    let mut accelerator = 0u64;
    for (i, (&weights, cache_kind)) in model.layer_bytes.iter().zip(&model.layer_cache).enumerate()
    {
        let layer_cache = layer_cache_bytes(*cache_kind, context, slots, batch);
        cache = cache.saturating_add(layer_cache);
        if i >= first_offloaded {
            accelerator = accelerator
                .saturating_add(weights)
                .saturating_add(layer_cache);
        }
    }
    // One batch of activations (the residual stream and the feed-forward
    // layer's intermediates) and one row of logits, in 32-bit floats.
    let activations = model
        .embedding_length
        .saturating_mul(4)
        .saturating_add(model.feed_forward_length.saturating_mul(2));
    let compute = batch
        .saturating_mul(4)
        .saturating_mul(activations)
        .saturating_add(model.vocabulary.saturating_mul(4))
        .saturating_add(FIXED_OVERHEAD_BYTES);
    if on_accelerator > 0 {
        accelerator = accelerator.saturating_add(compute);
    }
    if load.offload == Offload::All {
        accelerator = accelerator.saturating_add(model.output_bytes);
    }
    Estimate {
        weights_bytes: model.file_weight_bytes(),
        cache_bytes: cache,
        compute_bytes: compute,
        accelerator_bytes: accelerator,
    }
}

fn layer_cache_bytes(kind: LayerCache, context: u64, slots: u64, batch: u64) -> u64 {
    match kind {
        LayerCache::Full { per_token } => per_token
            .saturating_mul(context)
            .saturating_mul(CACHE_ELEMENT_BYTES),
        LayerCache::Window { per_token, window } => {
            let cells = window
                .saturating_mul(slots)
                .saturating_add(batch)
                .min(context);
            per_token
                .saturating_mul(cells)
                .saturating_mul(CACHE_ELEMENT_BYTES)
        }
        LayerCache::State { per_slot_bytes } => per_slot_bytes.saturating_mul(slots),
        LayerCache::None => 0,
    }
}
