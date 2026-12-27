// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The manifest of known models.
//!
//! The built-in packages live in `models.json` next to this crate's manifest,
//! with more in `models/*.json` (split to keep each file small), and are
//! compiled in. A built-in package holds only its own facts: where its file
//! comes from, its SHA-256, its size and how it is quantised. What it can
//! do, its licence, its maker and its one line belong to its model record
//! and are filled in from the catalogue ([`crate::model_catalogue`]). A
//! manifest read with [`Manifest::from_json`] spells every entry out in
//! full. An entry whose license does not allow commercial use is rejected
//! when the manifest is loaded.

use std::collections::{BTreeMap, HashSet};

use isonomic_inference_core::{Capability, EmbedPrefixes, ModelMetadata, ModelRef, WeightsId};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::describe::{description_problem, ModelFormat};
use crate::download::ModelSpec;
use crate::file_name::file_name_problem;
use crate::model_files::{files_problem, is_sha256_hex, ModelFile};
use crate::model_parts::{parts_problem, ModelPart};

/// Ceiling for the default chat model: it must fit the smallest hardware
/// profile's budget (up to 4 GB).
pub const DEFAULT_MODEL_MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;

pub(crate) const BUILTIN: &str = include_str!("../models.json");

/// The other built-in files: `models` lists only, no defaults.
pub(crate) const BUILTIN_MORE: [&str; 5] = [
    include_str!("../models/google.json"),
    include_str!("../models/mistral.json"),
    include_str!("../models/more.json"),
    include_str!("../models/qwen.json"),
    include_str!("../models/speech.json"),
];

/// One known model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelEntry {
    #[serde(flatten)]
    pub meta: ModelMetadata,
    /// File name under the models directory.
    pub file_name: String,
    /// Direct download URL.
    pub source_url: String,
    /// SHA-256 of the file, lowercase hex.
    pub sha256: String,
    /// True until the pinned hash has been confirmed against a real download.
    /// The hash is enforced either way; the flag only says how much the pin
    /// has been proven.
    #[serde(default)]
    pub draft: bool,
    /// Who publishes the weights, for a list row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    /// One line about the model, for a list row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// The least memory, in GB, of a machine it is recommended on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_ram_gb: Option<u32>,
    /// What it is good at: `tools`, `vision`, `code`, `reasoning`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// True when the model reasons before every answer and its chat
    /// template ignores the switch that turns reasoning off. A request with
    /// reasoning off would get reasoning only, and no text once the token
    /// limit is reached; the local provider refuses it instead
    /// (`LocalLlama::with_always_reasons`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub always_reasons: bool,
    /// Every file of a model whose weights are split, in order; empty for a
    /// model of one file. With files, `file_name`, `source_url` and
    /// `sha256` are those of the first file, the one the server loads, and
    /// the size is that of all of them (see [`crate::model_files`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<ModelFile>,
    /// Every part of a model made of different files, its own weights
    /// first; empty otherwise. See [`crate::model_parts`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<ModelPart>,
    /// The model these weights are one quantisation of, so a list can group
    /// them (`qwen3.5-4b`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    #[serde(default)]
    pub format: ModelFormat,
    /// How the weights are quantised, as the file name spells it (`Q4_K_M`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantisation: Option<String>,
    /// For an embedding model, text put before queries and documents.
    #[serde(default, skip_serializing_if = "EmbedPrefixes::is_empty")]
    pub embed_prefixes: EmbedPrefixes,
}

impl ModelEntry {
    /// What the downloader needs to fetch and verify this model's file, or
    /// for a split model its first file. A split model needs all of
    /// [`specs`](Self::specs).
    pub fn spec(&self) -> ModelSpec {
        match (self.files.first(), self.parts.first()) {
            (Some(first), _) => first.spec(),
            (None, Some(first)) => first.spec(),
            (None, None) => ModelSpec {
                file_name: self.file_name.clone(),
                url: self.source_url.clone(),
                sha256_hex: self.sha256.clone(),
                size_bytes: self.meta.size_bytes,
            },
        }
    }

    /// Every file of this model, the one the server loads first; one for a
    /// model of one file. For [`crate::ensure_model_files`].
    pub fn specs(&self) -> Vec<ModelSpec> {
        if !self.files.is_empty() {
            self.files.iter().map(ModelFile::spec).collect()
        } else if !self.parts.is_empty() {
            self.parts.iter().map(ModelPart::spec).collect()
        } else {
            vec![self.spec()]
        }
    }

    /// Each file's name for the engine, in the order of
    /// [`specs`](Self::specs), for a model of parts; `None` for the others,
    /// which the engine is given by their own names.
    pub fn link_names(&self) -> Option<Vec<String>> {
        (!self.parts.is_empty()).then(|| self.parts.iter().map(ModelPart::link_name).collect())
    }

    /// The revision the source URL is pinned to: the 40-character commit
    /// hash in a `…/resolve/<revision>/<file>` address. `None` when the
    /// address names a branch, a tag or nothing at all, so the file behind
    /// it may change.
    pub fn source_revision(&self) -> Option<&str> {
        pinned_revision(&self.source_url)
    }
}

/// The 40-character commit hash a `…/resolve/<revision>/<file>` address is
/// pinned to; `None` for a branch, a tag or no revision at all.
pub fn pinned_revision(url: &str) -> Option<&str> {
    let (_, rest) = url.split_once("/resolve/")?;
    let (revision, file) = rest.split_once('/')?;
    let is_commit = revision.len() == 40
        && revision
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    (is_commit && !file.is_empty()).then_some(revision)
}

#[derive(Debug, Deserialize)]
struct ManifestFile {
    default_chat: ModelRef,
    #[serde(default)]
    default_embeddings: Option<ModelRef>,
    #[serde(default)]
    default_rerank: Option<ModelRef>,
    /// The default chat model by the machine's memory in GB, as text keys.
    #[serde(default)]
    default_chat_by_ram: BTreeMap<String, ModelRef>,
    /// Entries as written, before any fields are filled in.
    models: Vec<Map<String, Value>>,
}

/// A further file of entries.
#[derive(Debug, Deserialize)]
struct MoreFile {
    models: Vec<Map<String, Value>>,
}

/// The list of known models and which ones are the defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    entries: Vec<ModelEntry>,
    default_chat: ModelRef,
    default_embeddings: Option<ModelRef>,
    default_rerank: Option<ModelRef>,
    /// (memory in GB, model), smallest memory first.
    default_chat_by_ram: Vec<(u32, ModelRef)>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ManifestError {
    #[error("manifest is not valid JSON: {0}")]
    Parse(String),
    #[error("model {0} is listed twice")]
    Duplicate(String),
    #[error("model {id}: {problem}")]
    Invalid { id: String, problem: String },
    #[error("model {0} has a license that does not allow commercial use")]
    NonCommercialLicense(String),
    #[error("default model {0} is not in the manifest")]
    UnknownDefault(String),
    #[error("default model {id} cannot do {capability}")]
    DefaultLacksCapability { id: String, capability: String },
}

impl Manifest {
    /// The manifest compiled into this crate: the built-in packages, filled
    /// in from their model records.
    pub fn builtin() -> Self {
        crate::model_catalogue::Catalogue::builtin().into_manifest()
    }

    /// Parse and validate a manifest.
    pub fn from_json(json: &str) -> Result<Self, ManifestError> {
        Self::from_parts(json, &[])
    }

    /// Parse and validate a manifest and further files of entries, which
    /// hold `models` only. An id listed twice anywhere is refused.
    pub fn from_parts(json: &str, more: &[&str]) -> Result<Self, ManifestError> {
        Self::from_parts_filled(json, more, |_| Ok(()))
    }

    /// As [`from_parts`](Self::from_parts), with `fill` adding fields to
    /// each entry as written before it is read. `fill` returns a problem
    /// with the entry, reported against its id.
    pub(crate) fn from_parts_filled(
        json: &str,
        more: &[&str],
        fill: impl Fn(&mut Map<String, Value>) -> Result<(), String>,
    ) -> Result<Self, ManifestError> {
        let parse = |e: serde_json::Error| ManifestError::Parse(e.to_string());
        let mut file: ManifestFile = serde_json::from_str(json).map_err(parse)?;
        for part in more {
            let extra: MoreFile = serde_json::from_str(part).map_err(parse)?;
            file.models.extend(extra.models);
        }
        let mut entries = Vec::with_capacity(file.models.len());
        let mut seen = HashSet::new();
        for mut written in file.models {
            let id = written
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            fill(&mut written).map_err(|problem| ManifestError::Invalid {
                id: id.clone(),
                problem,
            })?;
            let entry: ModelEntry =
                serde_json::from_value(Value::Object(written)).map_err(|e| {
                    ManifestError::Invalid {
                        id: id.clone(),
                        problem: e.to_string(),
                    }
                })?;
            validate(&entry)?;
            if !seen.insert(entry.meta.id.clone()) {
                return Err(ManifestError::Duplicate(entry.meta.id.to_string()));
            }
            entries.push(entry);
        }
        same_name_same_file(&entries)?;
        let mut by_ram = Vec::new();
        for (gb, id) in file.default_chat_by_ram {
            let gb = gb.parse::<u32>().map_err(|_| ManifestError::Invalid {
                id: id.to_string(),
                problem: format!("default_chat_by_ram key {gb:?} is not a whole number of GB"),
            })?;
            by_ram.push((gb, id));
        }
        by_ram.sort_by_key(|(gb, _)| *gb);
        let manifest = Self {
            entries,
            default_chat: file.default_chat,
            default_embeddings: file.default_embeddings,
            default_rerank: file.default_rerank,
            default_chat_by_ram: by_ram,
        };
        manifest.check_default(&manifest.default_chat, Capability::Chat)?;
        for (_, id) in &manifest.default_chat_by_ram {
            manifest.check_default(id, Capability::Chat)?;
        }
        if let Some(id) = &manifest.default_embeddings {
            manifest.check_default(id, Capability::Embeddings)?;
        }
        if let Some(id) = &manifest.default_rerank {
            manifest.check_default(id, Capability::Rerank)?;
        }
        Ok(manifest)
    }

    fn check_default(&self, id: &ModelRef, capability: Capability) -> Result<(), ManifestError> {
        let entry = self
            .get(id)
            .ok_or_else(|| ManifestError::UnknownDefault(id.to_string()))?;
        if !entry.meta.supports(capability) {
            return Err(ManifestError::DefaultLacksCapability {
                id: id.to_string(),
                capability: capability.as_str().to_string(),
            });
        }
        Ok(())
    }

    pub fn entries(&self) -> &[ModelEntry] {
        &self.entries
    }

    pub fn get(&self, id: &ModelRef) -> Option<&ModelEntry> {
        self.entries.iter().find(|e| &e.meta.id == id)
    }

    /// The entry whose weights have this id.
    pub fn by_weights(&self, id: &WeightsId) -> Option<&ModelEntry> {
        self.entries.iter().find(|e| &e.weights_id() == id)
    }

    /// Every model that can do `capability`.
    pub fn with_capability(&self, capability: Capability) -> impl Iterator<Item = &ModelEntry> {
        self.entries
            .iter()
            .filter(move |e| e.meta.supports(capability))
    }

    /// The default chat model.
    pub fn default_chat(&self) -> &ModelEntry {
        self.get(&self.default_chat)
            .expect("validated when the manifest was loaded")
    }

    /// The default chat model for a machine with `ram_gb` of memory: the
    /// entry for the largest memory at or below it, else
    /// [`default_chat`](Self::default_chat).
    pub fn default_chat_for_ram(&self, ram_gb: u32) -> &ModelEntry {
        self.default_chat_by_ram
            .iter()
            .rev()
            .find(|(gb, _)| *gb <= ram_gb)
            .and_then(|(_, id)| self.get(id))
            .unwrap_or_else(|| self.default_chat())
    }

    /// The default embedding model, if the manifest names one.
    pub fn default_embeddings(&self) -> Option<&ModelEntry> {
        self.default_embeddings.as_ref().and_then(|id| self.get(id))
    }

    /// The default reranking model, if the manifest names one.
    pub fn default_rerank(&self) -> Option<&ModelEntry> {
        self.default_rerank.as_ref().and_then(|id| self.get(id))
    }
}

/// Two entries are never the same weights, and a file name, in any case,
/// names one file: a directory of files under their own names (see
/// [`crate::ensure_model_files`]) holds one file under each name.
fn same_name_same_file(entries: &[ModelEntry]) -> Result<(), ManifestError> {
    let mut ids = HashSet::new();
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    for entry in entries {
        let id = entry.meta.id.to_string();
        if !ids.insert(entry.weights_id()) {
            return Err(ManifestError::Invalid {
                id,
                problem: "another entry is the same weights".into(),
            });
        }
        for spec in entry.specs() {
            let hash = spec.sha256_hex.to_ascii_lowercase();
            let known = names
                .entry(spec.file_name.to_ascii_lowercase())
                .or_insert_with(|| hash.clone());
            if *known != hash {
                return Err(ManifestError::Invalid {
                    id,
                    problem: format!("{:?} is another file's name", spec.file_name),
                });
            }
        }
    }
    Ok(())
}

fn validate(entry: &ModelEntry) -> Result<(), ManifestError> {
    let id = entry.meta.id.to_string();
    let invalid = |problem: &str| ManifestError::Invalid {
        id: id.clone(),
        problem: problem.to_string(),
    };
    if !entry.meta.license.commercial_use {
        return Err(ManifestError::NonCommercialLicense(id));
    }
    if entry.meta.license.name.trim().is_empty() {
        return Err(invalid("the license has no name"));
    }
    if !is_sha256_hex(&entry.sha256) {
        return Err(invalid("sha256 must be 64 lowercase hex characters"));
    }
    if !entry.source_url.starts_with("https://") {
        return Err(invalid("the source URL must use https"));
    }
    if entry.meta.size_bytes == 0 {
        return Err(invalid("the size is zero"));
    }
    if entry.meta.capabilities.is_empty() {
        return Err(invalid("no capabilities are listed"));
    }
    if let Some(problem) = file_name_problem(&entry.file_name) {
        return Err(invalid(problem));
    }
    if !entry.format.names(&entry.file_name) {
        return Err(invalid("the file name does not end as its format does"));
    }
    if entry.format != ModelFormat::Gguf && entry.parts.is_empty() {
        // The store gives a model of one file, or a split one, to its
        // engine under `.gguf` names; a part is given under its own ending.
        return Err(invalid("a model that is not GGUF is listed as parts"));
    }
    if !entry.files.is_empty() && !entry.parts.is_empty() {
        return Err(invalid("an entry has files or parts, not both"));
    }
    if let Some(problem) = files_problem(entry).or_else(|| parts_problem(entry)) {
        return Err(invalid(&problem));
    }
    if let Some(problem) = description_problem(entry) {
        return Err(invalid(problem));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(extra: &str, commercial: bool, sha: &str, url: &str) -> String {
        format!(
            r#"{{"default_chat":"m","models":[{{"id":"m","name":"M","file_name":"m.gguf",
            "source_url":"{url}","sha256":"{sha}","size_bytes":10,"context_length":null,
            "capabilities":["chat"],"license":{{"name":"MIT","commercial_use":{commercial},
            "url":"https://example.invalid/l"}}{extra}}}]}}"#
        )
    }

    fn good_sha() -> String {
        "a".repeat(64)
    }

    #[test]
    fn the_builtin_manifest_is_valid_and_records_every_license() {
        let manifest = Manifest::builtin();
        assert!(!manifest.entries().is_empty());
        for entry in manifest.entries() {
            assert!(entry.meta.license.commercial_use, "{}", entry.meta.id);
            assert!(!entry.meta.license.name.is_empty());
            assert!(entry.meta.license.url.starts_with("https://"));
            assert_eq!(entry.spec().sha256_hex.len(), 64);
            assert_eq!(entry.spec().size_bytes, entry.meta.size_bytes);
        }
    }

    #[test]
    fn the_defaults_exist_can_do_their_job_and_fit_the_smallest_profile() {
        let manifest = Manifest::builtin();
        let chat = manifest.default_chat();
        assert!(chat.meta.supports(Capability::Chat));
        assert!(chat.meta.size_bytes <= DEFAULT_MODEL_MAX_BYTES);
        let embed = manifest.default_embeddings().expect("an embedding default");
        assert!(embed.meta.supports(Capability::Embeddings));
        assert!(manifest.with_capability(Capability::Chat).count() >= 1);
        assert!(manifest.get(&ModelRef::new("no-such-model")).is_none());
    }

    #[test]
    fn a_license_without_commercial_use_is_rejected() {
        let json = one("", false, &good_sha(), "https://example.invalid/m.gguf");
        assert_eq!(
            Manifest::from_json(&json).unwrap_err(),
            ManifestError::NonCommercialLicense("m".to_string())
        );
    }

    #[test]
    fn a_bad_hash_or_a_plain_http_source_is_rejected() {
        let bad_hash = one("", true, "ABC", "https://example.invalid/m.gguf");
        assert!(matches!(
            Manifest::from_json(&bad_hash).unwrap_err(),
            ManifestError::Invalid { .. }
        ));
        let plain = one("", true, &good_sha(), "http://example.invalid/m.gguf");
        assert!(matches!(
            Manifest::from_json(&plain).unwrap_err(),
            ManifestError::Invalid { .. }
        ));
    }

    #[test]
    fn draft_defaults_to_false_and_is_read_when_present() {
        let plain = one("", true, &good_sha(), "https://example.invalid/m.gguf");
        assert!(!Manifest::from_json(&plain).unwrap().default_chat().draft);
        let draft = one(
            r#","draft":true"#,
            true,
            &good_sha(),
            "https://example.invalid/m.gguf",
        );
        assert!(Manifest::from_json(&draft).unwrap().default_chat().draft);
    }

    #[test]
    fn duplicates_and_unusable_defaults_are_rejected() {
        let entry = r#"{"id":"m","name":"M","file_name":"m.gguf",
            "source_url":"https://example.invalid/m.gguf","sha256":"SHA","size_bytes":10,
            "context_length":null,"capabilities":["embeddings"],
            "license":{"name":"MIT","commercial_use":true,"url":"https://example.invalid/l"}}"#
            .replace("SHA", &good_sha());
        let twice = format!(r#"{{"default_chat":"m","models":[{entry},{entry}]}}"#);
        assert_eq!(
            Manifest::from_json(&twice).unwrap_err(),
            ManifestError::Duplicate("m".to_string())
        );
        let wrong_job = format!(r#"{{"default_chat":"m","models":[{entry}]}}"#);
        assert!(matches!(
            Manifest::from_json(&wrong_job).unwrap_err(),
            ManifestError::DefaultLacksCapability { .. }
        ));
        let missing = format!(r#"{{"default_chat":"other","models":[{entry}]}}"#);
        assert_eq!(
            Manifest::from_json(&missing).unwrap_err(),
            ManifestError::UnknownDefault("other".to_string())
        );
        assert!(matches!(
            Manifest::from_json("not json").unwrap_err(),
            ManifestError::Parse(_)
        ));
    }

    #[test]
    fn the_builtin_catalogue_loads_every_file_with_its_row_fields() {
        let m = Manifest::builtin();
        let chat = m.with_capability(Capability::Chat).count();
        assert!(chat >= 27, "{chat} chat models");
        assert!(m
            .entries()
            .iter()
            .all(|e| e.publisher.is_some() && e.about.is_some()));
        assert!(m.entries().iter().all(|e| e.min_ram_gb.is_some()));
    }

    #[test]
    fn the_default_follows_memory_and_falls_back() {
        let m = Manifest::builtin();
        assert_eq!(m.default_chat_for_ram(4).meta.id, m.default_chat().meta.id);
        let at = |gb| m.default_chat_for_ram(gb).meta.id.to_string();
        assert_eq!(at(8), "qwen3.5-4b-q4-k-m");
        assert_eq!(at(12), "qwen3.5-4b-q4-k-m");
        assert_eq!(at(16), "qwen3.5-9b-q4-k-m");
        assert_eq!(at(128), "qwen3.6-35b-a3b-ud-q4-k-xl");
    }

    #[test]
    fn an_id_in_two_files_is_refused() {
        let base = one("", true, &good_sha(), "https://example.invalid/m.gguf");
        let models = &base[base.find(r#""models""#).unwrap()..];
        let more = format!("{{{models}");
        assert!(matches!(
            Manifest::from_parts(&base, &[&more]),
            Err(ManifestError::Duplicate(_))
        ));
    }
}
