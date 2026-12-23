// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The temporary file a download is written to.
//!
//! Every download gets its own `<file>.<process>-<n>.part` next to the final
//! file. Bytes that are wrong or too many are removed at once. A download
//! that is only interrupted (the connection drops, the server stalls, the
//! caller drops the future) keeps its part file when the models directory
//! has a lock across processes, so the next call can resume it; without
//! that lock nobody could tell later whether another process still writes
//! it, so it is removed on every path that does not end in a verified
//! rename, as before.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::file_name::PART_SUFFIX;

/// A `.part` file that is renamed into place with [`PartFile::persist`],
/// removed with [`PartFile::discard`], and on drop either kept for a later
/// resume or removed.
pub(crate) struct PartFile {
    path: PathBuf,
    /// Whether dropping it keeps the file for a resume.
    keep: bool,
    armed: bool,
}

impl PartFile {
    /// Create a new, empty part file for `file_name` in `dir`. The name is
    /// unique in this process and carries the process id, and the file is
    /// created only if it does not exist yet, so two downloads never share
    /// one. `keep` says whether dropping it keeps the file.
    pub(crate) async fn create(dir: &Path, file_name: &str, keep: bool) -> std::io::Result<Self> {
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
                Ok(_) => {
                    return Ok(Self {
                        path,
                        keep,
                        armed: true,
                    })
                }
                // Left over from an earlier process with the same id.
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// The bytes in the file now.
    pub(crate) async fn len(&self) -> std::io::Result<u64> {
        Ok(tokio::fs::symlink_metadata(&self.path).await?.len())
    }

    /// Atomically move the finished file to `dest`, replacing what is there.
    /// The rename is one quick call made right here, so it cannot outlive a
    /// caller that gives up and the lock it holds.
    pub(crate) fn persist(mut self, dest: &Path) -> std::io::Result<()> {
        std::fs::rename(&self.path, dest)?;
        self.armed = false;
        Ok(())
    }

    /// Remove the file now: its bytes are wrong or too many.
    pub(crate) fn discard(mut self) {
        self.keep = false;
    }
}

impl Drop for PartFile {
    fn drop(&mut self) {
        if self.armed && !self.keep {
            // Nothing to report to: the download already failed or was
            // abandoned, and a file that is already gone is fine.
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// The part file of `file_name` in `dir` (`<file>.<process>-<n>.part`) to
/// resume: the longest regular one of at most `limit_bytes`. Every other
/// part file of it is removed, and so is an empty one. Only called while
/// holding the file's lock across processes, so none of them is being
/// written. A file that cannot be removed is left.
pub(crate) async fn take_stale_part(
    dir: &Path,
    file_name: &str,
    limit_bytes: u64,
) -> Option<PartFile> {
    let mut entries = tokio::fs::read_dir(dir).await.ok()?;
    let mut parts = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !is_part_of(name, file_name) {
            continue;
        }
        let len = match tokio::fs::symlink_metadata(entry.path()).await {
            Ok(meta) if meta.is_file() && meta.len() <= limit_bytes => meta.len(),
            // Not ours to resume: removed below with the rest.
            _ => 0,
        };
        parts.push((len, entry.path()));
    }
    let best = parts
        .iter()
        .enumerate()
        .filter(|(_, (len, _))| *len > 0)
        .max_by_key(|(_, (len, _))| *len)
        .map(|(i, _)| i);
    let mut taken = None;
    for (i, (_, path)) in parts.into_iter().enumerate() {
        if Some(i) == best {
            taken = Some(PartFile {
                path,
                keep: true,
                armed: true,
            });
        } else {
            let _ = tokio::fs::remove_file(path).await;
        }
    }
    taken
}

/// The length of the longest part file of `file_name` in `dir`, which is
/// what the next download resumes; 0 when there is none.
pub(crate) async fn part_bytes(dir: &Path, file_name: &str) -> u64 {
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
        return 0;
    };
    let mut longest = 0;
    while let Ok(Some(entry)) = entries.next_entry().await {
        let is_part = |name: &str| is_part_of(name, file_name);
        if entry.file_name().to_str().is_some_and(is_part) {
            if let Ok(meta) = tokio::fs::symlink_metadata(entry.path()).await {
                if meta.is_file() {
                    longest = longest.max(meta.len());
                }
            }
        }
    }
    longest
}

/// Whether `name` is `<file_name>.<digits>-<digits>.part`.
pub(crate) fn is_part_of(name: &str, file_name: &str) -> bool {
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

#[cfg(test)]
mod tests {
    use super::{is_part_of, take_stale_part, PartFile};

    fn names(dir: &std::path::Path) -> Vec<String> {
        let mut left: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        left
    }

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
    async fn the_longest_part_file_is_taken_and_the_others_removed() {
        let dir = tempfile::tempdir().unwrap();
        for (name, body) in [
            ("m.gguf.99-0.part", &b"abc"[..]),
            ("m.gguf.99-1.part", b"abcdef"),
            ("m.gguf.99-2.part", b""),
            ("m.gguf.99-3.part", b"far too long"),
            ("n.gguf.99-0.part", b"x"),
            ("m.gguf", b"x"),
        ] {
            std::fs::write(dir.path().join(name), body).unwrap();
        }
        std::fs::create_dir(dir.path().join("m.gguf.99-4.part")).unwrap();
        let taken = take_stale_part(dir.path(), "m.gguf", 8).await.unwrap();
        assert!(taken.path().ends_with("m.gguf.99-1.part"));
        assert_eq!(
            names(dir.path()),
            [
                "m.gguf",
                "m.gguf.99-1.part",
                "m.gguf.99-4.part",
                "n.gguf.99-0.part"
            ],
            "a directory in the way is not removed"
        );
        // Taken part files are kept when dropped, removed when discarded.
        drop(taken);
        let taken = take_stale_part(dir.path(), "m.gguf", 8).await.unwrap();
        taken.discard();
        assert!(take_stale_part(dir.path(), "m.gguf", 8).await.is_none());
        assert_eq!(
            names(dir.path()),
            ["m.gguf", "m.gguf.99-4.part", "n.gguf.99-0.part"]
        );
    }

    #[tokio::test]
    async fn each_part_file_is_new_and_is_removed_unless_kept_or_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let a = PartFile::create(dir.path(), "m.gguf", false).await.unwrap();
        let b = PartFile::create(dir.path(), "m.gguf", false).await.unwrap();
        let c = PartFile::create(dir.path(), "m.gguf", true).await.unwrap();
        assert_ne!(a.path, b.path);
        assert!(a.path.exists() && b.path.exists());
        let (a_path, c_path) = (a.path.clone(), c.path.clone());
        drop(a);
        drop(c);
        assert!(!a_path.exists());
        assert!(c_path.exists());
        std::fs::remove_file(&c_path).unwrap();
        let dest = dir.path().join("m.gguf");
        b.persist(&dest).unwrap();
        assert!(dest.exists());
        assert_eq!(names(dir.path()), ["m.gguf"]);
    }
}
