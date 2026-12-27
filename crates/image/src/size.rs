// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The size to ask for when a job starts from a picture: the picture's own
//! shape, at no more pixels than the model's usual size.

/// The width and height of a PNG or JPEG picture, read from its header;
/// `None` for anything else.
pub(crate) fn picture_size(bytes: &[u8]) -> Option<(u32, u32)> {
    png_size(bytes).or_else(|| jpeg_size(bytes))
}

fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    // The signature, then the IHDR chunk: length, type, width, height.
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.get(12..16)? != b"IHDR" {
        return None;
    }
    let word = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    nonzero(word(16)?, word(20)?)
}

fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if !bytes.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut at = 2;
    loop {
        // Each segment: 0xFF, its marker, then a big-endian length that
        // counts itself.
        if *bytes.get(at)? != 0xFF {
            return None;
        }
        let marker = *bytes.get(at + 1)?;
        if marker == 0xFF {
            at += 1;
            continue;
        }
        // Markers with no length: a temporary one, restarts. The picture's
        // data starts at SOS, and EOI ends it: no frame before them, no size.
        if marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            at += 2;
            continue;
        }
        if marker == 0xDA || marker == 0xD9 {
            return None;
        }
        let length = usize::from(u16::from_be_bytes([
            *bytes.get(at + 2)?,
            *bytes.get(at + 3)?,
        ]));
        // A start-of-frame marker holds the size: precision, height, width.
        let frame = matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
        if frame {
            let half = |i: usize| {
                Some(u32::from(u16::from_be_bytes([
                    *bytes.get(i)?,
                    *bytes.get(i + 1)?,
                ])))
            };
            return nonzero(half(at + 7)?, half(at + 5)?);
        }
        if length < 2 {
            return None;
        }
        at += 2 + length;
    }
}

fn nonzero(width: u32, height: u32) -> Option<(u32, u32)> {
    (width > 0 && height > 0).then_some((width, height))
}

/// A picture's shape at no more pixels than `budget` (the model's usual
/// width × height), in steps of `step`, and never smaller than one. A
/// picture so thin that its short side is raised to one step has its long
/// side cut to keep within the budget.
pub(crate) fn fit(picture: (u32, u32), budget: (u32, u32), step: u32) -> (u32, u32) {
    let (width, height) = (f64::from(picture.0), f64::from(picture.1));
    let most = u64::from(budget.0) * u64::from(budget.1);
    let scale = (most as f64 / (width * height)).sqrt().min(1.0);
    let (mut w, mut h) = (snap(width * scale, step), snap(height * scale, step));
    if u64::from(w) * u64::from(h) > most {
        let short = w.min(h);
        let long = snap((most / u64::from(short)) as f64, step);
        if w >= h {
            w = long;
        } else {
            h = long;
        }
    }
    (w, h)
}

/// The other side of a picture's shape, for one side the caller set.
pub(crate) fn matching(side: u32, picture_side: u32, picture_other: u32, step: u32) -> u32 {
    snap(
        f64::from(side) * f64::from(picture_other) / f64::from(picture_side),
        step,
    )
}

/// Down to a step, and at least one.
fn snap(side: f64, step: u32) -> u32 {
    ((side as u32) / step).max(1) * step
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        bytes.extend(width.to_be_bytes());
        bytes.extend(height.to_be_bytes());
        bytes
    }

    #[test]
    fn a_png_and_a_jpeg_tell_their_size() {
        assert_eq!(picture_size(&png(1920, 1080)), Some((1920, 1080)));
        // Start of image, an APP0 segment, then a baseline frame of 480 × 640.
        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x02,
            0x80, 0x01, 0xE0,
        ];
        assert_eq!(picture_size(&jpeg), Some((480, 640)));
        // A marker with no length before the frame is stepped over.
        let mut with_restart = vec![0xFF, 0xD8, 0xFF, 0xD0];
        with_restart.extend_from_slice(&jpeg[2..]);
        assert_eq!(picture_size(&with_restart), Some((480, 640)));
        assert_eq!(picture_size(&[0xFF, 0xD8, 0xFF, 0xDA, 0, 2]), None);
        for not in [&b"GIF89a"[..], b"\xFF\xD8\xFF", &png(0, 5)] {
            assert_eq!(picture_size(not), None);
        }
    }

    #[test]
    fn a_picture_keeps_its_shape_within_the_budget() {
        assert_eq!(fit((1920, 1080), (1024, 1024), 16), (1360, 768));
        assert_eq!(fit((480, 640), (832, 480), 32), (480, 640));
        assert_eq!(fit((1080, 1920), (832, 480), 32), (448, 832));
        assert_eq!(fit((3, 2), (1024, 1024), 16), (16, 16));
        // Too thin to keep its shape: the long side is cut to the budget.
        let (w, h) = fit((8, 2_000_000), (1024, 1024), 16);
        assert_eq!(w, 16);
        assert!(u64::from(w) * u64::from(h) <= 1024 * 1024, "{h}");
        assert_eq!(matching(512, 1920, 1080, 16), 288);
        assert_eq!(matching(832, 1920, 1080, 32), 448);
    }
}
