// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The storage limit: the default free space kept, the room a fetch has,
//! and which files make room.

use isonomic_model_library::{
    default_keep_free, plan_eviction, room, NoRoom, StoreLimit, StoredFile,
};

const GIB: u64 = 1024 * 1024 * 1024;

fn file(hash: &str, gib: u64, last_used: u64) -> StoredFile {
    StoredFile {
        sha256: hash.into(),
        bytes: gib * GIB,
        last_used,
        pinned: false,
        loaded: false,
        last_copy: false,
    }
}

#[test]
fn the_default_keeps_the_larger_of_20_gib_and_15_percent_free() {
    assert_eq!(default_keep_free(100 * GIB), 20 * GIB);
    assert_eq!(default_keep_free(1000 * GIB), 150 * GIB);
}

#[test]
fn room_is_the_smaller_of_the_limit_and_the_disk() {
    let files = [file("a", 30, 1), file("b", 10, 2)];
    let no_limit = StoreLimit {
        limit_bytes: None,
        keep_free_bytes: 20 * GIB,
    };
    assert_eq!(room(&files, &no_limit, 50 * GIB), 30 * GIB);
    assert_eq!(room(&files, &no_limit, 10 * GIB), 0);
    let limited = StoreLimit {
        limit_bytes: Some(50 * GIB),
        ..no_limit
    };
    assert_eq!(room(&files, &limited, 500 * GIB), 10 * GIB);
}

#[test]
fn nothing_goes_when_the_fetch_fits() {
    let files = [file("a", 30, 1)];
    let limit = StoreLimit {
        limit_bytes: None,
        keep_free_bytes: 0,
    };
    let plan = plan_eviction(&files, &limit, 100 * GIB, 40 * GIB).unwrap();
    assert!(plan.remove.is_empty());
    assert_eq!(plan.room_after, 100 * GIB);
}

#[test]
fn the_least_recently_used_removable_files_go_first() {
    let mut pinned = file("pinned", 40, 0);
    pinned.pinned = true;
    let mut loaded = file("loaded", 40, 0);
    loaded.loaded = true;
    let mut only = file("only-copy", 40, 0);
    only.last_copy = true;
    let files = [
        pinned,
        loaded,
        only,
        file("new", 10, 9),
        file("old", 10, 1),
        file("middle", 10, 5),
    ];
    let limit = StoreLimit {
        limit_bytes: Some(160 * GIB),
        keep_free_bytes: 0,
    };
    // 150 GiB used of 160: 10 GiB of room; 25 GiB are needed.
    let plan = plan_eviction(&files, &limit, 500 * GIB, 25 * GIB).unwrap();
    assert_eq!(plan.remove, vec!["old".to_string(), "middle".to_string()]);
    assert_eq!(plan.room_after, 30 * GIB);

    // Pinned, loaded and last copies are never chosen, even when that
    // means no room.
    let err = plan_eviction(&files, &limit, 500 * GIB, 100 * GIB).unwrap_err();
    assert_eq!(
        err,
        NoRoom {
            need_bytes: 100 * GIB,
            could_make: 40 * GIB
        }
    );
}

#[test]
fn removing_a_file_frees_the_disk_too() {
    let files = [file("a", 30, 1), file("b", 30, 2)];
    let limit = StoreLimit {
        limit_bytes: None,
        keep_free_bytes: 20 * GIB,
    };
    // 25 GiB free on the disk, 5 above what is kept: one file must go.
    let plan = plan_eviction(&files, &limit, 25 * GIB, 20 * GIB).unwrap();
    assert_eq!(plan.remove, vec!["a".to_string()]);
    assert_eq!(plan.room_after, 35 * GIB);
}

#[test]
fn a_file_shared_with_a_pinned_model_stays() {
    // The same file listed under two models, one of them pinned.
    let mut pinned = file("shared", 10, 1);
    pinned.pinned = true;
    let files = [file("shared", 10, 1), pinned, file("other", 10, 2)];
    let limit = StoreLimit {
        limit_bytes: Some(30 * GIB),
        keep_free_bytes: 0,
    };
    // Counted once: 20 GiB used of 30.
    assert_eq!(room(&files, &limit, 100 * GIB), 10 * GIB);
    let eviction = plan_eviction(&files, &limit, 100 * GIB, 20 * GIB).unwrap();
    assert_eq!(eviction.remove, vec!["other".to_string()]);
    assert_eq!(
        plan_eviction(&files, &limit, 100 * GIB, 30 * GIB),
        Err(NoRoom {
            need_bytes: 30 * GIB,
            could_make: 20 * GIB
        })
    );
}

#[test]
fn a_shared_file_goes_once_when_every_listing_may_go() {
    let files = [file("shared", 10, 1), file("shared", 10, 5)];
    let limit = StoreLimit {
        limit_bytes: Some(10 * GIB),
        keep_free_bytes: 0,
    };
    let eviction = plan_eviction(&files, &limit, 100 * GIB, 10 * GIB).unwrap();
    assert_eq!(eviction.remove, vec!["shared".to_string()]);
    assert_eq!(eviction.room_after, 10 * GIB);
}
