// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Embeddings of one kind of text, with the identity of what made them.
//!
//! An embedding model trained with prefixes ("search_query: ") finds less
//! when they are left out, and a search index has to know which model, and
//! which weights, made its vectors, so it can embed again when they change.

use isonomic_inference_core::{EmbedKind, EmbedPrefixes, EmbedRequest};

use super::LocalLlama;
use crate::provider::{GatewayError, InferenceProvider};

/// What made a set of vectors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddingIdentity {
    /// The model's id.
    pub model: String,
    /// The hash that names the model's weights, where the provider was
    /// given it (`LocalLlama::with_weights_hash`).
    pub weights_hash: Option<String>,
    /// The length of every vector; 0 when there were no inputs.
    pub dimension: usize,
}

/// Vectors in input order, and what made them.
#[derive(Debug, Clone, PartialEq)]
pub struct IdentifiedEmbeddings {
    pub identity: EmbeddingIdentity,
    pub vectors: Vec<Vec<f32>>,
}

impl LocalLlama {
    /// The prefixes put before each kind of input.
    pub fn embed_prefixes(&self) -> &EmbedPrefixes {
        &self.embed_prefixes
    }

    /// Put these prefixes before inputs of each kind (the catalogue entry's
    /// `embed_prefixes`). Plain [`embeddings`](InferenceProvider::embeddings)
    /// calls are sent as they are.
    pub fn with_embed_prefixes(mut self, prefixes: EmbedPrefixes) -> Self {
        self.embed_prefixes = prefixes;
        self
    }

    /// The hash that names the model's weights, if given.
    pub fn weights_hash(&self) -> Option<&str> {
        self.weights_hash.as_deref()
    }

    /// Name the model's weights (the catalogue entry's weights hash), so
    /// every set of vectors says which weights made it.
    pub fn with_weights_hash(mut self, hash: impl Into<String>) -> Self {
        self.weights_hash = Some(hash.into());
        self
    }

    /// Embed inputs of one kind: each gets the model's prefix for that
    /// kind, and the vectors come back with the model, its weights hash
    /// and their length.
    pub async fn embed_as(
        &self,
        kind: EmbedKind,
        input: Vec<String>,
    ) -> Result<IdentifiedEmbeddings, GatewayError> {
        let prefix = self.embed_prefixes.for_kind(kind);
        let input = input
            .into_iter()
            .map(|text| format!("{prefix}{text}"))
            .collect();
        let embeddings = self.embeddings(EmbedRequest { model: None, input }).await?;
        Ok(IdentifiedEmbeddings {
            identity: EmbeddingIdentity {
                model: self.model_name.clone(),
                weights_hash: self.weights_hash.clone(),
                dimension: embeddings.vectors.first().map_or(0, Vec::len),
            },
            vectors: embeddings.vectors,
        })
    }
}
