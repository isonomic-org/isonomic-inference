// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Making room in the model store: what counts, what goes, and what stays
//! when a fetch fails or several run at once.

mod support;

use isonomic_model_library::{blob_name, StoreError, StoreUse, WeightSource};
use support::store::{limit, options, sha, Fixture, Held, Memory};

const A: &[u8] = &[b'a'; 100];
const B: &[u8] = &[b'b'; 100];
const C: &[u8] = &[b'c'; 100];

#[tokio::test]
async fn a_fetch_counts_what_another_one_is_bringing() {
    let f = Fixture::new(&[("a", &[A]), ("b", &[B]), ("c", &[C])]);
    let in_use = limit(250);
    f.ensure("a", &in_use).await.unwrap();
    let held = Held::new(&f.source);
    let opts = options(1 << 40);
    let sources: [&dyn WeightSource; 1] = [&held];
    let slow = f
        .store
        .ensure(f.entry("b"), &sources, &opts, &in_use, |_| {});
    let second = async {
        held.reached.notified().await;
        // a and the coming b leave 50 bytes, so a goes for c.
        let done = f.ensure("c", &in_use).await;
        held.go.notify_one();
        done
    };
    let (slow, second) = tokio::join!(slow, second);
    slow.unwrap();
    second.unwrap();
    assert_eq!(f.listed().await, ["b", "c"]);
}

#[tokio::test]
async fn two_calls_for_one_model_need_its_room_once() {
    let f = Fixture::new(&[("a", &[A]), ("b", &[B])]);
    let in_use = limit(200);
    f.ensure("a", &in_use).await.unwrap();
    let held = Held::new(&f.source);
    let opts = options(1 << 40);
    let sources: [&dyn WeightSource; 1] = [&held];
    let ensure = || {
        f.store
            .ensure(f.entry("b"), &sources, &opts, &in_use, |_| {})
    };
    let let_go = async {
        held.reached.notified().await;
        held.go.notify_one();
    };
    let (first, second, ()) = tokio::join!(ensure(), ensure(), let_go);
    assert_eq!(first.unwrap(), second.unwrap());
    assert_eq!(f.source.asked(), 2, "each file was fetched once");
    assert_eq!(f.listed().await, ["a", "b"], "nothing went for it");
}

#[tokio::test]
async fn a_damaged_file_is_fetched_again_into_its_own_room() {
    let f = Fixture::new(&[("a", &[A]), ("b", &[B])]);
    f.ensure("a", &limit(200)).await.unwrap();
    let paths = f.ensure("b", &limit(200)).await.unwrap();
    std::fs::write(&paths[0], &B[..70]).unwrap();
    f.ensure("b", &limit(200)).await.unwrap();
    assert_eq!(std::fs::read(&paths[0]).unwrap(), B);
    assert_eq!(f.listed().await, ["a", "b"]);
}

#[tokio::test]
async fn a_part_the_wanted_model_shares_is_not_room() {
    let small = &A[..10];
    let f = Fixture::new(&[("ab", &[small, B]), ("bc", &[B, C])]);
    f.ensure("ab", &limit(190)).await.unwrap();
    let refused = f.ensure("bc", &limit(190)).await.unwrap_err();
    assert!(matches!(refused, StoreError::NoRoom(_)), "{refused}");
    assert_eq!(f.listed().await, ["ab"]);
    f.ensure("bc", &limit(200)).await.unwrap();
    assert_eq!(f.listed().await, ["bc"]);
    assert_eq!(f.blobs().len(), 2);
}

#[tokio::test]
async fn nothing_is_removed_for_a_model_no_source_has() {
    let f = Fixture::new(&[("a", &[A]), ("b", &[B])]);
    f.ensure("a", &limit(150)).await.unwrap();
    let nothing = Memory::new(&[]);
    let opts = options(1 << 40);
    for sources in [&[][..], &[&nothing as &dyn WeightSource]] {
        let failed = f
            .store
            .ensure(f.entry("b"), sources, &opts, &limit(150), |_| {})
            .await
            .unwrap_err();
        assert!(matches!(failed, StoreError::Model(_)), "{failed}");
        assert_eq!(f.listed().await, ["a"]);
    }
    f.ensure("b", &limit(150)).await.unwrap();
    assert_eq!(f.listed().await, ["b"]);
}

#[tokio::test]
async fn what_a_failed_fetch_left_counts_and_goes_first() {
    let f = Fixture::new(&[("ab", &[A, B]), ("c", &[C])]);
    // The second part cannot be had: the first is left without a model.
    let half = Memory::new(&[A]);
    let opts = options(1 << 40);
    f.store
        .ensure(f.entry("ab"), &[&half], &opts, &limit(250), |_| {})
        .await
        .unwrap_err();
    assert!(f.listed().await.is_empty());
    assert_eq!(f.blobs(), [blob_name(&sha(A))]);
    // It counts, so it goes for c.
    f.ensure("c", &limit(150)).await.unwrap();
    assert_eq!(f.blobs(), [blob_name(&sha(C))]);

    // A model that lost a part: the other part is left over too.
    let f = Fixture::new(&[("ab", &[A, B]), ("c", &[C])]);
    f.ensure("ab", &limit(250)).await.unwrap();
    std::fs::remove_file(f.store.dir().join(blob_name(&sha(B)))).unwrap();
    f.ensure("c", &limit(150)).await.unwrap();
    assert_eq!(f.blobs(), [blob_name(&sha(C))]);
}

#[tokio::test]
async fn a_file_the_index_does_not_know_counts_but_stays() {
    let f = Fixture::new(&[("a", &[A]), ("b", &[B])]);
    f.ensure("a", &StoreUse::default()).await.unwrap();
    // It could be an import, listed in an index that was lost.
    std::fs::remove_file(f.store.dir().join("index.json")).unwrap();
    let refused = f.ensure("b", &limit(150)).await.unwrap_err();
    assert!(matches!(refused, StoreError::NoRoom(_)), "{refused}");
    assert_eq!(f.blobs(), [blob_name(&sha(A))]);
}

/// Another open of the lock file stands in for another process.
fn hold(f: &Fixture, name: &str) -> std::fs::File {
    let path = f.store.dir().join(format!("{name}.lock"));
    let other = std::fs::File::create(path).unwrap();
    other.lock().unwrap();
    other
}

#[tokio::test]
async fn a_file_someone_works_on_is_neither_waited_for_nor_room() {
    let f = Fixture::new(&[("a", &[A]), ("b", &[B])]);
    f.ensure("a", &StoreUse::default()).await.unwrap();
    let other = hold(&f, &blob_name(&sha(A)));
    let refused = f.ensure("b", &limit(150)).await.unwrap_err();
    assert!(matches!(refused, StoreError::NoRoom(_)), "{refused}");
    assert_eq!(f.listed().await, ["a"]);
    // The person's wish is noted, and the file goes once room is needed.
    f.store.remove(&f.id("a")).await.unwrap();
    assert!(f.listed().await.is_empty());
    assert_eq!(f.blobs(), [blob_name(&sha(A))]);
    drop(other);
    f.ensure("b", &limit(150)).await.unwrap();
    assert_eq!(f.blobs(), [blob_name(&sha(B))]);
}

#[tokio::test]
async fn the_parts_another_process_has_fetched_so_far_stay() {
    let f = Fixture::new(&[("ab", &[A, B]), ("c", &[C])]);
    // It has the first part, and is still at the second.
    let half = Memory::new(&[A]);
    let held = Held::new(&half);
    let opts = options(1 << 40);
    let in_use = limit(250);
    let sources: [&dyn WeightSource; 1] = [&held];
    {
        let fetch = f
            .store
            .ensure(f.entry("ab"), &sources, &opts, &in_use, |_| {});
        let first = async {
            held.reached.notified().await;
            held.go.notify_one();
            held.reached.notified().await;
        };
        tokio::select! {
            _ = fetch => panic!("the second part is held"),
            () = first => {}
        }
    }
    let other = hold(&f, &format!("{}.fetch", f.id("ab")));
    let refused = f.ensure("c", &limit(250)).await.unwrap_err();
    assert!(matches!(refused, StoreError::NoRoom(_)), "{refused}");
    assert_eq!(f.blobs(), [blob_name(&sha(A))]);
    // Once it gives up, what it left is free to go.
    drop(other);
    f.ensure("c", &limit(150)).await.unwrap();
    assert_eq!(f.blobs(), [blob_name(&sha(C))]);
}

#[tokio::test]
async fn a_fetch_given_up_leaves_nothing_that_stays() {
    let f = Fixture::new(&[("ab", &[A, B]), ("c", &[C])]);
    f.ensure("ab", &limit(250)).await.unwrap();
    std::fs::write(f.store.dir().join(blob_name(&sha(B))), b"damaged").unwrap();
    let held = Held::new(&f.source);
    let opts = options(1 << 40);
    let sources: [&dyn WeightSource; 1] = [&held];
    let in_use = limit(250);
    {
        let again = f
            .store
            .ensure(f.entry("ab"), &sources, &opts, &in_use, |_| {});
        tokio::select! {
            _ = again => panic!("the source is held"),
            _ = held.reached.notified() => {}
        }
        // Dropped here: the caller gave up.
    }
    // Its damaged file is gone, so ab is no model any more.
    assert!(f.listed().await.is_empty());
    f.ensure("c", &limit(100)).await.unwrap();
    assert_eq!(f.blobs(), [blob_name(&sha(C))]);
}

#[tokio::test]
async fn a_finished_part_file_needs_no_source() {
    let f = Fixture::new(&[("a", &[A]), ("b", &[B])]);
    f.ensure("a", &limit(150)).await.unwrap();
    let part = format!("{}.1-0.part", blob_name(&sha(B)));
    std::fs::write(f.store.dir().join(part), B).unwrap();
    let nothing = Memory::new(&[]);
    let opts = options(1 << 40);
    f.store
        .ensure(f.entry("b"), &[&nothing], &opts, &limit(150), |_| {})
        .await
        .unwrap();
    assert_eq!(f.listed().await, ["b"]);
    assert_eq!(nothing.asked(), 0);
}

#[tokio::test]
async fn one_file_of_an_earlier_versions_model_can_go() {
    let f = Fixture::new(&[("ab", &[A, B]), ("c", &[C])]);
    std::fs::create_dir(f.store.dir()).unwrap();
    std::fs::write(f.store.dir().join("ab-00001-of-00002.gguf"), A).unwrap();
    assert_eq!(f.store.adopt(&f.manifest).await.unwrap(), 0);
    assert_eq!(f.blobs(), [blob_name(&sha(A))]);
    f.ensure("c", &limit(150)).await.unwrap();
    assert_eq!(f.blobs(), [blob_name(&sha(C))]);
}
