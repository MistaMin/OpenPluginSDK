//! SILK's spectral envelope: line spectral frequencies and the filters made from them (RFC 6716, section 4.2.7.5).

use super::math::{inverse, round, round64, sat16, smlawb, smmul, smulwb, smulww, sqrt};
use super::range::RangeDecoder;
use super::tables::*;

pub(super) const MAX_ORDER: usize = 16;

/// The codebooks for one bandwidth.
pub(super) struct Codebook {
    pub(super) order: usize,
    step: i32,
    first: &'static [u8],
    first_icdf: &'static [u8],
    select: &'static [u8],
    icdf: &'static [u8],
    pred: &'static [u8],
    min_gap: &'static [i16],
}

pub(super) static NARROW: Codebook = Codebook {
    order: 10,
    step: 11796,
    first: &NLSF_CB1_NB_MB,
    first_icdf: &NLSF_CB1_ICDF_NB_MB,
    select: &NLSF_CB2_SELECT_NB_MB,
    icdf: &NLSF_CB2_ICDF_NB_MB,
    pred: &NLSF_PRED_NB_MB,
    min_gap: &NLSF_DELTA_MIN_NB_MB,
};

pub(super) static WIDE: Codebook = Codebook {
    order: 16,
    step: 9830,
    first: &NLSF_CB1_WB,
    first_icdf: &NLSF_CB1_ICDF_WB,
    select: &NLSF_CB2_SELECT_WB,
    icdf: &NLSF_CB2_ICDF_WB,
    pred: &NLSF_PRED_WB,
    min_gap: &NLSF_DELTA_MIN_WB,
};

/// A first-stage index and one residual for each frequency.
pub(super) type Indices = (usize, [i32; MAX_ORDER]);

impl Codebook {
    /// The residual's distribution and its predictor for frequency `i`.
    fn model(&self, first: usize, i: usize) -> (&'static [u8], i32) {
        let entry = usize::from(self.select[first * self.order / 2 + i / 2]) >> (4 * (i % 2));
        (&self.icdf[(entry >> 1 & 7) * 9..], i32::from(self.pred[i + (entry & 1) * (self.order - 1)]))
    }

    pub(super) fn read(&self, dec: &mut RangeDecoder, voiced: bool) -> Indices {
        let first = dec.icdf(&self.first_icdf[if voiced { 32 } else { 0 }..], 8);
        let mut residual = [0; MAX_ORDER];
        for (i, r) in residual.iter_mut().enumerate().take(self.order) {
            *r = match dec.icdf(self.model(first, i).0, 8) as i32 {
                0 => -4 - dec.icdf(&NLSF_EXT_ICDF, 8) as i32,
                8 => 4 + dec.icdf(&NLSF_EXT_ICDF, 8) as i32,
                x => x - 4,
            };
        }
        (first, residual)
    }

    /// The frequencies, Q15.
    pub(super) fn decode(&self, &(first, residual): &Indices) -> [i32; MAX_ORDER] {
        let order = self.order;
        let mut lsf = [0; MAX_ORDER];
        for (lsf, &c) in lsf.iter_mut().zip(&self.first[first * order..][..order]) {
            *lsf = i32::from(c) << 7;
        }
        let base = lsf;
        let mut out = 0;
        for i in (0..order).rev() {
            let predicted = (out * self.model(first, i).1) >> 8;
            let level = (residual[i] << 10) - 102 * residual[i].signum();
            out = smlawb(predicted, level, self.step);
            // Weight by how close the neighbours are.
            let near = |gap: i32| (1 << 17) / gap.max(1);
            let below = if i == 0 { base[0] } else { base[i] - base[i - 1] };
            let above = if i + 1 == order { 32768 - base[i] } else { base[i + 1] - base[i] };
            let weight = sqrt((near(below) + near(above)).min(32767) << 16);
            lsf[i] = (base[i] + (out << 14) / weight).clamp(0, 32767);
        }
        self.stabilize(&mut lsf[..order]);
        lsf
    }

    /// Keeps the frequencies in order and apart.
    fn stabilize(&self, lsf: &mut [i32]) {
        let order = lsf.len();
        let gap = |i: usize| i32::from(self.min_gap[i]);
        for _ in 0..20 {
            let mut worst = (lsf[0] - gap(0), 0);
            for i in 1..order {
                worst = worst.min((lsf[i] - lsf[i - 1] - gap(i), i));
            }
            let (short, i) = worst.min((32768 - lsf[order - 1] - gap(order), order));
            if short >= 0 {
                return;
            }
            if i == 0 {
                lsf[0] = gap(0);
            } else if i == order {
                lsf[order - 1] = 32768 - gap(order);
            } else {
                let half = gap(i) >> 1;
                let min = (0..i).map(gap).sum::<i32>() + half;
                let max = 32768 - (i + 1..=order).map(gap).sum::<i32>() - half;
                let centre = round(lsf[i - 1] + lsf[i], 1).clamp(min, max);
                lsf[i - 1] = centre - half;
                lsf[i] = lsf[i - 1] + gap(i);
            }
        }
        lsf.sort_unstable();
        lsf[0] = lsf[0].max(gap(0));
        for i in 1..order {
            lsf[i] = lsf[i].max((lsf[i - 1] + gap(i)).min(32767));
        }
        lsf[order - 1] = lsf[order - 1].min(32768 - gap(order));
        for i in (0..order - 1).rev() {
            lsf[i] = lsf[i].min(lsf[i + 1] - gap(i + 1));
        }
    }
}

/// One of the two polynomials whose zeros are every other frequency.
fn polynomial(cos: &[i32; MAX_ORDER], first: usize, half: usize) -> [i32; MAX_ORDER / 2 + 1] {
    let times = |a: i32, b: i32| round64(i64::from(a) * i64::from(b), 16) as i32;
    let mut out = [0i32; MAX_ORDER / 2 + 1];
    out[0] = 1 << 16;
    out[1] = -cos[first];
    for k in 1..half {
        let c = cos[first + 2 * k];
        out[k + 1] = (out[k - 1] << 1).wrapping_sub(times(c, out[k]));
        for n in (2..=k).rev() {
            out[n] = out[n].wrapping_add(out[n - 2].wrapping_sub(times(c, out[n - 1])));
        }
        out[1] = out[1].wrapping_sub(c);
    }
    out
}

fn expand_bandwidth32(a: &mut [i32], mut chirp: i32) {
    let less = chirp - 65536;
    for a in a {
        *a = smulww(chirp, *a);
        chirp += round(chirp.wrapping_mul(less), 16);
    }
}

/// Moves the filter's poles inwards by `chirp`, Q16.
pub(super) fn expand_bandwidth(a: &mut [i16], mut chirp: i32) {
    let less = chirp - 65536;
    for a in a {
        *a = round(chirp.wrapping_mul(i32::from(*a)), 16) as i16;
        chirp += round(chirp.wrapping_mul(less), 16);
    }
}

/// The prediction filter for the frequencies `lsf`, Q12. It is always stable.
pub(super) fn filter(lsf: &[i32]) -> [i16; MAX_ORDER] {
    const ORDER_16: [u8; 16] = [0, 15, 8, 7, 4, 11, 12, 3, 2, 13, 10, 5, 6, 9, 14, 1];
    const ORDER_10: [u8; 10] = [0, 9, 6, 3, 4, 5, 8, 1, 2, 7];
    let order = lsf.len();
    let half = order / 2;
    let places: &[u8] = if order == 16 { &ORDER_16 } else { &ORDER_10 };
    let mut cos = [0; MAX_ORDER];
    for (&lsf, &place) in lsf.iter().zip(places) {
        let at = (lsf >> 8) as usize;
        let slope = LSF_COS[at + 1] - LSF_COS[at];
        cos[usize::from(place)] = round((LSF_COS[at] << 8) + slope * (lsf & 0xff), 4);
    }
    let p = polynomial(&cos, 0, half);
    let q = polynomial(&cos, 1, half);
    let mut wide = [0i32; MAX_ORDER];
    let wide = &mut wide[..order];
    for k in 0..half {
        let sum = p[k + 1].wrapping_add(p[k]);
        let difference = q[k + 1].wrapping_sub(q[k]);
        wide[k] = 0i32.wrapping_sub(difference).wrapping_sub(sum);
        wide[order - 1 - k] = difference.wrapping_sub(sum);
    }
    let mut a = [0i16; MAX_ORDER];
    let mut fits = false;
    for _ in 0..10 {
        let mut max = 0;
        let mut at = 0;
        for (k, &x) in wide.iter().enumerate() {
            if x.wrapping_abs() > max {
                max = x.wrapping_abs();
                at = k as i32;
            }
        }
        let max = round(max, 5);
        if max <= 32767 {
            fits = true;
            break;
        }
        let max = max.min(163_838);
        expand_bandwidth32(wide, 65470 - ((max - 32767) << 14) / ((max * (at + 1)) >> 2));
    }
    for (a, wide) in a.iter_mut().zip(&mut *wide) {
        if fits {
            *a = round(*wide, 5) as i16;
        } else {
            *a = sat16(round(*wide, 5));
            *wide = i32::from(*a) << 5;
        }
    }
    for i in 0..16 {
        if inverse_gain(&a[..order]) >= 107_374 {
            break;
        }
        expand_bandwidth32(wide, 65536 - (2 << i));
        for (a, wide) in a.iter_mut().zip(&*wide) {
            *a = round(*wide, 5) as i16;
        }
    }
    a
}

/// One over the filter's power gain, Q30; 0 when it is not stable.
pub(super) fn inverse_gain(a: &[i16]) -> i32 {
    const LIMIT: i32 = 16_773_022;
    if a.iter().map(|&a| i32::from(a)).sum::<i32>() >= 4096 {
        return 0;
    }
    let mut now = [0i32; MAX_ORDER];
    for (now, &a) in now.iter_mut().zip(a) {
        *now = i32::from(a) << 12;
    }
    let mut gain = 1 << 30;
    for k in (0..a.len()).rev() {
        if now[k].abs() > LIMIT {
            return 0;
        }
        let rc = -(now[k] << 7);
        let rest = (1 << 30) - smmul(rc, rc);
        gain = smmul(gain, rest) << 2;
        let q = 32 - rest.leading_zeros();
        let scale = inverse(rest, q as i32 + 30);
        let old = now;
        for n in 0..k {
            let x = old[n].saturating_sub(round64(i64::from(old[k - n - 1]) * i64::from(rc), 31) as i32);
            // A filter this far from stable leaves the range of the numbers (RFC 8251, section 6).
            let Ok(x) = i32::try_from(round64(i64::from(x) * i64::from(scale), q)) else { return 0 };
            now[n] = x;
        }
    }
    gain
}

/// Moves `slow` a quarter of the way towards `new`.
pub(super) fn smooth(slow: &mut i32, new: i32, rate: i32) {
    *slow = slow.wrapping_add(smulwb(new.wrapping_sub(*slow), rate));
}
