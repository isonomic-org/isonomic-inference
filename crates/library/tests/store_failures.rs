// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The model store when something is in the way: a busy file, a damaged
//! one, a full disk, a drive without locks or links.

mod support;

use isonomic_model_library::{blob_name, StoreError, StoreUse, WeightSource};
use support::store::{limit, options, sha, Fixture, Held, Memory};

const A: &[u8] = &[b'a'; 100];
const B: &[u8] = &[b'b'; 100];
const C: &[u8] = &[b'c'; 100];
const D: &[u8] = &[b'd'; 100];

/// Another open of the lock file stands in for another process.
fn hold(f: &Fixture, name: &str) -> std::fs::File {
    let path = f.store.dir().join(format!("{name}.lock"));
    let other = std::fs::File::create(path).unwrap();
    other.lock().unwrap();
    other
}

/// The lock file cannot be made: its path is a directory.
fn without_lock(f: &Fixture, name: &str) {
    let path = f.store.dir().join(format!("{name}.lock"));
    let _ = std::fs::remove_file(&path);
    std::fs::create_dir(path).unwrap();
}

#[tokio::test]
async fn a_model_with_one_busy_file_stays_whole() {
    let f = Fixture::new(&[("ab", &[A, B]), ("c", &[C])]);
    f.ensure("ab", &StoreUse::default()).await.unwrap();
    for part in [A, B] {
        // One of the two would be enough for c.
        let other = hold(&f, &blob_name(&sha(part)));
        let refused = f.ensure("c", &limit(250)).await.unwrap_err();
        assert!(matches!(refused, StoreError::NoRoom(_)), "{refused}");
        assert_eq!(f.listed().await, ["ab"]);
        drop(other);
    }
    f.ensure("c", &limit(250)).await.unwrap();
    assert_eq!(f.listed().await, ["c"]);
}

#[tokio::test]
async fn a_pin_outlives_a_damaged_file() {
    let f = Fixture::new(&[("a", &[A]), ("b", &[B])]);
    let in_use = limit(250);
    let paths = f.ensure("a", &in_use).await.unwrap();
    f.ensure("b", &in_use).await.unwrap();
    f.store.set_pinned(&f.id("a"), true).await.unwrap();
    std::fs::write(&paths[0], b"damaged").unwrap();
    let held = Held::new(&f.source);
    let opts = options(1 << 40);
    let sources: [&dyn WeightSource; 1] = [&held];
    let again = f
        .store
        .ensure(f.entry("a"), &sources, &opts, &in_use, |_| {});
    let meanwhile = async {
        held.reached.notified().await;
        assert_eq!(f.listed().await, ["b"]);
        // Reads the index and writes it again.
        f.store.touch(&f.id("b")).await.unwrap();
        held.go.notify_one();
    };
    let (again, ()) = tokio::join!(again, meanwhile);
    again.unwrap();
    let models = f.store.models().await.unwrap();
    let a = models.iter().find(|m| m.id == f.id("a")).unwrap();
    assert!(a.pinned);

    // One that cannot be had again can still be removed.
    std::fs::remove_file(&paths[0]).unwrap();
    f.store.remove(&f.id("a")).await.unwrap();
    f.ensure("a", &in_use).await.unwrap();
    let models = f.store.models().await.unwrap();
    assert!(models.iter().all(|m| !m.pinned));
}

#[tokio::test]
async fn a_part_two_fetches_bring_comes_once() {
    let f = Fixture::new(&[("ab", &[A, B]), ("cb", &[C, B]), ("d", &[D])]);
    let opts = options(1 << 40);
    let in_use = limit(1 << 40);
    let half = Memory::new(&[A, C]);
    for id in ["ab", "cb"] {
        f.store
            .ensure(f.entry(id), &[&half], &opts, &in_use, |_| {})
            .await
            .unwrap_err();
    }
    let _ab = hold(&f, &format!("{}.fetch", f.id("ab")));
    let _cb = hold(&f, &format!("{}.fetch", f.id("cb")));
    // b's 100 bytes are to come, which leaves 150 for d.
    f.ensure_with("d", &in_use, 250).await.unwrap();
}

#[tokio::test]
async fn without_locks_across_processes_nothing_goes_for_room() {
    let f = Fixture::new(&[("a", &[A]), ("b", &[B])]);
    f.ensure("a", &StoreUse::default()).await.unwrap();
    without_lock(&f, &blob_name(&sha(A)));
    let refused = f.ensure("b", &limit(150)).await.unwrap_err();
    assert!(matches!(refused, StoreError::NoRoom(_)), "{refused}");
    assert_eq!(f.listed().await, ["a"]);
    // The person may still remove it.
    f.store.remove(&f.id("a")).await.unwrap();
    assert!(f.blobs().is_empty());

    // Nor is another process known to have given up a fetch, unless it
    // said so when it failed.
    let f = Fixture::new(&[("ab", &[A, B]), ("c", &[C])]);
    std::fs::create_dir(f.store.dir()).unwrap();
    without_lock(&f, &format!("{}.fetch", f.id("ab")));
    let half = Memory::new(&[A]);
    let opts = options(1 << 40);
    let in_use = limit(250);
    let held = Held::new(&half);
    let sources: [&dyn WeightSource; 1] = [&held];
    {
        let fetch = f
            .store
            .ensure(f.entry("ab"), &sources, &opts, &in_use, |_| {});
        tokio::select! {
            _ = fetch => panic!("the source is held"),
            _ = held.reached.notified() => {}
        }
        // Dropped here, without a word.
    }
    let refused = f.ensure("c", &limit(150)).await.unwrap_err();
    assert!(matches!(refused, StoreError::NoRoom(_)), "{refused}");
    f.store
        .ensure(f.entry("ab"), &[&half], &opts, &in_use, |_| {})
        .await
        .unwrap_err();
    f.ensure("c", &limit(150)).await.unwrap();
    assert_eq!(f.blobs(), [blob_name(&sha(C))]);
}

/// Every write of the index fails as on a full disk.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn on_a_full_disk_models_start_and_can_be_removed() {
    let f = Fixture::new(&[("a", &[A])]);
    let paths = f.ensure("a", &StoreUse::default()).await.unwrap();
    let new_index = f.store.dir().join("index.json.new");
    std::os::unix::fs::symlink("/dev/full", new_index).unwrap();
    let again = f.ensure("a", &StoreUse::default()).await.unwrap();
    assert_eq!(again, paths);
    // Here the disk stays full, so the index is still not written.
    f.store.remove(&f.id("a")).await.unwrap_err();
    assert!(f.blobs().is_empty());
    assert!(f.listed().await.is_empty());
}

#[tokio::test]
async fn nothing_goes_for_a_split_model_the_drive_cannot_hold() {
    let f = Fixture::new(&[("a", &[A]), ("bc", &[B, C])]);
    f.ensure("a", &limit(250)).await.unwrap();
    // No directory can be made for the links.
    std::fs::write(f.store.dir().join("split"), b"").unwrap();
    let refused = f.ensure("bc", &limit(250)).await.unwrap_err();
    assert!(refused.to_string().contains("links"), "{refused}");
    assert_eq!(f.listed().await, ["a"]);
    assert_eq!(f.source.asked(), 1, "nothing was fetched for it");
}
