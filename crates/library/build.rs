// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Lists the makers' logo files so the catalogue can compile them in.

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("cargo sets it"));
    let dir = root.join("catalogue/logos");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut names: Vec<String> = fs::read_dir(&dir)
        .expect("catalogue/logos exists")
        .map(|entry| entry.expect("a readable entry"))
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_file()))
        .map(|entry| entry.file_name().into_string().expect("plain file names"))
        .filter(|name| {
            let ending = name.rsplit_once('.').map(|(_, e)| e);
            !name.starts_with('.') && matches!(ending, Some("svg" | "png" | "jpg" | "jpeg"))
        })
        .collect();
    names.sort();
    let mut table = String::from("const LOGOS: &[(&str, &[u8])] = &[\n");
    for name in names {
        let path = dir.join(&name);
        table.push_str(&format!("    ({name:?}, include_bytes!({path:?})),\n"));
    }
    table.push_str("];\n");
    let out = PathBuf::from(env::var("OUT_DIR").expect("cargo sets it"));
    fs::write(out.join("logos.rs"), table).expect("OUT_DIR is writable");
}
