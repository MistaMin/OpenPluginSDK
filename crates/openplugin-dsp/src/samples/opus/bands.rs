//! The band shapes of CELT (RFC 6716, section 4.3.4): pulse vectors, band splitting, folding and stereo.

use super::alloc::{bits_to_pulses, cache, pulses_to_bits, Allocation, PerBand, BANDS, BITRES};
use super::range::RangeDecoder;
use super::tables::{EBANDS, LOG_N};

/// Most bins one band has.
const MAX_BAND: usize = 176;
/// Bins of a 20 ms frame that carry bands.
const CODED_BINS: usize = 800;
const SPREAD_AGGRESSIVE: usize = 3;

pub(super) fn next_random(seed: u32) -> u32 {
    seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223)
}

/// `(a * b)` rounded to Q15, on 16-bit values.
fn frac_mul16(a: i32, b: i32) -> i32 {
    (16384 + a * b) >> 15
}

/// Cosine that is the same on every machine: the bit allocation depends on it.
fn bitexact_cos(x: i32) -> i32 {
    let x2 = (4096 + x * x) >> 13;
    1 + (32767 - x2) + frac_mul16(x2, -7651 + frac_mul16(x2, 8277 + frac_mul16(-626, x2)))
}

fn bitexact_log2tan(sin: i32, cos: i32) -> i32 {
    let log = |x: i32| 32 - x.leading_zeros() as i32;
    let (lc, ls) = (log(cos), log(sin));
    let cos = cos << (15 - lc);
    let sin = sin << (15 - ls);
    (ls - lc) * (1 << 11) + frac_mul16(sin, frac_mul16(sin, -2597) + 7932) - frac_mul16(cos, frac_mul16(cos, -2597) + 7932)
}

/// Scales `x` to the length `gain`.
pub(super) fn renormalise(x: &mut [f32], gain: f32) {
    let energy = 1e-15 + x.iter().map(|v| v * v).sum::<f32>();
    let g = gain / energy.sqrt();
    x.iter_mut().for_each(|v| *v *= g);
}

fn haar(x: &mut [f32], n: usize, stride: usize) {
    for pair in x[..n / 2 * 2 * stride].chunks_exact_mut(2 * stride) {
        let (a, b) = pair.split_at_mut(stride);
        for (a, b) in a.iter_mut().zip(b) {
            let (p, q) = (std::f32::consts::FRAC_1_SQRT_2 * *a, std::f32::consts::FRAC_1_SQRT_2 * *b);
            (*a, *b) = (p + q, p - q);
        }
    }
}

/// Place of time slot `i` of `stride` in the order of its Hadamard sequence.
fn hadamard_order(stride: usize, i: usize) -> usize {
    const ORDER: [u8; 30] = [1, 0, 3, 0, 2, 1, 7, 0, 4, 3, 6, 1, 5, 2, 15, 0, 8, 7, 12, 3, 11, 4, 14, 1, 9, 6, 13, 2, 10, 5];
    usize::from(ORDER[stride - 2 + i])
}

/// Sorts interleaved time slots one after the other, or (`back`) the other way round.
fn reorder(x: &mut [f32], stride: usize, hadamard: bool, back: bool) {
    let mut tmp = [0.0; MAX_BAND];
    let tmp = &mut tmp[..x.len()];
    tmp.copy_from_slice(x);
    let n0 = x.len() / stride;
    for i in 0..stride {
        let slot = if hadamard { hadamard_order(stride, i) } else { i } * n0;
        for j in 0..n0 {
            if back {
                x[j * stride + i] = tmp[slot + j];
            } else {
                x[slot + j] = tmp[j * stride + i];
            }
        }
    }
}

fn rotate(x: &mut [f32], stride: usize, c: f32, s: f32) {
    let len = x.len();
    let mut step = |i: usize| {
        let (a, b) = (x[i], x[i + stride]);
        x[i + stride] = c * b + s * a;
        x[i] = c * a - s * b;
    };
    (0..len.saturating_sub(stride)).for_each(&mut step);
    (0..len.saturating_sub(2 * stride)).rev().for_each(&mut step);
}

/// Undoes the spreading rotation of the encoder (section 4.3.4.3).
fn unspread(x: &mut [f32], blocks: usize, pulses: usize, spread: usize) {
    let len = x.len();
    if 2 * pulses >= len || spread == 0 {
        return;
    }
    let factor = [15, 10, 5][spread - 1];
    let gain = len as f32 / (len + factor * pulses) as f32;
    let theta = 0.5 * gain * gain;
    let c = (std::f32::consts::FRAC_PI_2 * theta).cos();
    let s = (std::f32::consts::FRAC_PI_2 * (1.0 - theta)).cos();
    let mut stride = 0;
    if len >= 8 * blocks {
        stride = 1;
        while (stride * stride + stride) * blocks + (blocks >> 2) < len {
            stride += 1;
        }
    }
    for block in x.chunks_exact_mut(len / blocks) {
        if stride > 0 {
            rotate(block, stride, s, c);
        }
        rotate(block, 1, c, s);
    }
}

/// Reads the vector of `y.len()` whole numbers whose magnitudes add up to `k` (section 4.3.4.2).
fn decode_pulses(dec: &mut RangeDecoder, y: &mut [i32], mut k: usize) {
    // `u[k]` is U(n, k) of the standard; V(n, k) = U(n, k) + U(n, k + 1).
    let mut row = [0u32; 256];
    let u = &mut row[..k + 2];
    for (k, u) in u.iter_mut().enumerate().skip(1) {
        *u = 2 * k as u32 - 1;
    }
    for _ in 2..y.len() {
        let mut new = 1u32;
        for j in 2..u.len() {
            let next = u[j].wrapping_add(u[j - 1]).wrapping_add(new);
            u[j - 1] = new;
            new = next;
        }
        u[k + 1] = new;
    }
    let mut index = dec.uint(u[k].wrapping_add(u[k + 1]));
    for y in y {
        let negative = index >= u[k + 1];
        if negative {
            index -= u[k + 1];
        }
        let before = k;
        while u[k] > index {
            k -= 1;
        }
        index -= u[k];
        let magnitude = (before - k) as i32;
        *y = if negative { -magnitude } else { magnitude };
        let mut new = 0u32;
        for j in 1..k + 2 {
            let next = u[j].wrapping_sub(u[j - 1]).wrapping_sub(new);
            u[j - 1] = new;
            new = next;
        }
        u[k + 1] = new;
    }
}

/// Reads one pulse vector into `x`; gives a bit for each of the `blocks` that got a pulse.
fn decode_shape(dec: &mut RangeDecoder, x: &mut [f32], pulses: usize, spread: usize, blocks: usize, gain: f32) -> u32 {
    let mut y = [0; MAX_BAND];
    let y = &mut y[..x.len()];
    decode_pulses(dec, y, pulses);
    let energy: f32 = y.iter().map(|&v| (v * v) as f32).sum();
    let g = gain / energy.sqrt();
    for (x, &y) in x.iter_mut().zip(&*y) {
        *x = g * y as f32;
    }
    unspread(x, blocks, pulses, spread);
    if blocks <= 1 {
        return 1;
    }
    y.chunks_exact(y.len() / blocks).enumerate().map(|(i, b)| u32::from(b.iter().any(|&v| v != 0)) << i).sum()
}

fn stereo_merge(x: &mut [f32], y: &mut [f32], mid: f32) {
    let xp = mid * x.iter().zip(&*y).map(|(x, y)| x * y).sum::<f32>();
    let side = y.iter().map(|y| y * y).sum::<f32>();
    let left = mid * mid + side - 2.0 * xp;
    let right = mid * mid + side + 2.0 * xp;
    if left < 6e-4 || right < 6e-4 {
        y.copy_from_slice(x);
        return;
    }
    let (lgain, rgain) = (1.0 / left.sqrt(), 1.0 / right.sqrt());
    for (x, y) in x.iter_mut().zip(y) {
        let (l, r) = (mid * *x, *y);
        *x = lgain * (l - r);
        *y = rgain * (l + r);
    }
}

/// How finely the angle between two halves is coded.
fn angle_steps(n: usize, b: i32, offset: i32, pulse_cap: i32, stereo: bool) -> i32 {
    const EXP2: [i32; 8] = [16384, 17866, 19483, 21247, 23170, 25267, 27554, 30048];
    let mut n2 = 2 * n as i32 - 1;
    if stereo && n == 2 {
        n2 -= 1;
    }
    let qb = (b - pulse_cap - (4 << BITRES)).min((b + n2 * offset) / n2).min(8 << BITRES);
    if qb < 1 << BITRES >> 1 {
        1
    } else {
        ((EXP2[(qb & 7) as usize] >> (14 - (qb >> BITRES))) + 1) >> 1 << 1
    }
}

/// The angle between two halves and what follows from it.
struct Split {
    theta: i32,
    mid: f32,
    side: f32,
    /// By how much the first half gets fewer bits than the second one.
    delta: i32,
    inverted: bool,
    /// Bits the angle took.
    used: i32,
}

/// What stays the same while one band is decoded.
struct Band<'a, 'b> {
    dec: &'a mut RangeDecoder<'b>,
    seed: &'a mut u32,
    remaining: i32,
    band: usize,
    spread: usize,
    tf_change: i32,
    /// The channels share one shape in this band.
    intensity: bool,
}

impl Band<'_, '_> {
    /// `n` is the length of one half; `lm` belongs to it.
    fn split(&mut self, n: usize, b: i32, lm: i32, blocks: usize, stereo: bool) -> Split {
        let pulse_cap = LOG_N[self.band] + lm * (1 << BITRES);
        let offset = (pulse_cap >> 1) - if stereo && n == 2 { 16 } else { 4 };
        let steps = if stereo && self.intensity { 1 } else { angle_steps(n, b, offset, pulse_cap, stereo) };
        let before = self.dec.tell_frac();
        let mut theta = 0;
        let mut inverted = false;
        if steps != 1 {
            let half = steps >> 1;
            if stereo && n > 2 {
                let ft = 3 * (half + 1) + half;
                let fs = self.dec.decode(ft as u32) as i32;
                let (x, fl, fh) = if fs < (half + 1) * 3 {
                    (fs / 3, fs / 3 * 3, fs / 3 * 3 + 3)
                } else {
                    (fs - 2 * (half + 1), fs, fs + 1)
                };
                self.dec.update(fl as u32, fh as u32, ft as u32);
                theta = x;
            } else if blocks > 1 || stereo {
                theta = self.dec.uint(steps as u32 + 1) as i32;
            } else {
                let ft = (half + 1) * (half + 1);
                let fm = self.dec.decode(ft as u32) as i32;
                let (fs, fl);
                if fm < (half * (half + 1)) >> 1 {
                    theta = ((8 * fm as u32 + 1).isqrt() as i32 - 1) >> 1;
                    fs = theta + 1;
                    fl = (theta * (theta + 1)) >> 1;
                } else {
                    theta = (2 * (steps + 1) - (8 * (ft - fm - 1) as u32 + 1).isqrt() as i32) >> 1;
                    fs = steps + 1 - theta;
                    fl = ft - (((steps + 1 - theta) * (steps + 2 - theta)) >> 1);
                }
                self.dec.update(fl as u32, (fl + fs) as u32, ft as u32);
            }
            theta = theta * 16384 / steps;
        } else if stereo && b > 2 << BITRES && self.remaining > 2 << BITRES {
            inverted = self.dec.bit_logp(2);
        }
        let used = self.dec.tell_frac() - before;
        let (mid, side, delta) = match theta {
            0 => (32767, 0, -16384),
            16384 => (0, 32767, 16384),
            _ => {
                let (mid, side) = (bitexact_cos(theta), bitexact_cos(16384 - theta));
                (mid, side, frac_mul16((n as i32 - 1) << 7, bitexact_log2tan(side, mid)))
            }
        };
        Split { theta, mid: mid as f32 / 32768.0, side: side as f32 / 32768.0, delta, inverted, used }
    }

    /// Decodes a piece of a band, in halves when it has more bits than one pulse vector can use.
    #[allow(clippy::too_many_arguments)]
    fn partition(&mut self, x: &mut [f32], b: i32, blocks: usize, lowband: Option<&[f32]>, lm: i32, gain: f32, mut fill: u32) -> u32 {
        let row = cache(self.band, lm);
        if lm != -1 && b > i32::from(row[row.len() - 1]) + 12 && x.len() > 2 {
            let n = x.len() / 2;
            let lm = lm - 1;
            if blocks == 1 {
                fill = (fill & 1) | (fill << 1);
            }
            let half_blocks = blocks.div_ceil(2);
            let mut s = self.split(n, b, lm, blocks, false);
            let b = b - s.used;
            let mask = (1 << half_blocks) - 1;
            match s.theta {
                0 => fill &= mask,
                16384 => fill &= mask << half_blocks,
                _ if blocks > 1 && s.theta > 8192 => s.delta -= s.delta >> (4 - lm),
                _ if blocks > 1 => s.delta = (s.delta + ((n as i32) << BITRES >> (5 - lm))).min(0),
                _ => {}
            }
            let mut mid_bits = ((b - s.delta) / 2).min(b).max(0);
            let mut side_bits = b - mid_bits;
            self.remaining -= s.used;
            let (x, y) = x.split_at_mut(n);
            let (low_x, low_y) = lowband.map(|l| l.split_at(n)).unzip();
            let before = self.remaining;
            let shift = blocks / 2;
            if mid_bits >= side_bits {
                let cm = self.partition(x, mid_bits, half_blocks, low_x, lm, gain * s.mid, fill);
                let spare = mid_bits - (before - self.remaining);
                if spare > 3 << BITRES && s.theta != 0 {
                    side_bits += spare - (3 << BITRES);
                }
                cm | self.partition(y, side_bits, half_blocks, low_y, lm, gain * s.side, fill >> half_blocks) << shift
            } else {
                let cm = self.partition(y, side_bits, half_blocks, low_y, lm, gain * s.side, fill >> half_blocks) << shift;
                let spare = side_bits - (before - self.remaining);
                if spare > 3 << BITRES && s.theta != 16384 {
                    mid_bits += spare - (3 << BITRES);
                }
                cm | self.partition(x, mid_bits, half_blocks, low_x, lm, gain * s.mid, fill)
            }
        } else {
            let mut q = bits_to_pulses(row, b);
            self.remaining -= pulses_to_bits(row, q);
            while self.remaining < 0 && q > 0 {
                self.remaining += pulses_to_bits(row, q);
                q -= 1;
                self.remaining -= pulses_to_bits(row, q);
            }
            if q > 0 {
                let pulses = if q < 8 { q } else { (8 + (q & 7)) << ((q >> 3) - 1) };
                return decode_shape(self.dec, x, pulses, self.spread, blocks, gain);
            }
            let mask = (1 << blocks) - 1;
            fill &= mask;
            if fill == 0 {
                x.fill(0.0);
                return 0;
            }
            if let Some(low) = lowband {
                for (x, low) in x.iter_mut().zip(low) {
                    *self.seed = next_random(*self.seed);
                    *x = low + if *self.seed & 0x8000 != 0 { 1.0 / 256.0 } else { -1.0 / 256.0 };
                }
            } else {
                for x in x.iter_mut() {
                    *self.seed = next_random(*self.seed);
                    *x = (*self.seed as i32 >> 20) as f32;
                }
                fill = mask;
            }
            renormalise(x, gain);
            fill
        }
    }

    fn single_bin(&mut self) -> f32 {
        if self.remaining >= 1 << BITRES {
            self.remaining -= 1 << BITRES;
            if self.dec.bits(1) == 1 {
                return -1.0;
            }
        }
        1.0
    }

    /// Decodes the shape of one channel, with the band's change of time resolution. `lowband`
    /// is what empty places are filled from (it is overwritten), `out` keeps the shape for the bands above.
    #[allow(clippy::too_many_arguments)]
    fn mono(&mut self, x: &mut [f32], b: i32, blocks: usize, mut lowband: Option<&mut [f32]>, lm: i32, out: Option<&mut [f32]>, gain: f32, mut fill: u32) -> u32 {
        const INTERLEAVE: [u32; 16] = [0, 1, 1, 1, 2, 3, 3, 3, 2, 3, 3, 3, 2, 3, 3, 3];
        const DEINTERLEAVE: [u32; 16] = [0x00, 0x03, 0x0C, 0x0F, 0x30, 0x33, 0x3C, 0x3F, 0xC0, 0xC3, 0xCC, 0xCF, 0xF0, 0xF3, 0xFC, 0xFF];
        let n = x.len();
        if n == 1 {
            x[0] = self.single_bin();
            if let Some(out) = out {
                out[0] = x[0];
            }
            return 1;
        }
        let long = blocks == 1;
        let recombine = self.tf_change.max(0) as usize;
        for k in 0..recombine {
            if let Some(low) = lowband.as_deref_mut() {
                haar(low, n >> k, 1 << k);
            }
            fill = INTERLEAVE[(fill & 0xF) as usize] | INTERLEAVE[(fill >> 4 & 0xF) as usize] << 2;
        }
        let mut blocks = blocks >> recombine;
        let mut per_block = n / blocks;
        let mut divided = 0;
        while per_block % 2 == 0 && divided < -self.tf_change {
            if let Some(low) = lowband.as_deref_mut() {
                haar(low, per_block, blocks);
            }
            fill |= fill << blocks;
            blocks *= 2;
            per_block /= 2;
            divided += 1;
        }
        if blocks > 1 {
            if let Some(low) = lowband.as_deref_mut() {
                reorder(low, blocks << recombine, long, false);
            }
        }
        let mut cm = self.partition(x, b, blocks, lowband.as_deref(), lm, gain, fill);
        if blocks > 1 {
            reorder(x, blocks << recombine, long, true);
        }
        for _ in 0..divided {
            blocks /= 2;
            per_block *= 2;
            cm |= cm >> blocks;
            haar(x, per_block, blocks);
        }
        for k in 0..recombine {
            cm = DEINTERLEAVE[(cm & 0xF) as usize];
            haar(x, n >> k, 1 << k);
        }
        blocks <<= recombine;
        if let Some(out) = out {
            let scale = (n as f32).sqrt();
            for (out, x) in out.iter_mut().zip(&*x) {
                *out = scale * x;
            }
        }
        cm & ((1 << blocks) - 1)
    }

    #[allow(clippy::too_many_arguments)]
    fn stereo(&mut self, x: &mut [f32], y: &mut [f32], b: i32, blocks: usize, lowband: Option<&mut [f32]>, lm: i32, out: &mut [f32], fill: u32) -> u32 {
        let n = x.len();
        if n == 1 {
            x[0] = self.single_bin();
            y[0] = self.single_bin();
            out[0] = x[0];
            return 1;
        }
        let s = self.split(n, b, lm, blocks, true);
        let b = b - s.used;
        let cm;
        if n == 2 {
            let sign_bits = if s.theta != 0 && s.theta != 16384 { 1 << BITRES } else { 0 };
            self.remaining -= s.used + sign_bits;
            let swap = s.theta > 8192;
            let (x2, y2) = if swap { (&mut *y, &mut *x) } else { (&mut *x, &mut *y) };
            let sign = if sign_bits > 0 && self.dec.bits(1) == 1 { -1.0 } else { 1.0 };
            cm = self.mono(x2, b - sign_bits, blocks, lowband, lm, Some(out), 1.0, fill);
            y2[0] = -sign * x2[1];
            y2[1] = sign * x2[0];
            for (x, y) in x.iter_mut().zip(&mut *y) {
                let (m, d) = (s.mid * *x, s.side * *y);
                (*x, *y) = (m - d, m + d);
            }
        } else {
            let mask = (1 << blocks) - 1;
            let fill = match s.theta {
                0 => fill & mask,
                16384 => fill & mask << blocks,
                _ => fill,
            };
            let mut mid_bits = ((b - s.delta) / 2).min(b).max(0);
            let mut side_bits = b - mid_bits;
            self.remaining -= s.used;
            let before = self.remaining;
            if mid_bits >= side_bits {
                let first = self.mono(x, mid_bits, blocks, lowband, lm, Some(out), 1.0, fill);
                let spare = mid_bits - (before - self.remaining);
                if spare > 3 << BITRES && s.theta != 0 {
                    side_bits += spare - (3 << BITRES);
                }
                cm = first | self.mono(y, side_bits, blocks, None, lm, None, s.side, fill >> blocks);
            } else {
                let first = self.mono(y, side_bits, blocks, None, lm, None, s.side, fill >> blocks);
                let spare = side_bits - (before - self.remaining);
                if spare > 3 << BITRES && s.theta != 16384 {
                    mid_bits += spare - (3 << BITRES);
                }
                cm = first | self.mono(x, mid_bits, blocks, lowband, lm, Some(out), 1.0, fill);
            }
            stereo_merge(x, y, s.mid);
        }
        if s.inverted {
            y.iter_mut().for_each(|y| *y = -*y);
        }
        cm
    }
}

/// What a frame says about all of its bands.
pub(super) struct Shape<'a> {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) lm: usize,
    pub(super) transient: bool,
    pub(super) spread: usize,
    pub(super) tf: &'a PerBand,
    pub(super) allocation: &'a Allocation,
    /// Bits of the frame for shapes and all that came before, in 1/8 bit.
    pub(super) total: i32,
}

/// Decodes the shapes of all bands into `x` and, with two channels, `y`. Gives
/// for each band and channel a bit for each short block that is not empty.
pub(super) fn decode_bands(dec: &mut RangeDecoder, shape: &Shape, x: &mut [f32], mut y: Option<&mut [f32]>, seed: &mut u32) -> [[u32; 2]; BANDS] {
    let &Shape { start, end, lm, spread, allocation, .. } = shape;
    let edge = |band: usize| usize::from(EBANDS[band]) << lm;
    let blocks = if shape.transient { 1 << lm } else { 1 };
    let mut masks = [[0; 2]; BANDS];
    let mut norm = [[0.0f32; CODED_BINS]; 2];
    let mut scratch = [[0.0f32; MAX_BAND]; 2];
    let mut balance = allocation.balance;
    let mut dual = allocation.dual_stereo;
    let mut fold_from = 0;
    let mut update_fold = true;
    for band in start..end {
        let bins = edge(band)..edge(band + 1);
        let n = bins.len();
        let tell = dec.tell_frac();
        if band != start {
            balance -= tell;
        }
        let remaining = shape.total - tell - 1;
        let mut b = 0;
        if band < allocation.coded_bands {
            let share = balance / (allocation.coded_bands - band).min(3) as i32;
            b = (remaining + 1).min(allocation.pulses[band] + share).clamp(0, 16383);
        }
        if (edge(band) >= edge(start) + n || band == start + 1) && (update_fold || fold_from == 0) {
            fold_from = band;
        }
        if band == start + 1 {
            // Repeat part of the first band so that the wider second one can be folded (RFC 8251, section 9).
            let n1 = edge(start + 1) - edge(start);
            let more = n - n1;
            for norm in &mut norm {
                norm.copy_within(bins.start - more..bins.start, bins.start);
            }
        }
        let tf_change = shape.tf[band];
        let mut fold = None;
        let mut fill = [(1u32 << blocks) - 1; 2];
        if fold_from != 0 && (spread != SPREAD_AGGRESSIVE || blocks > 1 || tf_change < 0) {
            let low = edge(start).max(edge(fold_from).saturating_sub(n));
            fold = Some(low);
            let mut first = fold_from - 1;
            while edge(first) > low {
                first -= 1;
            }
            let mut last = fold_from;
            while last < band && edge(last) < low + n {
                last += 1;
            }
            fill = [0, 1].map(|c| masks[first..last].iter().fold(0, |all, mask| all | mask[c]));
        }
        if dual && band == allocation.intensity {
            dual = false;
            let (left, right) = norm.split_at_mut(1);
            for (l, r) in left[0][edge(start)..edge(band)].iter_mut().zip(&right[0][edge(start)..]) {
                *l = 0.5 * (*l + r);
            }
        }
        // The bands below, copied: decoding overwrites them.
        let [low_x, low_y] = &mut scratch;
        let (low_x, low_y) = (&mut low_x[..n], &mut low_y[..n]);
        if let Some(low) = fold {
            low_x.copy_from_slice(&norm[0][low..low + n]);
            low_y.copy_from_slice(&norm[1][low..low + n]);
        }
        let low_x = fold.map(|_| low_x);
        let low_y = fold.map(|_| low_y);
        let mut state = Band { dec: &mut *dec, seed: &mut *seed, remaining, band, spread, tf_change, intensity: band >= allocation.intensity };
        let [norm_x, norm_y] = &mut norm;
        let x = &mut x[bins.clone()];
        let lm = lm as i32;
        masks[band] = match y.as_deref_mut() {
            Some(y) if dual => {
                let left = state.mono(x, b / 2, blocks, low_x, lm, Some(&mut norm_x[bins.clone()]), 1.0, fill[0]);
                let right = state.mono(&mut y[bins.clone()], b / 2, blocks, low_y, lm, Some(&mut norm_y[bins]), 1.0, fill[1]);
                [left, right]
            }
            Some(y) => [state.stereo(x, &mut y[bins.clone()], b, blocks, low_x, lm, &mut norm_x[bins], fill[0] | fill[1]); 2],
            None => [state.mono(x, b, blocks, low_x, lm, Some(&mut norm_x[bins]), 1.0, fill[0]); 2],
        };
        balance += allocation.pulses[band] + tell;
        update_fold = b > (n as i32) << BITRES;
    }
    masks
}
