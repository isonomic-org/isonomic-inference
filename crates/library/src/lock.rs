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

/// The lock for `path` within this process.
fn process_lock(path: &Path) -> Arc<FileLock> {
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
}

/// [`lock_file`] without waiting: `None` while another caller, in this
/// process or another one, works on `path`.
pub(crate) fn try_lock_file(path: &Path) -> Option<FileGuard> {
    let guard = process_lock(path).try_lock_owned().ok()?;
    let mut lock_path = path.as_os_str().to_owned();
    lock_path.push(LOCK_SUFFIX);
    let across = match open_lock_file(Path::new(&lock_path)) {
        None => None,
        Some(file) => match file.try_lock() {
            Ok(()) => Some(file),
            Err(std::fs::TryLockError::WouldBlock) => return None,
            Err(std::fs::TryLockError::Error(_)) => None,
        },
    };
    Some(FileGuard {
        across,
        _guard: guard,
    })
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
    let lock = process_lock(path);
    let guard = Arc::clone(&lock).lock_owned().await;
    let mut lock_path = path.as_os_str().to_owned();
    lock_path.push(LOCK_SUFFIX);
    // The wait runs on a thread of its own, not one of the runtime's, so a
    // runtime that shuts down never waits for it, and the guard of this
    // process goes along: if the caller gives up, it is let go only when
    // that wait ends, so a later caller here never starts a second wait for
    // the same file. When nobody takes the result, the thread drops it,
    // which lets go of both locks.
    let (send, receive) = tokio::sync::oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name("model-file-lock".to_string())
        .spawn(move || {
            let result = (lock_across_processes(Path::new(&lock_path)), guard);
            if let Err((Some(file), _guard)) = send.send(result) {
                // Nobody took it: let go at once, as `FileGuard` does.
                let _ = file.unlock();
            }
        });
    if spawned.is_err() {
        // No thread to wait on: order this process only.
        return FileGuard {
            across: None,
            _guard: lock.lock_owned().await,
        };
    }
    match receive.await {
        Ok((across, guard)) => FileGuard {
            across,
            _guard: guard,
        },
        // The thread ended without an answer, which only a panic does.
        Err(_) => FileGuard {
            across: None,
            _guard: lock.lock_owned().await,
        },
    }
}

/// Open the lock file. Read and write first; read only if the file exists
/// and is not ours to write (a lock works on either).
fn open_lock_file(lock_path: &Path) -> Option<std::fs::File> {
    // Only a regular file, or nothing yet, counts as the lock file: opening
    // something else, such as a named pipe, could wait for good.
    match std::fs::symlink_metadata(lock_path) {
        Ok(meta) if !meta.is_file() => return None,
        _ => {}
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock_path)
        .or_else(|_| std::fs::File::open(lock_path))
        .ok()?;
    // Something other than a file at that path is not a lock file.
    file.metadata().ok()?.is_file().then_some(file)
}

/// Open the lock file and wait for its lock. `None` where the file cannot
/// be opened or locked.
fn lock_across_processes(lock_path: &Path) -> Option<std::fs::File> {
    let file = open_lock_file(lock_path)?;
    loop {
        match file.lock() {
            Ok(()) => return Some(file),
            // A signal ended the wait: wait again.
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
}

impl FileGuard {
    /// Whether other processes are ordered too, not only this one.
    pub(crate) fn across_processes(&self) -> bool {
        self.across.is_some()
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

    /// The in-process lock for `path`, if a caller holds or awaits it.
    fn process_lock(path: &std::path::Path) -> Option<std::sync::Arc<super::FileLock>> {
        table()
            .lock()
            .unwrap()
            .get(path)
            .and_then(std::sync::Weak::upgrade)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_caller_that_gives_up_keeps_one_wait_and_the_next_one_follows() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("m.gguf");
        let lock_path = dir.path().join(format!("m.gguf{LOCK_SUFFIX}"));
        let other = std::fs::File::create(&lock_path).unwrap();
        other.lock().unwrap();
        // A caller waits for the other process.
        let first = tokio::spawn({
            let model = model.clone();
            async move { drop(lock_file(&model).await) }
        });
        // Real time only bounds the wait for that caller to take the lock
        // of this process and go on to wait for the other one.
        let give_up = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !process_lock(&model).is_some_and(|l| l.try_lock().is_err()) {
            assert!(
                std::time::Instant::now() < give_up,
                "the caller never waited"
            );
            tokio::task::yield_now().await;
        }
        // It gives up; its wait keeps this process's lock until the other
        // process lets go, so no second wait starts.
        first.abort();
        let _ = first.await;
        let held = process_lock(&model).expect("the wait still holds it");
        assert!(held.try_lock().is_err(), "a second wait could start");
        drop(held);
        // The next caller gets the file once the other process lets go.
        let second = tokio::spawn({
            let model = model.clone();
            async move { drop(lock_file(&model).await) }
        });
        other.unlock().unwrap();
        second.await.unwrap();
        let check = std::fs::File::open(&lock_path).unwrap();
        check.try_lock().unwrap();
    }

    #[test]
    fn a_runtime_can_shut_down_while_a_caller_waits_for_another_process() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("m.gguf");
        let lock_path = dir.path().join(format!("m.gguf{LOCK_SUFFIX}"));
        let other = std::fs::File::create(&lock_path).unwrap();
        other.lock().unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .build()
            .unwrap();
        runtime.spawn({
            let model = model.clone();
            async move { drop(lock_file(&model).await) }
        });
        // Real time only bounds the wait for the caller to take the lock of
        // this process and go on to wait for the other one.
        let give_up = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !process_lock(&model).is_some_and(|l| l.try_lock().is_err()) {
            assert!(
                std::time::Instant::now() < give_up,
                "the caller never waited"
            );
            std::thread::yield_now();
        }
        // While the other process still holds the lock: shutting down does
        // not wait for the caller's wait (this would hang otherwise).
        drop(runtime);
        other.unlock().unwrap();
    }

    #[tokio::test]
    async fn without_a_lock_file_only_this_process_is_ordered() {
        let dir = tempfile::tempdir().unwrap();
        // The lock file cannot be made: its path is a directory.
        std::fs::create_dir(dir.path().join(format!("m.gguf{LOCK_SUFFIX}"))).unwrap();
        let guard = lock_file(&dir.path().join("m.gguf")).await;
        assert!(!guard.across_processes());
    }
}
