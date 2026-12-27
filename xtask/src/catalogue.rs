// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! `cargo xtask check-catalogue`: ask the model host, without downloading
//! anything, whether each entry's address still serves the file the entry
//! describes.
//!
//! One HEAD request per entry, redirects not followed. The host answers a
//! large file's address with its size in `x-linked-size` and its SHA-256 in
//! `x-linked-etag`, and names the commit it served in `x-repo-commit`. This
//! needs the network, so it is run by hand, never in CI.

use std::time::Duration;

use isonomic_inference_core::ModelRef;
use isonomic_model_library::manifest::pinned_revision;
use isonomic_model_library::{ModelEntry, ModelSpec};
use reqwest::header::HeaderMap;

/// What the host said about one address.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct HostAnswer {
    pub status: u16,
    pub size: Option<u64>,
    pub sha256: Option<String>,
    pub commit: Option<String>,
}

impl HostAnswer {
    pub fn from_headers(status: u16, headers: &HeaderMap) -> Self {
        let text = |name: &str| {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
        };
        // A plain answer (no redirect) carries the file's own length.
        let size = text("x-linked-size")
            .or_else(|| {
                (200..300)
                    .contains(&status)
                    .then(|| text("content-length"))?
            })
            .and_then(|v| v.parse().ok());
        let sha256 = text("x-linked-etag").map(|v| {
            v.trim_start_matches("W/")
                .trim_matches('"')
                .to_ascii_lowercase()
        });
        Self {
            status,
            size,
            sha256,
            commit: text("x-repo-commit").map(str::to_string),
        }
    }
}

/// Every way the answer differs from the file the catalogue names; empty
/// when it matches.
pub fn compare(spec: &ModelSpec, answer: &HostAnswer) -> Vec<String> {
    let mut problems = Vec::new();
    let Some(revision) = pinned_revision(&spec.url) else {
        problems.push("the address is not pinned to a commit".to_string());
        return problems;
    };
    if !(200..400).contains(&answer.status) {
        problems.push(format!("the host answered HTTP {}", answer.status));
        return problems;
    }
    match &answer.commit {
        Some(commit) if commit == revision => {}
        Some(commit) => problems.push(format!("the host served commit {commit}, not {revision}")),
        None => problems.push("the host named no commit".to_string()),
    }
    match answer.size {
        Some(size) if size == spec.size_bytes => {}
        Some(size) => problems.push(format!(
            "size {size} where the entry has {}",
            spec.size_bytes
        )),
        None => problems.push("the host gave no size".to_string()),
    }
    match &answer.sha256 {
        Some(sha) if *sha == spec.sha256_hex => {}
        Some(sha) => problems.push(format!(
            "sha256 {sha} where the entry has {}",
            spec.sha256_hex
        )),
        None => problems.push("the host gave no sha256".to_string()),
    }
    problems
}

/// Check every entry, or only the ids given.
pub fn check(argv: &[String]) -> Result<(), String> {
    let manifest = crate::models::every_package();
    let entries: Vec<&ModelEntry> = if argv.is_empty() {
        manifest.entries().iter().collect()
    } else {
        argv.iter()
            .map(|id| {
                manifest
                    .get(&ModelRef::new(id.as_str()))
                    .ok_or_else(|| format!("no model named {id}; run `cargo xtask models`"))
            })
            .collect::<Result<_, _>>()?
    };
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;
    let failed = crate::block_on(async {
        let mut failed = 0usize;
        for entry in &entries {
            let mut problems = Vec::new();
            for spec in entry.specs() {
                let found = match client.head(&spec.url).send().await {
                    Ok(reply) => compare(
                        &spec,
                        &HostAnswer::from_headers(reply.status().as_u16(), reply.headers()),
                    ),
                    Err(e) => vec![format!("request failed: {e}")],
                };
                problems.extend(
                    found
                        .into_iter()
                        .map(|p| format!("{}: {p}", spec.file_name)),
                );
            }
            if problems.is_empty() {
                println!("ok      {}", entry.meta.id);
            } else {
                failed += 1;
                println!("FAILED  {}: {}", entry.meta.id, problems.join("; "));
            }
        }
        failed
    });
    if failed == 0 {
        println!("{} entries match their addresses", entries.len());
        Ok(())
    } else {
        Err(format!(
            "{failed} of {} entries do not match their addresses",
            entries.len()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;

    const COMMIT: &str = "a316ea527fde32c12487be7574e2db5ac2ad2a7e";

    fn entry() -> ModelSpec {
        let mut spec = isonomic_model_library::Manifest::builtin()
            .default_chat()
            .spec();
        spec.url = format!("https://host.invalid/o/r/resolve/{COMMIT}/m.gguf");
        spec
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(*name, HeaderValue::from_str(value).unwrap());
        }
        map
    }

    fn redirect(size: u64, sha: &str) -> HostAnswer {
        let size = size.to_string();
        let etag = format!("\"{sha}\"");
        HostAnswer::from_headers(
            302,
            &headers(&[
                ("content-length", "1068"),
                ("x-linked-size", &size),
                ("x-linked-etag", &etag),
                ("x-repo-commit", COMMIT),
            ]),
        )
    }

    #[test]
    fn a_redirect_with_the_linked_size_and_hash_matches() {
        let e = entry();
        let answer = redirect(e.size_bytes, &e.sha256_hex);
        assert_eq!(answer.size, Some(e.size_bytes));
        assert_eq!(compare(&e, &answer), Vec::<String>::new());
    }

    #[test]
    fn a_changed_file_is_reported_with_both_numbers() {
        let e = entry();
        let other = "5".repeat(64);
        let problems = compare(&e, &redirect(e.size_bytes + 1, &other));
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[0].contains(&e.size_bytes.to_string()));
        assert!(problems[1].contains(&other));
    }

    #[test]
    fn a_missing_hash_or_commit_an_error_status_or_a_branch_fails() {
        let e = entry();
        let size = e.size_bytes.to_string();
        let no_hash = HostAnswer::from_headers(
            200,
            &headers(&[("content-length", &size), ("x-repo-commit", COMMIT)]),
        );
        assert_eq!(compare(&e, &no_hash), ["the host gave no sha256"]);
        let etag = format!("\"{}\"", e.sha256_hex);
        let no_commit = HostAnswer::from_headers(
            302,
            &headers(&[("x-linked-size", &size), ("x-linked-etag", &etag)]),
        );
        assert_eq!(compare(&e, &no_commit), ["the host named no commit"]);
        let gone = HostAnswer::from_headers(404, &HeaderMap::new());
        assert_eq!(compare(&e, &gone), ["the host answered HTTP 404"]);
        let mut branch = entry();
        branch.url = "https://host.invalid/o/r/resolve/main/m.gguf".to_string();
        let answer = redirect(e.size_bytes, &e.sha256_hex);
        assert_eq!(
            compare(&branch, &answer),
            ["the address is not pinned to a commit"]
        );
    }

    #[test]
    fn another_commit_or_a_redirect_without_size_fails() {
        let e = entry();
        let etag = format!("W/\"{}\"", e.sha256_hex.to_ascii_uppercase());
        let answer = HostAnswer::from_headers(
            302,
            &headers(&[
                ("content-length", "1068"),
                ("x-linked-etag", &etag),
                ("x-repo-commit", "0000000000000000000000000000000000000000"),
            ]),
        );
        let problems = compare(&e, &answer);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[0].contains("served commit"));
        assert_eq!(problems[1], "the host gave no size");
    }
}
