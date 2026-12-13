// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The Isonomic model library.
//!
//! Spec: docs/spec.md. Status and deviations: docs/status.md.
//!
//! Two parts: a manifest of known models ([`Manifest`]) and a download that
//! verifies what it fetched before anyone can use it ([`ensure_model`]).

mod describe;
pub mod download;
pub mod file_name;
mod lock;
pub mod manifest;
pub mod model_files;
mod model_set;
pub mod options;
mod part_file;
mod transfer;
mod writer;

pub use describe::ModelFormat;
pub use download::{
    ensure_model, ensure_model_using, ensure_model_with, DownloadProgress, ModelError, ModelSpec,
    MAX_DOWNLOAD_BYTES,
};
pub use file_name::{file_name_problem, MAX_FILE_NAME_BYTES};
pub use isonomic_inference_core::{EmbedKind, EmbedPrefixes};
pub use manifest::{Manifest, ManifestError, ModelEntry};
pub use model_files::ModelFile;
pub use model_set::ensure_model_files;
pub use options::{
    DownloadOptions, FreeSpace, SystemFreeSpace, DEFAULT_PROGRESS_INTERVAL, DEFAULT_STALL_LIMIT,
};
