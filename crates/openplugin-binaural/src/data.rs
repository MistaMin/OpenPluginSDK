//! Compile-time HRIR data.
//!
//! Speaker files (`ku100.bin`, `kemar.bin`, little endian):
//! `OPB1` (4 bytes), `taps` (u16), `directions` (u16), then for each direction
//! in [`crate::directions::DIRECTIONS`] order, the left-ear taps then the
//! right-ear taps as `taps` `f32` values each.
//!
//! Ambisonic files (`ku100_hoa.bin`, `kemar_hoa.bin`, little endian):
//! `OPA1` (4 bytes), `taps` (u16), `ref_count` (u16 = `REF_COUNT`), then for
//! `order` 1 through 7 in ascending order one section: `scale` (`f32`), then for
//! `ch` in `0..(order+1)^2` and `ear` in `0..2` (left then right) `taps` `i16`
//! values; a stored sample is `i16 as f32 * scale`. After the seven sections,
//! `ref_count` measured reference HRIRs in `REF_DIRECTIONS` order, left ear then
//! right ear, `taps` `f32` values each (cut and head gain as the speaker files).

use crate::ambi_dirs::REF_COUNT;
use crate::directions::DIRECTIONS;

/// Bytes before the first sample.
pub const HEADER_BYTES: usize = 8;

/// KU100 (SADIE II subject D1) responses, cut and level-matched.
pub const KU100: &[u8] = include_bytes!("../data/ku100.bin");
/// KEMAR (SADIE II subject D2) responses, cut and level-matched.
pub const KEMAR: &[u8] = include_bytes!("../data/kemar.bin");
/// KU100 ambisonic combined filters and reference HRIRs.
pub const KU100_HOA: &[u8] = include_bytes!("../data/ku100_hoa.bin");
/// KEMAR ambisonic combined filters and reference HRIRs.
pub const KEMAR_HOA: &[u8] = include_bytes!("../data/kemar_hoa.bin");

fn le_f32(bytes: &[u8], offset: usize) -> f32 {
    f32::from_le_bytes([bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3]])
}

fn le_i16(bytes: &[u8], offset: usize) -> i16 {
    i16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

/// Checked header: `(taps, directions)`.
pub fn header(bytes: &[u8]) -> Option<(usize, usize)> {
    if bytes.len() < HEADER_BYTES || &bytes[..4] != b"OPB1" {
        return None;
    }
    let taps = usize::from(u16::from_le_bytes([bytes[4], bytes[5]]));
    let dirs = usize::from(u16::from_le_bytes([bytes[6], bytes[7]]));
    if taps == 0 || dirs != DIRECTIONS.len() || bytes.len() != HEADER_BYTES + dirs * 2 * taps * 4 {
        return None;
    }
    Some((taps, dirs))
}

/// One stored sample, forward in time (`k = 0` is the first tap).
pub fn sample(bytes: &[u8], taps: usize, dir: usize, ear: usize, k: usize) -> f32 {
    let offset = HEADER_BYTES + ((dir * 2 + ear) * taps + k) * 4;
    le_f32(bytes, offset)
}

/// Byte offset of `order`'s section (`scale` then `i16` taps) for filter length `taps`.
pub fn hoa_section_offset(taps: usize, order: u8) -> usize {
    let mut off = HEADER_BYTES;
    for o in 1..order {
        let c = (usize::from(o) + 1).pow(2);
        off += 4 + c * 2 * taps * 2;
    }
    off
}

fn hoa_ref_offset(taps: usize) -> usize {
    hoa_section_offset(taps, 8)
}

/// Checked `OPA1` header and exact file length: returns `taps`.
pub fn hoa_header(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < HEADER_BYTES || &bytes[..4] != b"OPA1" {
        return None;
    }
    let taps = usize::from(u16::from_le_bytes([bytes[4], bytes[5]]));
    let refs = usize::from(u16::from_le_bytes([bytes[6], bytes[7]]));
    if taps == 0 || refs != REF_COUNT {
        return None;
    }
    let expected = hoa_ref_offset(taps) + refs * 2 * taps * 4;
    if bytes.len() != expected {
        return None;
    }
    Some(taps)
}

/// Quantization scale of one order's section (`order` in 1..=7).
pub fn hoa_scale(bytes: &[u8], taps: usize, order: u8) -> f32 {
    le_f32(bytes, hoa_section_offset(taps, order))
}

/// One dequantized ambisonic filter sample, forward in time (`k = 0` is first tap).
pub fn hoa_filter_sample(bytes: &[u8], taps: usize, order: u8, ch: usize, ear: usize, k: usize, scale: f32) -> f32 {
    let off = hoa_section_offset(taps, order) + 4 + ((ch * 2 + ear) * taps + k) * 2;
    f32::from(le_i16(bytes, off)) * scale
}
