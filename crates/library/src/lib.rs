// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The Isonomic model library.
//!
//! Spec: docs/spec.md, docs/spec-store.md and docs/spec-compute.md. Status and deviations:
//! docs/status.md.
//!
//! Four parts: a manifest of known models ([`Manifest`]); a download that
//! verifies what it fetched before anyone can use it ([`ensure_model`]),
//! from the published address or another of the person's devices
//! ([`WeightSource`]); the holder's side of such a transfer
//! ([`WeightStore`]); and the store that names files by hash, keeps an index
//! and makes room ([`ModelStore`], [`plan_eviction`]).

mod describe;
pub mod download;
pub mod file_name;
mod lock;
pub mod manifest;
mod manifest_check;
pub mod model_catalogue;
pub mod model_files;
pub mod model_parts;
mod model_set;
pub mod options;
mod part_file;
pub mod serve;
#[cfg(test)]
mod serve_tests;
pub mod source;
pub mod store;
pub mod store_limit;
mod transfer;
mod writer;

pub use describe::{weights_id, ModelFormat};
pub use download::{
    ensure_model, ensure_model_from, ensure_model_from_any, ensure_model_using, ensure_model_with,
    DownloadProgress, ModelError, ModelSpec, MAX_DOWNLOAD_BYTES,
};
pub use file_name::{file_name_problem, MAX_FILE_NAME_BYTES};
pub use isonomic_inference_core::{EmbedKind, EmbedPrefixes, WeightsId};
pub use manifest::{Manifest, ManifestError, ModelEntry};
pub use model_catalogue::{Catalogue, CatalogueError, CatalogueRecord, Package};
pub use model_files::ModelFile;
pub use model_parts::{ModelPart, PartRole};
pub use model_set::{ensure_model_files, ensure_model_files_from};
pub use options::{
    disk_total_bytes, DownloadOptions, FreeSpace, SystemFreeSpace, DEFAULT_PROGRESS_INTERVAL,
    DEFAULT_STALL_LIMIT,
};
pub use serve::{RangeRead, ServeError, StoreSource, WeightStore, WEIGHTS_FRAME_BYTES};
pub use source::{ByteStream, PublishedSource, SourceReply, WeightSource};
pub use store::{
    blob_name, ImportError, Imported, ModelStore, StoreError, StoreUse, StoredModel, StoredPart,
};
pub use store_limit::{
    default_keep_free, plan_eviction, room, Eviction, NoRoom, StoreLimit, StoredFile,
};
