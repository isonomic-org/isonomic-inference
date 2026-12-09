// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! One `ensure_model` at a time per model file in this process.
//!
//! A second caller for the same file waits for the first one and then finds
//! the verified file in the cache instead of fetching it again.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

type FileLock = tokio::sync::Mutex<()>;

fn table() -> &'static Mutex<HashMap<PathBuf, Weak<FileLock>>> {
    static TABLE: OnceLock<Mutex<HashMap<PathBuf, Weak<FileLock>>>> = OnceLock::new();
    TABLE.get_or_init(Default::default)
}

/// Held while one caller checks, fetches or replaces the file at a path.
pub(crate) struct FileGuard {
    _guard: tokio::sync::OwnedMutexGuard<()>,
}

/// Wait until no other caller in this process works on `path`. Callers must
/// pass the same spelling of a path (the download canonicalizes the models
/// directory first).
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
    FileGuard {
        _guard: lock.lock_owned().await,
    }
}

#[cfg(test)]
mod tests {
    use super::{lock_file, table};
    use std::path::Path;

    #[tokio::test]
    async fn one_holder_per_path_and_no_entry_left_after_use() {
        let a = Path::new("/lock-test/a.gguf");
        let b = Path::new("/lock-test/b.gguf");
        let held = lock_file(a).await;
        // Another path is free while `a` is held.
        drop(lock_file(b).await);
        let second = tokio::spawn(async move { drop(lock_file(a).await) });
        tokio::task::yield_now().await;
        assert!(!second.is_finished(), "a second holder got the same path");
        drop(held);
        second.await.unwrap();
        drop(lock_file(Path::new("/lock-test/c.gguf")).await);
        let table = table().lock().unwrap();
        assert!(table
            .iter()
            .filter(|(path, _)| path.starts_with("/lock-test"))
            .all(|(_, lock)| lock.strong_count() == 0));
    }
}
