// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! One package with everything the catalogue knows about it, and the flat
//! record an engine sends to apps.

use isonomic_inference_core::Capability;
use serde::{Deserialize, Serialize};

use super::{Ability, Catalogue, Engine, Family, Kind, Licence, Links, Maker, Medium, ModelRecord};
use crate::manifest::ModelEntry;

/// A manifest entry joined to its model, maker, family, licence and engine.
#[derive(Debug, Clone, Copy)]
pub struct Package<'a> {
    pub entry: &'a ModelEntry,
    pub model: &'a ModelRecord,
    pub maker: &'a Maker,
    pub family: &'a Family,
    pub licence: &'a Licence,
    pub engine: &'a Engine,
}

impl<'a> Package<'a> {
    pub(super) fn new(catalogue: &'a Catalogue, entry: &'a ModelEntry) -> Option<Self> {
        let model = catalogue.model_of(entry)?;
        Some(Self {
            entry,
            model,
            maker: catalogue.maker(&model.maker)?,
            family: catalogue.family(&model.family)?,
            licence: catalogue.licence(&model.licence)?,
            engine: catalogue.engine(&model.engine)?,
        })
    }

    /// True once our engine has loaded it and had an answer: the entry is
    /// not a draft.
    pub fn proven(&self) -> bool {
        !self.entry.draft
    }

    /// True when an app may offer it: proven, and its engine is ready.
    pub fn usable(&self) -> bool {
        self.proven() && self.engine.ready
    }

    /// Who put these files on Hugging Face, when it is not the account of
    /// the model card (a quantised copy by someone else, such as
    /// `unsloth`). `None` when the maker published them.
    pub fn published_by(&self) -> Option<&'a str> {
        let source = hugging_face_owner(&self.entry.source_url)?;
        match hugging_face_owner(&self.model.links.model_card) {
            Some(card) if card.eq_ignore_ascii_case(source) => None,
            _ => Some(source),
        }
    }

    /// The flat record for an engine to send.
    pub fn record(&self) -> CatalogueRecord {
        let entry = self.entry;
        let model = self.model;
        CatalogueRecord {
            id: entry.meta.id.to_string(),
            model: model.id.clone(),
            name: model.name.clone(),
            kind: model.kind(),
            jobs: model.jobs.clone(),
            accepts: model.accepts(),
            makes: model.makes(),
            about: model.about.clone(),
            maker: self.maker.clone(),
            family: FamilyRef {
                id: self.family.id.clone(),
                name: self.family.name.clone(),
            },
            links: model.links.clone(),
            licence: self.licence.clone(),
            released: model.released.clone(),
            parameters: model.parameters,
            languages: model.languages.clone(),
            abilities: model.abilities.clone(),
            engine: self.engine.id.clone(),
            quantisation: entry.quantisation.clone(),
            download_bytes: entry.meta.size_bytes,
            min_ram_gb: entry.min_ram_gb,
            proven: self.proven(),
            usable: self.usable(),
            published_by: self.published_by().map(str::to_string),
        }
    }
}

/// A family's id and name, inside a record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FamilyRef {
    pub id: String,
    pub name: String,
}

/// Everything about one package, flat, for apps. Fields that are not known
/// are left out, never guessed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogueRecord {
    /// The package id, the manifest entry's id (`qwen3.5-4b-q4-k-m`).
    pub id: String,
    /// The model it is a package of (`qwen3.5-4b`).
    pub model: String,
    /// The model's name, without the quantisation.
    pub name: String,
    pub kind: Kind,
    pub jobs: Vec<Capability>,
    pub accepts: Vec<Medium>,
    pub makes: Vec<Medium>,
    pub about: String,
    pub maker: Maker,
    pub family: FamilyRef,
    pub links: Links,
    pub licence: Licence,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameters: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub languages: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub abilities: Vec<Ability>,
    pub engine: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantisation: Option<String>,
    /// All of its files together.
    pub download_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_ram_gb: Option<u32>,
    pub proven: bool,
    /// An app may offer it: proven, and its engine is ready. A record from
    /// an engine older than the field reads as not usable.
    #[serde(default)]
    pub usable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_by: Option<String>,
}

/// The account in a `https://huggingface.co/<account>/<repo>…` address.
fn hugging_face_owner(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://huggingface.co/")?;
    let (owner, repo) = rest.split_once('/')?;
    (!owner.is_empty() && !repo.is_empty()).then_some(owner)
}

#[cfg(test)]
mod tests {
    use super::hugging_face_owner;

    #[test]
    fn the_owner_is_read_only_from_a_hugging_face_repository_address() {
        let url = "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/abc/x.gguf";
        assert_eq!(hugging_face_owner(url), Some("unsloth"));
        assert_eq!(
            hugging_face_owner("https://huggingface.co/Qwen/Qwen3.5-4B"),
            Some("Qwen")
        );
        assert_eq!(hugging_face_owner("https://huggingface.co/Qwen"), None);
        assert_eq!(
            hugging_face_owner("https://github.com/snakers4/silero-vad"),
            None
        );
    }
}
