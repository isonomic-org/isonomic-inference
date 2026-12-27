// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Models whose weights are split into several files.
//!
//! A catalogue entry may list its files in `files`, each with its own
//! address, SHA-256 and size. The first one is the file the model server
//! loads; it finds the others next to it by their names, which follow the
//! server's split naming `<name>-00001-of-0000N.gguf`. An entry without
//! `files` is one file, described by its own fields, as before.

use serde::{Deserialize, Serialize};

use crate::download::ModelSpec;
use crate::file_name::file_name_problem;
use crate::manifest::ModelEntry;

/// One file of a model whose weights are split.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelFile {
    /// File name under the models directory.
    pub file_name: String,
    /// Direct download URL.
    pub source_url: String,
    /// SHA-256 of the file, lowercase hex.
    pub sha256: String,
    /// Size of this file in bytes.
    pub size_bytes: u64,
}

impl ModelFile {
    /// What the downloader needs to fetch and verify this file.
    pub fn spec(&self) -> ModelSpec {
        ModelSpec {
            file_name: self.file_name.clone(),
            url: self.source_url.clone(),
            sha256_hex: self.sha256.clone(),
            size_bytes: self.size_bytes,
        }
    }
}

impl ModelFile {
    /// What is wrong with the file on its own, if anything: its name, its
    /// address, its hash or its size.
    pub(crate) fn problem(&self) -> Option<&'static str> {
        if let Some(problem) = file_name_problem(&self.file_name) {
            return Some(problem);
        }
        if !self.source_url.starts_with("https://") {
            return Some("the source URL must use https");
        }
        if !is_sha256_hex(&self.sha256) {
            return Some("sha256 must be 64 lowercase hex characters");
        }
        if self.size_bytes == 0 {
            return Some("the size is zero");
        }
        None
    }
}

/// Whether `sha256` is 64 lowercase hex characters.
pub(crate) fn is_sha256_hex(sha256: &str) -> bool {
    sha256.len() == 64
        && sha256
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// What is wrong with the `files` of `entry`, if anything. With files, the
/// entry's own file name, address and hash are those of the first file, and
/// its size is the sum of all of them.
pub(crate) fn files_problem(entry: &ModelEntry) -> Option<String> {
    let files = &entry.files;
    if files.is_empty() {
        return None;
    }
    if files.len() < 2 {
        return Some("files lists one file; leave it out for a model of one file".into());
    }
    let first = &files[0];
    if first.file_name != entry.file_name
        || first.source_url != entry.source_url
        || first.sha256 != entry.sha256
    {
        return Some("the first of files must be the entry's own file".into());
    }
    let mut total: u64 = 0;
    for (i, file) in files.iter().enumerate() {
        let name = &file.file_name;
        if let Some(problem) = file.problem() {
            return Some(format!("file {name:?}: {problem}"));
        }
        if split_part(name) != Some((i + 1, files.len())) {
            return Some(format!(
                "file {name:?} is not part {} of {} in the split naming",
                i + 1,
                files.len()
            ));
        }
        if split_stem(name) != split_stem(&first.file_name) {
            return Some(format!(
                "file {name:?} does not share the first file's name"
            ));
        }
        let Some(sum) = total.checked_add(file.size_bytes) else {
            return Some("the file sizes add up to more than a 64-bit size".into());
        };
        total = sum;
    }
    if total != entry.meta.size_bytes {
        return Some(format!(
            "the files add up to {total} bytes, the entry says {}",
            entry.meta.size_bytes
        ));
    }
    None
}

/// `(part, count)` from a name `<stem>-<part>-of-<count>.gguf`, both five
/// digits, as the model server names split files.
pub(crate) fn split_part(name: &str) -> Option<(usize, usize)> {
    let rest = name.strip_suffix(".gguf")?;
    let (rest, count) = rest.rsplit_once("-of-")?;
    let (_, part) = rest.rsplit_once('-')?;
    let five = |s: &str| s.len() == 5 && s.bytes().all(|b| b.is_ascii_digit());
    if !five(part) || !five(count) {
        return None;
    }
    Some((part.parse().ok()?, count.parse().ok()?))
}

/// The name before `-<part>-of-<count>.gguf`.
pub(crate) fn split_stem(name: &str) -> Option<&str> {
    let rest = name.strip_suffix(".gguf")?;
    let (rest, _) = rest.rsplit_once("-of-")?;
    Some(rest.rsplit_once('-')?.0)
}

/// The name of file `part` of a model split into `count` files.
pub(crate) fn split_name(stem: &str, part: usize, count: usize) -> String {
    format!("{stem}-{part:05}-of-{count:05}.gguf")
}

/// The 40-character commit hash a `…/resolve/<revision>/<file>` address is
/// pinned to; `None` for a branch, a tag or no revision at all.
pub fn pinned_revision(url: &str) -> Option<&str> {
    let (_, rest) = url.split_once("/resolve/")?;
    let (revision, file) = rest.split_once('/')?;
    let is_commit = revision.len() == 40
        && revision
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    (is_commit && !file.is_empty()).then_some(revision)
}

#[cfg(test)]
mod tests {
    use super::{split_name, split_part, split_stem};

    #[test]
    fn split_names_are_read_as_the_server_writes_them() {
        assert_eq!(split_part("m-q4-00001-of-00003.gguf"), Some((1, 3)));
        assert_eq!(split_part("m-q4-00003-of-00003.gguf"), Some((3, 3)));
        assert_eq!(split_stem("m-q4-00003-of-00003.gguf"), Some("m-q4"));
        assert_eq!(split_name("m-q4", 3, 3), "m-q4-00003-of-00003.gguf");
        for name in [
            "m.gguf",
            "m-1-of-3.gguf",
            "m-00001-of-00003.bin",
            "m-0000x-of-00003.gguf",
            "00001-of-00003.gguf",
        ] {
            assert_eq!(split_part(name), None, "{name}");
        }
    }
}
