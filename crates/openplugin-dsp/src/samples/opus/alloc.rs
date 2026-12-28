//! CELT's bit allocation (RFC 6716, section 4.3.3): how many bits each band gets for its shape and its fine energy.

use super::range::RangeDecoder;
use super::tables::{BAND_ALLOCATION, CACHE_BITS, CACHE_CAPS, CACHE_INDEX, EBANDS, LOG_N};

pub(super) const BANDS: usize = 21;
/// Bit counts are in 1/8 bit.
pub(super) const BITRES: i32 = 3;
pub(super) const MAX_FINE_BITS: i32 = 8;
const FINE_OFFSET: i32 = 21;
const ALLOC_STEPS: i32 = 6;
const LOG2_FRAC: [i32; 24] = [0, 8, 13, 16, 19, 21, 23, 24, 26, 27, 28, 29, 30, 31, 32, 32, 33, 34, 34, 35, 36, 36, 37, 37];

pub(super) type PerBand = [i32; BANDS];

/// Width of a band in bins of a 2.5 ms frame.
fn width(band: usize) -> i32 {
    i32::from(EBANDS[band + 1] - EBANDS[band])
}

fn span(from: usize, to: usize) -> i32 {
    i32::from(EBANDS[to] - EBANDS[from])
}

pub(super) struct Allocation {
    /// Bits for the shape of each band.
    pub(super) pulses: PerBand,
    /// Bits per channel for the fine energy of each band.
    pub(super) fine: PerBand,
    /// Whether a band is served late when bits are left at the end.
    pub(super) low_priority: [bool; BANDS],
    /// Bits left over for the first bands that can use them.
    pub(super) balance: i32,
    pub(super) coded_bands: usize,
    /// First band in which the stereo channels share one shape.
    pub(super) intensity: usize,
    pub(super) dual_stereo: bool,
}

/// The most bits each band can use.
pub(super) fn caps(lm: usize, channels: usize) -> PerBand {
    std::array::from_fn(|i| ((i32::from(CACHE_CAPS[2 * lm + channels - 1][i]) + 64) * channels as i32 * (width(i) << lm)) >> 2)
}

/// What the header of a frame says about its allocation.
pub(super) struct Request<'a> {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) boost: &'a PerBand,
    pub(super) cap: &'a PerBand,
    pub(super) trim: i32,
    pub(super) total: i32,
    pub(super) channels: usize,
    pub(super) lm: usize,
}

pub(super) fn allocate(dec: &mut RangeDecoder, req: &Request) -> Allocation {
    let &Request { start, end, boost, cap, trim, channels, lm, .. } = req;
    let c = channels as i32;
    let floor = c << BITRES;
    let mut total = req.total.max(0);
    let skip_rsv = if total >= 1 << BITRES { 1 << BITRES } else { 0 };
    total -= skip_rsv;
    let mut intensity_rsv = 0;
    let mut dual_rsv = 0;
    if channels == 2 {
        intensity_rsv = LOG2_FRAC[end - start];
        if intensity_rsv > total {
            intensity_rsv = 0;
        } else {
            total -= intensity_rsv;
            dual_rsv = if total >= 1 << BITRES { 1 << BITRES } else { 0 };
            total -= dual_rsv;
        }
    }

    let thresh: PerBand = std::array::from_fn(|j| floor.max(((3 * width(j)) << lm << BITRES) >> 4));
    let trim_offset: PerBand = std::array::from_fn(|j| {
        let tilt = (c * width(j) * (trim - 5 - lm as i32) * (end as i32 - j as i32 - 1) * (1 << (lm as i32 + BITRES))) >> 6;
        if width(j) << lm == 1 { tilt - floor } else { tilt }
    });
    // Bits of band `j` in row `row` of the allocation table, tilted by the trim.
    let table = |row: usize, j: usize| {
        let bits = (c * width(j) * i32::from(BAND_ALLOCATION[row][j])) << lm >> 2;
        if bits > 0 { (bits + trim_offset[j]).max(0) } else { bits }
    };
    // What an allocation costs once bands below their threshold are cut to the floor.
    let cost = |bits: &dyn Fn(usize) -> i32| {
        let mut done = false;
        let mut sum = 0;
        for j in (start..end).rev() {
            let b = bits(j);
            if b >= thresh[j] || done {
                done = true;
                sum += b.min(cap[j]);
            } else if b >= floor {
                sum += floor;
            }
        }
        sum
    };

    let rows = BAND_ALLOCATION.len();
    let (mut lo, mut hi) = (1, rows - 1);
    while lo <= hi {
        let mid = (lo + hi) / 2;
        if cost(&|j| table(mid, j) + boost[j]) > total {
            hi = mid - 1;
        } else {
            lo = mid + 1;
        }
    }
    let hi = lo;
    let lo = lo - 1;
    let mut skip_start = start;
    let mut bits1 = [0; BANDS];
    let mut bits2 = [0; BANDS];
    for j in start..end {
        bits1[j] = table(lo, j) + if lo > 0 { boost[j] } else { 0 };
        let upper = if hi >= rows {
            if cap[j] > 0 { (cap[j] + trim_offset[j]).max(0) } else { cap[j] }
        } else {
            table(hi, j)
        };
        bits2[j] = (upper + boost[j] - bits1[j]).max(0);
        if boost[j] > 0 {
            skip_start = j;
        }
    }

    // Interpolate between both rows.
    let (mut lo, mut hi) = (0, 1 << ALLOC_STEPS);
    for _ in 0..ALLOC_STEPS {
        let mid = (lo + hi) >> 1;
        if cost(&|j| bits1[j] + ((mid * bits2[j]) >> ALLOC_STEPS)) > total {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let mut bits = [0; BANDS];
    let mut used = 0;
    let mut done = false;
    for j in (start..end).rev() {
        let mut b = bits1[j] + ((lo * bits2[j]) >> ALLOC_STEPS);
        if b < thresh[j] && !done {
            b = if b >= floor { floor } else { 0 };
        } else {
            done = true;
        }
        bits[j] = b.min(cap[j]);
        used += bits[j];
    }

    // Skip bands from the top until the encoder says stop.
    let mut coded_bands = end;
    loop {
        let j = coded_bands - 1;
        if j <= skip_start {
            total += skip_rsv;
            break;
        }
        let left = total - used;
        let per_bin = left / span(start, coded_bands);
        let rem = (left - span(start, coded_bands) * per_bin - span(start, j)).max(0);
        let mut band_bits = bits[j] + per_bin * width(j) + rem;
        if band_bits >= thresh[j].max(floor + (1 << BITRES)) {
            if dec.bit_logp(1) {
                break;
            }
            used += 1 << BITRES;
            band_bits -= 1 << BITRES;
        }
        used -= bits[j] + intensity_rsv;
        if intensity_rsv > 0 {
            intensity_rsv = LOG2_FRAC[j - start];
        }
        used += intensity_rsv;
        bits[j] = if band_bits >= floor { floor } else { 0 };
        used += bits[j];
        coded_bands -= 1;
    }

    let intensity = if intensity_rsv > 0 { start + dec.uint((coded_bands + 1 - start) as u32) as usize } else { 0 };
    if intensity <= start {
        total += dual_rsv;
        dual_rsv = 0;
    }
    let dual_stereo = dual_rsv > 0 && dec.bit_logp(1);

    // Hand out what is left, then split each band between shape and fine energy.
    let mut left = total - used;
    let per_bin = left / span(start, coded_bands);
    left -= span(start, coded_bands) * per_bin;
    for (j, b) in bits.iter_mut().enumerate().take(coded_bands).skip(start) {
        let extra = left.min(width(j));
        *b += per_bin * width(j) + extra;
        left -= extra;
    }
    let mut fine = [0; BANDS];
    let mut low_priority = [false; BANDS];
    let stereo = c - 1;
    let mut balance = 0;
    for j in start..coded_bands {
        let n = width(j) << lm;
        bits[j] += balance;
        let mut excess;
        if n > 1 {
            excess = (bits[j] - cap[j]).max(0);
            bits[j] -= excess;
            let den = c * n + i32::from(channels == 2 && n > 2 && !dual_stereo && j < intensity);
            let log = den * (LOG_N[j] + ((lm as i32) << BITRES));
            let mut offset = (log >> 1) - den * FINE_OFFSET;
            if n == 2 {
                offset += den << BITRES >> 2;
            }
            if bits[j] + offset < (den * 2) << BITRES {
                offset += log >> 2;
            } else if bits[j] + offset < (den * 3) << BITRES {
                offset += log >> 3;
            }
            fine[j] = ((bits[j] + offset + (den << (BITRES - 1))) / (den << BITRES)).max(0);
            if c * fine[j] > bits[j] >> BITRES {
                fine[j] = bits[j] >> stereo >> BITRES;
            }
            fine[j] = fine[j].min(MAX_FINE_BITS);
            low_priority[j] = fine[j] * (den << BITRES) >= bits[j] + offset;
            bits[j] -= (c * fine[j]) << BITRES;
        } else {
            excess = (bits[j] - floor).max(0);
            bits[j] -= excess;
            low_priority[j] = true;
        }
        if excess > 0 {
            let extra = (excess >> (stereo + BITRES)).min(MAX_FINE_BITS - fine[j]);
            fine[j] += extra;
            let extra_bits = (extra * c) << BITRES;
            low_priority[j] = extra_bits >= excess - balance;
            excess -= extra_bits;
        }
        balance = excess;
    }
    for j in coded_bands..end {
        fine[j] = bits[j] >> stereo >> BITRES;
        bits[j] = 0;
        low_priority[j] = fine[j] < 1;
    }
    Allocation { pulses: bits, fine, low_priority, balance, coded_bands, intensity, dual_stereo }
}

/// The row of `CACHE_BITS` for a band of `width << lm` bins, where `lm` may be -1.
pub(super) fn cache(band: usize, lm: i32) -> &'static [u8] {
    let at = CACHE_INDEX[(lm + 1) as usize][band].max(0) as usize;
    &CACHE_BITS[at..=at + usize::from(CACHE_BITS[at])]
}

/// The pulse count, as an index, that comes closest to `bits`.
pub(super) fn bits_to_pulses(cache: &[u8], bits: i32) -> usize {
    let bits = bits - 1;
    let (mut lo, mut hi) = (0, cache.len() - 1);
    for _ in 0..6 {
        let mid = (lo + hi).div_ceil(2);
        if i32::from(cache[mid]) >= bits {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let below = if lo == 0 { -1 } else { i32::from(cache[lo]) };
    if bits - below <= i32::from(cache[hi]) - bits { lo } else { hi }
}

pub(super) fn pulses_to_bits(cache: &[u8], pulses: usize) -> i32 {
    if pulses == 0 { 0 } else { i32::from(cache[pulses]) + 1 }
}
