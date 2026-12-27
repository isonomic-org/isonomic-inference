// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Models whose weights are split into several files: the catalogue entry
//! and the download of the whole set.

mod support;

use isonomic_model_library::{
    ensure_model_files, DownloadOptions, DownloadProgress, Manifest, ManifestError, ModelError,
    ModelSpec,
};
use support::range::{RangeServer, Ranges};
use support::{dead_url, names_in, patterned, sha256_hex, spec_for};

const COMMIT: &str = "a316ea527fde32c12487be7574e2db5ac2ad2a7e";

fn url(name: &str) -> String {
    format!("https://host.invalid/o/r/resolve/{COMMIT}/{name}")
}

/// A manifest with one split entry of `files` (name, size), whose own
/// fields are `own` (name, size) unless the first file's.
fn split_manifest(files: &[(&str, u64)], own: Option<(&str, u64)>) -> String {
    let list: Vec<String> = files
        .iter()
        .map(|(name, size)| {
            format!(
                r#"{{"file_name":"{name}","source_url":"{}","sha256":"{}","size_bytes":{size}}}"#,
                url(name),
                sha256_hex(name.as_bytes())
            )
        })
        .collect();
    let total: u64 = files.iter().map(|(_, size)| size).sum();
    let (name, size) = own.unwrap_or((files[0].0, total));
    format!(
        r#"{{"default_chat":"m","models":[{{"id":"m","name":"M","file_name":"{name}",
        "source_url":"{}","sha256":"{}","size_bytes":{size},"context_length":null,
        "capabilities":["chat"],"license":{{"name":"MIT","commercial_use":true,
        "url":"https://example.invalid/l"}},"files":[{}]}}]}}"#,
        url(name),
        sha256_hex(name.as_bytes()),
        list.join(",")
    )
}

fn problem(json: &str) -> String {
    match Manifest::from_json(json).unwrap_err() {
        ManifestError::Invalid { problem, .. } => problem,
        other => panic!("{other}"),
    }
}

#[test]
fn a_split_entry_lists_every_file_and_its_first_is_the_one_loaded() {
    let files = [
        ("m-q4-00001-of-00002.gguf", 7),
        ("m-q4-00002-of-00002.gguf", 5),
    ];
    let manifest = Manifest::from_json(&split_manifest(&files, None)).unwrap();
    let entry = manifest.default_chat();
    let specs = entry.specs();
    assert_eq!(specs.len(), 2);
    assert_eq!(specs[0].file_name, "m-q4-00001-of-00002.gguf");
    assert_eq!(specs[0].size_bytes, 7);
    assert_eq!(specs[1].url, url("m-q4-00002-of-00002.gguf"));
    assert_eq!(specs[1].size_bytes, 5);
    assert_eq!(entry.spec(), specs[0]);
    assert_eq!(entry.meta.size_bytes, 12);
}

#[test]
fn a_model_of_one_file_reads_as_before() {
    let manifest = Manifest::builtin();
    let whole = manifest.entries().iter().filter(|e| e.parts.is_empty());
    for entry in whole {
        let specs = entry.specs();
        assert_eq!(specs[0], entry.spec(), "{}", entry.meta.id);
        if entry.files.is_empty() {
            assert_eq!(specs.len(), 1, "{}", entry.meta.id);
            assert_eq!(entry.spec().size_bytes, entry.meta.size_bytes);
        } else {
            // A built-in model split into files counts all of them.
            let total: u64 = specs.iter().map(|s| s.size_bytes).sum();
            assert_eq!(total, entry.meta.size_bytes, "{}", entry.meta.id);
        }
    }
    // And a split entry round-trips through its JSON without changing.
    let files = [("m-00001-of-00002.gguf", 1), ("m-00002-of-00002.gguf", 1)];
    let entry = Manifest::from_json(&split_manifest(&files, None))
        .unwrap()
        .default_chat()
        .clone();
    let json = serde_json::to_string(&entry).unwrap();
    assert_eq!(
        serde_json::from_str::<isonomic_model_library::ModelEntry>(&json).unwrap(),
        entry
    );
}

#[test]
fn a_split_entry_that_does_not_add_up_is_refused() {
    let two = |a: &'static str, b: &'static str| [(a, 4), (b, 4)];
    let ok = two("m-00001-of-00002.gguf", "m-00002-of-00002.gguf");
    for (json, expected) in [
        (split_manifest(&ok[..1], None), "files lists one file"),
        (
            split_manifest(&ok, Some(("m-00002-of-00002.gguf", 8))),
            "the first of files must be the entry's own file",
        ),
        (
            split_manifest(&ok, Some(("m-00001-of-00002.gguf", 9))),
            "the files add up to 8 bytes",
        ),
        (
            split_manifest(&two("m-00001-of-00002.gguf", "m-00003-of-00002.gguf"), None),
            "is not part 2 of 2",
        ),
        (
            split_manifest(&two("m-00001-of-00002.gguf", "n-00002-of-00002.gguf"), None),
            "does not share the first file's name",
        ),
        (
            split_manifest(
                &two("m-00001-of-00002.gguf", "../m-00002-of-00002.gguf"),
                None,
            ),
            "path separator",
        ),
        (
            split_manifest(
                &[("m-00001-of-00002.gguf", 4), ("m-00002-of-00002.gguf", 0)],
                None,
            ),
            "the size is zero",
        ),
    ] {
        let found = problem(&json);
        assert!(found.contains(expected), "{found:?} lacks {expected:?}");
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn every_file_is_fetched_and_verified_and_progress_covers_the_set() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (patterned(40 * 1024), patterned(24 * 1024));
    let (sa, sb) = (
        RangeServer::start(a.clone(), Ranges::Honor).await,
        RangeServer::start(b.clone(), Ranges::Honor).await,
    );
    let specs = [
        spec_for("m-00001-of-00002.gguf", sa.url.clone(), &a),
        spec_for("m-00002-of-00002.gguf", sb.url.clone(), &b),
    ];
    let mut events = Vec::new();
    let paths = ensure_model_files(
        &client(),
        &specs,
        dir.path(),
        &DownloadOptions::default(),
        |p| events.push(p),
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(&paths[0]).unwrap(), a);
    assert_eq!(std::fs::read(&paths[1]).unwrap(), b);
    let total = (a.len() + b.len()) as u64;
    let started: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, DownloadProgress::Started { .. }))
        .collect();
    assert_eq!(started, [&DownloadProgress::Started { total_bytes: total }]);
    let received: Vec<u64> = events
        .iter()
        .filter_map(|e| match e {
            DownloadProgress::Received { bytes, total_bytes } => {
                assert_eq!(*total_bytes, total);
                Some(*bytes)
            }
            _ => None,
        })
        .collect();
    assert!(received.windows(2).all(|w| w[0] <= w[1]), "{received:?}");
    assert_eq!(received.last(), Some(&total));
    assert_eq!(events.last(), Some(&DownloadProgress::Done));
    assert_eq!(
        events
            .iter()
            .filter(|e| **e == DownloadProgress::Done)
            .count(),
        1
    );

    // Everything is there now: verified again, nothing fetched.
    let mut again = Vec::new();
    let paths2 = ensure_model_files(
        &client(),
        &specs,
        dir.path(),
        &DownloadOptions::default(),
        |p| again.push(p),
    )
    .await
    .unwrap();
    assert_eq!(paths2, paths);
    assert_eq!(
        again,
        [
            DownloadProgress::Verifying,
            DownloadProgress::Verifying,
            DownloadProgress::Cached
        ]
    );
    assert_eq!((sa.asked().len(), sb.asked().len()), (1, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_model_is_not_present_until_every_file_verifies() {
    let dir = tempfile::tempdir().unwrap();
    let a = patterned(8 * 1024);
    let sa = RangeServer::start(a.clone(), Ranges::Honor).await;
    let specs = [
        spec_for("m-00001-of-00002.gguf", sa.url.clone(), &a),
        // Nothing serves the second file.
        spec_for("m-00002-of-00002.gguf", dead_url(), b"second"),
    ];
    let result = ensure_model_files(
        &client(),
        &specs,
        dir.path(),
        &DownloadOptions::default(),
        |_| {},
    )
    .await;
    assert!(matches!(result, Err(ModelError::Http(_))), "{result:?}");
    // The first file stays, verified, for the next call.
    assert_eq!(names_in(dir.path()), ["m-00001-of-00002.gguf"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_or_repeated_name_is_refused_before_anything_is_touched() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    let one = |name: &str| ModelSpec {
        file_name: name.to_string(),
        url: dead_url(),
        sha256_hex: "0".repeat(64),
        size_bytes: 1,
    };
    for specs in [
        vec![one("m-00001-of-00002.gguf"), one("m-00001-of-00002.gguf")],
        vec![one("m-00001-of-00002.gguf"), one("../escape.gguf")],
    ] {
        let err = ensure_model_files(
            &client(),
            &specs,
            &models,
            &DownloadOptions::default(),
            |_| {},
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ModelError::InvalidFileName { .. }), "{err}");
        assert!(!models.exists());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cached_first_file_counts_toward_the_progress_of_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (patterned(8 * 1024), patterned(4 * 1024));
    std::fs::write(dir.path().join("m-00001-of-00002.gguf"), &a).unwrap();
    let sb = RangeServer::start(b.clone(), Ranges::Honor).await;
    let specs = [
        spec_for("m-00001-of-00002.gguf", dead_url(), &a),
        spec_for("m-00002-of-00002.gguf", sb.url.clone(), &b),
    ];
    let mut events = Vec::new();
    ensure_model_files(
        &client(),
        &specs,
        dir.path(),
        &DownloadOptions::default(),
        |p| events.push(p),
    )
    .await
    .unwrap();
    let total = (a.len() + b.len()) as u64;
    assert_eq!(events[0], DownloadProgress::Verifying);
    assert_eq!(events[1], DownloadProgress::Started { total_bytes: total });
    match events[2] {
        DownloadProgress::Received { bytes, .. } => assert!(bytes > a.len() as u64, "{bytes}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(events.last(), Some(&DownloadProgress::Done));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_starts_over_from_zero_is_announced_again() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (patterned(8 * 1024), patterned(8 * 1024));
    let (sa, sb) = (
        RangeServer::start(a.clone(), Ranges::Honor).await,
        RangeServer::start(b.clone(), Ranges::Honor).await,
    );
    // A part file of the second file with wrong bytes: resumed, then
    // fetched again from zero.
    std::fs::write(
        dir.path().join("m-00002-of-00002.gguf.4242-0.part"),
        [0u8; 100],
    )
    .unwrap();
    let specs = [
        spec_for("m-00001-of-00002.gguf", sa.url.clone(), &a),
        spec_for("m-00002-of-00002.gguf", sb.url.clone(), &b),
    ];
    let mut events = Vec::new();
    let paths = ensure_model_files(
        &client(),
        &specs,
        dir.path(),
        &DownloadOptions::default(),
        |p| events.push(p),
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(&paths[1]).unwrap(), b);
    let starts: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e, DownloadProgress::Started { .. }))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(starts.len(), 2, "{events:?}");
    // Within each start the count only grows.
    for window in [&events[starts[0]..starts[1]], &events[starts[1]..]] {
        let counts: Vec<u64> = window
            .iter()
            .filter_map(|e| match e {
                DownloadProgress::Received { bytes, .. } => Some(*bytes),
                _ => None,
            })
            .collect();
        assert!(counts.windows(2).all(|w| w[0] <= w[1]), "{counts:?}");
    }
    assert_eq!(sb.asked().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_file_a_name_twice_in_any_case_or_a_size_over_the_limit_is_refused_first() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    let one = |name: &str, size_bytes| ModelSpec {
        file_name: name.to_string(),
        url: dead_url(),
        sha256_hex: "0".repeat(64),
        size_bytes,
    };
    let empty =
        ensure_model_files(&client(), &[], &models, &DownloadOptions::default(), |_| {}).await;
    assert!(
        matches!(empty, Err(ModelError::InvalidFileName { .. })),
        "{empty:?}"
    );
    let twice = [
        one("m-00001-of-00002.gguf", 1),
        one("M-00001-OF-00002.gguf", 1),
    ];
    let err = ensure_model_files(
        &client(),
        &twice,
        &models,
        &DownloadOptions::default(),
        |_| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(err, ModelError::InvalidFileName { .. }), "{err}");
    let huge = [
        one("m-00001-of-00002.gguf", 1),
        one(
            "m-00002-of-00002.gguf",
            isonomic_model_library::MAX_DOWNLOAD_BYTES + 1,
        ),
    ];
    let err = ensure_model_files(
        &client(),
        &huge,
        &models,
        &DownloadOptions::default(),
        |_| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(err, ModelError::TooLarge { .. }), "{err}");
    assert!(!models.exists());
}
