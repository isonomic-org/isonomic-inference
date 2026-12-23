// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The memory a model load needs, read from the model file's header, and
//! how many of its layers fit the accelerator.
//!
//! [`GgufHeader`] reads a file's metadata and tensor table and nothing
//! after it. [`ModelShape`] is what the estimate needs from it. [`estimate`]
//! prices a launch (context, slots, layers offloaded); [`Budget`] is what
//! the probe says a load may use, and [`plan`] picks the most layers that
//! fit it.
//!
//! Spec: docs/spec-local.md, "estimate"; placing a model on another of
//! the person's devices ([`Reserve`], [`Fit`]): docs/spec-compute.md.

mod estimate;
mod fit;
mod ggml;
mod gguf;
mod plan;
mod shape;

pub use estimate::{estimate, Estimate, LoadShape, Offload, FIXED_OVERHEAD_BYTES, MICRO_BATCH};
pub use fit::{Fit, Reserve};
pub use gguf::{GgufError, GgufHeader, Tensor, Value};
pub use plan::{
    default_working_set, plan, plan_with_batch, Budget, Plan, ACCELERATOR_SHARE_PERCENT,
    SYSTEM_RESERVE_BYTES,
};
pub use shape::{LayerCache, ModelShape, ShapeError};

/// The shape of the model in `files`, the first one first, from their
/// headers.
pub fn read_model(files: &[std::path::PathBuf]) -> Result<ModelShape, ReadError> {
    let headers = files
        .iter()
        .map(|f| GgufHeader::read_file(f))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ModelShape::from_headers(&headers)?)
}

/// Why a model's files could not be read into a shape.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error(transparent)]
    Gguf(#[from] GgufError),
    #[error(transparent)]
    Shape(#[from] ShapeError),
}

#[cfg(test)]
mod fit_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod writer;
