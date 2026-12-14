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
    /// Each device is matched to a different accelerator of the record.
    /// Names are matched first (ignoring case), over the whole list. A
    /// device left over takes the first free accelerator of its interface
    /// whose memory is unknown, one with no name before one with another
    /// name. A match keeps every figure the probe read and fills only what
    /// it did not: the memory of a separate GPU, or the share of unified
    /// memory the GPU may hold. A device with no match is added at the
    /// end, so two cards of one name stay two.
    pub fn add_runtime_devices<'a>(
        &mut self,
        devices: impl IntoIterator<Item = (AcceleratorApi, &'a str, u64)>,
    ) {
        let devices: Vec<(AcceleratorApi, &str, u64)> = devices.into_iter().collect();
        let count = self.accelerators.len();
        let mut taken = vec![false; count];
        let mut matched: Vec<Option<usize>> = vec![None; devices.len()];
        for (d, (_, name, _)) in devices.iter().enumerate() {
            if name.is_empty() {
                continue;
            }
            let found = (0..count).find(|&i| {
                !taken[i]
                    && self.accelerators[i]
                        .name
                        .as_deref()
                        .is_some_and(|n| n.eq_ignore_ascii_case(name))
            });
            if let Some(i) = found {
                taken[i] = true;
                matched[d] = Some(i);
            }
        }
        for unnamed_first in [true, false] {
            for (d, (api, _, _)) in devices.iter().enumerate() {
                if matched[d].is_some() {
                    continue;
                }
                let found = (0..count).find(|&i| {
                    let a = &self.accelerators[i];
                    !taken[i] && a.api == *api && unknown(a) && (a.name.is_none() || !unnamed_first)
                });
                if let Some(i) = found {
                    taken[i] = true;
                    matched[d] = Some(i);
                }
            }
        }
        for ((api, name, memory_bytes), index) in devices.into_iter().zip(matched) {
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
                continue;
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
}

fn unknown(a: &Accelerator) -> bool {
    match a.memory {
        AcceleratorMemory::Unified {
            working_set_limit_bytes,
        } => working_set_limit_bytes.is_none(),
        AcceleratorMemory::Dedicated { total_bytes } => total_bytes.is_none(),
    }
}
