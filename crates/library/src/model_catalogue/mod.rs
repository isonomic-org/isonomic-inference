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
//! model. A package file holds only the package's own facts; its jobs,
//! licence, maker, one line and abilities are filled in from its model
//! record, and a package that spells one out itself is refused. Every link
//! between the parts is checked when the catalogue is loaded, so an unknown
//! maker, family, licence or engine is refused.

mod logos;
mod record;
mod records;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_makers;
mod types;

use serde_json::{Map, Value};

use crate::manifest::{Manifest, ManifestError, ModelEntry, BUILTIN, BUILTIN_MORE};
use isonomic_inference_core::ModelRef;
#[cfg(test)]
use records::is_day;
use records::{invalid, Records};

pub use logos::logo_bytes;
pub use record::{CatalogueRecord, FamilyRef, Package};
pub use types::{
    hugging_face_task, job_media, kind_of, Ability, Commercial, Engine, Family, Kind, Licence,
    Links, Logo, LogoPermission, Maker, Mark, Medium, ModelRecord, Tile,
};

/// The longest a model's one line may be, in characters.
pub const MAX_ABOUT_CHARS: usize = 80;

const MAKERS: &str = include_str!("../../catalogue/makers.json");
const FAMILIES: &str = include_str!("../../catalogue/families.json");
const LICENCES: &str = include_str!("../../catalogue/licences.json");
const ENGINES: &str = include_str!("../../catalogue/engines.json");
const MODELS: [&str; 9] = [
    include_str!("../../catalogue/models/text.json"),
    include_str!("../../catalogue/models/search.json"),
    include_str!("../../catalogue/models/speech.json"),
    include_str!("../../catalogue/models/image.json"),
    include_str!("../../catalogue/models/video.json"),
    include_str!("../../catalogue/models/voice.json"),
    include_str!("../../catalogue/models/music.json"),
    include_str!("../../catalogue/models/text-more.json"),
    include_str!("../../catalogue/models/search-more.json"),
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
    #[error(transparent)]
    Manifest(#[from] ManifestError),
}

/// The fields of a manifest entry that belong to its model record. A
/// package file never spells them out; they are filled in from the record.
pub const FILLED_FROM_RECORD: [&str; 5] = ["capabilities", "license", "publisher", "about", "tags"];

/// The same facts as a model record names them. A package file that uses
/// one of these is refused too, rather than having it silently ignored.
const RECORD_NAMES: [&str; 4] = ["jobs", "licence", "maker", "abilities"];

/// The catalogue's files, as text: its own, and the manifest's package
/// files. `manifest` holds the defaults and packages, `packages` further
/// packages only. Packages leave out the fields in [`FILLED_FROM_RECORD`].
#[derive(Debug, Clone, Copy)]
pub struct CatalogueFiles<'a> {
    pub makers: &'a str,
    pub families: &'a str,
    pub licences: &'a str,
    pub engines: &'a str,
    pub models: &'a [&'a str],
    pub manifest: &'a str,
    pub packages: &'a [&'a str],
}

impl CatalogueFiles<'static> {
    /// The files compiled into this crate.
    pub fn builtin() -> Self {
        Self {
            makers: MAKERS,
            families: FAMILIES,
            licences: LICENCES,
            engines: ENGINES,
            models: &MODELS,
            manifest: BUILTIN,
            packages: &BUILTIN_MORE,
        }
    }
}

/// Makers, families, licences, engines and model records, joined to the
/// manifest's packages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Catalogue {
    manifest: Manifest,
    records: Records,
}

impl Catalogue {
    /// The catalogue compiled into this crate.
    pub fn builtin() -> Self {
        Self::from_files(CatalogueFiles::builtin())
            .expect("the built-in catalogue is checked by this crate's tests")
    }

    /// Parse the files, fill each package in from its model record, and
    /// check every link.
    pub fn from_files(files: CatalogueFiles<'_>) -> Result<Self, CatalogueError> {
        let records = Records::read(&files)?;
        let manifest = Manifest::from_parts_filled(files.manifest, files.packages, |entry| {
            fill(entry, &records)
        })?;
        let catalogue = Self { manifest, records };
        catalogue.check_packages()?;
        Ok(catalogue)
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
    /// The manifest alone, its entries filled in.
    pub fn into_manifest(self) -> Manifest {
        self.manifest
    }

    /// The manifest of the packages whose engine is ready
    /// ([`offered`](Self::offered)): what this repository can fetch and
    /// run. The others stay in the catalogue, for planning, and out of
    /// every list that offers a download.
    pub fn runnable_manifest(&self) -> Manifest {
        let mut manifest = self.manifest.clone();
        manifest.retain(|entry| self.package(&entry.meta.id).is_some_and(|p| p.offered()));
        manifest
    }
    pub fn makers(&self) -> &[Maker] {
        &self.records.makers
    }
    pub fn families(&self) -> &[Family] {
        &self.records.families
    }
    pub fn licences(&self) -> &[Licence] {
        &self.records.licences
    }
    pub fn engines(&self) -> &[Engine] {
        &self.records.engines
    }
    pub fn models(&self) -> &[ModelRecord] {
        &self.records.models
    }

    pub fn maker(&self, id: &str) -> Option<&Maker> {
        self.records.maker(id)
    }
    pub fn family(&self, id: &str) -> Option<&Family> {
        self.records.family(id)
    }
    pub fn licence(&self, id: &str) -> Option<&Licence> {
        self.records.licence(id)
    }
    pub fn engine(&self, id: &str) -> Option<&Engine> {
        self.records.engine(id)
    }
    pub fn model(&self, id: &str) -> Option<&ModelRecord> {
        self.records.model(id)
    }

    /// The kinds an app shows, in the order it lists them: those of the
    /// packages it is [`offered`](Self::offered). An app shows these and
    /// no others.
    pub fn kinds(&self) -> Vec<Kind> {
        Kind::ALL
            .into_iter()
            .filter(|k| self.offered().any(|p| p.model.kind() == *k))
            .collect()
    }

    /// The packages apps are offered: those whose engine this repository
    /// runs, drafts too, each saying whether it is proven. The one rule
    /// behind [`kinds`](Self::kinds), [`records`](Self::records) and
    /// [`runnable_manifest`](Self::runnable_manifest).
    pub fn offered(&self) -> impl Iterator<Item = Package<'_>> {
        self.packages().filter(Package::offered)
    }

    /// What an engine sends to apps: the record of every offered package,
    /// in manifest order, so every record is of a kind in
    /// [`kinds`](Self::kinds). Marking an engine ready adds records of its
    /// kinds: apps must know those kinds first.
    pub fn records(&self) -> Vec<CatalogueRecord> {
        self.offered().map(|p| p.record()).collect()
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

    /// Every model has a package, and every package's engine reads the
    /// format of each of its files. That a package has a record was settled when it was filled.
    fn check_packages(&self) -> Result<(), CatalogueError> {
        for model in self.models() {
            if self.packages_of(&model.id).next().is_none() {
                return Err(invalid(
                    "model",
                    &model.id,
                    "no manifest entry is a package of it",
                ));
            }
        }
        for package in self.packages() {
            let entry = package.entry;
            let formats = std::iter::once(entry.format).chain(entry.parts.iter().map(|p| p.format));
            if !formats
                .into_iter()
                .all(|f| package.engine.formats.contains(&f))
            {
                return Err(CatalogueError::Package {
                    package: package.entry.meta.id.to_string(),
                    problem: format!(
                        "engine {} cannot read the format of each of its files",
                        package.engine.id
                    ),
                });
            }
        }
        Ok(())
    }
}

/// Fill a package as written with the fields of its model record: what it
/// can do, its licence, its maker's name, its one line and its abilities.
fn fill(entry: &mut Map<String, Value>, records: &Records) -> Result<(), String> {
    let mut repeated = FILLED_FROM_RECORD.iter().chain(&RECORD_NAMES);
    if let Some(field) = repeated.find(|f| entry.contains_key(**f)) {
        return Err(format!(
            "{field} belongs to the model record, not to the package"
        ));
    }
    let family = entry
        .get("family")
        .and_then(Value::as_str)
        .ok_or("names no model record in family")?;
    let model = records
        .model(family)
        .ok_or_else(|| format!("no model record for family {family}"))?;
    let licence = records
        .licence(&model.licence)
        .expect("checked with the records");
    let maker = records
        .maker(&model.maker)
        .expect("checked with the records");
    let tags: Vec<&str> = model.abilities.iter().map(|a| a.as_str()).collect();
    let filled = serde_json::json!({
        "capabilities": model.jobs,
        "license": {
            "name": licence.name,
            "commercial_use": licence.commercial != Commercial::No,
            "url": licence.url,
            "limit": licence.limit,
            "excluded_regions": licence.excluded_regions,
        },
        "publisher": maker.name,
        "about": model.about,
        "tags": tags,
    });
    let Value::Object(filled) = filled else {
        unreachable!("an object literal")
    };
    entry.extend(filled);
    Ok(())
}
