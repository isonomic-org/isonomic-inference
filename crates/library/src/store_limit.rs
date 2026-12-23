// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The storage limit for weight files, and which files go when a fetch
//! needs room.
//!
//! Pure: the engine says which files are pinned, loaded, the last copy
//! among the person's devices, and when each was last used; this decides.
//! [`crate::WeightStore::remove`] then removes them.

const GIB: u64 = 1024 * 1024 * 1024;

/// The free space kept on a disk of `disk_bytes` unless the person sets
/// another: the larger of 20 GiB and 15 % of the disk.
pub fn default_keep_free(disk_bytes: u64) -> u64 {
    (20 * GIB).max(disk_bytes / 100 * 15)
}

/// What the person set for the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StoreLimit {
    /// The most bytes of weight files kept; `None` for no limit but free
    /// space.
    pub limit_bytes: Option<u64>,
    /// Free space never written into.
    pub keep_free_bytes: u64,
}

/// One weight file in the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredFile {
    pub sha256: String,
    pub bytes: u64,
    /// When it was last loaded or fetched, in any unit that orders.
    pub last_used: u64,
    /// Part of a model the person pinned: never removed automatically.
    pub pinned: bool,
    /// Part of a model loaded now.
    pub loaded: bool,
    /// The last copy among the person's devices of a model that has no
    /// published source to fetch it from again.
    pub last_copy: bool,
}

impl StoredFile {
    fn removable(&self) -> bool {
        !self.pinned && !self.loaded && !self.last_copy
    }
}

/// The files to remove, least recently used first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Eviction {
    pub remove: Vec<String>,
    /// The room there will be once they are gone.
    pub room_after: u64,
}

/// No choice of removable files makes enough room.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("needs {need_bytes} bytes; at most {could_make} can be made room for")]
pub struct NoRoom {
    pub need_bytes: u64,
    pub could_make: u64,
}

/// The room for new weight files: the smaller of what the limit leaves
/// and what the disk has above the free space kept.
pub fn room(files: &[StoredFile], limit: &StoreLimit, free_bytes: u64) -> u64 {
    // A file listed under several models is counted once.
    let used = files
        .iter()
        .enumerate()
        .filter(|(i, f)| {
            !files[..*i]
                .iter()
                .any(|g| g.sha256.eq_ignore_ascii_case(&f.sha256))
        })
        .fold(0u64, |sum, (_, f)| sum.saturating_add(f.bytes));
    let by_disk = free_bytes.saturating_sub(limit.keep_free_bytes);
    match limit.limit_bytes {
        Some(limit) => by_disk.min(limit.saturating_sub(used)),
        None => by_disk,
    }
}

/// Which files to remove so that `need_bytes` fit: none when they already
/// do; otherwise removable files, least recently used first, until they
/// fit. Removing a file frees its bytes on the disk and under the limit.
pub fn plan_eviction(
    files: &[StoredFile],
    limit: &StoreLimit,
    free_bytes: u64,
    need_bytes: u64,
) -> Result<Eviction, NoRoom> {
    let mut room_now = room(files, limit, free_bytes);
    // One file may be listed under several models (a shared part). It is
    // removable only when every listing is, and it was last used when any
    // of them was.
    let same = |a: &StoredFile, b: &StoredFile| a.sha256.eq_ignore_ascii_case(&b.sha256);
    let last_used = |f: &StoredFile| {
        files
            .iter()
            .filter(|g| same(f, g))
            .map(|g| g.last_used)
            .max()
            .unwrap_or(f.last_used)
    };
    let mut candidates: Vec<&StoredFile> = files
        .iter()
        .filter(|f| {
            files
                .iter()
                .filter(|g| same(f, g))
                .all(StoredFile::removable)
        })
        .collect();
    candidates.sort_by(|a, b| {
        last_used(a)
            .cmp(&last_used(b))
            .then_with(|| a.sha256.cmp(&b.sha256))
    });
    let mut remove: Vec<String> = Vec::new();
    let mut free = free_bytes;
    let mut kept: Vec<StoredFile> = files.to_vec();
    for file in candidates {
        if room_now >= need_bytes {
            break;
        }
        if remove.iter().any(|h| h.eq_ignore_ascii_case(&file.sha256)) {
            continue;
        }
        free = free.saturating_add(file.bytes);
        kept.retain(|f| !same(f, file));
        remove.push(file.sha256.clone());
        room_now = room(&kept, limit, free);
    }
    if room_now >= need_bytes {
        Ok(Eviction {
            remove,
            room_after: room_now,
        })
    } else {
        Err(NoRoom {
            need_bytes,
            could_make: room_now,
        })
    }
}
