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
    /// Add what the model server says about its devices: for each, its
    /// interface, the driver's name for it and the memory the server may
    /// use on it. Give every device of one list in one call.
    ///
    /// Each device is matched to a different accelerator of the record: by
    /// name (ignoring case), or else to the first one of the same interface
    /// whose memory is unknown. A match keeps every figure the probe read
    /// and fills only what it did not: the memory of a separate GPU, or the
    /// share of unified memory the GPU may hold. A device with no match is
    /// added at the end, so two cards of one name stay two.
    pub fn add_runtime_devices<'a>(
        &mut self,
        devices: impl IntoIterator<Item = (AcceleratorApi, &'a str, u64)>,
    ) {
        let mut taken = vec![false; self.accelerators.len()];
        for (api, name, memory_bytes) in devices {
            let free = |i: &usize| !taken[*i];
            let by_name = (0..self.accelerators.len()).filter(free).find(|&i| {
                !name.is_empty()
                    && self.accelerators[i]
                        .name
                        .as_deref()
                        .is_some_and(|n| n.eq_ignore_ascii_case(name))
            });
            let index = by_name.or_else(|| {
                (0..self.accelerators.len())
                    .filter(free)
                    .find(|&i| self.accelerators[i].api == api && unknown(&self.accelerators[i]))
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
                taken.push(true);
                continue;
            };
            taken[i] = true;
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
}

fn unknown(a: &Accelerator) -> bool {
    match a.memory {
        AcceleratorMemory::Unified {
            working_set_limit_bytes,
        } => working_set_limit_bytes.is_none(),
        AcceleratorMemory::Dedicated { total_bytes } => total_bytes.is_none(),
    }
}
