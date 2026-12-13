// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Writes GGUF headers for the tests.

pub(crate) enum W<'a> {
    U32(u32),
    F32(f32),
    Bool(bool),
    Str(&'a str),
    U32s(&'a [u32]),
    Bools(&'a [bool]),
    Strs(&'a [&'a str]),
}

#[derive(Default)]
pub(crate) struct Gguf {
    keys: Vec<u8>,
    key_count: u64,
    tensors: Vec<u8>,
    tensor_count: u64,
}

fn string(out: &mut Vec<u8>, s: &str) {
    out.extend((s.len() as u64).to_le_bytes());
    out.extend(s.as_bytes());
}

impl Gguf {
    pub(crate) fn kv(mut self, key: &str, value: W) -> Self {
        string(&mut self.keys, key);
        let out = &mut self.keys;
        match value {
            W::U32(n) => {
                out.extend(4u32.to_le_bytes());
                out.extend(n.to_le_bytes());
            }
            W::F32(x) => {
                out.extend(6u32.to_le_bytes());
                out.extend(x.to_le_bytes());
            }
            W::Bool(b) => {
                out.extend(7u32.to_le_bytes());
                out.push(b as u8);
            }
            W::Str(s) => {
                out.extend(8u32.to_le_bytes());
                string(out, s);
            }
            W::U32s(v) => {
                out.extend(9u32.to_le_bytes());
                out.extend(4u32.to_le_bytes());
                out.extend((v.len() as u64).to_le_bytes());
                v.iter().for_each(|n| out.extend(n.to_le_bytes()));
            }
            W::Bools(v) => {
                out.extend(9u32.to_le_bytes());
                out.extend(7u32.to_le_bytes());
                out.extend((v.len() as u64).to_le_bytes());
                v.iter().for_each(|&b| out.push(b as u8));
            }
            W::Strs(v) => {
                out.extend(9u32.to_le_bytes());
                out.extend(8u32.to_le_bytes());
                out.extend((v.len() as u64).to_le_bytes());
                v.iter().for_each(|s| string(out, s));
            }
        }
        self.key_count += 1;
        self
    }

    pub(crate) fn tensor(mut self, name: &str, dims: &[u64], kind: u32) -> Self {
        string(&mut self.tensors, name);
        self.tensors.extend((dims.len() as u32).to_le_bytes());
        dims.iter()
            .for_each(|d| self.tensors.extend(d.to_le_bytes()));
        self.tensors.extend(kind.to_le_bytes());
        self.tensors.extend(0u64.to_le_bytes());
        self.tensor_count += 1;
        self
    }

    pub(crate) fn bytes(&self) -> Vec<u8> {
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend(self.tensor_count.to_le_bytes());
        out.extend(self.key_count.to_le_bytes());
        out.extend(&self.keys);
        out.extend(&self.tensors);
        out
    }
}
