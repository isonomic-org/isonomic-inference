// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The temporary file a download is written to.
//!
//! Every download gets its own `<file>.<process>-<n>.part` next to the final
//! file. It is removed on every path that does not end in a verified rename:
//! an error, a size over the limit, a checksum mismatch, or a caller that
//! drops the download future halfway.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::file_name::PART_SUFFIX;

/// A `.part` file that is deleted when dropped, unless it was renamed into
/// place with [`PartFile::persist`].
pub(crate) struct PartFile {
    path: PathBuf,
    armed: bool,
}

impl PartFile {
    /// Create a new, empty part file for `file_name` in `dir`. The name is
    /// unique in this process and carries the process id, and the file is
    /// created only if it does not exist yet, so two downloads never share
    /// one.
    pub(crate) async fn create(
        dir: &Path,
        file_name: &str,
    ) -> std::io::Result<(Self, tokio::fs::File)> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = format!("{file_name}.{}-{n}{PART_SUFFIX}", std::process::id());
            let path = dir.join(name);
            match tokio::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .await
            {
                Ok(file) => return Ok((Self { path, armed: true }, file)),
                // Left over from an earlier process with the same id.
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    /// Atomically move the finished file to `dest`, replacing what is there.
    pub(crate) async fn persist(mut self, dest: &Path) -> std::io::Result<()> {
        tokio::fs::rename(&self.path, dest).await?;
        self.armed = false;
        Ok(())
    }
}

impl Drop for PartFile {
    fn drop(&mut self) {
        if self.armed {
            // Nothing to report to: the download already failed or was
            // abandoned, and a file that is already gone is fine.
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PartFile;

    #[tokio::test]
    async fn each_part_file_is_new_and_is_removed_unless_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let (a, _fa) = PartFile::create(dir.path(), "m.gguf").await.unwrap();
        let (b, _fb) = PartFile::create(dir.path(), "m.gguf").await.unwrap();
        assert_ne!(a.path, b.path);
        assert!(a.path.exists() && b.path.exists());
        let a_path = a.path.clone();
        drop(a);
        assert!(!a_path.exists());
        let dest = dir.path().join("m.gguf");
        b.persist(&dest).await.unwrap();
        assert!(dest.exists());
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(left.len(), 1);
    }
}
