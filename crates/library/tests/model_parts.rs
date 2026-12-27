// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Models made of different files with roles: the catalogue entry, and the
//! store, which keeps a part two models share once.

mod support;

use isonomic_model_library::{
    Manifest, ManifestError, ModelFormat, PartRole, StoreError, StoreUse, WeightStore,
};
use support::store::{parts_manifest, sha, Fixture};

const DIFFUSION: &[u8] = &[b'd'; 100];
const OTHER_DIFFUSION: &[u8] = &[b'o'; 100];
const ENCODER: &[u8] = &[b'e'; 50];
const DECODER: &[u8] = &[b'v'; 20];

fn picture_models() -> Fixture {
    Fixture::of_parts(&[
        (
            "one",
            &[
                ("weights", "gguf", DIFFUSION),
                ("text-encoder", "gguf", ENCODER),
                ("decoder", "safetensors", DECODER),
            ],
        ),
        (
            "two",
            &[
                ("weights", "safetensors", OTHER_DIFFUSION),
                ("text-encoder", "gguf", ENCODER),
            ],
        ),
    ])
}

#[test]
fn an_entry_of_parts_is_read_with_its_roles_formats_and_size() {
    let f = picture_models();
    let entry = f.entry("one");
    assert_eq!(entry.meta.size_bytes, 170);
    let roles: Vec<PartRole> = entry.parts.iter().map(|p| p.role).collect();
    assert_eq!(
        roles,
        [PartRole::Weights, PartRole::TextEncoder, PartRole::Decoder]
    );
    assert_eq!(entry.parts[2].format, ModelFormat::Safetensors);
    let links = entry.link_names().unwrap();
    assert_eq!(
        links,
        ["weights.gguf", "text-encoder.gguf", "decoder.safetensors"]
    );
    assert_eq!(entry.specs().len(), 3);
    assert_ne!(entry.weights_id().as_str(), sha(DIFFUSION));
    assert_eq!(f.entry("two").format, ModelFormat::Safetensors);
}

#[tokio::test]
async fn each_part_is_found_under_its_role_and_a_shared_part_is_kept_once() {
    let f = picture_models();
    let paths = f.ensure("one", &StoreUse::default()).await.unwrap();
    let names: Vec<_> = paths.iter().map(|p| p.file_name().unwrap()).collect();
    assert_eq!(
        names,
        ["weights.gguf", "text-encoder.gguf", "decoder.safetensors"]
    );
    assert_eq!(std::fs::read(&paths[1]).unwrap(), ENCODER);
    assert_eq!(std::fs::read(&paths[2]).unwrap(), DECODER);
    // The text encoder both have is fetched once.
    f.ensure("two", &StoreUse::default()).await.unwrap();
    assert_eq!(f.source.asked(), 4);
    assert_eq!(f.blobs().len(), 4);
    // Removing one keeps the shared encoder for the other.
    f.store.remove(&f.id("one")).await.unwrap();
    assert_eq!(f.listed().await, ["two"]);
    assert_eq!(f.blobs().len(), 2);
    let left = f.store.paths(&f.id("two")).await.unwrap();
    assert_eq!(left[0].file_name().unwrap(), "weights.safetensors");
    assert_eq!(std::fs::read(&left[1]).unwrap(), ENCODER);
}

/// The JSON of [`picture_models`]' first entry, changed by `edit`.
fn refused(edit: impl FnOnce(&mut serde_json::Value)) -> String {
    let manifest = parts_manifest(&[(
        "one",
        &[
            ("weights", "gguf", DIFFUSION),
            ("text-encoder", "gguf", ENCODER),
        ],
    )]);
    let mut entry = serde_json::to_value(&manifest.entries()[0]).unwrap();
    edit(&mut entry);
    let json = serde_json::json!({ "default_chat": "one", "models": [entry] });
    match Manifest::from_json(&json.to_string()) {
        Err(ManifestError::Invalid { problem, .. }) => problem,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// A change to an entry's JSON.
type Edit = Box<dyn FnOnce(&mut serde_json::Value)>;

#[test]
fn a_wrong_list_of_parts_is_refused() {
    let cases: Vec<(&str, Edit)> = vec![
        (
            "leave it out",
            Box::new(|e| {
                e["parts"].as_array_mut().unwrap().pop();
                e["size_bytes"] = 100.into();
            }),
        ),
        (
            "own weights",
            Box::new(|e| e["parts"][0]["role"] = "decoder".into()),
        ),
        (
            "two parts are weights",
            Box::new(|e| e["parts"][1]["role"] = "weights".into()),
        ),
        ("add up to", Box::new(|e| e["size_bytes"] = 1.into())),
        (
            "does not end as its format does",
            Box::new(|e| e["parts"][1]["format"] = "safetensors".into()),
        ),
        (
            "entry's own file",
            Box::new(|e| e["sha256"] = sha(b"x").into()),
        ),
        ("not both", Box::new(|e| e["files"] = e["parts"].clone())),
        (
            "same file as another part",
            Box::new(|e| e["parts"][1]["sha256"] = e["sha256"].clone()),
        ),
        (
            "another part's name",
            Box::new(|e| e["parts"][1]["file_name"] = "ONE-WEIGHTS.gguf".into()),
        ),
        (
            "https",
            Box::new(|e| e["parts"][1]["source_url"] = "http://example.invalid/x".into()),
        ),
    ];
    for (case, edit) in cases {
        let problem = refused(edit);
        assert!(problem.contains(case), "{case}: {problem}");
    }
}

#[tokio::test]
async fn the_index_marks_parts_with_its_version_and_refuses_a_link_out_of_place() {
    let f = picture_models();
    f.ensure("one", &StoreUse::default()).await.unwrap();
    let path = f.store.dir().join("index.json");
    let mut index: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    // A build that does not know parts refuses it instead of losing them.
    assert_eq!(index["version"], 2);
    index["models"][0]["files"][1]["link"] = "../../../outside".into();
    std::fs::write(&path, index.to_string()).unwrap();
    assert!(matches!(
        f.store.models().await,
        Err(StoreError::Index { .. })
    ));
}

#[test]
fn a_model_that_is_not_gguf_comes_as_parts_and_ends_as_its_format() {
    let single = |name: &str, format: &str| {
        let json = serde_json::json!({ "default_chat": "m", "models": [{
            "id": "m", "name": "M", "capabilities": ["chat"],
            "license": {"name": "MIT", "commercial_use": true, "url": "https://example.invalid/l"},
            "file_name": name, "format": format, "sha256": sha(DIFFUSION),
            "source_url": "https://example.invalid/m", "size_bytes": 100,
        }]});
        match Manifest::from_json(&json.to_string()) {
            Err(ManifestError::Invalid { problem, .. }) => problem,
            other => panic!("expected a refusal, got {other:?}"),
        }
    };
    assert!(single("m.safetensors", "safetensors").contains("listed as parts"));
    assert!(single("m.safetensors", "gguf").contains("does not end"));
    // The ending is read in any case, as before.
    let upper = serde_json::json!({ "default_chat": "m", "models": [{
        "id": "m", "name": "M", "capabilities": ["chat"],
        "license": {"name": "MIT", "commercial_use": true, "url": "https://example.invalid/l"},
        "file_name": "M.GGUF", "sha256": sha(DIFFUSION),
        "source_url": "https://example.invalid/m", "size_bytes": 100,
    }]});
    assert!(Manifest::from_json(&upper.to_string()).is_ok());
}

#[test]
fn two_entries_are_never_one_model_and_one_name_is_one_file() {
    let manifest = parts_manifest(&[(
        "one",
        &[
            ("weights", "gguf", DIFFUSION),
            ("text-encoder", "gguf", ENCODER),
        ],
    )]);
    let entry = serde_json::to_value(&manifest.entries()[0]).unwrap();
    let load = |second: serde_json::Value| {
        let json = serde_json::json!({ "default_chat": "one", "models": [entry.clone(), second] });
        match Manifest::from_json(&json.to_string()) {
            Err(ManifestError::Invalid { problem, .. }) => problem,
            other => panic!("expected a refusal, got {other:?}"),
        }
    };
    let mut same = entry.clone();
    same["id"] = "same".into();
    assert!(load(same).contains("same weights"));
    let mut clash = entry.clone();
    clash["id"] = "clash".into();
    clash["parts"][0]["sha256"] = sha(OTHER_DIFFUSION).into();
    clash["sha256"] = sha(OTHER_DIFFUSION).into();
    assert!(load(clash).contains("another file's name"));
}

#[tokio::test]
async fn a_shared_part_is_offered_under_any_of_its_names() {
    let f = picture_models();
    let dir = tempfile::tempdir().unwrap();
    // Only the second model's copy of the encoder is here, by its name.
    std::fs::write(dir.path().join("two-text-encoder.gguf"), ENCODER).unwrap();
    let store = WeightStore::for_manifest(dir.path(), &f.manifest);
    assert_eq!(store.held(&[sha(ENCODER)]).await, [sha(ENCODER)]);
}
