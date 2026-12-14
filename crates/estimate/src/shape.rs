// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! What the estimate needs to know about a model, read from its header:
//! the weights of each layer, and what each layer keeps per token.

use crate::gguf::{GgufHeader, Value};

/// Why a header does not describe a model the estimate can price.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("model header: {0}")]
pub struct ShapeError(pub String);

/// What one repeating layer keeps while the model runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerCache {
    /// Attention over every token of the context: this many cache elements
    /// per token.
    Full { per_token: u64 },
    /// Attention over the last `window` tokens only.
    Window { per_token: u64, window: u64 },
    /// A fixed-size state per request slot, in bytes, whatever the context.
    State { per_slot_bytes: u64 },
    /// Nothing.
    None,
}

/// A model as the estimate sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelShape {
    pub architecture: String,
    /// The context the model was trained for, where the file says.
    pub trained_context: Option<u64>,
    pub embedding_length: u64,
    /// The widest feed-forward layer; 0 where the file does not say.
    pub feed_forward_length: u64,
    pub vocabulary: u64,
    /// Weight bytes of each repeating layer.
    pub layer_bytes: Vec<u64>,
    /// What each repeating layer keeps.
    pub layer_cache: Vec<LayerCache>,
    /// The token embedding table. The server keeps it in system memory.
    pub input_bytes: u64,
    /// The output layer and the other tensors outside the repeating layers.
    pub output_bytes: u64,
}

impl ModelShape {
    /// The shape of a model from the headers of all of its files, the first
    /// one first. Metadata is read from the first; tensors from all.
    pub fn from_headers(headers: &[GgufHeader]) -> Result<Self, ShapeError> {
        let first = headers
            .first()
            .ok_or_else(|| ShapeError("no file".into()))?;
        let meta = Meta { header: first };
        let arch = meta
            .str("general.architecture")
            .ok_or_else(|| ShapeError("no general.architecture".into()))?
            .to_string();
        let key = |k: &str| format!("{arch}.{k}");
        let layers =
            meta.u64(&key("block_count"))
                .filter(|&n| n > 0 && n <= 4096)
                .ok_or_else(|| ShapeError(format!("no {arch}.block_count")))? as usize;
        let embedding_length = meta
            .u64(&key("embedding_length"))
            .ok_or_else(|| ShapeError(format!("no {arch}.embedding_length")))?;

        let mut layer_bytes = vec![0u64; layers];
        let mut input_bytes = 0u64;
        let mut output_bytes = 0u64;
        let mut has_output = false;
        let mut output_rows = None;
        for tensor in headers.iter().flat_map(|h| &h.tensors) {
            let bytes = tensor.bytes;
            if let Some(layer) = layer_of(&tensor.name) {
                let slot = layer_bytes.get_mut(layer).ok_or_else(|| {
                    ShapeError(format!("tensor {} past the last layer", tensor.name))
                })?;
                *slot = slot.saturating_add(bytes);
            } else if tensor.name.starts_with("token_embd.") {
                input_bytes = input_bytes.saturating_add(bytes);
                if tensor.name == "token_embd.weight" {
                    output_rows = output_rows.or(tensor.dims.get(1).copied());
                }
            } else {
                if tensor.name == "output.weight" {
                    has_output = true;
                    output_rows = tensor.dims.get(1).copied();
                }
                output_bytes = output_bytes.saturating_add(bytes);
            }
        }
        // An encoder (an embedding or reranking model) reads its whole input
        // at once: it keeps no cache, and it has no output layer over the
        // vocabulary.
        let encoder = matches!(
            first.get(&key("attention.causal")),
            Some(Value::Bool(false))
        );
        // A model that gives vectors or scores (it declares a pooling, or
        // has a classifier head) has no output layer over the vocabulary.
        let scorer = encoder
            || first.get(&key("pooling_type")).is_some()
            || headers
                .iter()
                .flat_map(|h| &h.tensors)
                .any(|t| t.name.starts_with("cls."));
        // Tied embeddings: the server makes a copy of the input table for
        // the output layer.
        if !has_output && !scorer {
            output_bytes = output_bytes.saturating_add(input_bytes);
        }
        let vocabulary = match first.get("tokenizer.ggml.tokens") {
            Some(Value::Array(n)) => Some(*n),
            Some(Value::Numbers(v)) => Some(v.len() as u64),
            _ => None,
        }
        .or_else(|| meta.u64(&key("vocab_size")))
        .or(output_rows)
        .unwrap_or(0);

        let feed_forward_length = (0..layers)
            .filter_map(|i| meta.per_layer(&key("feed_forward_length"), i))
            .max()
            .unwrap_or(0);
        Ok(Self {
            trained_context: meta.u64(&key("context_length")),
            layer_cache: if encoder {
                vec![LayerCache::None; layers]
            } else {
                layer_caches(&meta, &arch, layers, embedding_length)
            },
            architecture: arch,
            embedding_length,
            feed_forward_length,
            vocabulary,
            layer_bytes,
            input_bytes,
            output_bytes,
        })
    }

    pub fn layers(&self) -> usize {
        self.layer_bytes.len()
    }

    /// Every weight byte in the files.
    pub fn file_weight_bytes(&self) -> u64 {
        self.layer_bytes
            .iter()
            .fold(self.input_bytes, |a, &b| a.saturating_add(b))
            .saturating_add(self.output_bytes)
    }
}

/// The layer a tensor named `blk.<n>.…` belongs to.
fn layer_of(name: &str) -> Option<usize> {
    let rest = name.strip_prefix("blk.")?;
    rest.split('.').next()?.parse().ok()
}

struct Meta<'a> {
    header: &'a GgufHeader,
}

impl Meta<'_> {
    fn u64(&self, key: &str) -> Option<u64> {
        self.header.get(key)?.as_u64()
    }

    fn str(&self, key: &str) -> Option<&str> {
        self.header.get(key)?.as_str()
    }

    /// A value given once for all layers or once per layer.
    fn per_layer(&self, key: &str, layer: usize) -> Option<u64> {
        match self.header.get(key)? {
            Value::Numbers(values) => {
                let v = *values.get(layer)?;
                (v >= 0.0 && v.fract() == 0.0).then_some(v as u64)
            }
            other => other.as_u64(),
        }
    }

    fn bool_per_layer(&self, key: &str, layer: usize) -> Option<bool> {
        match self.header.get(key)? {
            Value::Numbers(values) => values.get(layer).map(|&v| v != 0.0),
            _ => None,
        }
    }
}

/// What each layer keeps. Where the file names a sliding window but not
/// which layers use it, every layer is priced as full attention: an upper
/// bound.
fn layer_caches(meta: &Meta, arch: &str, layers: usize, embd: u64) -> Vec<LayerCache> {
    let key = |k: &str| format!("{arch}.{k}");
    let heads = meta.u64(&key("attention.head_count")).unwrap_or(0);
    let head_dim = |explicit: Option<u64>| explicit.or_else(|| embd.checked_div(heads));
    let key_len = head_dim(meta.u64(&key("attention.key_length"))).unwrap_or(0);
    let value_len = head_dim(meta.u64(&key("attention.value_length"))).unwrap_or(key_len);
    // Attention that caches one compressed vector per token.
    let compressed = meta
        .u64(&key("attention.kv_lora_rank"))
        .map(|rank| rank + meta.u64(&key("rope.dimension_count")).unwrap_or(0));
    let window = meta
        .u64(&key("attention.sliding_window"))
        .filter(|&w| w > 0);
    let pattern = meta.header.get(&key("attention.sliding_window_pattern"));
    let full_every = meta.u64(&key("full_attention_interval")).filter(|&n| n > 0);
    let state = recurrent_state_bytes(meta, arch);

    (0..layers)
        .map(|i| {
            if let Some(n) = full_every {
                if !(i as u64 + 1).is_multiple_of(n) {
                    return state.map_or(LayerCache::None, |b| LayerCache::State {
                        per_slot_bytes: b,
                    });
                }
            }
            let kv_heads = meta
                .per_layer(&key("attention.head_count_kv"), i)
                .unwrap_or(heads);
            if kv_heads == 0 {
                return state.map_or(LayerCache::None, |b| LayerCache::State {
                    per_slot_bytes: b,
                });
            }
            let per_token = compressed.unwrap_or(kv_heads * (key_len + value_len));
            let local = match (window, pattern) {
                (Some(_), Some(Value::Numbers(_))) => {
                    meta.bool_per_layer(&key("attention.sliding_window_pattern"), i)
                }
                // Every n-th layer attends to the whole context.
                (Some(_), Some(p)) => p
                    .as_u64()
                    .filter(|&n| n > 0)
                    .map(|n| !(i as u64 + 1).is_multiple_of(n)),
                _ => None,
            };
            match (local, window) {
                (Some(true), Some(window)) => LayerCache::Window { per_token, window },
                _ => LayerCache::Full { per_token },
            }
        })
        .collect()
}

/// Bytes of the state a recurrent layer keeps per slot: its convolution
/// window and its state matrix, in 32-bit floats.
fn recurrent_state_bytes(meta: &Meta, arch: &str) -> Option<u64> {
    let key = |k: &str| format!("{arch}.ssm.{k}");
    let inner = meta.u64(&key("inner_size"))?;
    let state = meta.u64(&key("state_size"))?;
    let conv = meta.u64(&key("conv_kernel")).unwrap_or(4).saturating_sub(1);
    let groups = meta.u64(&key("group_count")).unwrap_or(1);
    let conv_cells =
        conv.checked_mul(inner.checked_add(groups.checked_mul(state)?.checked_mul(2)?)?)?;
    let state_cells = state.checked_mul(inner)?;
    conv_cells.checked_add(state_cells)?.checked_mul(4)
}
