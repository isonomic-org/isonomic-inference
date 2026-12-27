// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The checks a manifest's entries pass when it is loaded: each entry on
//! its own, then the entries against each other.

use std::collections::{BTreeMap, HashSet};

use crate::describe::{description_problem, ModelFormat};
use crate::file_name::file_name_problem;
use crate::manifest::{ManifestError, ModelEntry};
use crate::model_files::{files_problem, is_sha256_hex};
use crate::model_parts::parts_problem;

/// Two entries are never the same weights, and a file name, in any case,
/// names one file: a directory of files under their own names (see
/// [`crate::ensure_model_files`]) holds one file under each name.
pub(crate) fn same_name_same_file(entries: &[ModelEntry]) -> Result<(), ManifestError> {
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

/// What is wrong with one entry on its own, if anything.
pub(crate) fn entry(entry: &ModelEntry) -> Result<(), ManifestError> {
    let id = entry.meta.id.to_string();
    let invalid = |problem: &str| ManifestError::Invalid {
        id: id.clone(),
        problem: problem.to_string(),
    };
    let license = &entry.meta.license;
    let stated = license
        .limit
        .as_deref()
        .is_some_and(|l| !l.trim().is_empty());
    if !license.is_free() && !stated {
        return Err(invalid("a licence with limits must state them in limit"));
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
