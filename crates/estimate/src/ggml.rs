// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Sizes of the tensor element types a GGUF file can hold.

/// Elements per block and bytes per block of each type, by its number in
/// the format. Quantised types store blocks of 32 or 256 elements.
fn block(kind: u32) -> Option<(u64, u64)> {
    Some(match kind {
        0 => (1, 4),      // F32
        1 => (1, 2),      // F16
        2 => (32, 18),    // Q4_0
        3 => (32, 20),    // Q4_1
        6 => (32, 22),    // Q5_0
        7 => (32, 24),    // Q5_1
        8 => (32, 34),    // Q8_0
        9 => (32, 36),    // Q8_1
        10 => (256, 84),  // Q2_K
        11 => (256, 110), // Q3_K
        12 => (256, 144), // Q4_K
        13 => (256, 176), // Q5_K
        14 => (256, 210), // Q6_K
        15 => (256, 292), // Q8_K
        16 => (256, 66),  // IQ2_XXS
        17 => (256, 74),  // IQ2_XS
        18 => (256, 98),  // IQ3_XXS
        19 => (256, 50),  // IQ1_S
        20 => (32, 18),   // IQ4_NL
        21 => (256, 110), // IQ3_S
        22 => (256, 82),  // IQ2_S
        23 => (256, 136), // IQ4_XS
        24 => (1, 1),     // I8
        25 => (1, 2),     // I16
        26 => (1, 4),     // I32
        27 => (1, 8),     // I64
        28 => (1, 8),     // F64
        29 => (256, 56),  // IQ1_M
        30 => (1, 2),     // BF16
        34 => (256, 54),  // TQ1_0
        35 => (256, 66),  // TQ2_0
        39 => (32, 17),   // MXFP4
        _ => return None,
    })
}

/// Bytes a tensor of `kind` with `dims` takes. `None`: an unknown type.
/// `Some(None)`: the size overflows, or the first dimension is not a whole
/// number of blocks.
pub(crate) fn tensor_bytes(kind: u32, dims: &[u64]) -> Option<Option<u64>> {
    let (elements, bytes) = block(kind)?;
    let rows = dims
        .iter()
        .skip(1)
        .try_fold(1u64, |acc, &d| acc.checked_mul(d));
    let first = dims.first().copied().unwrap_or(1);
    Some(match rows {
        Some(rows) if first % elements == 0 => (first / elements)
            .checked_mul(bytes)
            .and_then(|row| row.checked_mul(rows)),
        _ => None,
    })
}

/// Bytes of one element of the cache the server keeps per token: 16-bit
/// floats, the server's default.
pub(crate) const CACHE_ELEMENT_BYTES: u64 = 2;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_follow_the_block_layout() {
        // 4096 x 4096 in Q4_K: 16 blocks of 144 bytes per row.
        assert_eq!(tensor_bytes(12, &[4096, 4096]), Some(Some(16 * 144 * 4096)));
        assert_eq!(tensor_bytes(0, &[10]), Some(Some(40)));
        assert_eq!(tensor_bytes(39, &[64, 2]), Some(Some(2 * 17 * 2)));
        // Not a whole number of blocks, overflow, unknown type.
        assert_eq!(tensor_bytes(12, &[100]), Some(None));
        assert_eq!(tensor_bytes(0, &[1, u64::MAX, 2]), Some(None));
        assert_eq!(tensor_bytes(4, &[32]), None);
    }
}
