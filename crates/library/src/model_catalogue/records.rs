// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The catalogue's own files: makers, families, licences, engines and model
//! records, read and checked against each other before any package is.

use std::collections::HashSet;

use serde::Deserialize;

use super::{
    CatalogueError, CatalogueFiles, Engine, Family, Licence, LogoPermission, Maker, ModelRecord,
    MAX_ABOUT_CHARS,
};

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

/// Makers, families, licences, engines and model records, every link
/// between them checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Records {
    pub makers: Vec<Maker>,
    pub families: Vec<Family>,
    pub licences: Vec<Licence>,
    pub engines: Vec<Engine>,
    pub models: Vec<ModelRecord>,
}

impl Records {
    /// Parse the files and check every link between them.
    pub fn read(files: &CatalogueFiles<'_>) -> Result<Self, CatalogueError> {
        fn parse<T: for<'de> Deserialize<'de>>(json: &str) -> Result<T, CatalogueError> {
            serde_json::from_str(json).map_err(|e| CatalogueError::Parse(e.to_string()))
        }
        let mut models = Vec::new();
        for part in files.models {
            models.extend(parse::<ModelsFile>(part)?.models);
        }
        let records = Self {
            makers: parse::<MakersFile>(files.makers)?.makers,
            families: parse::<FamiliesFile>(files.families)?.families,
            licences: parse::<LicencesFile>(files.licences)?.licences,
            engines: parse::<EnginesFile>(files.engines)?.engines,
            models,
        };
        records.check()?;
        Ok(records)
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
            known("family", &family.id, "maker", &family.maker, |id| {
                self.maker(id).is_some()
            })?;
        }
        for licence in &self.licences {
            https("licence", &licence.id, &licence.url)?;
            if let Some(problem) = licence.listing_problem() {
                return Err(invalid("licence", &licence.id, problem));
            }
        }
        for model in &self.models {
            self.check_model(model)?;
        }
        Ok(())
    }

    fn check_maker(&self, maker: &Maker) -> Result<(), CatalogueError> {
        if let Some(parent) = &maker.parent {
            known("maker", &maker.id, "parent", parent, |id| {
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
        let mark = maker.mark.chars();
        if !(1..=2).contains(&mark.clone().count()) || !mark.clone().all(char::is_alphanumeric) {
            return Err(invalid(
                "maker",
                &maker.id,
                "mark must be one or two letters",
            ));
        }
        let same = |m: &&Maker| m.id != maker.id && m.mark.eq_ignore_ascii_case(&maker.mark);
        if let Some(other) = self.makers.iter().find(same) {
            let problem = format!("has the same mark as {}", other.id);
            return Err(invalid("maker", &maker.id, &problem));
        }
        if let Some(logo) = &maker.logo {
            if super::logo_bytes(&logo.file).is_none() || logo.media_type().is_none() {
                let problem = format!("logo {} is not in catalogue/logos", logo.file);
                return Err(invalid("maker", &maker.id, &problem));
            }
            if let Some(terms) = &logo.terms {
                https("maker", &maker.id, terms)?;
            }
            let granted = logo
                .granted_by
                .as_deref()
                .is_some_and(|g| !g.trim().is_empty());
            if (logo.permission == LogoPermission::Granted) != granted {
                let problem = "a logo names who granted it exactly when it is granted";
                return Err(invalid("maker", &maker.id, problem));
            }
            if logo.source.trim().is_empty() {
                return Err(invalid("maker", &maker.id, "a logo names its source"));
            }
        }
        Ok(())
    }

    fn check_model(&self, model: &ModelRecord) -> Result<(), CatalogueError> {
        let id = model.id.as_str();
        known("model", id, "maker", &model.maker, |v| {
            self.maker(v).is_some()
        })?;
        known("model", id, "family", &model.family, |v| {
            self.family(v).is_some()
        })?;
        known("model", id, "licence", &model.licence, |v| {
            self.licence(v).is_some()
        })?;
        known("model", id, "engine", &model.engine, |v| {
            self.engine(v).is_some()
        })?;
        if let Some(replaces) = &model.replaces {
            known("model", id, "replaces", replaces, |v| {
                v != id && self.model(v).is_some()
            })?;
        }
        let family = self.family(&model.family).expect("checked above");
        if family.maker != model.maker {
            return Err(invalid("model", id, "its family belongs to another maker"));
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
        Ok(())
    }
}

fn known(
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

pub(super) fn invalid(thing: &'static str, id: &str, problem: &str) -> CatalogueError {
    CatalogueError::Invalid {
        thing,
        id: id.to_string(),
        problem: problem.to_string(),
    }
}

/// `YYYY-MM-DD` with a month of 1 to 12 and a day of 1 to 31.
pub(super) fn is_day(s: &str) -> bool {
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
