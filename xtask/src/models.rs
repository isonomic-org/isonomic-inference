// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! `cargo xtask models` and `cargo xtask fetch`.

use std::path::{Path, PathBuf};

use isonomic_inference_core::ModelRef;
use isonomic_model_library::{ensure_model, Catalogue, DownloadProgress, Manifest, ModelSpec};

use crate::args::Args;

/// Every package in the catalogue, those of engines that are not ready
/// too: the tools check and fetch what apps cannot be offered yet.
pub fn every_package() -> Manifest {
    Catalogue::builtin().into_manifest()
}

/// Print the manifest.
pub fn list() -> Result<(), String> {
    let manifest = every_package();
    let default_chat = &manifest.default_chat().meta.id;
    let default_embed = manifest.default_embeddings().map(|e| &e.meta.id);
    for entry in manifest.entries() {
        let meta = &entry.meta;
        let caps: Vec<&str> = meta.capabilities.iter().map(|c| c.as_str()).collect();
        let mut notes = Vec::new();
        if &meta.id == default_chat || Some(&meta.id) == default_embed {
            notes.push("default");
        }
        if entry.draft {
            notes.push("hash not yet confirmed by a download");
        }
        if entry.always_reasons {
            notes.push("always reasons");
        }
        if let Some(limit) = &meta.license.limit {
            notes.push(limit);
        }
        crate::say!(
            "{}\n    {} · {:.2} GB · {} · {}{}",
            meta.id,
            meta.name,
            meta.size_bytes as f64 / 1e9,
            caps.join(", "),
            meta.license.name,
            if notes.is_empty() {
                String::new()
            } else {
                format!(" · {}", notes.join(", "))
            }
        );
    }
    Ok(())
}

/// Download one model and verify it.
pub fn fetch(argv: &[String]) -> Result<(), String> {
    let args = Args::parse(argv, &["dir"])?;
    let [id] = args.positional.as_slice() else {
        return Err("usage: cargo xtask fetch <model-id> [--dir <dir>]".to_string());
    };
    let manifest = every_package();
    let entry = manifest
        .get(&ModelRef::new(id.as_str()))
        .ok_or_else(|| format!("no model named {id}; run `cargo xtask models`"))?;
    let dir = PathBuf::from(args.get("dir").unwrap_or("models"));
    if let Some(limit) = &entry.meta.license.limit {
        crate::note!("licence {}: {limit}", entry.meta.license.name);
    }
    for spec in entry.specs() {
        fetch_one(&spec, &dir)?;
    }
    if entry.draft {
        crate::note!(
            "note: this hash is now confirmed by a real download; \
             the entry's draft flag in crates/library/models.json can be cleared"
        );
    }
    Ok(())
}

/// Download one file and verify it.
fn fetch_one(spec: &ModelSpec, dir: &Path) -> Result<(), String> {
    crate::note!("fetching {} into {}", spec.file_name, dir.display());

    let mut last_percent = u64::MAX;
    let report = |event: DownloadProgress| match event {
        DownloadProgress::Started { total_bytes } => {
            crate::note!("downloading {:.2} GB", total_bytes as f64 / 1e9)
        }
        DownloadProgress::Received { bytes, total_bytes } if total_bytes > 0 => {
            let percent = bytes * 100 / total_bytes;
            if percent != last_percent && percent % 10 == 0 {
                last_percent = percent;
                crate::note!("  {percent}%");
            }
        }
        DownloadProgress::Received { .. } => {}
        DownloadProgress::Verifying => crate::note!("verifying sha256"),
        DownloadProgress::Cached => crate::note!("already downloaded and verified"),
        DownloadProgress::Done => crate::note!("downloaded and verified"),
    };
    let path = crate::block_on(ensure_model(spec, dir, report)).map_err(|e| e.to_string())?;
    crate::note!("{}", path.display());
    Ok(())
}
