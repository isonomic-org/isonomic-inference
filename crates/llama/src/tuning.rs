// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Launch tuning: how the server uses the machine. The engine's hardware
//! profile chooses the values; this crate only turns them into arguments.
//! Every field unset sends nothing, so the server's own default applies.

use std::ffi::OsString;
use std::num::NonZeroU32;

/// How many of the model's layers are offloaded to the GPU (`-ngl`).
///
/// On a build without GPU support the server ignores it with a warning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuLayers {
    /// Exactly this many layers; 0 keeps the whole model on the CPU.
    Count(u16),
    /// As many as the server decides fit.
    Auto,
    /// Every layer.
    All,
}

impl GpuLayers {
    fn as_arg(self) -> OsString {
        match self {
            GpuLayers::Count(n) => n.to_string().into(),
            GpuLayers::Auto => "auto".into(),
            GpuLayers::All => "all".into(),
        }
    }
}

/// Launch tuning set per hardware profile. The flags it sends are reserved:
/// `extra_args` cannot set them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LaunchTuning {
    /// Layers offloaded to the GPU (`-ngl`).
    pub gpu_layers: Option<GpuLayers>,
    /// CPU threads for generation (`-t`). Prompt processing uses the same
    /// number unless the server is told otherwise.
    pub threads: Option<NonZeroU32>,
    /// Logical batch size in tokens (`-b`). An embedding instance processes
    /// a whole input at once, so the server lowers it there to the physical
    /// batch size (512 unless `-ub` says otherwise).
    pub batch_size: Option<NonZeroU32>,
    /// Keep the model in memory instead of letting the system swap or
    /// compress it. `Some(true)` maps and locks the model
    /// (`--load-mode mmap+mlock`); `Some(false)` asks for the server's
    /// default loading explicitly (`--load-mode auto`), which does not lock.
    pub memory_lock: Option<bool>,
}

impl LaunchTuning {
    /// Append this tuning's arguments, in a fixed order.
    pub(crate) fn push_args(&self, args: &mut Vec<OsString>) {
        if let Some(layers) = self.gpu_layers {
            args.push("-ngl".into());
            args.push(layers.as_arg());
        }
        if let Some(threads) = self.threads {
            args.push("-t".into());
            args.push(threads.to_string().into());
        }
        if let Some(batch) = self.batch_size {
            args.push("-b".into());
            args.push(batch.to_string().into());
        }
        if let Some(lock) = self.memory_lock {
            args.push("--load-mode".into());
            args.push(if lock { "mmap+mlock" } else { "auto" }.into());
        }
    }
}
