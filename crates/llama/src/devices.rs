// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The accelerators the server build can use, from its device list.
//!
//! The server names each device it can offload to, with the memory it may
//! use: for an accelerator with its own memory, that memory; for unified
//! memory, the share the system lets the accelerator use. The hardware
//! probe cannot read either for every accelerator, so the engine asks the
//! build itself and adds the figures to the probe's record.

use std::ffi::OsString;

use isonomic_inference_core::Clock;
use isonomic_worker::{run_once, WorkerError};

use crate::config::LlamaConfig;

const MIB: u64 = 1024 * 1024;

/// One device in the server's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeDevice {
    /// The server's name for it: a backend and an index, such as `CUDA0`,
    /// `Vulkan1` or `MTL0`.
    pub name: String,
    /// What the driver calls it.
    pub description: String,
    /// The memory the server may use on it.
    pub total_bytes: u64,
    /// Of that, what is free now.
    pub free_bytes: u64,
}

impl RuntimeDevice {
    /// The backend: the name without its index.
    pub fn backend(&self) -> &str {
        self.name.trim_end_matches(|c: char| c.is_ascii_digit())
    }
}

/// Why the device list could not be read.
#[derive(Debug, thiserror::Error)]
pub enum DevicesError {
    /// The configuration was refused before anything ran.
    #[error(transparent)]
    Config(#[from] WorkerError),
    #[error("`--list-devices` could not run: {0}")]
    Run(String),
    #[error("`--list-devices` printed no device list")]
    Unreadable,
}

/// The devices in the server's `--list-devices` output: the lines after
/// `Available devices:` of the form `<name>: <description> (<total> MiB,
/// <free> MiB free)`. `None` when there is no such header; an empty list
/// when the build can use no accelerator.
pub fn parse_devices(output: &str) -> Option<Vec<RuntimeDevice>> {
    let mut lines = output.lines();
    lines.find(|l| l.trim() == "Available devices:")?;
    let mut devices = Vec::new();
    for line in lines {
        match parse_line(line.trim()) {
            Some(device) => devices.push(device),
            None => break,
        }
    }
    Some(devices)
}

fn parse_line(line: &str) -> Option<RuntimeDevice> {
    let (name, rest) = line.split_once(": ")?;
    if name.is_empty() || name.contains(char::is_whitespace) {
        return None;
    }
    let open = rest.rfind(" (")?;
    let (description, figures) = (&rest[..open], &rest[open + 2..]);
    let figures = figures.strip_suffix(')')?;
    let (total, free) = figures.split_once(", ")?;
    let total: u64 = total.strip_suffix(" MiB")?.parse().ok()?;
    let free: u64 = free.strip_suffix(" MiB free")?.parse().ok()?;
    Some(RuntimeDevice {
        name: name.to_string(),
        description: description.trim().to_string(),
        total_bytes: total.checked_mul(MIB)?,
        free_bytes: free.checked_mul(MIB)?,
    })
}

/// Run the configured binary with `--list-devices` and read its list.
///
/// It runs the way the build check does: the configuration is validated
/// first, and the binary gets the allow-listed environment only, no input,
/// its own process group with a guardian, and
/// [`LlamaConfig::version_timeout`] on `clock`.
pub async fn server_devices(
    config: &LlamaConfig,
    clock: &dyn Clock,
) -> Result<Vec<RuntimeDevice>, DevicesError> {
    config.validate()?;
    let args: [OsString; 1] = ["--list-devices".into()];
    let output = run_once(
        &config.binary_path,
        &args,
        &config.env,
        clock,
        config.version_timeout,
    )
    .await
    .map_err(|err| DevicesError::Run(err.to_string()))?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push('\n');
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    parse_devices(&text).ok_or(DevicesError::Unreadable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_read() {
        let output = "ggml_cuda_init: found 1 CUDA devices:\n\
                      Available devices:\n  \
                      CUDA0: NVIDIA GeForce RTX 4090 (24076 MiB, 23592 MiB free)\n  \
                      Vulkan0: AMD Radeon (gfx1100) (16368 MiB, 16000 MiB free)\n\
                      \n";
        let devices = parse_devices(output).unwrap();
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].name, "CUDA0");
        assert_eq!(devices[0].backend(), "CUDA");
        assert_eq!(devices[0].description, "NVIDIA GeForce RTX 4090");
        assert_eq!(devices[0].total_bytes, 24076 * MIB);
        assert_eq!(devices[0].free_bytes, 23592 * MIB);
        assert_eq!(devices[1].description, "AMD Radeon (gfx1100)");
        assert_eq!(devices[1].backend(), "Vulkan");
    }

    #[test]
    fn a_build_without_accelerators_lists_none() {
        assert_eq!(parse_devices("Available devices:\n"), Some(vec![]));
        assert_eq!(parse_devices("error: unknown argument\n"), None);
        assert_eq!(
            parse_devices("Available devices:\n  CUDA0: card (lots, 1 MiB free)\n"),
            Some(vec![])
        );
    }
}
