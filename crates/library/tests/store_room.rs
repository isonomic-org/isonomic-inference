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

#[tokio::test]
async fn a_file_someone_works_on_is_not_waited_for() {
    let f = Fixture::new(&[("a", &[A]), ("b", &[B])]);
    f.ensure("a", &StoreUse::default()).await.unwrap();
    // Another open of the lock file stands in for another process.
    let lock = f.store.dir().join(format!("{}.lock", blob_name(&sha(A))));
    let other = std::fs::File::open(lock).unwrap();
    other.lock().unwrap();
    f.store.remove(&f.id("a")).await.unwrap();
    assert!(f.listed().await.is_empty());
    assert_eq!(f.blobs(), [blob_name(&sha(A))]);
    other.unlock().unwrap();
    // It goes once room is needed.
    f.ensure("b", &limit(150)).await.unwrap();
    assert_eq!(f.blobs(), [blob_name(&sha(B))]);
}
