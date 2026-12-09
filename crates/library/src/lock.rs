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
    /// The lock across processes, when the models directory allows one.
    across: Option<std::fs::File>,
    _guard: tokio::sync::OwnedMutexGuard<()>,
}

impl Drop for FileGuard {
    fn drop(&mut self) {
        // Let go of the lock across processes at once, before the one in
        // this process; closing the file alone may release it later on some
        // systems.
        if let Some(file) = self.across.take() {
            let _ = file.unlock();
        }
    }
}

/// Wait until no other caller, in this process or another one, works on
/// `path`. Callers must pass the same spelling of a path (the download
/// canonicalizes the models directory first).
///
/// The wait for another process cannot be interrupted: a caller that gives
/// up stops waiting, but this process's place in the queue is kept until the
/// other process lets go or exits, so at most one thread per file waits on
/// it. Where no lock file can be made or locked (a read-only models
/// directory, a file system without locks), only the lock within this
/// process is taken, as before.
pub(crate) async fn lock_file(path: &Path) -> FileGuard {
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
    let guard = Arc::clone(&lock).lock_owned().await;
    let mut lock_path = path.as_os_str().to_owned();
    lock_path.push(LOCK_SUFFIX);
    // The guard of this process goes along to the blocking wait: if the
    // caller gives up, it is let go only when that wait ends, so a later
    // caller here never starts a second wait for the same file.
    let waited = tokio::task::spawn_blocking(move || {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .and_then(|file| file.lock().map(|()| file));
        (file.ok(), guard)
    })
    .await;
    match waited {
        Ok((across, guard)) => FileGuard {
            across,
            _guard: guard,
        },
        // The blocking task cannot fail short of a panic in the standard
        // library; take the lock of this process again and go on with it.
        Err(_) => FileGuard {
            across: None,
            _guard: lock.lock_owned().await,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{lock_file, table, LOCK_SUFFIX};

    #[tokio::test]
    async fn one_holder_per_path_and_no_entry_left_after_use() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.gguf");
        let b = dir.path().join("b.gguf");
        let held = lock_file(&a).await;
        // Another path is free while `a` is held.
        drop(lock_file(&b).await);
        let second = tokio::spawn({
            let a = a.clone();
            async move { drop(lock_file(&a).await) }
        });
        tokio::task::yield_now().await;
        assert!(!second.is_finished(), "a second holder got the same path");
        drop(held);
        second.await.unwrap();
        drop(lock_file(&dir.path().join("c.gguf")).await);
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
        let held = lock_file(&model).await;
        // Another open of the lock file stands in for another process: the
        // operating system's lock belongs to an open file, not a process.
        let lock_path = dir.path().join(format!("m.gguf{LOCK_SUFFIX}"));
        let other = std::fs::File::open(&lock_path).unwrap();
        assert!(other.try_lock().is_err());
        drop(held);
        other.try_lock().unwrap();
        other.unlock().unwrap();
    }

    #[tokio::test]
    async fn a_caller_that_gives_up_keeps_one_wait_and_the_next_one_follows() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("m.gguf");
        let lock_path = dir.path().join(format!("m.gguf{LOCK_SUFFIX}"));
        let other = std::fs::File::create(&lock_path).unwrap();
        other.lock().unwrap();
        // A caller waits for the other process, then gives up.
        let first = tokio::spawn({
            let model = model.clone();
            async move { drop(lock_file(&model).await) }
        });
        first.abort();
        let _ = first.await;
        // The next caller here queues behind that wait, and gets the lock
        // once the other process lets go.
        let second = tokio::spawn({
            let model = model.clone();
            async move { drop(lock_file(&model).await) }
        });
        other.unlock().unwrap();
        second.await.unwrap();
        // Nothing holds it any more.
        let check = std::fs::File::open(&lock_path).unwrap();
        check.try_lock().unwrap();
    }

    #[tokio::test]
    async fn without_a_lock_file_only_this_process_is_ordered() {
        let dir = tempfile::tempdir().unwrap();
        // The lock file cannot be made: its path is a directory.
        std::fs::create_dir(dir.path().join(format!("m.gguf{LOCK_SUFFIX}"))).unwrap();
        let guard = lock_file(&dir.path().join("m.gguf")).await;
        assert!(guard.across.is_none());
    }
}
