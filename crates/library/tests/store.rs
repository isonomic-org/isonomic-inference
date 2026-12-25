// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The model store: names by hash, the index, and room made by removing
//! what was used longest ago.

mod support;

use std::collections::HashSet;

use isonomic_model_library::{blob_name, StoreError, StoreLimit, StoreUse};
use support::store::{limit, sha, Fixture};

const A: &[u8] = &[b'a'; 100];
const B: &[u8] = &[b'b'; 100];
const C: &[u8] = &[b'c'; 100];

#[tokio::test]
async fn a_model_is_kept_under_its_hash_and_listed() {
    let f = Fixture::new(&[("a", &[A])]);
    assert!(f.store.models().await.unwrap().is_empty());
    let paths = f.ensure("a", &StoreUse::default()).await.unwrap();
    assert_eq!(paths, [f.store.dir().join(blob_name(&sha(A)))]);
    assert_eq!(std::fs::read(&paths[0]).unwrap(), A);
    let models = f.store.models().await.unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id.as_str(), sha(A));
    assert_eq!(models[0].name, "Model a");
    assert_eq!(models[0].size_bytes(), 100);
    assert_eq!(f.store.paths(&f.id("a")).await.unwrap(), paths);
    // A second call reuses the file.
    f.ensure("a", &StoreUse::default()).await.unwrap();
    assert_eq!(f.source.asked(), 1);
}

#[tokio::test]
async fn a_split_model_is_found_by_the_names_the_server_expects() {
    let f = Fixture::new(&[("ab", &[A, B]), ("bc", &[B, C])]);
    let paths = f.ensure("ab", &StoreUse::default()).await.unwrap();
    let names: Vec<_> = paths.iter().map(|p| p.file_name().unwrap()).collect();
    assert_eq!(
        names,
        ["model-00001-of-00002.gguf", "model-00002-of-00002.gguf"]
    );
    assert_eq!(std::fs::read(&paths[0]).unwrap(), A);
    assert_eq!(std::fs::read(&paths[1]).unwrap(), B);
    // The part both models have is stored, and fetched, once.
    f.ensure("bc", &StoreUse::default()).await.unwrap();
    assert_eq!(f.source.asked(), 3);
    assert_eq!(f.blobs().len(), 3);
    // Removing one model leaves the shared part to the other.
    f.store.remove(&f.id("ab")).await.unwrap();
    assert!(!paths[0].exists() && !paths[1].parent().unwrap().exists());
    assert_eq!(f.listed().await, ["bc"]);
    assert_eq!(f.blobs().len(), 2);
    let left = f.store.paths(&f.id("bc")).await.unwrap();
    assert_eq!(std::fs::read(&left[0]).unwrap(), B);
}

#[tokio::test]
async fn a_fetch_past_the_limit_removes_what_was_used_longest_ago() {
    let f = Fixture::new(&[("a", &[A]), ("b", &[B]), ("c", &[C])]);
    let in_use = limit(250);
    f.ensure("a", &in_use).await.unwrap();
    f.ensure("b", &in_use).await.unwrap();
    f.store.touch(&f.id("a")).await.unwrap();
    f.ensure("c", &in_use).await.unwrap();
    assert_eq!(f.listed().await, ["a", "c"]);
    assert_eq!(f.blobs().len(), 2);
}

#[tokio::test]
async fn pinned_and_loaded_models_stay_and_a_full_store_says_so() {
    let f = Fixture::new(&[("a", &[A]), ("b", &[B]), ("c", &[C])]);
    let mut in_use = limit(250);
    f.ensure("a", &in_use).await.unwrap();
    f.ensure("b", &in_use).await.unwrap();
    f.store.set_pinned(&f.id("a"), true).await.unwrap();
    in_use.loaded = HashSet::from([f.id("b")]);
    let refused = f.ensure("c", &in_use).await.unwrap_err();
    assert!(matches!(refused, StoreError::NoRoom(_)), "{refused}");
    assert_eq!(f.listed().await, ["a", "b"], "nothing was removed");
    assert_eq!(f.source.asked(), 2, "nothing was fetched");
    // Once b is unloaded it is the one to go, though a is older.
    in_use.loaded.clear();
    f.ensure("c", &in_use).await.unwrap();
    assert_eq!(f.listed().await, ["a", "c"]);
    // A pin survives the model being ensured again.
    f.ensure("a", &in_use).await.unwrap();
    let models = f.store.models().await.unwrap();
    assert!(models.iter().any(|m| m.id == f.id("a") && m.pinned));
    // The person can remove it all the same.
    f.store.remove(&f.id("a")).await.unwrap();
    assert_eq!(f.listed().await, ["c"]);
}

#[tokio::test]
async fn a_full_disk_makes_room_and_a_resumed_part_counts_once() {
    let f = Fixture::new(&[("a", &[A]), ("b", &[B])]);
    let keep = StoreUse {
        limit: StoreLimit {
            limit_bytes: None,
            keep_free_bytes: 50,
        },
        ..StoreUse::default()
    };
    f.ensure("a", &keep).await.unwrap();
    // 60 of b's 100 bytes are on the disk: 40 more leave 50 free.
    let part = format!("{}.1-0.part", blob_name(&sha(B)));
    std::fs::write(f.store.dir().join(part), &B[..60]).unwrap();
    f.ensure_with("b", &keep, 90).await.unwrap();
    assert_eq!(f.listed().await, ["a", "b"]);
    f.store.remove(&f.id("b")).await.unwrap();
    // Without the part, a has to go.
    f.ensure_with("b", &keep, 100).await.unwrap();
    assert_eq!(f.listed().await, ["b"]);
}

#[tokio::test]
async fn a_cached_model_needs_no_room() {
    let f = Fixture::new(&[("a", &[A])]);
    f.ensure("a", &limit(100)).await.unwrap();
    f.ensure("a", &limit(10)).await.unwrap();
    assert_eq!(f.listed().await, ["a"]);
}

#[tokio::test]
async fn files_from_earlier_versions_are_taken_over() {
    let f = Fixture::new(&[("a", &[A]), ("ab", &[A, B]), ("c", &[C])]);
    assert_eq!(f.store.adopt(&f.manifest).await.unwrap(), 0);
    std::fs::create_dir(f.store.dir()).unwrap();
    let write = |name: &str, bytes: &[u8]| {
        std::fs::write(f.store.dir().join(name), bytes).unwrap();
    };
    write("a.gguf", A);
    write("ab-00002-of-00002.gguf", B);
    // Not c: another size, and an unfinished download of the real one.
    write("c.gguf", b"something else");
    write("c.gguf.7-0.part", &C[..10]);
    assert_eq!(f.store.adopt(&f.manifest).await.unwrap(), 2);
    assert_eq!(f.listed().await, ["a", "ab"]);
    assert!(!f.store.dir().join("a.gguf").exists());
    assert!(f.store.dir().join("c.gguf").exists());
    assert_eq!(f.store.adopt(&f.manifest).await.unwrap(), 0);
    f.ensure("ab", &StoreUse::default()).await.unwrap();
    assert_eq!(f.source.asked(), 0, "nothing is fetched again");
    let resumed = format!("{}.7-0.part", blob_name(&sha(C)));
    assert!(f.store.dir().join(resumed).exists());
    f.ensure("c", &StoreUse::default()).await.unwrap();
    assert_eq!(f.listed().await, ["a", "ab", "c"]);
}

#[tokio::test]
async fn a_model_whose_file_is_gone_is_not_listed_and_a_damaged_index_is_an_error() {
    let f = Fixture::new(&[("a", &[A]), ("b", &[B])]);
    f.ensure("a", &StoreUse::default()).await.unwrap();
    let b = f.ensure("b", &StoreUse::default()).await.unwrap();
    std::fs::remove_file(&b[0]).unwrap();
    assert_eq!(f.listed().await, ["a"]);
    let missing = f.store.paths(&f.id("b")).await.unwrap_err();
    assert!(matches!(missing, StoreError::NotStored));

    let index = f.store.dir().join("index.json");
    let good = std::fs::read_to_string(&index).unwrap();
    for bad in [
        "not json".to_string(),
        good.replace("\"version\": 1", "\"version\": 2"),
        good.replace(
            &format!("\"sha256\": \"{}\"", sha(A)),
            "\"sha256\": \"../x\"",
        ),
    ] {
        assert_ne!(bad, good);
        std::fs::write(&index, &bad).unwrap();
        let refused = f.ensure("a", &limit(10)).await.unwrap_err();
        assert!(matches!(refused, StoreError::Index { .. }), "{refused}");
        assert_eq!(std::fs::read_to_string(&index).unwrap(), bad);
    }
    // Moved away, the files are listed again.
    std::fs::remove_file(&index).unwrap();
    assert_eq!(f.store.adopt(&f.manifest).await.unwrap(), 1);
    assert_eq!(f.listed().await, ["a"]);
}

#[tokio::test]
async fn the_store_serves_the_catalogues_files_by_hash_only() {
    let f = Fixture::new(&[("a", &[A]), ("b", &[B])]);
    f.ensure("a", &StoreUse::default()).await.unwrap();
    std::fs::write(f.store.dir().join(blob_name(&sha(C))), C).unwrap();
    let served = f.store.weight_store(&f.manifest);
    let asked = [sha(A), sha(B), sha(C)];
    assert_eq!(served.held(&asked).await, [sha(A)]);
    assert_eq!(served.open_range(&sha(A), 0).await.unwrap().total, 100);
}
