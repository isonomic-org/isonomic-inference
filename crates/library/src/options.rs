// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! What a caller may set for a download: the clock its waits go through,
//! how free space is measured, how long a silent server is waited for, and
//! how often progress is reported.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use isonomic_inference_core::{Clock, SystemClock};

/// How long a download waits for the server's next byte before it stops
/// with [`crate::ModelError::Stalled`], unless the caller sets another.
pub const DEFAULT_STALL_LIMIT: Duration = Duration::from_secs(60);

/// The least time between two [`crate::DownloadProgress::Received`]
/// events, unless the caller sets another.
pub const DEFAULT_PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// Measures the free space of a directory.
pub trait FreeSpace: Send + Sync + 'static {
    /// The bytes that can still be written in `dir`, or `None` when that is
    /// not known; then a download is not checked against it.
    fn available_bytes(&self, dir: &Path) -> Option<u64>;
}

/// Asks the operating system for the space left to this process (on Unix,
/// `statvfs`); elsewhere the space is not known.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemFreeSpace;

impl FreeSpace for SystemFreeSpace {
    #[cfg(unix)]
    #[allow(clippy::unnecessary_cast)] // The field types differ by platform.
    fn available_bytes(&self, dir: &Path) -> Option<u64> {
        let stat = statvfs(dir)?;
        Some((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
    }

    #[cfg(not(unix))]
    fn available_bytes(&self, _dir: &Path) -> Option<u64> {
        None
    }
}

/// The size of the file system `dir` is on, in bytes (on Unix,
/// `statvfs`); `None` where that is not known.
#[cfg(unix)]
#[allow(clippy::unnecessary_cast)] // The field types differ by platform.
pub fn disk_total_bytes(dir: &Path) -> Option<u64> {
    let stat = statvfs(dir)?;
    Some((stat.f_blocks as u64).saturating_mul(stat.f_frsize as u64))
}

/// The size of the file system `dir` is on; not known on this platform.
#[cfg(not(unix))]
pub fn disk_total_bytes(_dir: &Path) -> Option<u64> {
    None
}

#[cfg(unix)]
fn statvfs(dir: &Path) -> Option<libc::statvfs> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` is a NUL-terminated string that outlives the call,
    // and `stat` points to writable memory of the right type.
    let rc = unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) };
    if rc != 0 {
        return None;
    }
    // SAFETY: the call succeeded, so it filled in `stat`.
    Some(unsafe { stat.assume_init() })
}

/// Settings for [`crate::ensure_model_using`].
#[derive(Clone)]
pub struct DownloadOptions {
    /// The clock the stall limit and progress coalescing go through.
    pub clock: Arc<dyn Clock>,
    /// Asked once per download, before the first byte is written.
    pub free_space: Arc<dyn FreeSpace>,
    /// How long to wait for the server's answer or next byte. Zero waits
    /// for good.
    pub stall_limit: Duration,
    /// The least time between two `Received` progress events.
    pub progress_interval: Duration,
}

impl Default for DownloadOptions {
    fn default() -> Self {
        Self {
            clock: Arc::new(SystemClock),
            free_space: Arc::new(SystemFreeSpace),
            stall_limit: DEFAULT_STALL_LIMIT,
            progress_interval: DEFAULT_PROGRESS_INTERVAL,
        }
    }
}

impl std::fmt::Debug for DownloadOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DownloadOptions")
            .field("stall_limit", &self.stall_limit)
            .field("progress_interval", &self.progress_interval)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::{FreeSpace, SystemFreeSpace};

    #[cfg(unix)]
    #[test]
    fn the_system_reports_some_space_for_an_existing_directory_only() {
        let dir = tempfile::tempdir().unwrap();
        assert!(SystemFreeSpace.available_bytes(dir.path()).is_some());
        assert_eq!(
            SystemFreeSpace.available_bytes(&dir.path().join("missing")),
            None
        );
    }
}
