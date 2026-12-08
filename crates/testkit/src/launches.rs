// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Counting worker launches. The stand-in itself records every launch, so a
//! test can assert how many workers were started and how many are alive
//! without reading the supervisor's log text.

use std::path::{Path, PathBuf};

#[cfg(unix)]
use crate::standin::{process_gone, read_lines};

/// A stand-in that appends its process id to `launches.txt` in `{dir}`, one
/// line per launch, then stays alive under the same process id.
pub const COUNTING_STANDIN: &str = "#!/bin/sh\n\
printf '%s\\n' \"$$\" >> \"{dir}/launches.txt\"\n\
exec /bin/sleep 3600\n";

/// The launches recorded by [`COUNTING_STANDIN`] in one directory.
///
/// Dropping it kills every recorded process that is still a stand-in (each
/// is checked again right before it is killed), so a test
/// that fails halfway (or a supervisor that lost track of a worker) leaves
/// no process behind. Declare it before the supervisor: the supervisor is
/// then dropped first and this guard collects what it missed.
#[cfg(unix)]
pub struct Launches {
    file: PathBuf,
}

#[cfg(unix)]
impl Launches {
    /// Watch the launches recorded in `dir`.
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            file: dir.join("launches.txt"),
        }
    }

    /// The process id of every launch so far, oldest first.
    pub fn pids(&self) -> Vec<u32> {
        read_lines(&self.file)
            .iter()
            .filter_map(|line| line.trim().parse().ok())
            .collect()
    }

    /// How many workers have been launched so far.
    pub fn count(&self) -> usize {
        self.pids().len()
    }

    /// The launched workers that are still running.
    pub fn live(&self) -> Vec<u32> {
        self.pids()
            .into_iter()
            .filter(|pid| is_standin(*pid))
            .collect()
    }
}

#[cfg(unix)]
impl Drop for Launches {
    fn drop(&mut self) {
        for pid in self.pids() {
            // Checked per process, immediately before the signal: an id that
            // was recycled since the launch must never be killed.
            if !is_standin(pid) {
                continue;
            }
            let _ = std::process::Command::new("/bin/kill")
                .args(["-KILL", &pid.to_string()])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    }
}

/// Whether `pid` is still a running stand-in. The command is checked as
/// well as the process id, so a recycled id is never mistaken for a worker.
#[cfg(unix)]
fn is_standin(pid: u32) -> bool {
    if process_gone(pid) {
        return false;
    }
    std::process::Command::new("/bin/ps")
        .args(["-o", "args=", "-p", &pid.to_string()])
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).contains("sleep 3600"))
        .unwrap_or(false)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::standin::write_script;
    use crate::wait::wait_until;

    #[tokio::test]
    async fn launches_are_counted_and_strays_die_with_the_guard() {
        let dir = std::env::temp_dir().join(format!("isonomic-launches-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = write_script(&dir, "stand-in", COUNTING_STANDIN);
        let launches = Launches::in_dir(&dir);
        assert_eq!(launches.count(), 0);

        let mut children: Vec<_> = (0..2)
            .map(|_| {
                std::process::Command::new(&script)
                    .env_clear()
                    .spawn()
                    .unwrap()
            })
            .collect();
        wait_until("both launches to be recorded", || launches.count() == 2).await;
        let mut expected: Vec<u32> = children.iter().map(std::process::Child::id).collect();
        let mut seen = launches.pids();
        expected.sort_unstable();
        seen.sort_unstable();
        assert_eq!(seen, expected);
        wait_until("both stand-ins to be running", || {
            launches.live().len() == 2
        })
        .await;

        // The guard kills what is still running; the count is unchanged.
        drop(launches);
        for child in &mut children {
            let status = child.wait().unwrap();
            assert!(!status.success());
        }
        let after = Launches::in_dir(&dir);
        assert_eq!(after.count(), 2);
        assert!(after.live().is_empty());
        drop(after);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
