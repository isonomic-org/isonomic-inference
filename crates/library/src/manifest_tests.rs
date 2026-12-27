// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Tests of the manifest: its own checks and the built-in lists.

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
        let license = &entry.meta.license;
        assert!(license.commercial_use || license.limit.is_some());
        assert!(!entry.meta.license.name.is_empty());
        assert!(entry.meta.license.url.starts_with("https://"));
        assert_eq!(entry.spec().sha256_hex.len(), 64);
        let files: u64 = entry.specs().iter().map(|s| s.size_bytes).sum();
        assert_eq!(files, entry.meta.size_bytes);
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
fn a_limit_goes_unsaid_nowhere_and_never_on_a_default() {
    let url = "https://example.invalid/m.gguf";
    let unsaid = one("", false, &good_sha(), url);
    assert!(matches!(
        Manifest::from_json(&unsaid).unwrap_err(),
        ManifestError::Invalid { problem, .. } if problem.contains("limit")
    ));
    let blank = unsaid.replace(
        r#""url":"https://example.invalid/l""#,
        r#""url":"https://example.invalid/l","limit":" ""#,
    );
    assert!(matches!(
        Manifest::from_json(&blank).unwrap_err(),
        ManifestError::Invalid { .. }
    ));
    let regions = one("", true, &good_sha(), url).replace(
        r#""url":"https://example.invalid/l""#,
        r#""url":"https://example.invalid/l","excluded_regions":["KR"]"#,
    );
    assert!(matches!(
        Manifest::from_json(&regions).unwrap_err(),
        ManifestError::Invalid { .. }
    ));
    let stated = unsaid.replace(
        r#""url":"https://example.invalid/l""#,
        r#""url":"https://example.invalid/l","limit":"Not for commercial use""#,
    );
    assert_eq!(
        Manifest::from_json(&stated).unwrap_err(),
        ManifestError::DefaultHasLimit("m".to_string())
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
