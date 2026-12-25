// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The catalogue: who made each model, what it is, where to read about it
//! and what one may do with it.
//!
//! Spec: docs/spec-catalogue.md. The data lives in `catalogue/` next to this
//! crate's manifest and is compiled in: makers, families, licences, engines,
//! and one record for each model, split by kind under `catalogue/models/`.
//! A model is described once; the manifest's entries are its packages (one
//! quantisation each), found through the entry's `family`, which names the
//! model. Every link between the parts is checked when the catalogue is
//! loaded, so an unknown maker, family, licence or engine is refused.

mod record;
#[cfg(test)]
mod tests;
mod types;

use std::collections::HashSet;

use crate::manifest::{Manifest, ModelEntry};
use isonomic_inference_core::ModelRef;
use serde::Deserialize;

pub use record::{CatalogueRecord, FamilyRef, Package};
pub use types::{
    hugging_face_task, job_media, kind_of, Ability, Commercial, Engine, Family, Kind, Licence,
    Links, Logo, LogoPermission, Maker, Medium, ModelRecord,
};

/// The longest a model's one line may be, in characters.
pub const MAX_ABOUT_CHARS: usize = 80;

const MAKERS: &str = include_str!("../../catalogue/makers.json");
const FAMILIES: &str = include_str!("../../catalogue/families.json");
const LICENCES: &str = include_str!("../../catalogue/licences.json");
const ENGINES: &str = include_str!("../../catalogue/engines.json");
const MODELS: [&str; 3] = [
    include_str!("../../catalogue/models/text.json"),
    include_str!("../../catalogue/models/search.json"),
    include_str!("../../catalogue/models/speech.json"),
];

/// Why the catalogue was refused.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CatalogueError {
    #[error("catalogue file is not valid JSON: {0}")]
    Parse(String),
    #[error("{thing} {id} is listed twice")]
    Duplicate { thing: &'static str, id: String },
    #[error("{thing} {id} names {field} {value}, which is not in the catalogue")]
    Unknown {
        thing: &'static str,
        id: String,
        field: &'static str,
        value: String,
    },
    #[error("{thing} {id}: {problem}")]
    Invalid {
        thing: &'static str,
        id: String,
        problem: String,
    },
    #[error("package {package}: {problem}")]
    Package { package: String, problem: String },
}

#[derive(Deserialize)]
struct MakersFile {
    makers: Vec<Maker>,
}
#[derive(Deserialize)]
struct FamiliesFile {
    families: Vec<Family>,
}
#[derive(Deserialize)]
struct LicencesFile {
    licences: Vec<Licence>,
}
#[derive(Deserialize)]
struct EnginesFile {
    engines: Vec<Engine>,
}
#[derive(Deserialize)]
struct ModelsFile {
    models: Vec<ModelRecord>,
}

/// The catalogue's files, as text.
#[derive(Debug, Clone, Copy)]
pub struct CatalogueFiles<'a> {
    pub makers: &'a str,
    pub families: &'a str,
    pub licences: &'a str,
    pub engines: &'a str,
    pub models: &'a [&'a str],
}

/// Makers, families, licences, engines and model records, joined to the
/// manifest's packages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Catalogue {
    manifest: Manifest,
    makers: Vec<Maker>,
    families: Vec<Family>,
    licences: Vec<Licence>,
    engines: Vec<Engine>,
    models: Vec<ModelRecord>,
}

impl Catalogue {
    /// The catalogue compiled into this crate, over [`Manifest::builtin`].
    pub fn builtin() -> Self {
        let files = CatalogueFiles {
            makers: MAKERS,
            families: FAMILIES,
            licences: LICENCES,
            engines: ENGINES,
            models: &MODELS,
        };
        Self::from_files(files, Manifest::builtin())
            .expect("the built-in catalogue is checked by this crate's tests")
    }

    /// Parse the files and check every link, in them and to `manifest`.
    pub fn from_files(
        files: CatalogueFiles<'_>,
        manifest: Manifest,
    ) -> Result<Self, CatalogueError> {
        fn parse<T: for<'de> Deserialize<'de>>(json: &str) -> Result<T, CatalogueError> {
            serde_json::from_str(json).map_err(|e| CatalogueError::Parse(e.to_string()))
        }
        let mut models = Vec::new();
        for part in files.models {
            models.extend(parse::<ModelsFile>(part)?.models);
        }
        let catalogue = Self {
            manifest,
            makers: parse::<MakersFile>(files.makers)?.makers,
            families: parse::<FamiliesFile>(files.families)?.families,
            licences: parse::<LicencesFile>(files.licences)?.licences,
            engines: parse::<EnginesFile>(files.engines)?.engines,
            models,
        };
        catalogue.check()?;
        Ok(catalogue)
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
    pub fn makers(&self) -> &[Maker] {
        &self.makers
    }
    pub fn families(&self) -> &[Family] {
        &self.families
    }
    pub fn licences(&self) -> &[Licence] {
        &self.licences
    }
    pub fn engines(&self) -> &[Engine] {
        &self.engines
    }
    pub fn models(&self) -> &[ModelRecord] {
        &self.models
    }

    pub fn maker(&self, id: &str) -> Option<&Maker> {
        self.makers.iter().find(|m| m.id == id)
    }
    pub fn family(&self, id: &str) -> Option<&Family> {
        self.families.iter().find(|f| f.id == id)
    }
    pub fn licence(&self, id: &str) -> Option<&Licence> {
        self.licences.iter().find(|l| l.id == id)
    }
    pub fn engine(&self, id: &str) -> Option<&Engine> {
        self.engines.iter().find(|e| e.id == id)
    }
    pub fn model(&self, id: &str) -> Option<&ModelRecord> {
        self.models.iter().find(|m| m.id == id)
    }

    /// The record for the model a manifest entry is a package of.
    pub fn model_of(&self, entry: &ModelEntry) -> Option<&ModelRecord> {
        self.model(entry.family.as_deref()?)
    }

    /// The manifest entries that are packages of `model`, in manifest order.
    pub fn packages_of<'a>(&'a self, model: &'a str) -> impl Iterator<Item = &'a ModelEntry> {
        self.manifest
            .entries()
            .iter()
            .filter(move |e| e.family.as_deref() == Some(model))
    }

    /// One package with everything the catalogue knows about it.
    pub fn package(&self, id: &ModelRef) -> Option<Package<'_>> {
        Package::new(self, self.manifest.get(id)?)
    }

    /// Every package, in manifest order.
    pub fn packages(&self) -> impl Iterator<Item = Package<'_>> {
        self.manifest
            .entries()
            .iter()
            .map(|e| Package::new(self, e).expect("checked when the catalogue was loaded"))
    }

    fn check(&self) -> Result<(), CatalogueError> {
        unique("maker", self.makers.iter().map(|m| &m.id))?;
        unique("family", self.families.iter().map(|f| &f.id))?;
        unique("licence", self.licences.iter().map(|l| &l.id))?;
        unique("engine", self.engines.iter().map(|e| &e.id))?;
        unique("model", self.models.iter().map(|m| &m.id))?;
        for maker in &self.makers {
            self.check_maker(maker)?;
        }
        for family in &self.families {
            self.known("family", &family.id, "maker", &family.maker, |id| {
                self.maker(id).is_some()
            })?;
        }
        for licence in &self.licences {
            https("licence", &licence.id, &licence.url)?;
        }
        for model in &self.models {
            self.check_model(model)?;
        }
        for entry in self.manifest.entries() {
            self.check_package(entry)?;
        }
        Ok(())
    }

    fn known(
        &self,
        thing: &'static str,
        id: &str,
        field: &'static str,
        value: &str,
        exists: impl Fn(&str) -> bool,
    ) -> Result<(), CatalogueError> {
        if exists(value) {
            return Ok(());
        }
        Err(CatalogueError::Unknown {
            thing,
            id: id.to_string(),
            field,
            value: value.to_string(),
        })
    }

    fn check_maker(&self, maker: &Maker) -> Result<(), CatalogueError> {
        if let Some(parent) = &maker.parent {
            self.known("maker", &maker.id, "parent", parent, |id| {
                id != maker.id && self.maker(id).is_some()
            })?;
        }
        let links = [&maker.website, &maker.github, &maker.hugging_face];
        if links.iter().all(|l| l.is_none()) {
            return Err(invalid(
                "maker",
                &maker.id,
                "has no website, GitHub or Hugging Face page",
            ));
        }
        for link in links.into_iter().flatten() {
            https("maker", &maker.id, link)?;
        }
        Ok(())
    }

    fn check_model(&self, model: &ModelRecord) -> Result<(), CatalogueError> {
        let id = model.id.as_str();
        self.known("model", id, "maker", &model.maker, |v| {
            self.maker(v).is_some()
        })?;
        self.known("model", id, "family", &model.family, |v| {
            self.family(v).is_some()
        })?;
        self.known("model", id, "licence", &model.licence, |v| {
            self.licence(v).is_some()
        })?;
        self.known("model", id, "engine", &model.engine, |v| {
            self.engine(v).is_some()
        })?;
        if let Some(replaces) = &model.replaces {
            self.known("model", id, "replaces", replaces, |v| {
                v != id && self.model(v).is_some()
            })?;
        }
        let family = self.family(&model.family).expect("checked above");
        if family.maker != model.maker {
            return Err(invalid("model", id, "its family belongs to another maker"));
        }
        if self
            .licence(&model.licence)
            .expect("checked above")
            .commercial
            == Commercial::No
        {
            return Err(invalid(
                "model",
                id,
                "its licence does not allow commercial use",
            ));
        }
        if model.jobs.is_empty() {
            return Err(invalid("model", id, "has no jobs"));
        }
        let engine = self.engine(&model.engine).expect("checked above");
        if let Some(job) = model.jobs.iter().find(|j| !engine.jobs.contains(j)) {
            let problem = format!("engine {} cannot do {}", engine.id, job.as_str());
            return Err(invalid("model", id, &problem));
        }
        let about = model.about.trim();
        if about.is_empty() || model.about.chars().count() > MAX_ABOUT_CHARS {
            let problem = format!("about must be 1 to {MAX_ABOUT_CHARS} characters");
            return Err(invalid("model", id, &problem));
        }
        for link in model.links.all() {
            https("model", id, link)?;
        }
        if let Some(day) = &model.released {
            if !is_day(day) {
                return Err(invalid("model", id, "released must be YYYY-MM-DD"));
            }
        }
        if self.packages_of(id).next().is_none() {
            return Err(invalid("model", id, "no manifest entry is a package of it"));
        }
        Ok(())
    }

    fn check_package(&self, entry: &ModelEntry) -> Result<(), CatalogueError> {
        let package = entry.meta.id.to_string();
        let fail = |problem: String| CatalogueError::Package {
            package: package.clone(),
            problem,
        };
        let model = self
            .model_of(entry)
            .ok_or_else(|| fail(format!("no model record for family {:?}", entry.family)))?;
        let licence = self
            .licence(&model.licence)
            .expect("checked with the model");
        let maker = self.maker(&model.maker).expect("checked with the model");
        let engine = self.engine(&model.engine).expect("checked with the model");
        if entry.meta.capabilities != model.jobs {
            return Err(fail(format!(
                "its capabilities differ from model {}'s jobs",
                model.id
            )));
        }
        if entry.meta.license.name != licence.name {
            return Err(fail(format!("its licence is not {}", licence.name)));
        }
        if entry.publisher.as_deref() != Some(maker.name.as_str()) {
            return Err(fail(format!("its publisher is not {}", maker.name)));
        }
        if !engine.formats.contains(&entry.format) {
            return Err(fail(format!("engine {} cannot read its format", engine.id)));
        }
        // One way only: the record leads. A tag the record lacks is one a
        // real run disproved (Phi-4 mini makes no tool calls) or one not yet
        // working (`vision`); the entry's tag follows when the tags leave
        // the manifest entries.
        if let Some(ability) = model
            .abilities
            .iter()
            .find(|a| !entry.tags.iter().any(|t| t == a.as_str()))
        {
            return Err(fail(format!(
                "model {} has {} but the entry's tags do not",
                model.id,
                ability.as_str()
            )));
        }
        Ok(())
    }
}

fn unique<'a>(
    thing: &'static str,
    ids: impl Iterator<Item = &'a String>,
) -> Result<(), CatalogueError> {
    let mut seen = HashSet::new();
    for id in ids {
        if id.trim().is_empty() {
            return Err(invalid(thing, id, "has an empty id"));
        }
        if !seen.insert(id) {
            return Err(CatalogueError::Duplicate {
                thing,
                id: id.clone(),
            });
        }
    }
    Ok(())
}

fn https(thing: &'static str, id: &str, url: &str) -> Result<(), CatalogueError> {
    if url.starts_with("https://")
        && url.len() > "https://".len()
        && !url.contains(char::is_whitespace)
    {
        return Ok(());
    }
    Err(invalid(
        thing,
        id,
        &format!("{url:?} is not an https address"),
    ))
}

fn invalid(thing: &'static str, id: &str, problem: &str) -> CatalogueError {
    CatalogueError::Invalid {
        thing,
        id: id.to_string(),
        problem: problem.to_string(),
    }
}

/// `YYYY-MM-DD` with a month of 1 to 12 and a day of 1 to 31.
fn is_day(s: &str) -> bool {
    let b = s.as_bytes();
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    if b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || !digits(0..4)
        || !digits(5..7)
        || !digits(8..10)
    {
        return false;
    }
    let month: u32 = s[5..7].parse().unwrap_or(0);
    let day: u32 = s[8..10].parse().unwrap_or(0);
    (1..=12).contains(&month) && (1..=31).contains(&day)
}
