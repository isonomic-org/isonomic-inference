// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The wire formats. Each implements [`crate::WireClient`]; with the
//! `server` feature, [`crate::WireServer`] too, and the responses format
//! exists.

pub mod chat;
pub mod messages;
#[cfg(feature = "server")]
pub mod responses;

use serde::{Deserialize, Deserializer};

use crate::diag::{ErrorKind, HubError};

/// For `#[serde(deserialize_with)]`: an explicit `null` in an optional
/// field means the field is absent. Pair with `#[serde(default)]`.
pub(crate) fn nullable<'de, D, T>(de: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(de)?.unwrap_or_default())
}

/// An error body that is not the format's error shape.
pub(crate) fn unparsed_error(status: Option<u16>, body: &[u8]) -> HubError {
    let text = String::from_utf8_lossy(body);
    HubError {
        kind: status.map_or(ErrorKind::Other, ErrorKind::from_status),
        message: text.chars().take(1000).collect(),
        raw_type: None,
    }
}
