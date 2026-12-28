//! Compile-time HRIR data.
//!
//! File layout (little endian):
//! `OPB1` (4 bytes), `taps` (u16), `directions` (u16), then for each direction
//! in [`crate::directions::DIRECTIONS`] order, the left-ear taps then the
//! right-ear taps as `taps` `f32` values each.

use crate::directions::DIRECTIONS;

/// Bytes before the first sample.
pub const HEADER_BYTES: usize = 8;

/// KU100 (SADIE II subject D1) responses, cut and level-matched.
pub const KU100: &[u8] = include_bytes!("../data/ku100.bin");
/// KEMAR (SADIE II subject D2) responses, cut and level-matched.
pub const KEMAR: &[u8] = include_bytes!("../data/kemar.bin");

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
    f32::from_le_bytes([bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3]])
}
