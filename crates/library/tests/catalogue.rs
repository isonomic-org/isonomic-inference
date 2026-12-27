// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Rules every entry of the built-in catalogue keeps.

use isonomic_inference_core::ModelRef;
use isonomic_model_library::manifest::pinned_revision;
use isonomic_model_library::{Manifest, ModelEntry};

fn entry_with_url(url: &str) -> ModelEntry {
    let mut entry = Manifest::builtin().default_chat().clone();
    entry.source_url = url.to_string();
    entry
}

#[test]
fn every_source_url_is_pinned_to_a_commit() {
    // A branch such as `main` can move, and then the file at the address no
    // longer has the size and hash the entry records: the install fails
    // after the whole download.
    let manifest = Manifest::builtin();
    let unpinned: Vec<String> = manifest
        .entries()
        .iter()
        .flat_map(|e| e.specs().into_iter().map(move |s| (e, s)))
        .filter(|(_, s)| pinned_revision(&s.url).is_none())
        .map(|(e, s)| format!("{}: {}", e.meta.id, s.url))
        .collect();
    assert!(unpinned.is_empty(), "not pinned to a commit: {unpinned:#?}");
}

#[test]
fn every_source_url_ends_in_the_entry_file_name() {
    for entry in Manifest::builtin().entries() {
        let last = entry.source_url.rsplit('/').next().unwrap_or_default();
        assert_eq!(last, entry.file_name, "{}", entry.meta.id);
    }
}

#[test]
fn the_revision_is_read_only_from_a_commit_hash() {
    let commit = "a316ea527fde32c12487be7574e2db5ac2ad2a7e";
    let pinned = entry_with_url(&format!("https://host.invalid/o/r/resolve/{commit}/m.gguf"));
    assert_eq!(pinned.source_revision(), Some(commit));
    for url in [
        "https://host.invalid/o/r/resolve/main/m.gguf",
        "https://host.invalid/o/r/resolve/v1.0/m.gguf",
        "https://host.invalid/o/r/resolve/A316EA527FDE32C12487BE7574E2DB5AC2AD2A7E/m.gguf",
        "https://host.invalid/o/r/resolve/a316ea527fde32c12487be7574e2db5ac2ad2a7/m.gguf",
        &format!("https://host.invalid/o/r/resolve/{commit}/"),
        &format!("https://host.invalid/o/r/blob/{commit}/m.gguf"),
        "https://host.invalid/m.gguf",
    ] {
        assert_eq!(entry_with_url(url).source_revision(), None, "{url}");
    }
}

#[test]
fn always_reasons_is_read_and_defaults_to_false() {
    let catalogue = Manifest::builtin();
    let marked: Vec<&str> = catalogue
        .entries()
        .iter()
        .filter(|e| e.always_reasons)
        .map(|e| e.meta.id.as_str())
        .collect();
    assert_eq!(
        marked,
        [
            "deepseek-r1-0528-qwen3-8b-q4-k-m",
            "gpt-oss-20b-mxfp4",
            "gpt-oss-120b-mxfp4",
            "nemochonk-nano-95b-a7b-preview-mxfp4",
            "lfm2.5-24b-a2b-q4-k-m",
            "intellect-4-q4-k-m",
            "minimax-m3.1-flash-q4-k"
        ]
    );
    assert!(!catalogue.default_chat().always_reasons);

    // Written only when true, and read back unchanged.
    for entry in [
        catalogue.default_chat(),
        catalogue.get(&ModelRef::new(marked[0])).unwrap(),
    ] {
        let json = serde_json::to_value(entry).unwrap();
        assert_eq!(json.get("always_reasons").is_some(), entry.always_reasons);
        let back: ModelEntry = serde_json::from_value(json).unwrap();
        assert_eq!(&back, entry);
    }
}

#[test]
fn entries_whose_chat_template_does_not_render_are_left_out() {
    // Their files' own chat templates do not work with the bundled server
    // (one fails to parse, one is only a template name), so they cannot
    // answer a conversation. They come back once the catalogue can give
    // them a template that works.
    let catalogue = Manifest::builtin();
    for id in [
        "olmo-3-7b-instruct-q4-k-m",
        "olmo-3.1-32b-instruct-q4-k-m",
        "magistral-small-2509-q4-k-m",
    ] {
        assert!(catalogue.get(&ModelRef::new(id)).is_none(), "{id}");
    }
}
