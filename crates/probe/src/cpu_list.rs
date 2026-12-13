// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Processor lists (`0-3,8-11`) and Arm core capacities, as Linux writes
//! them.

use std::path::Path;

use crate::linux::{read_trimmed, sorted_entries};

/// How many processors a list such as `0-3,8,10-11` names; `None` when it
/// does not parse.
pub(crate) fn count_cpus(list: &str) -> Option<u32> {
    let mut count: u32 = 0;
    for part in list.trim().split(',') {
        let part = part.trim();
        if part.is_empty() {
            return None;
        }
        let n = match part.split_once('-') {
            Some((a, b)) => {
                let (a, b): (u32, u32) = (a.parse().ok()?, b.parse().ok()?);
                b.checked_sub(a)?.checked_add(1)?
            }
            None => {
                part.parse::<u32>().ok()?;
                1
            }
        };
        count = count.checked_add(n)?;
    }
    Some(count)
}

/// The capacity of each processor, from `cpuN/cpu_capacity`.
pub(crate) struct Capacities(Vec<u32>);

impl Capacities {
    pub(crate) fn read(cpu_dir: &Path) -> Self {
        let mut values = Vec::new();
        for dir in sorted_entries(cpu_dir) {
            let is_cpu = dir
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_prefix("cpu"))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
            if !is_cpu {
                continue;
            }
            if let Some(c) = read_trimmed(&dir.join("cpu_capacity")).and_then(|c| c.parse().ok()) {
                values.push(c);
            }
        }
        Self(values)
    }

    /// Performance and efficiency processors: those at the largest
    /// capacity, and the rest. `None` when no capacity was read.
    pub(crate) fn split(&self) -> Option<(u32, u32)> {
        let top = *self.0.iter().max()?;
        let performance = self.0.iter().filter(|&&c| c == top).count() as u32;
        Some((performance, self.0.len() as u32 - performance))
    }
}

#[cfg(test)]
mod tests {
    use super::count_cpus;

    #[test]
    fn lists_are_counted() {
        assert_eq!(count_cpus("0"), Some(1));
        assert_eq!(count_cpus("0-3"), Some(4));
        assert_eq!(count_cpus("0-3,8,10-11\n"), Some(7));
        assert_eq!(count_cpus(""), None);
        assert_eq!(count_cpus("3-1"), None);
        assert_eq!(count_cpus("a"), None);
    }
}
