// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! What a catalogue entry says about its weights besides where they come
//! from: the model they are a quantisation of, their format and
//! quantisation, the hash that names them, and for an embedding model the
//! text put before each kind of input.

use isonomic_inference_core::{Capability, WeightsId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::manifest::ModelEntry;

/// The format of a model's files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelFormat {
    /// What llama-server, transcribe.cpp and audio.cpp read.
    #[default]
    Gguf,
    /// Tensors only, no code: what image and video weights mostly come as.
    Safetensors,
}

impl ModelFormat {
    /// The file name ending an engine expects for the format.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Gguf => "gguf",
            Self::Safetensors => "safetensors",
        }
    }

    /// Whether `file_name` ends as this format's files do, in any case.
    pub fn names(self, file_name: &str) -> bool {
        let ending = format!(".{}", self.extension());
        let at = file_name.len().wrapping_sub(ending.len());
        file_name
            .get(at..)
            .is_some_and(|end| end.eq_ignore_ascii_case(&ending))
    }
}

impl ModelEntry {
    /// The id of these weights on every device; see [`weights_id`]. Two
    /// quantisations, or two formats, of one model are two models.
    pub fn weights_id(&self) -> WeightsId {
        let specs = self.specs();
        let files: Vec<&str> = specs.iter().map(|s| s.sha256_hex.as_str()).collect();
        weights_id(&files).expect("hashes are checked when the manifest is loaded")
    }

    /// [`weights_id`](Self::weights_id) as text.
    pub fn weights_hash(&self) -> String {
        self.weights_id().into()
    }
}

/// The id of a model made of files with these SHA-256 hashes, in order: the
/// hash itself for a model of one file; for a split model, the SHA-256 of
/// its files' hashes, one per line. `None` without a file, or when a hash
/// is not one.
pub fn weights_id(files: &[&str]) -> Option<WeightsId> {
    let mut ids = files.iter().map(|h| WeightsId::parse(h));
    let first = ids.next()?.ok()?;
    if files.len() == 1 {
        return Some(first);
    }
    let mut hasher = Sha256::new();
    for id in std::iter::once(Ok(first)).chain(ids) {
        hasher.update(id.ok()?.as_str().as_bytes());
        hasher.update(b"\n");
    }
    WeightsId::parse(&hex::encode(hasher.finalize())).ok()
}

/// What is wrong with these fields of an entry, if anything.
pub(crate) fn description_problem(entry: &ModelEntry) -> Option<&'static str> {
    if entry.family.as_deref().is_some_and(|f| f.trim().is_empty()) {
        return Some("the family is empty");
    }
    if entry
        .quantisation
        .as_deref()
        .is_some_and(|q| q.trim().is_empty())
    {
        return Some("the quantisation is empty");
    }
    if !entry.embed_prefixes.is_empty() && !entry.meta.supports(Capability::Embeddings) {
        return Some("embedding prefixes are for embedding models only");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Manifest;
    use isonomic_inference_core::{EmbedKind, EmbedPrefixes};

    #[test]
    fn every_builtin_entry_names_its_family_and_quantisation() {
        for entry in Manifest::builtin().entries() {
            let id = &entry.meta.id;
            let family = entry.family.as_deref().unwrap_or_else(|| panic!("{id}"));
            let quant = entry
                .quantisation
                .as_deref()
                .unwrap_or_else(|| panic!("{id}"));
            assert_eq!(entry.format, ModelFormat::Gguf);
            // The id is the family and the quantisation.
            assert!(id.as_str().starts_with(family), "{id}: {family}");
            assert!(
                entry
                    .file_name
                    .to_ascii_lowercase()
                    .contains(&quant.to_ascii_lowercase()),
                "{id}: {quant}"
            );
        }
    }

    #[test]
    fn quantisations_of_one_model_share_a_family() {
        let manifest = Manifest::builtin();
        let family = |id: &str| {
            let id = isonomic_inference_core::ModelRef::new(id);
            manifest.get(&id).unwrap().family.clone().unwrap()
        };
        assert_eq!(family("qwen3.5-4b-q4-k-m"), "qwen3.5-4b");
        assert_ne!(family("qwen3.5-4b-q4-k-m"), family("qwen3.5-9b-q4-k-m"));
    }

    #[test]
    fn embedding_models_that_need_prefixes_have_them() {
        let manifest = Manifest::builtin();
        let entry = manifest.default_embeddings().unwrap();
        assert_eq!(
            entry.embed_prefixes.for_kind(EmbedKind::Query),
            "search_query: "
        );
        assert_eq!(
            entry.embed_prefixes.for_kind(EmbedKind::Document),
            "search_document: "
        );
        let none = EmbedPrefixes::default();
        assert_eq!(none.for_kind(EmbedKind::Query), "");
        for entry in manifest.entries() {
            if !entry.embed_prefixes.is_empty() {
                assert!(entry.meta.supports(Capability::Embeddings));
            }
        }
    }

    #[test]
    fn speech_models_do_one_thing_and_are_proven() {
        let manifest = Manifest::builtin();
        let text: Vec<_> = manifest
            .with_capability(Capability::Transcription)
            .collect();
        let detection: Vec<_> = manifest
            .with_capability(Capability::SpeechDetection)
            .collect();
        assert_eq!((text.len(), detection.len()), (2, 1));
        for entry in text.iter().chain(&detection) {
            assert_eq!(entry.meta.capabilities.len(), 1, "{}", entry.meta.id);
            assert!(!entry.draft && entry.source_revision().is_some());
        }
        let caps = serde_json::to_string(&detection[0].meta.capabilities).unwrap();
        assert_eq!(caps, r#"["speech_detection"]"#);
        assert_eq!(Capability::SpeechDetection.as_str(), "speech_detection");
    }

    #[test]
    fn the_default_reranker_reranks_and_nothing_else_does() {
        let manifest = Manifest::builtin();
        let entry = manifest.default_rerank().unwrap();
        assert_eq!(entry.meta.capabilities, vec![Capability::Rerank]);
        assert!(!entry.draft);
        for entry in manifest.entries() {
            if entry.meta.supports(Capability::Rerank) {
                assert_eq!(entry.meta.capabilities.len(), 1, "{}", entry.meta.id);
            }
        }
        let json = r#"{"default_chat":"m","default_rerank":"m","models":[{"id":"m","name":"M",
            "file_name":"m.gguf","source_url":"https://example.invalid/m","sha256":"SHA",
            "size_bytes":1,"capabilities":["chat"],
            "license":{"name":"MIT","commercial_use":true,"url":"https://example.invalid"}}]}"#
            .replace("SHA", &"a".repeat(64));
        assert!(matches!(
            Manifest::from_json(&json),
            Err(crate::ManifestError::DefaultLacksCapability { .. })
        ));
        let prefixed = json.replace(
            r#""capabilities":["chat"]"#,
            r#""capabilities":["chat"],"embed_prefixes":{"query":"q: "}"#,
        );
        let prefixed = prefixed.replace(r#","default_rerank":"m""#, "");
        assert!(matches!(
            Manifest::from_json(&prefixed),
            Err(crate::ManifestError::Invalid { .. })
        ));
    }

    #[test]
    fn the_weights_hash_is_the_file_hash_or_a_hash_of_the_parts() {
        let manifest = Manifest::builtin();
        let entry = manifest.default_chat();
        assert!(entry.files.is_empty());
        assert_eq!(entry.weights_hash(), entry.sha256);
        let mut split = entry.clone();
        let part = |n: u8| crate::ModelFile {
            file_name: format!("m-0000{n}-of-00002.gguf"),
            source_url: "https://example.invalid/m".into(),
            sha256: format!("{n}").repeat(64),
            size_bytes: 1,
        };
        split.files = vec![part(1), part(2)];
        let hash = split.weights_hash();
        assert_eq!(hash.len(), 64);
        assert_ne!(hash, split.sha256);
        split.files.swap(0, 1);
        assert_ne!(split.weights_hash(), hash);
        assert_eq!(weights_id(&[]), None);
        assert_eq!(weights_id(&["ab"]), None);
        assert_eq!(weights_id(&[&entry.sha256, "ab"]), None);
    }

    #[test]
    fn every_builtin_model_has_its_own_id() {
        let manifest = Manifest::builtin();
        let ids: std::collections::HashSet<_> =
            manifest.entries().iter().map(|e| e.weights_id()).collect();
        assert_eq!(ids.len(), manifest.entries().len());
        let entry = manifest.default_chat();
        assert_eq!(manifest.by_weights(&entry.weights_id()), Some(entry));
        let other = WeightsId::parse(&"0".repeat(64)).unwrap();
        assert_eq!(manifest.by_weights(&other), None);
    }
}
