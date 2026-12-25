// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The id of a model's weights, the same on every device.

use std::fmt;

use serde::{Deserialize, Serialize};

/// The hash that names a model's weights: 64 lowercase hex characters. A
/// model is the list of its files' hashes, so two quantisations of one
/// model are two models, and the same files have the same id wherever they
/// are. The model library derives it (`weights_id`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct WeightsId(String);

/// Text that is not 64 hex characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a weights id is 64 hex characters")]
pub struct NotAWeightsId;

impl WeightsId {
    /// Read an id, in either case.
    pub fn parse(text: &str) -> Result<Self, NotAWeightsId> {
        if text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()) {
            Ok(Self(text.to_ascii_lowercase()))
        } else {
            Err(NotAWeightsId)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for WeightsId {
    type Error = NotAWeightsId;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        Self::parse(&text)
    }
}

impl From<WeightsId> for String {
    fn from(id: WeightsId) -> Self {
        id.0
    }
}

impl fmt::Display for WeightsId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_is_64_hex_characters_in_one_case() {
        let id = WeightsId::parse(&"AB".repeat(32)).unwrap();
        assert_eq!(id.as_str(), "ab".repeat(32));
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(serde_json::from_str::<WeightsId>(&json).unwrap(), id);
        for bad in ["", "ab", "../../etc/passwd", &"g".repeat(64)] {
            assert_eq!(WeightsId::parse(bad), Err(NotAWeightsId), "{bad:?}");
            assert!(serde_json::from_str::<WeightsId>(&format!("{bad:?}")).is_err());
        }
    }
}
