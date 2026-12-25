// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Launch tuning: how the server uses the machine. The values come from the
//! probe ([`LaunchTuning::from_probe`]), from a plan that fits a model to
//! the machine ([`LaunchTuning::from_plan`]), or from the engine; this
//! crate turns them into arguments. Every field unset sends nothing, so the
//! server's own default applies.

use std::ffi::OsString;
use std::num::NonZeroU32;

use isonomic_estimate::{Offload, Plan};
use isonomic_probe::{AcceleratorApi, AcceleratorMemory, ProbeRecord};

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
    /// Tuning from what the machine has, before anything is known about the
    /// model: every layer on the accelerator where the server can use one
    /// (Metal; CUDA; a GPU with its own memory through Vulkan), none where
    /// there is none, so the server does not probe for one. On a processor
    /// with performance and efficiency cores, generation runs on the
    /// performance cores only. Batch size and memory locking stay unset.
    pub fn from_probe(record: &ProbeRecord) -> Self {
        let offloads = record.accelerator().is_some_and(|a| {
            matches!(
                (a.api, a.memory),
                (AcceleratorApi::Metal, _)
                    | (AcceleratorApi::Cuda, _)
                    | (AcceleratorApi::Vulkan, AcceleratorMemory::Dedicated { .. })
            )
        });
        LaunchTuning {
            gpu_layers: Some(if offloads {
                GpuLayers::All
            } else {
                GpuLayers::Count(0)
            }),
            threads: record.cpu.performance_cores.and_then(NonZeroU32::new),
            batch_size: None,
            memory_lock: None,
        }
    }

    /// Tuning for a model fitted to the machine: [`from_probe`](Self::from_probe)
    /// with the plan's layer count. A plan that offloads part of the model
    /// sends that count; the output layer then stays on the processor.
    pub fn from_plan(record: &ProbeRecord, plan: &Plan) -> Self {
        let layers = match plan.offload {
            Offload::None => GpuLayers::Count(0),
            Offload::Layers(n) => GpuLayers::Count(u16::try_from(n).unwrap_or(u16::MAX)),
            Offload::All => GpuLayers::All,
        };
        LaunchTuning {
            gpu_layers: Some(layers),
            ..Self::from_probe(record)
        }
    }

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

#[cfg(test)]
mod tests {
    use super::*;
    use isonomic_estimate::Estimate;
    use isonomic_probe::{Accelerator, Arch, Cpu, Os};

    fn record(accelerator: Option<(AcceleratorApi, AcceleratorMemory)>) -> ProbeRecord {
        ProbeRecord {
            os: Os::Linux,
            arch: Arch::X86_64,
            cpu: Cpu::default(),
            memory_total_bytes: Some(16 << 30),
            accelerators: accelerator
                .map(|(api, memory)| Accelerator {
                    api,
                    name: None,
                    memory,
                })
                .into_iter()
                .collect(),
            ..ProbeRecord::default()
        }
    }

    const UNIFIED: AcceleratorMemory = AcceleratorMemory::Unified {
        working_set_limit_bytes: None,
    };
    const DEDICATED: AcceleratorMemory = AcceleratorMemory::Dedicated { total_bytes: None };

    #[test]
    fn the_probe_puts_every_layer_on_a_usable_accelerator() {
        for (accelerator, layers) in [
            (Some((AcceleratorApi::Metal, UNIFIED)), GpuLayers::All),
            (Some((AcceleratorApi::Cuda, DEDICATED)), GpuLayers::All),
            (Some((AcceleratorApi::Vulkan, DEDICATED)), GpuLayers::All),
            // A GPU that shares system memory is slower than the processor.
            (Some((AcceleratorApi::Vulkan, UNIFIED)), GpuLayers::Count(0)),
            (None, GpuLayers::Count(0)),
        ] {
            let tuning = LaunchTuning::from_probe(&record(accelerator));
            assert_eq!(tuning.gpu_layers, Some(layers), "{accelerator:?}");
            assert_eq!(tuning.threads, None);
            assert_eq!(tuning.batch_size, None);
            assert_eq!(tuning.memory_lock, None);
        }
    }

    #[test]
    fn performance_cores_set_the_threads() {
        let mut r = record(Some((AcceleratorApi::Metal, UNIFIED)));
        r.cpu.performance_cores = Some(8);
        let tuning = LaunchTuning::from_probe(&r);
        assert_eq!(tuning.threads, NonZeroU32::new(8));
        let mut args = Vec::new();
        tuning.push_args(&mut args);
        assert_eq!(args, ["-ngl", "all", "-t", "8"].map(OsString::from));
    }

    #[test]
    fn a_plan_sets_the_layer_count() {
        let r = record(Some((AcceleratorApi::Cuda, DEDICATED)));
        let plan = |offload| Plan {
            offload,
            estimate: Estimate::default(),
            fits: Some(true),
        };
        for (offload, layers) in [
            (Offload::All, GpuLayers::All),
            (Offload::Layers(20), GpuLayers::Count(20)),
            (Offload::None, GpuLayers::Count(0)),
        ] {
            let tuning = LaunchTuning::from_plan(&r, &plan(offload));
            assert_eq!(tuning.gpu_layers, Some(layers));
        }
    }
}
