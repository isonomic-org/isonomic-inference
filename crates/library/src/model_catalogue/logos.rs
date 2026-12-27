// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The makers' logo files, compiled in from `catalogue/logos/`.

include!(concat!(env!("OUT_DIR"), "/logos.rs"));

/// The bytes of a logo file named in a maker's `logo.file`.
pub fn logo_bytes(file: &str) -> Option<&'static [u8]> {
    LOGOS
        .iter()
        .find(|(name, _)| *name == file)
        .map(|(_, bytes)| *bytes)
}

/// Every logo file's name, for the check that each is used.
#[cfg(test)]
pub(super) fn names() -> impl Iterator<Item = &'static str> {
    LOGOS.iter().map(|(name, _)| *name)
}
