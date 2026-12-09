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

/// Remove the part files of `file_name` in `dir` (`<file>.<process>-<n>.part`)
/// left by downloads that did not finish, such as one whose process was
/// killed. Only called while holding the file's lock, so none of them is
/// being written. A file that cannot be removed is left.
pub(crate) async fn remove_stale_parts(dir: &Path, file_name: &str) {
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if is_part_of(name, file_name) {
            let _ = tokio::fs::remove_file(entry.path()).await;
        }
    }
}

/// Whether `name` is `<file_name>.<digits>-<digits>.part`.
fn is_part_of(name: &str, file_name: &str) -> bool {
    let Some(middle) = name
        .strip_prefix(file_name)
        .and_then(|rest| rest.strip_prefix('.'))
        .and_then(|rest| rest.strip_suffix(PART_SUFFIX))
    else {
        return false;
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    middle
        .split_once('-')
        .is_some_and(|(pid, n)| digits(pid) && digits(n))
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
    use super::{is_part_of, remove_stale_parts, PartFile};

    #[test]
    fn only_part_files_of_the_model_match() {
        assert!(is_part_of("m.gguf.123-0.part", "m.gguf"));
        assert!(!is_part_of("m.gguf.123-0.part", "m.ggu"));
        assert!(!is_part_of("m.gguf.x-0.part", "m.gguf"));
        assert!(!is_part_of("m.gguf.123.part", "m.gguf"));
        assert!(!is_part_of("m.gguf", "m.gguf"));
        assert!(!is_part_of("m.gguf.lock", "m.gguf"));
        assert!(!is_part_of("other.gguf.1-2.part", "m.gguf"));
    }

    #[tokio::test]
    async fn stale_part_files_of_one_model_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "m.gguf.99-0.part",
            "m.gguf.99-1.part",
            "n.gguf.99-0.part",
            "m.gguf",
        ] {
            std::fs::write(dir.path().join(name), b"x").unwrap();
        }
        remove_stale_parts(dir.path(), "m.gguf").await;
        let mut left: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["m.gguf", "n.gguf.99-0.part"]);
    }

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
