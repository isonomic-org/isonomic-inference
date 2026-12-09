// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! One `ensure_model` at a time per model file, in this process and across
//! processes that share a models directory.
//!
//! A second caller for the same file waits for the first one and then finds
//! the verified file in the cache instead of fetching it again. Within a
//! process the callers queue on a mutex; across processes they queue on an
//! advisory lock on `<file>.lock` next to the model file, which the
//! operating system releases when the holder exits, even when it is killed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

type FileLock = tokio::sync::Mutex<()>;

fn table() -> &'static Mutex<HashMap<PathBuf, Weak<FileLock>>> {
    static TABLE: OnceLock<Mutex<HashMap<PathBuf, Weak<FileLock>>>> = OnceLock::new();
    TABLE.get_or_init(Default::default)
}

/// The suffix of the lock file next to a model file.
pub(crate) const LOCK_SUFFIX: &str = ".lock";

/// Held while one caller checks, fetches or replaces the file at a path.
pub(crate) struct FileGuard {
    // Dropped in order: the lock across processes first, then the one in
    // this process.
    _across: std::fs::File,
    _guard: tokio::sync::OwnedMutexGuard<()>,
}

/// Wait until no other caller, in this process or another one, works on
/// `path`. Callers must pass the same spelling of a path (the download
/// canonicalizes the models directory first).
pub(crate) async fn lock_file(path: &Path) -> std::io::Result<FileGuard> {
    let lock = {
        let mut table = table().lock().unwrap_or_else(|e| e.into_inner());
        table.retain(|_, lock| lock.strong_count() > 0);
        match table.get(path).and_then(Weak::upgrade) {
            Some(lock) => lock,
            None => {
                let lock = Arc::new(FileLock::new(()));
                table.insert(path.to_path_buf(), Arc::downgrade(&lock));
                lock
            }
        }
    };
    let guard = lock.lock_owned().await;
    // Only one caller per process waits on the operating system's lock, so
    // a blocking thread is used for at most one wait per file.
    let mut lock_path = path.as_os_str().to_owned();
    lock_path.push(LOCK_SUFFIX);
    let across = tokio::task::spawn_blocking(move || {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)?;
        file.lock()?;
        Ok::<_, std::io::Error>(file)
    })
    .await
    .map_err(std::io::Error::other)??;
    Ok(FileGuard {
        _across: across,
        _guard: guard,
    })
}

#[cfg(test)]
mod tests {
    use super::{lock_file, table, LOCK_SUFFIX};

    #[tokio::test]
    async fn one_holder_per_path_and_no_entry_left_after_use() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.gguf");
        let b = dir.path().join("b.gguf");
        let held = lock_file(&a).await.unwrap();
        // Another path is free while `a` is held.
        drop(lock_file(&b).await.unwrap());
        let second = tokio::spawn({
            let a = a.clone();
            async move { drop(lock_file(&a).await.unwrap()) }
        });
        tokio::task::yield_now().await;
        assert!(!second.is_finished(), "a second holder got the same path");
        drop(held);
        second.await.unwrap();
        drop(lock_file(&dir.path().join("c.gguf")).await.unwrap());
        let table = table().lock().unwrap();
        assert!(table
            .iter()
            .filter(|(path, _)| path.starts_with(dir.path()))
            .all(|(_, lock)| lock.strong_count() == 0));
    }

    #[tokio::test]
    async fn the_lock_is_held_across_processes_until_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("m.gguf");
        let held = lock_file(&model).await.unwrap();
        // Another open of the lock file stands in for another process: the
        // operating system's lock belongs to an open file, not a process.
        let lock_path = dir.path().join(format!("m.gguf{LOCK_SUFFIX}"));
        let other = std::fs::File::open(&lock_path).unwrap();
        assert!(other.try_lock().is_err());
        drop(held);
        other.try_lock().unwrap();
        // While the other holds it, a caller here waits until it lets go.
        let waiting = tokio::spawn(async move { lock_file(&model).await.map(drop) });
        other.unlock().unwrap();
        waiting.await.unwrap().unwrap();
    }
}
