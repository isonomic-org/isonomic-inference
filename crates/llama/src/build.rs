// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The server build: read from the binary's version output, and checked
//! against a minimum before a start asks the memory gate.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use isonomic_inference_core::Clock;
use isonomic_worker::{run_once, Preflight, WorkerError};

use crate::config::LlamaConfig;

/// The server build this crate's launch arguments and defaults were checked
/// against (`docs/status.md`). A good value for
/// [`LlamaConfig::minimum_build`].
pub const TESTED_BUILD: u32 = 12387;

/// How long the binary has to print its version.
pub const DEFAULT_VERSION_TIMEOUT: Duration = Duration::from_secs(10);

/// The longest piece of unreadable version output quoted in an error.
const QUOTE_LIMIT: usize = 120;

/// The build number in the server's version output.
///
/// Current builds print `version: <release> (build <n>, commit <hash>)`;
/// older ones printed `version: <n> (<hash>)`. `None` if neither is there,
/// and for build 0, which is what a build made without its source history
/// reports: it says nothing about the version.
pub fn parse_build(output: &str) -> Option<u32> {
    let build = output.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("version:")?.trim_start();
        if let Some(at) = rest.find("(build ") {
            return leading_number(&rest[at + "(build ".len()..]);
        }
        let number = leading_number(rest)?;
        let after = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        after.starts_with(" (").then_some(number)
    });
    build.filter(|&n| n != 0)
}

fn leading_number(text: &str) -> Option<u32> {
    let digits = text.len() - text.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    text[..digits].parse().ok()
}

/// Run the configured binary with `--version` and return its build number.
///
/// It runs the way a launch does: the configuration is validated first, and
/// the binary gets the allow-listed environment only (no secret), no
/// input, its own process group with a guardian, and
/// [`LlamaConfig::version_timeout`] on `clock` before its group is killed.
/// An unreadable build is [`WorkerError::BuildUnreadable`].
pub async fn server_build(config: &LlamaConfig, clock: &dyn Clock) -> Result<u32, WorkerError> {
    config.validate()?;
    read_build(
        &config.binary_path,
        &config.env,
        clock,
        config.version_timeout,
    )
    .await
}

async fn read_build(
    binary: &Path,
    env: &[(String, String)],
    clock: &dyn Clock,
    limit: Duration,
) -> Result<u32, WorkerError> {
    let args: [OsString; 1] = ["--version".into()];
    let output = run_once(binary, &args, env, clock, limit)
        .await
        .map_err(|err| WorkerError::BuildUnreadable(format!("`--version`: {err}")))?;
    // The server prints its version on stderr; read stdout too.
    let mut text = String::from_utf8_lossy(&output.stderr).into_owned();
    text.push('\n');
    text.push_str(&String::from_utf8_lossy(&output.stdout));
    if let Some(build) = parse_build(&text) {
        return Ok(build);
    }
    let first = text.lines().map(str::trim).find(|l| !l.is_empty());
    let why = match first {
        Some(line) => format!("no build number in `--version` output: {}", quote(line)),
        None => format!("`--version` printed nothing ({})", output.status),
    };
    Err(WorkerError::BuildUnreadable(why))
}

fn quote(line: &str) -> String {
    match line.char_indices().nth(QUOTE_LIMIT) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_string(),
    }
}

/// The check run before every start and restart asks the gate, when the
/// configuration names a minimum build. A passed check is not repeated for
/// the same supervisor: the binary path does not change.
pub(crate) fn preflight(config: &LlamaConfig) -> Option<Preflight> {
    let minimum = config.minimum_build?;
    let binary: Arc<PathBuf> = Arc::new(config.binary_path.clone());
    let env = Arc::new(config.env.clone());
    let limit = config.version_timeout;
    let passed = Arc::new(AtomicBool::new(false));
    Some(Arc::new(move |clock: Arc<dyn Clock>| {
        let (binary, env, passed) = (binary.clone(), env.clone(), passed.clone());
        Box::pin(async move {
            if passed.load(Ordering::SeqCst) {
                return Ok(());
            }
            let found = read_build(&binary, &env, clock.as_ref(), limit).await?;
            if found < minimum {
                return Err(WorkerError::BuildTooOld { found, minimum });
            }
            passed.store(true, Ordering::SeqCst);
            Ok(())
        })
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_build_is_read_from_either_version_format() {
        let current = "version: 1.2.0 (build 12387, commit a956a85)\n\
                       built with Clang for Darwin x86_64\n";
        assert_eq!(parse_build(current), Some(12387));
        assert_eq!(parse_build("version: 4567 (abc1234)\n"), Some(4567));
        let after_noise = "load_backend: loaded CPU backend\nversion: 9 (build 12400, commit x)";
        assert_eq!(parse_build(after_noise), Some(12400));
    }

    #[test]
    fn output_without_a_build_is_none() {
        for text in [
            "",
            "hello",
            "version: 1.2.0",
            "version: 1.2.0 (commit abc)",
            "version: (build , commit x)",
            "version: 4567abc",
            "the version: 4567 (abc)",
            "version: 99999999999 (abc)",
            "version: 1.0.0-dev (build 0, commit unknown)",
        ] {
            assert_eq!(parse_build(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_long_line_is_cut_when_quoted() {
        let line = "x".repeat(500);
        let quoted = quote(&line);
        assert_eq!(quoted.chars().count(), QUOTE_LIMIT + 1);
        assert_eq!(quote("short"), "short");
    }
}
