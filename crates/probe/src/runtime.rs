// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Accelerator memory the model server reports, added to the record where
//! the probe could not read it.

use crate::record::{Accelerator, AcceleratorApi, AcceleratorMemory, ProbeRecord};

impl AcceleratorApi {
    /// The interface of a model server backend name (`CUDA`, `MTL` or
    /// `Metal`, `Vulkan`); `None` for any other.
    pub fn from_backend(backend: &str) -> Option<Self> {
        match backend {
            "CUDA" => Some(AcceleratorApi::Cuda),
            "MTL" | "Metal" => Some(AcceleratorApi::Metal),
            "Vulkan" => Some(AcceleratorApi::Vulkan),
            _ => None,
        }
    }
}

impl ProbeRecord {
    /// Add what the model server says about one of its devices: its
    /// interface, the driver's name for it and the memory the server may
    /// use on it.
    ///
    /// The device is matched to an accelerator of the record by name
    /// (ignoring case), or else to the first one of the same interface
    /// whose memory is unknown. A match keeps every figure the probe read
    /// and fills only what it did not: the memory of a separate GPU, or
    /// the share of unified memory the GPU may hold. A device with no
    /// match is added at the end.
    pub fn add_runtime_device(&mut self, api: AcceleratorApi, name: &str, memory_bytes: u64) {
        let unknown = |a: &Accelerator| match a.memory {
            AcceleratorMemory::Unified {
                working_set_limit_bytes,
            } => working_set_limit_bytes.is_none(),
            AcceleratorMemory::Dedicated { total_bytes } => total_bytes.is_none(),
        };
        let by_name = self.accelerators.iter().position(|a| {
            !name.is_empty()
                && a.name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
        });
        let index = by_name.or_else(|| {
            self.accelerators
                .iter()
                .position(|a| a.api == api && unknown(a))
        });
        let Some(i) = index else {
            let memory = if api == AcceleratorApi::Metal {
                AcceleratorMemory::Unified {
                    working_set_limit_bytes: Some(memory_bytes),
                }
            } else {
                AcceleratorMemory::Dedicated {
                    total_bytes: Some(memory_bytes),
                }
            };
            self.accelerators.push(Accelerator {
                api,
                name: (!name.is_empty()).then(|| name.to_string()),
                memory,
            });
            return;
        };
        let found = &mut self.accelerators[i];
        match &mut found.memory {
            AcceleratorMemory::Unified {
                working_set_limit_bytes: m,
            }
            | AcceleratorMemory::Dedicated { total_bytes: m } => {
                m.get_or_insert(memory_bytes);
            }
        }
        if found.name.is_none() && !name.is_empty() {
            found.name = Some(name.to_string());
        }
    }
}
