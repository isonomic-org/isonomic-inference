// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The one rule for a model's file name: a single plain name inside the
//! models directory.

use std::path::{Component, Path};

/// The longest file name accepted, in bytes. It leaves room under the usual
/// 255-byte limit for the suffix of the temporary download file.
pub const MAX_FILE_NAME_BYTES: usize = 200;

/// The suffix of a download in progress; a model file never ends with it.
pub(crate) const PART_SUFFIX: &str = ".part";

/// Why `name` is not a plain file name, or `None` when it is one.
///
/// A plain name is one path component: not empty, not `.` or `..`, no
/// separator of any platform, no NUL or other control character, not
/// hidden, not absolute, not ending in `.part`, `.lock`, a dot or a space, not a
/// device name on any platform, at most [`MAX_FILE_NAME_BYTES`] long.
pub fn file_name_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        return Some("the file name is empty");
    }
    if name.len() > MAX_FILE_NAME_BYTES {
        return Some("the file name is too long");
    }
    if name.contains(['/', '\\']) {
        return Some("the file name contains a path separator");
    }
    if name.chars().any(char::is_control) {
        return Some("the file name contains a control character");
    }
    if name.starts_with('.') {
        return Some("the file name starts with a dot");
    }
    if name.contains(':') {
        return Some("the file name contains a colon");
    }
    if name.ends_with(PART_SUFFIX) {
        return Some("the file name ends with .part");
    }
    if name.ends_with(crate::lock::LOCK_SUFFIX) {
        return Some("the file name ends with .lock");
    }
    if name.ends_with(['.', ' ']) {
        return Some("the file name ends with a dot or a space");
    }
    if is_device_name(name) {
        return Some("the file name is reserved for a device on some systems");
    }
    // Whatever the platform's own rules, the name must be one normal part.
    let mut parts = Path::new(name).components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(part)), None) if part == name => None,
        _ => Some("the file name is not a single path component"),
    }
}

/// Names that some systems treat as devices, with any extension:
/// `CON`, `PRN`, `AUX`, `NUL`, `COM0` to `COM9`, `LPT0` to `LPT9`.
fn is_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let upper = stem.to_ascii_uppercase();
    match upper.as_bytes() {
        b"CON" | b"PRN" | b"AUX" | b"NUL" => true,
        [b'C', b'O', b'M', d] | [b'L', b'P', b'T', d] => d.is_ascii_digit(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{file_name_problem, MAX_FILE_NAME_BYTES};

    #[test]
    fn plain_names_are_accepted() {
        for name in [
            "model.gguf",
            "Qwen3.5-4B-Q4_K_M.gguf",
            "a",
            "x y.gguf",
            "console.gguf",
            "com10.gguf",
        ] {
            assert_eq!(file_name_problem(name), None, "{name}");
        }
        assert_eq!(file_name_problem(&"m".repeat(MAX_FILE_NAME_BYTES)), None);
    }

    #[test]
    fn anything_but_one_plain_name_is_refused() {
        let long = "m".repeat(MAX_FILE_NAME_BYTES + 1);
        for name in [
            "",
            ".",
            "..",
            "../model.gguf",
            "dir/model.gguf",
            "dir\\model.gguf",
            "/abs/model.gguf",
            "C:model.gguf",
            "model\0.gguf",
            "model\n.gguf",
            ".hidden.gguf",
            "model.gguf.part",
            "model.gguf.lock",
            "model.gguf.",
            "model.gguf ",
            "CON",
            "nul.gguf",
            "com1.gguf",
            "Lpt9",
            long.as_str(),
        ] {
            assert!(file_name_problem(name).is_some(), "{name:?} was accepted");
        }
    }
}
