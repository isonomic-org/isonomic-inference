// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Reading the metadata at the head of a GGUF model file.
//!
//! Only the key-value section is read, never the tensors. A file is not
//! trusted: every length is checked against a limit before anything is
//! allocated, and the reader stops at the first value that breaks one.

use std::collections::HashMap;
use std::io::Read;

/// The four bytes every GGUF file starts with.
const MAGIC: [u8; 4] = *b"GGUF";
/// Most key-value pairs read.
const MAX_PAIRS: u64 = 1 << 16;
/// Longest key, in bytes.
const MAX_KEY: u64 = 1 << 16;
/// Longest string value, in bytes.
const MAX_STRING: u64 = 1 << 24;
/// Most elements in one array.
const MAX_ARRAY: u64 = 1 << 24;
/// Most bytes of metadata read in all, so a file cannot make the reader
/// walk its tensors.
pub const MAX_METADATA_BYTES: u64 = 256 * 1024 * 1024;

/// Why a file's metadata could not be read.
#[derive(Debug, thiserror::Error)]
pub enum GgufError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("not a GGUF file")]
    NotGguf,
    #[error("GGUF version {0} is not read")]
    Version(u32),
    #[error("GGUF metadata breaks a limit: {0}")]
    Limit(&'static str),
    #[error("GGUF value type {0} is unknown")]
    ValueType(u32),
}

/// The metadata values the estimate uses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Metadata {
    /// `general.architecture`.
    pub architecture: String,
    /// Every unsigned or non-negative integer value, by key.
    pub numbers: HashMap<String, u64>,
    /// Integer arrays whose key ends in `head_count_kv`: one value per
    /// layer.
    pub per_layer: HashMap<String, Vec<u64>>,
    /// The length of `tokenizer.ggml.tokens`: the vocabulary size.
    pub vocabulary: Option<u64>,
}

impl Metadata {
    /// The architecture's own value for `suffix`, as in
    /// `<architecture>.<suffix>`.
    pub fn arch_number(&self, suffix: &str) -> Option<u64> {
        self.numbers
            .get(&format!("{}.{suffix}", self.architecture))
            .copied()
    }

    /// The architecture's per-layer array for `suffix`.
    pub fn arch_per_layer(&self, suffix: &str) -> Option<&[u64]> {
        self.per_layer
            .get(&format!("{}.{suffix}", self.architecture))
            .map(Vec::as_slice)
    }
}

/// Read the metadata from the start of a GGUF file.
pub fn read_metadata(reader: impl Read) -> Result<Metadata, GgufError> {
    let mut r = Reader {
        inner: reader.take(MAX_METADATA_BYTES),
    };
    let mut magic = [0u8; 4];
    r.inner.read_exact(&mut magic)?;
    if magic != MAGIC {
        return Err(GgufError::NotGguf);
    }
    let version = r.u32()?;
    if !(2..=3).contains(&version) {
        return Err(GgufError::Version(version));
    }
    let _tensors = r.u64()?;
    let pairs = r.u64()?;
    if pairs > MAX_PAIRS {
        return Err(GgufError::Limit("too many key-value pairs"));
    }
    let mut meta = Metadata::default();
    for _ in 0..pairs {
        let key = r.string(MAX_KEY)?;
        let kind = r.u32()?;
        match kind {
            STRING if key == "general.architecture" => {
                meta.architecture = r.string(MAX_STRING)?;
            }
            ARRAY => {
                let element = r.u32()?;
                let count = r.u64()?;
                if count > MAX_ARRAY {
                    return Err(GgufError::Limit("array too long"));
                }
                if key == "tokenizer.ggml.tokens" {
                    meta.vocabulary = Some(count);
                }
                if key.ends_with("head_count_kv") && is_integer(element) {
                    let mut values = Vec::with_capacity(count.min(4096) as usize);
                    for _ in 0..count {
                        values.push(r.integer(element)?.unwrap_or(0));
                    }
                    meta.per_layer.insert(key, values);
                } else {
                    for _ in 0..count {
                        r.skip_value(element, 1)?;
                    }
                }
            }
            kind if is_integer(kind) => {
                if let Some(value) = r.integer(kind)? {
                    meta.numbers.insert(key, value);
                }
            }
            kind => r.skip_value(kind, 0)?,
        }
    }
    Ok(meta)
}

const U8: u32 = 0;
const I8: u32 = 1;
const U16: u32 = 2;
const I16: u32 = 3;
const U32: u32 = 4;
const I32: u32 = 5;
const F32: u32 = 6;
const BOOL: u32 = 7;
const STRING: u32 = 8;
const ARRAY: u32 = 9;
const U64: u32 = 10;
const I64: u32 = 11;
const F64: u32 = 12;

fn is_integer(kind: u32) -> bool {
    matches!(kind, U8 | I8 | U16 | I16 | U32 | I32 | U64 | I64)
}

struct Reader<R> {
    inner: std::io::Take<R>,
}

impl<R: Read> Reader<R> {
    fn bytes<const N: usize>(&mut self) -> Result<[u8; N], GgufError> {
        let mut buf = [0u8; N];
        self.inner.read_exact(&mut buf)?;
        Ok(buf)
    }

    fn u32(&mut self) -> Result<u32, GgufError> {
        Ok(u32::from_le_bytes(self.bytes()?))
    }

    fn u64(&mut self) -> Result<u64, GgufError> {
        Ok(u64::from_le_bytes(self.bytes()?))
    }

    fn string(&mut self, limit: u64) -> Result<String, GgufError> {
        let len = self.u64()?;
        if len > limit {
            return Err(GgufError::Limit("string too long"));
        }
        let mut buf = vec![0u8; len as usize];
        self.inner.read_exact(&mut buf)?;
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    /// An integer value; `None` for a negative one.
    fn integer(&mut self, kind: u32) -> Result<Option<u64>, GgufError> {
        Ok(match kind {
            U8 => Some(self.bytes::<1>()?[0] as u64),
            I8 => u64::try_from(i8::from_le_bytes(self.bytes()?)).ok(),
            U16 => Some(u16::from_le_bytes(self.bytes()?) as u64),
            I16 => u64::try_from(i16::from_le_bytes(self.bytes()?)).ok(),
            U32 => Some(self.u32()? as u64),
            I32 => u64::try_from(i32::from_le_bytes(self.bytes()?)).ok(),
            U64 => Some(self.u64()?),
            I64 => u64::try_from(i64::from_le_bytes(self.bytes()?)).ok(),
            other => return Err(GgufError::ValueType(other)),
        })
    }

    /// Read past one value of `kind`; `depth` counts the arrays it is in.
    fn skip_value(&mut self, kind: u32, depth: u32) -> Result<(), GgufError> {
        let width: u64 = match kind {
            U8 | I8 | BOOL => 1,
            U16 | I16 => 2,
            U32 | I32 | F32 => 4,
            U64 | I64 | F64 => 8,
            STRING => {
                let len = self.u64()?;
                if len > MAX_STRING {
                    return Err(GgufError::Limit("string too long"));
                }
                len
            }
            ARRAY => {
                if depth >= 2 {
                    return Err(GgufError::Limit("arrays nested too deep"));
                }
                let element = self.u32()?;
                let count = self.u64()?;
                if count > MAX_ARRAY {
                    return Err(GgufError::Limit("array too long"));
                }
                for _ in 0..count {
                    self.skip_value(element, depth + 1)?;
                }
                return Ok(());
            }
            other => return Err(GgufError::ValueType(other)),
        };
        let skipped = std::io::copy(&mut (&mut self.inner).take(width), &mut std::io::sink())?;
        if skipped != width {
            return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
        }
        Ok(())
    }
}
