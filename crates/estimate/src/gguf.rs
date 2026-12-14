// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The header of a GGUF file: its metadata and its tensor table. Nothing
//! after the table is read.
//!
//! Every count and length in the file is bounded before anything is
//! allocated for it, so a damaged or hostile file costs at most the limits
//! below. Large arrays (the tokeniser's vocabulary) are read past, keeping
//! only their length.

use std::collections::BTreeMap;
use std::io::Read;

use crate::ggml::tensor_bytes;

const MAGIC: &[u8; 4] = b"GGUF";
/// Longest key or string value kept.
const MAX_STRING: u64 = 1 << 20;
/// Most entries in one metadata array.
const MAX_ARRAY: u64 = 1 << 24;
/// Longest numeric array kept as values; longer ones keep their length.
const KEPT_ARRAY: u64 = 4096;
const MAX_KEYS: u64 = 1 << 16;
const MAX_TENSORS: u64 = 1 << 20;
const MAX_DIMS: u32 = 8;
/// Deepest nesting of arrays read past.
const MAX_DEPTH: u32 = 2;

/// Why a header could not be read.
#[derive(Debug, thiserror::Error)]
pub enum GgufError {
    #[error("not a GGUF file")]
    NotGguf,
    #[error("GGUF version {0} is not supported")]
    Version(u32),
    #[error("GGUF header: {0}")]
    Malformed(String),
    #[error("GGUF tensor {name}: unknown type {kind}")]
    UnknownType { name: String, kind: u32 },
    #[error("reading the GGUF header: {0}")]
    Io(#[from] std::io::Error),
}

/// One metadata value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Uint(u64),
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    /// A numeric array short enough to keep.
    Numbers(Vec<f64>),
    /// Any other array: only its length.
    Array(u64),
}

impl Value {
    /// The value as a non-negative whole number.
    pub fn as_u64(&self) -> Option<u64> {
        match *self {
            Value::Uint(n) => Some(n),
            Value::Int(n) => u64::try_from(n).ok(),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
}

/// One tensor of the table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tensor {
    pub name: String,
    pub dims: Vec<u64>,
    /// The tensor's element type, by its number in the format.
    pub kind: u32,
    /// Bytes the tensor's data takes.
    pub bytes: u64,
}

/// A file's metadata and tensor table.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GgufHeader {
    pub version: u32,
    pub metadata: BTreeMap<String, Value>,
    pub tensors: Vec<Tensor>,
}

impl GgufHeader {
    /// Read a header from the start of a file.
    pub fn read(reader: impl Read) -> Result<Self, GgufError> {
        Parser { r: reader }.header()
    }

    /// Read the header of the file at `path`.
    pub fn read_file(path: &std::path::Path) -> Result<Self, GgufError> {
        let file = std::fs::File::open(path)?;
        Self::read(std::io::BufReader::new(file))
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.metadata.get(key)
    }
}

struct Parser<R> {
    r: R,
}

impl<R: Read> Parser<R> {
    fn bytes<const N: usize>(&mut self) -> Result<[u8; N], GgufError> {
        let mut buf = [0u8; N];
        self.r.read_exact(&mut buf).map_err(|e| match e.kind() {
            std::io::ErrorKind::UnexpectedEof => GgufError::Malformed("truncated".into()),
            _ => GgufError::Io(e),
        })?;
        Ok(buf)
    }

    fn u32(&mut self) -> Result<u32, GgufError> {
        Ok(u32::from_le_bytes(self.bytes()?))
    }

    fn u64(&mut self) -> Result<u64, GgufError> {
        Ok(u64::from_le_bytes(self.bytes()?))
    }

    fn skip(&mut self, mut n: u64) -> Result<(), GgufError> {
        let mut buf = [0u8; 4096];
        while n > 0 {
            let take = n.min(buf.len() as u64) as usize;
            self.r
                .read_exact(&mut buf[..take])
                .map_err(|e| match e.kind() {
                    std::io::ErrorKind::UnexpectedEof => GgufError::Malformed("truncated".into()),
                    _ => GgufError::Io(e),
                })?;
            n -= take as u64;
        }
        Ok(())
    }

    fn string(&mut self) -> Result<String, GgufError> {
        let len = self.u64()?;
        if len > MAX_STRING {
            return Err(GgufError::Malformed(format!("a string of {len} bytes")));
        }
        let mut buf = vec![0u8; len as usize];
        self.r
            .read_exact(&mut buf)
            .map_err(|_| GgufError::Malformed("truncated".into()))?;
        String::from_utf8(buf).map_err(|_| GgufError::Malformed("a string is not UTF-8".into()))
    }

    fn header(mut self) -> Result<GgufHeader, GgufError> {
        let magic: [u8; 4] = self.bytes().map_err(|_| GgufError::NotGguf)?;
        if &magic != MAGIC {
            return Err(GgufError::NotGguf);
        }
        let version = self.u32()?;
        if !(2..=3).contains(&version) {
            return Err(GgufError::Version(version));
        }
        let tensor_count = self.u64()?;
        let key_count = self.u64()?;
        if tensor_count > MAX_TENSORS || key_count > MAX_KEYS {
            return Err(GgufError::Malformed(format!(
                "{tensor_count} tensors and {key_count} keys"
            )));
        }
        let mut metadata = BTreeMap::new();
        for _ in 0..key_count {
            let key = self.string()?;
            let kind = self.u32()?;
            let value = self.value(kind)?;
            metadata.insert(key, value);
        }
        // Grown as tensors are read: the count is not trusted for memory.
        let mut tensors = Vec::with_capacity(tensor_count.min(4096) as usize);
        for _ in 0..tensor_count {
            tensors.push(self.tensor()?);
        }
        Ok(GgufHeader {
            version,
            metadata,
            tensors,
        })
    }

    fn tensor(&mut self) -> Result<Tensor, GgufError> {
        let name = self.string()?;
        let n_dims = self.u32()?;
        if n_dims == 0 || n_dims > MAX_DIMS {
            return Err(GgufError::Malformed(format!(
                "tensor {name} has {n_dims} dimensions"
            )));
        }
        let mut dims = Vec::with_capacity(n_dims as usize);
        for _ in 0..n_dims {
            dims.push(self.u64()?);
        }
        let kind = self.u32()?;
        let _offset = self.u64()?;
        let bytes = match tensor_bytes(kind, &dims) {
            Some(Some(bytes)) => bytes,
            Some(None) => {
                return Err(GgufError::Malformed(format!(
                    "tensor {name} is too large or not a whole number of blocks"
                )))
            }
            None => return Err(GgufError::UnknownType { name, kind }),
        };
        Ok(Tensor {
            name,
            dims,
            kind,
            bytes,
        })
    }

    fn value(&mut self, kind: u32) -> Result<Value, GgufError> {
        Ok(match kind {
            0 => Value::Uint(u8::from_le_bytes(self.bytes()?).into()),
            1 => Value::Int(i8::from_le_bytes(self.bytes()?).into()),
            2 => Value::Uint(u16::from_le_bytes(self.bytes()?).into()),
            3 => Value::Int(i16::from_le_bytes(self.bytes()?).into()),
            4 => Value::Uint(self.u32()?.into()),
            5 => Value::Int(i32::from_le_bytes(self.bytes()?).into()),
            6 => Value::Float(f32::from_le_bytes(self.bytes()?).into()),
            7 => Value::Bool(self.bytes::<1>()?[0] != 0),
            8 => Value::Str(self.string()?),
            9 => self.array(0)?,
            10 => Value::Uint(self.u64()?),
            11 => Value::Int(i64::from_le_bytes(self.bytes()?)),
            12 => Value::Float(f64::from_le_bytes(self.bytes()?)),
            other => return Err(GgufError::Malformed(format!("value type {other}"))),
        })
    }

    fn array(&mut self, depth: u32) -> Result<Value, GgufError> {
        if depth > MAX_DEPTH {
            return Err(GgufError::Malformed("arrays nested too deep".into()));
        }
        let kind = self.u32()?;
        let count = self.u64()?;
        if count > MAX_ARRAY {
            return Err(GgufError::Malformed(format!("an array of {count} items")));
        }
        let width = match kind {
            0 | 1 | 7 => Some(1),
            2 | 3 => Some(2),
            4..=6 => Some(4),
            10..=12 => Some(8),
            _ => None,
        };
        match width {
            Some(_) if count <= KEPT_ARRAY => {
                let mut numbers = Vec::with_capacity(count as usize);
                for _ in 0..count {
                    numbers.push(match self.value(kind)? {
                        Value::Uint(n) => n as f64,
                        Value::Int(n) => n as f64,
                        Value::Float(x) => x,
                        Value::Bool(b) => f64::from(u8::from(b)),
                        _ => unreachable!("numeric kinds only"),
                    });
                }
                Ok(Value::Numbers(numbers))
            }
            Some(width) => {
                self.skip(count * width)?;
                Ok(Value::Array(count))
            }
            // Strings (the vocabulary) and nested arrays: read past them.
            None => {
                for _ in 0..count {
                    match kind {
                        8 => {
                            let len = self.u64()?;
                            if len > MAX_STRING {
                                return Err(GgufError::Malformed(format!(
                                    "a string of {len} bytes"
                                )));
                            }
                            self.skip(len)?;
                        }
                        9 => {
                            self.array(depth + 1)?;
                        }
                        other => {
                            return Err(GgufError::Malformed(format!("array of type {other}")))
                        }
                    }
                }
                Ok(Value::Array(count))
            }
        }
    }
}
