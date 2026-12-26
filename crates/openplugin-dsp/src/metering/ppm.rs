//! Peak programme meter (PPM) ballistics after IEC 60268-10 and EBU Tech 3205-E.
//!
//! A PPM is a quasi-peak detector: it rises fast but not instantly, so a
//! brief burst reads low by a specified amount, and it falls slowly at a
//! steady rate in dB. [`Ppm`] models it as a full-wave rectifier feeding
//! diode-and-capacitor stages that discharge at a fixed rate in dB per second.
//!
//! | [`PpmType`] | Standard | Integration time | Return time |
//! |---|---|---|---|
//! | `Din` | DIN 45406 = IEC 60268-10 Type I | 5 ms | 20 dB in 1.7 s (+/- 0.3 s) |
//! | `Nordic` | IEC 60268-10 Type I, Nordic scale (NRK, SR, DR, YLE) | 5 ms | 20 dB in 1.7 s (+/- 0.3 s) |
//! | `Ebu` | IEC 60268-10 Type IIb = EBU Tech 3205-E | 10 ms | 24 dB in 2.8 s (+/- 0.3 s) |
//! | `Bbc` | IEC 60268-10 Type IIa (BBC) | 10 ms | 24 dB in 2.8 s (+/- 0.3 s) |
//!
//! # Requirements and where they come from
//!
//! IEC 60268-10 is not free. The numbers below are the publicly documented
//! ones; each row is a test in this module at 44.1, 48, 96 and 192 kHz.
//!
//! Type II (`Ebu`, `Bbc`), from EBU Tech 3205-E (2nd edition, 1979), section 3,
//! which states that types IIa and IIb "differ only in respect of the scale
//! divisions and marking". An isolated burst of 5 kHz tone, read against the
//! steady reading of the same tone:
//!
//! | Burst | Reading | Tolerance | Source |
//! |---|---|---|---|
//! | 100 ms | 0 dB | +/- 0.5 | Tech 3205-E table 2 |
//! | 10 ms | -2 dB | +/- 0.5 | table 2; 3.3: integration time 10 +/- 2 ms |
//! | 5 ms | -4 dB | +/- 0.75 | table 2 |
//! | 1.5 ms | -9 dB | +/- 1.0 | table 2 |
//! | 0.5 ms (10 kHz) | -17 dB | +/- 2.0 | table 2 |
//! | delay time | within 1 dB of steady in 150 ms (1 kHz) | | 3.8 |
//! | overswing | at most 0.5 dB (1 kHz) | | 3.9 |
//! | return | 24 dB in 2.8 s, at about constant speed | +/- 0.3 s | 3.10 |
//! | reversibility | at most 0.5 dB between polarities | | 2.4 |
//! | frequency response | flat from 31.5 Hz to 16 kHz | +/- 0.3 | 2.3 |
//!
//! Type I (`Din`, `Nordic`): the burst readings are from the table in
//! Wikipedia's "Peak programme meter" (citing IEC 60268-10) and from
//! ITU-T J.15 table 1 (10 ms -1 dB, 5 ms -2 dB, 0.4 ms -15 dB); the return
//! time from ITU-R BS.645-2 table 1 and the same Wikipedia table. No public
//! source gives Type I tolerances, so the tolerances here are this module's
//! own, taken from Tech 3205-E's tolerance at the same depth of reading:
//!
//! | Burst | Reading | Tolerance (ours) |
//! |---|---|---|
//! | 100 ms | 0 dB | +/- 0.5 |
//! | 10 ms | -1 dB | +/- 0.5 |
//! | 5 ms | -2 dB | +/- 0.5 |
//! | 3 ms | -4 dB | +/- 0.75 |
//! | 0.4 ms (10 kHz) | -15 dB | +/- 2.0 |
//! | return | 20 dB in 1.7 s | +/- 0.3 s (IEC, as quoted by Wikipedia) |
//!
//! Where the sources disagree: DIN 45406 itself gives the return as 1.5 s for
//! 20 dB and 2.5 s for 40 dB (ITU-T J.15; maker's data for DIN instruments),
//! IEC 60268-10 Type I as 1.7 +/- 0.3 s for 20 dB. This module uses the IEC
//! figure at constant speed (40 dB in 3.4 s); 1.5 s is inside its tolerance,
//! the faster second 20 dB of DIN 45406 is not modelled. The BBC meter's
//! return is quoted as 26 dB in 3 s by ITU-R BS.645-2 and as 24 dB in 2.8 s
//! by IEC Type IIa: the same speed to 1 %. Neither standard's public text
//! specifies repeated bursts in the normal mode (Tech 3205-E does only for its
//! "slow" mode, which is not implemented here).
//!
//! # The model
//!
//! Each stage is a capacitor charged through a resistor and an ideal diode
//! from the rectified signal `v = |x|`, and discharged at a constant rate in
//! dB: `y += (v - y) (1 - exp(-1 / (tau fs)))` while `v > y`, otherwise
//! `y *= release`. For a tone whose period is short against `tau`, averaging
//! over a cycle gives the charging law
//!
//! ```text
//! dy/dt = g(y) / tau,   g(y) = (2 / pi) (sqrt(1 - y^2) - y acos y)
//! ```
//!
//! with `y` relative to the tone's peak, so a burst of length `T` reads
//! `y(T)` with `T / tau = u(y) = integral of dy / g(y)` from 0. `u` is 6.654
//! at -1 dB, 3.918 at -2 dB, 2.082 at -4 dB, 0.780 at -9 dB, 0.325 at -15 dB
//! and 0.250 at -17 dB. The standard defines "integration time" as the burst
//! that reads 2 dB low, so the time constant follows from the burst table,
//! not from the nominal figure taken as an RC constant:
//!
//! - Type I: the durations 10 : 5 : 3 : 0.4 ms are close to
//!   `u` = 6.65 : 3.92 : 2.08 : 0.33 times one constant (1.50, 1.28, 1.44 and
//!   1.23 ms), so one stage fits. `tau` = 1.42 ms is the least-worst fit.
//! - Type II: 10 : 5 : 1.5 : 0.5 ms against `u` = 3.92 : 2.08 : 0.78 : 0.25
//!   asks for 2.55, 2.40, 1.92 and 2.00 ms: the table rises faster at first
//!   and slower later than one stage can. Two stages in parallel fit it: the
//!   reading is 0.75 of a stage with `tau` = 1.5 ms plus 0.25 of a stage with
//!   `tau` = 10 ms (a search over the weight and both constants for the
//!   smallest worst error against the table's tolerances).
//!
//! In the steady state each stage settles a little below the peak, where the
//! charge taken near each crest equals the discharge over the rest of the
//! cycle: `g(y) / tau = lambda y (1 - (2 / pi) acos y)`, `lambda` the
//! discharge rate in nepers per second. [`Ppm::new`] solves this and scales
//! the reading so that a steady sine reads its peak (the meter is calibrated
//! on tone, like the instrument). A square wave or DC of the same peak then
//! reads up to 0.23 dB (Type II) or 0.17 dB (Type I) higher.
//!
//! The rectifier works on an oversampled signal (8x below 88.2 kHz, 4x below
//! 176.4 kHz, 2x below 352.8 kHz): the sample peaks of a high tone understate
//! it (a sine at a quarter of the rate sampled at 45 degrees reads 3 dB low),
//! and the charging constants are then the same at every rate. The
//! interpolator is a Kaiser-windowed sinc designed here, 16 taps per phase.
//! The reading lags the input by 8 samples.
//!
//! Measured (bursts of 5 kHz, or 10 kHz for 0.5 ms and less; the range over
//! 44.1, 48, 96 and 192 kHz, bursts starting at a zero crossing and at a
//! crest, and four sub-sample offsets), in dB against the steady reading:
//! Type II 100 ms -0.06, 10 ms -2.01 to -2.02, 5 ms -3.76 to -3.80, 1.5 ms
//! -9.07 to -9.24, 0.5 ms -15.93 to -16.61; Type I 100 ms 0.00, 10 ms -0.77
//! to -0.78, 5 ms -2.09 to -2.13, 3 ms -3.72 to -3.80, 0.4 ms -15.21 to
//! -16.38. The spread of the shortest bursts is the test signal's: a gated
//! 10 kHz tone of 18 samples at 44.1 kHz is not the same signal at every
//! offset. A steady sine from 31.5 Hz to 16 kHz reads within 0.1 dB of its
//! peak. It is an engineering model after the public requirements, not a
//! type approval.
//!
//! The dB scales differ per type; [`PpmType::display`] maps a level to the
//! number on the meter, given the alignment level in dBFS (EBU R 68 puts
//! alignment at -18 dBFS, 0 dBu):
//!
//! - `Ebu` and `Nordic`: dB re alignment ("TEST" is 0, the permitted maximum
//!   level is +9);
//! - `Din`: dB re the permitted maximum level, which is 9 dB above alignment
//!   (alignment reads -9, permitted maximum 0);
//! - `Bbc`: scale numbers 1 to 7 at 4 dB per step, alignment at 4, the
//!   permitted maximum (+8 dB) at 6.
//!
//! The alignment and permitted-maximum levels and the scale layouts are from
//! EBU Tech 3205-E (its table 8 compares the types) and the table in
//! Wikipedia's "Peak programme meter".

use crate::windows::bessel_i0;
use std::f64::consts::PI;

/// Which PPM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PpmType {
    /// EBU, IEC 60268-10 Type IIb.
    Ebu,
    /// DIN 45406, IEC 60268-10 Type I.
    Din,
    /// Nordic (Type I ballistics, Nordic scale).
    Nordic,
    /// BBC, IEC 60268-10 Type IIa.
    Bbc,
}

impl PpmType {
    /// Integration time in ms (reads -2 dB for a burst this long).
    pub fn integration_ms(self) -> f32 {
        match self {
            Self::Din | Self::Nordic => 5.0,
            Self::Ebu | Self::Bbc => 10.0,
        }
    }

    /// `(dB, seconds)`: the fall of `dB` takes `seconds`.
    pub fn return_time(self) -> (f32, f32) {
        match self {
            Self::Din | Self::Nordic => (20.0, 1.7),
            Self::Ebu | Self::Bbc => (24.0, 2.8),
        }
    }

    /// The number on this meter's scale for `level_dbfs`, with the alignment
    /// level at `alignment_dbfs`. See the module documentation.
    pub fn display(self, level_dbfs: f32, alignment_dbfs: f32) -> f32 {
        let re_align = level_dbfs - alignment_dbfs;
        match self {
            Self::Ebu | Self::Nordic => re_align,
            Self::Din => re_align - 9.0,
            Self::Bbc => 4.0 + re_align / 4.0,
        }
    }

    /// The two charging stages: `(weight, time constant in seconds)` each.
    /// Fitted to the tone-burst tables; see the module documentation.
    fn stages(self) -> [(f64, f64); 2] {
        match self {
            Self::Din | Self::Nordic => [(1.0, 1.42e-3), (0.0, 1.42e-3)],
            Self::Ebu | Self::Bbc => [(0.75, 1.5e-3), (0.25, 10.0e-3)],
        }
    }
}

pub(crate) const TAPS: usize = 16;
pub(crate) const MAX_FACTOR: usize = 8;
const KAISER_BETA: f64 = 7.0;
/// The rectifier runs at this rate or above (while a factor up to 8 allows).
const DETECTOR_RATE: f32 = 352_800.0;
/// A stage below this (-240 dB) is set to zero, so silence leaves no denormals.
const STAGE_FLOOR: f64 = 1.0e-12;

/// The oversampling factor of the rectifier at `rate` Hz: 8, 4, 2 or 1.
pub(crate) fn rectifier_factor(rate: f32) -> usize {
    let mut factor = 1;
    while factor < MAX_FACTOR && rate * (factor as f32) < DETECTOR_RATE {
        factor *= 2;
    }
    factor
}

/// Kaiser-windowed sinc interpolator, cut-off at the input Nyquist rate, each
/// phase normalised to unity gain at DC. `[p][k]` multiplies the `k`-th newest
/// input sample for output phase `p`.
pub(crate) fn interpolator(factor: usize) -> [[f32; TAPS]; MAX_FACTOR] {
    let mut out = [[0.0f32; TAPS]; MAX_FACTOR];
    let n = TAPS * factor;
    let centre = (n as f64 - 1.0) / 2.0;
    let norm = bessel_i0(KAISER_BETA);
    for (p, phase) in out.iter_mut().enumerate().take(factor) {
        let mut h = [0.0f64; TAPS];
        for (k, tap) in h.iter_mut().enumerate() {
            let m = (k * factor + p) as f64;
            let t = (m - centre) / factor as f64;
            let sinc = if t == 0.0 { 1.0 } else { (PI * t).sin() / (PI * t) };
            let r = (m - centre) / centre;
            *tap = sinc * bessel_i0(KAISER_BETA * (1.0 - r * r).max(0.0).sqrt()) / norm;
        }
        let sum: f64 = h.iter().sum();
        for (o, tap) in phase.iter_mut().zip(h) {
            *o = (tap / sum) as f32;
        }
    }
    out
}

/// Chunk size for block processing (sanitised input window length).
pub(crate) const BLOCK_CHUNK: usize = 64;

/// Transposed taps: `out[k][p]` multiplies `x[n - k]` for output phase `p`.
pub(crate) fn interpolator_t(factor: usize) -> [[f32; MAX_FACTOR]; TAPS] {
    let taps = interpolator(factor);
    let mut out = [[0.0f32; MAX_FACTOR]; TAPS];
    for (p, phase) in taps.iter().enumerate() {
        for (k, &w) in phase.iter().enumerate() {
            out[k][p] = w;
        }
    }
    out
}

/// Push `x` into a chronological double ring of length `2 * TAPS`.
/// Returns `start` so `&history[start..start + TAPS]` is `[x[n-15], ..., x[n]]`.
#[inline]
pub(crate) fn push_hist(history: &mut [f32; 2 * TAPS], pos: &mut usize, x: f32) -> usize {
    let p = *pos;
    history[p] = x;
    history[p + TAPS] = x;
    *pos = if p + 1 == TAPS { 0 } else { p + 1 };
    p + 1
}

/// Copy the `TAPS - 1` newest samples into `buf[..TAPS - 1]` in chronological order.
#[inline]
pub(crate) fn load_hist(history: &[f32; 2 * TAPS], pos: usize, buf: &mut [f32; TAPS - 1 + BLOCK_CHUNK]) {
    buf[..TAPS - 1].copy_from_slice(&history[pos + 1..pos + TAPS]);
}

/// Write `TAPS - 1` newest chronological samples back into the double ring.
#[inline]
pub(crate) fn store_hist(history: &mut [f32; 2 * TAPS], pos: &mut usize, tail: &[f32]) {
    history[0] = 0.0;
    history[TAPS] = 0.0;
    history[1..TAPS].copy_from_slice(tail);
    history[TAPS + 1..2 * TAPS].copy_from_slice(tail);
    *pos = 0;
}

/// Magnitude of all `factor` interpolated phases for one sample, in phase order.
/// `recent` holds `[x[n - 15], ..., x[n]]` in chronological order.
#[inline]
pub(crate) fn rectified_one(taps_t: &[[f32; MAX_FACTOR]; TAPS], recent: &[f32], factor: usize) -> [f32; MAX_FACTOR] {
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    {
        use core::arch::aarch64::*;
        debug_assert!(recent.len() >= TAPS);
        let mut out = [0.0f32; MAX_FACTOR];
        unsafe {
            let fmax = vdupq_n_f32(f32::MAX);
            if factor == 8 {
                let mut s0 = vdupq_n_f32(0.0);
                let mut s1 = vdupq_n_f32(0.0);
                for k in 0..TAPS {
                    let h = vdupq_n_f32(*recent.get_unchecked(TAPS - 1 - k));
                    let tp = taps_t.get_unchecked(k).as_ptr();
                    // Separate mul and add: never emit FMA so results are bit-identical.
                    s0 = vaddq_f32(s0, vmulq_f32(h, vld1q_f32(tp)));
                    s1 = vaddq_f32(s1, vmulq_f32(h, vld1q_f32(tp.add(4))));
                }
                vst1q_f32(out.as_mut_ptr(), vminnmq_f32(vabsq_f32(s0), fmax));
                vst1q_f32(out.as_mut_ptr().add(4), vminnmq_f32(vabsq_f32(s1), fmax));
                return out;
            }
            if factor == 4 {
                let mut s0 = vdupq_n_f32(0.0);
                for k in 0..TAPS {
                    let h = vdupq_n_f32(*recent.get_unchecked(TAPS - 1 - k));
                    s0 = vaddq_f32(s0, vmulq_f32(h, vld1q_f32(taps_t.get_unchecked(k).as_ptr())));
                }
                vst1q_f32(out.as_mut_ptr(), vminnmq_f32(vabsq_f32(s0), fmax));
                return out;
            }
            if factor == 2 {
                let mut s0 = vdup_n_f32(0.0);
                let fmax2 = vdup_n_f32(f32::MAX);
                for k in 0..TAPS {
                    let h = vdup_n_f32(*recent.get_unchecked(TAPS - 1 - k));
                    s0 = vadd_f32(s0, vmul_f32(h, vld1_f32(taps_t.get_unchecked(k).as_ptr())));
                }
                vst1_f32(out.as_mut_ptr(), vminnm_f32(vabs_f32(s0), fmax2));
                return out;
            }
        }
        rectified_one_scalar(taps_t, recent, factor)
    }
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    {
        use core::arch::x86_64::*;
        debug_assert!(recent.len() >= TAPS);
        let mut out = [0.0f32; MAX_FACTOR];
        unsafe {
            let sign = _mm_set1_ps(-0.0);
            let fmax = _mm_set1_ps(f32::MAX);
            if factor == 8 {
                let mut s0 = _mm_setzero_ps();
                let mut s1 = _mm_setzero_ps();
                for k in 0..TAPS {
                    let h = _mm_set1_ps(*recent.get_unchecked(TAPS - 1 - k));
                    let tp = taps_t.get_unchecked(k).as_ptr();
                    s0 = _mm_add_ps(s0, _mm_mul_ps(h, _mm_loadu_ps(tp)));
                    s1 = _mm_add_ps(s1, _mm_mul_ps(h, _mm_loadu_ps(tp.add(4))));
                }
                _mm_storeu_ps(out.as_mut_ptr(), _mm_min_ps(_mm_andnot_ps(sign, s0), fmax));
                _mm_storeu_ps(out.as_mut_ptr().add(4), _mm_min_ps(_mm_andnot_ps(sign, s1), fmax));
                return out;
            }
            if factor == 4 {
                let mut s0 = _mm_setzero_ps();
                for k in 0..TAPS {
                    let h = _mm_set1_ps(*recent.get_unchecked(TAPS - 1 - k));
                    s0 = _mm_add_ps(s0, _mm_mul_ps(h, _mm_loadu_ps(taps_t.get_unchecked(k).as_ptr())));
                }
                _mm_storeu_ps(out.as_mut_ptr(), _mm_min_ps(_mm_andnot_ps(sign, s0), fmax));
                return out;
            }
        }
        rectified_one_scalar(taps_t, recent, factor)
    }
    #[cfg(not(any(
        all(target_arch = "aarch64", target_feature = "neon"),
        all(target_arch = "x86_64", target_feature = "sse2")
    )))]
    {
        rectified_one_scalar(taps_t, recent, factor)
    }
}

#[inline]
fn rectified_one_scalar(taps_t: &[[f32; MAX_FACTOR]; TAPS], recent: &[f32], factor: usize) -> [f32; MAX_FACTOR] {
    let mut out = [0.0f32; MAX_FACTOR];
    for k in 0..TAPS {
        let h = recent[TAPS - 1 - k];
        for p in 0..factor {
            out[p] += taps_t[k][p] * h;
        }
    }
    for v in &mut out[..factor] {
        *v = v.abs().min(f32::MAX);
    }
    out
}

/// Exact sequential `f64` sum of 4 `f32` lanes in order `0, 1, 2, 3`.
#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
#[inline(always)]
unsafe fn sum4_f64(mut acc: f64, v: core::arch::aarch64::float32x4_t) -> f64 {
    use core::arch::aarch64::*;
    unsafe {
        let lo = vcvt_f64_f32(vget_low_f32(v));
        let hi = vcvt_f64_f32(vget_high_f32(v));
        acc += vgetq_lane_f64::<0>(lo);
        acc += vgetq_lane_f64::<1>(lo);
        acc += vgetq_lane_f64::<0>(hi);
        acc += vgetq_lane_f64::<1>(hi);
        acc
    }
}

/// Rectified outputs and per-sample maxima for 8 consecutive samples at `factor == 8`.
/// `hist` must hold at least `TAPS - 1 + 8` chronological samples `[x[i-15], ..., x[i+7]]`.
#[inline]
pub(crate) fn rectified_8_f8(taps_t: &[[f32; MAX_FACTOR]; TAPS], hist: &[f32], out: &mut [[f32; 8]; 8], maxes: &mut [f32; 8]) {
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        use core::arch::aarch64::*;
        debug_assert!(hist.len() >= TAPS - 1 + 8);
        let hp = hist.as_ptr();
        let z = vdupq_n_f32(0.0);
        let (mut a0, mut a1, mut a2, mut a3, mut a4, mut a5, mut a6, mut a7) = (z, z, z, z, z, z, z, z);
        let (mut b0, mut b1, mut b2, mut b3, mut b4, mut b5, mut b6, mut b7) = (z, z, z, z, z, z, z, z);
        for k in 0..TAPS {
            let tp = taps_t.get_unchecked(k).as_ptr();
            let t0 = vld1q_f32(tp);
            let t1 = vld1q_f32(tp.add(4));
            let base = hp.add(TAPS - 1 - k);
            let h0 = vld1q_f32(base);
            let h1 = vld1q_f32(base.add(4));
            a0 = vaddq_f32(a0, vmulq_laneq_f32::<0>(t0, h0));
            a1 = vaddq_f32(a1, vmulq_laneq_f32::<1>(t0, h0));
            a2 = vaddq_f32(a2, vmulq_laneq_f32::<2>(t0, h0));
            a3 = vaddq_f32(a3, vmulq_laneq_f32::<3>(t0, h0));
            a4 = vaddq_f32(a4, vmulq_laneq_f32::<0>(t0, h1));
            a5 = vaddq_f32(a5, vmulq_laneq_f32::<1>(t0, h1));
            a6 = vaddq_f32(a6, vmulq_laneq_f32::<2>(t0, h1));
            a7 = vaddq_f32(a7, vmulq_laneq_f32::<3>(t0, h1));
            b0 = vaddq_f32(b0, vmulq_laneq_f32::<0>(t1, h0));
            b1 = vaddq_f32(b1, vmulq_laneq_f32::<1>(t1, h0));
            b2 = vaddq_f32(b2, vmulq_laneq_f32::<2>(t1, h0));
            b3 = vaddq_f32(b3, vmulq_laneq_f32::<3>(t1, h0));
            b4 = vaddq_f32(b4, vmulq_laneq_f32::<0>(t1, h1));
            b5 = vaddq_f32(b5, vmulq_laneq_f32::<1>(t1, h1));
            b6 = vaddq_f32(b6, vmulq_laneq_f32::<2>(t1, h1));
            b7 = vaddq_f32(b7, vmulq_laneq_f32::<3>(t1, h1));
        }
        let fmax = vdupq_n_f32(f32::MAX);
        let p = out.as_mut_ptr() as *mut f32;
        macro_rules! store {
            ($j:expr, $a:expr, $b:expr) => {
                let ra = vminnmq_f32(vabsq_f32($a), fmax);
                let rb = vminnmq_f32(vabsq_f32($b), fmax);
                vst1q_f32(p.add($j * 8), ra);
                vst1q_f32(p.add($j * 8 + 4), rb);
                *maxes.get_unchecked_mut($j) = vmaxvq_f32(vmaxq_f32(ra, rb));
            };
        }
        store!(0, a0, b0);
        store!(1, a1, b1);
        store!(2, a2, b2);
        store!(3, a3, b3);
        store!(4, a4, b4);
        store!(5, a5, b5);
        store!(6, a6, b6);
        store!(7, a7, b7);
    }
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    unsafe {
        use core::arch::x86_64::*;
        debug_assert!(hist.len() >= TAPS - 1 + 8);
        let sign = _mm_set1_ps(-0.0);
        let fmax = _mm_set1_ps(f32::MAX);
        for g in 0..2 {
            let off = g * 4;
            let (mut a0, mut a1, mut a2, mut a3) = (_mm_setzero_ps(), _mm_setzero_ps(), _mm_setzero_ps(), _mm_setzero_ps());
            let (mut b0, mut b1, mut b2, mut b3) = (_mm_setzero_ps(), _mm_setzero_ps(), _mm_setzero_ps(), _mm_setzero_ps());
            for k in 0..TAPS {
                let tp = taps_t.get_unchecked(k).as_ptr();
                let t0 = _mm_loadu_ps(tp);
                let t1 = _mm_loadu_ps(tp.add(4));
                let base = hist.as_ptr().add(TAPS - 1 - k + off);
                let h0 = _mm_set1_ps(*base);
                let h1 = _mm_set1_ps(*base.add(1));
                let h2 = _mm_set1_ps(*base.add(2));
                let h3 = _mm_set1_ps(*base.add(3));
                a0 = _mm_add_ps(a0, _mm_mul_ps(t0, h0));
                a1 = _mm_add_ps(a1, _mm_mul_ps(t0, h1));
                a2 = _mm_add_ps(a2, _mm_mul_ps(t0, h2));
                a3 = _mm_add_ps(a3, _mm_mul_ps(t0, h3));
                b0 = _mm_add_ps(b0, _mm_mul_ps(t1, h0));
                b1 = _mm_add_ps(b1, _mm_mul_ps(t1, h1));
                b2 = _mm_add_ps(b2, _mm_mul_ps(t1, h2));
                b3 = _mm_add_ps(b3, _mm_mul_ps(t1, h3));
            }
            let p = out.as_mut_ptr() as *mut f32;
            macro_rules! store {
                ($j:expr, $a:expr, $b:expr) => {
                    let ra = _mm_min_ps(_mm_andnot_ps(sign, $a), fmax);
                    let rb = _mm_min_ps(_mm_andnot_ps(sign, $b), fmax);
                    _mm_storeu_ps(p.add((off + $j) * 8), ra);
                    _mm_storeu_ps(p.add((off + $j) * 8 + 4), rb);
                    let m4 = _mm_max_ps(ra, rb);
                    let m2 = _mm_max_ps(m4, _mm_movehl_ps(m4, m4));
                    let m1 = _mm_max_ss(m2, _mm_shuffle_ps(m2, m2, 1));
                    *maxes.get_unchecked_mut(off + $j) = _mm_cvtss_f32(m1);
                };
            }
            store!(0, a0, b0);
            store!(1, a1, b1);
            store!(2, a2, b2);
            store!(3, a3, b3);
        }
    }
    #[cfg(not(any(
        all(target_arch = "aarch64", target_feature = "neon"),
        all(target_arch = "x86_64", target_feature = "sse2")
    )))]
    for j in 0..8 {
        let v = rectified_one_scalar(taps_t, &hist[j..j + TAPS], 8);
        let mut mv = 0.0f32;
        for &x in &v {
            if x > mv { mv = x; }
        }
        out[j] = v;
        maxes[j] = mv;
    }
}

/// Sum of the 8 rectified phase magnitudes for 8 consecutive samples at `factor == 8`.
#[inline]
pub(crate) fn rectified_sum_8_f8(taps_t: &[[f32; MAX_FACTOR]; TAPS], hist: &[f32]) -> [f64; 8] {
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        use core::arch::aarch64::*;
        debug_assert!(hist.len() >= TAPS - 1 + 8);
        let hp = hist.as_ptr();
        let z = vdupq_n_f32(0.0);
        let (mut a0, mut a1, mut a2, mut a3, mut a4, mut a5, mut a6, mut a7) = (z, z, z, z, z, z, z, z);
        let (mut b0, mut b1, mut b2, mut b3, mut b4, mut b5, mut b6, mut b7) = (z, z, z, z, z, z, z, z);
        for k in 0..TAPS {
            let tp = taps_t.get_unchecked(k).as_ptr();
            let t0 = vld1q_f32(tp);
            let t1 = vld1q_f32(tp.add(4));
            let base = hp.add(TAPS - 1 - k);
            let h0 = vld1q_f32(base);
            let h1 = vld1q_f32(base.add(4));
            a0 = vaddq_f32(a0, vmulq_laneq_f32::<0>(t0, h0));
            a1 = vaddq_f32(a1, vmulq_laneq_f32::<1>(t0, h0));
            a2 = vaddq_f32(a2, vmulq_laneq_f32::<2>(t0, h0));
            a3 = vaddq_f32(a3, vmulq_laneq_f32::<3>(t0, h0));
            a4 = vaddq_f32(a4, vmulq_laneq_f32::<0>(t0, h1));
            a5 = vaddq_f32(a5, vmulq_laneq_f32::<1>(t0, h1));
            a6 = vaddq_f32(a6, vmulq_laneq_f32::<2>(t0, h1));
            a7 = vaddq_f32(a7, vmulq_laneq_f32::<3>(t0, h1));
            b0 = vaddq_f32(b0, vmulq_laneq_f32::<0>(t1, h0));
            b1 = vaddq_f32(b1, vmulq_laneq_f32::<1>(t1, h0));
            b2 = vaddq_f32(b2, vmulq_laneq_f32::<2>(t1, h0));
            b3 = vaddq_f32(b3, vmulq_laneq_f32::<3>(t1, h0));
            b4 = vaddq_f32(b4, vmulq_laneq_f32::<0>(t1, h1));
            b5 = vaddq_f32(b5, vmulq_laneq_f32::<1>(t1, h1));
            b6 = vaddq_f32(b6, vmulq_laneq_f32::<2>(t1, h1));
            b7 = vaddq_f32(b7, vmulq_laneq_f32::<3>(t1, h1));
        }
        let fmax = vdupq_n_f32(f32::MAX);
        [
            sum4_f64(sum4_f64(0.0, vminnmq_f32(vabsq_f32(a0), fmax)), vminnmq_f32(vabsq_f32(b0), fmax)),
            sum4_f64(sum4_f64(0.0, vminnmq_f32(vabsq_f32(a1), fmax)), vminnmq_f32(vabsq_f32(b1), fmax)),
            sum4_f64(sum4_f64(0.0, vminnmq_f32(vabsq_f32(a2), fmax)), vminnmq_f32(vabsq_f32(b2), fmax)),
            sum4_f64(sum4_f64(0.0, vminnmq_f32(vabsq_f32(a3), fmax)), vminnmq_f32(vabsq_f32(b3), fmax)),
            sum4_f64(sum4_f64(0.0, vminnmq_f32(vabsq_f32(a4), fmax)), vminnmq_f32(vabsq_f32(b4), fmax)),
            sum4_f64(sum4_f64(0.0, vminnmq_f32(vabsq_f32(a5), fmax)), vminnmq_f32(vabsq_f32(b5), fmax)),
            sum4_f64(sum4_f64(0.0, vminnmq_f32(vabsq_f32(a6), fmax)), vminnmq_f32(vabsq_f32(b6), fmax)),
            sum4_f64(sum4_f64(0.0, vminnmq_f32(vabsq_f32(a7), fmax)), vminnmq_f32(vabsq_f32(b7), fmax)),
        ]
    }
    #[cfg(not(all(target_arch = "aarch64", target_feature = "neon")))]
    {
        let mut batch = [[0.0f32; 8]; 8];
        let mut maxes = [0.0f32; 8];
        rectified_8_f8(taps_t, hist, &mut batch, &mut maxes);
        let mut out = [0.0f64; 8];
        for (o, v) in out.iter_mut().zip(&batch) {
            let mut s = 0.0f64;
            for &x in v {
                s += f64::from(x);
            }
            *o = s;
        }
        out
    }
}

/// Rectified outputs for 8 consecutive samples at `factor == 4`.
#[inline]
pub(crate) fn rectified_8_f4(taps_t: &[[f32; MAX_FACTOR]; TAPS], hist: &[f32], out: &mut [[f32; 4]; 8], maxes: &mut [f32; 8]) {
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        use core::arch::aarch64::*;
        debug_assert!(hist.len() >= TAPS - 1 + 8);
        let hp = hist.as_ptr();
        let z = vdupq_n_f32(0.0);
        let (mut a0, mut a1, mut a2, mut a3, mut a4, mut a5, mut a6, mut a7) = (z, z, z, z, z, z, z, z);
        for k in 0..TAPS {
            let t0 = vld1q_f32(taps_t.get_unchecked(k).as_ptr());
            let base = hp.add(TAPS - 1 - k);
            let h0 = vld1q_f32(base);
            let h1 = vld1q_f32(base.add(4));
            a0 = vaddq_f32(a0, vmulq_laneq_f32::<0>(t0, h0));
            a1 = vaddq_f32(a1, vmulq_laneq_f32::<1>(t0, h0));
            a2 = vaddq_f32(a2, vmulq_laneq_f32::<2>(t0, h0));
            a3 = vaddq_f32(a3, vmulq_laneq_f32::<3>(t0, h0));
            a4 = vaddq_f32(a4, vmulq_laneq_f32::<0>(t0, h1));
            a5 = vaddq_f32(a5, vmulq_laneq_f32::<1>(t0, h1));
            a6 = vaddq_f32(a6, vmulq_laneq_f32::<2>(t0, h1));
            a7 = vaddq_f32(a7, vmulq_laneq_f32::<3>(t0, h1));
        }
        let fmax = vdupq_n_f32(f32::MAX);
        let p = out.as_mut_ptr() as *mut f32;
        macro_rules! store {
            ($j:expr, $a:expr) => {
                let r = vminnmq_f32(vabsq_f32($a), fmax);
                vst1q_f32(p.add($j * 4), r);
                *maxes.get_unchecked_mut($j) = vmaxvq_f32(r);
            };
        }
        store!(0, a0);
        store!(1, a1);
        store!(2, a2);
        store!(3, a3);
        store!(4, a4);
        store!(5, a5);
        store!(6, a6);
        store!(7, a7);
    }
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    unsafe {
        use core::arch::x86_64::*;
        debug_assert!(hist.len() >= TAPS - 1 + 8);
        let z = _mm_setzero_ps();
        let (mut a0, mut a1, mut a2, mut a3, mut a4, mut a5, mut a6, mut a7) = (z, z, z, z, z, z, z, z);
        for k in 0..TAPS {
            let t0 = _mm_loadu_ps(taps_t.get_unchecked(k).as_ptr());
            let base = hist.as_ptr().add(TAPS - 1 - k);
            a0 = _mm_add_ps(a0, _mm_mul_ps(t0, _mm_set1_ps(*base)));
            a1 = _mm_add_ps(a1, _mm_mul_ps(t0, _mm_set1_ps(*base.add(1))));
            a2 = _mm_add_ps(a2, _mm_mul_ps(t0, _mm_set1_ps(*base.add(2))));
            a3 = _mm_add_ps(a3, _mm_mul_ps(t0, _mm_set1_ps(*base.add(3))));
            a4 = _mm_add_ps(a4, _mm_mul_ps(t0, _mm_set1_ps(*base.add(4))));
            a5 = _mm_add_ps(a5, _mm_mul_ps(t0, _mm_set1_ps(*base.add(5))));
            a6 = _mm_add_ps(a6, _mm_mul_ps(t0, _mm_set1_ps(*base.add(6))));
            a7 = _mm_add_ps(a7, _mm_mul_ps(t0, _mm_set1_ps(*base.add(7))));
        }
        let sign = _mm_set1_ps(-0.0);
        let fmax = _mm_set1_ps(f32::MAX);
        let p = out.as_mut_ptr() as *mut f32;
        macro_rules! store {
            ($j:expr, $a:expr) => {
                let r = _mm_min_ps(_mm_andnot_ps(sign, $a), fmax);
                _mm_storeu_ps(p.add($j * 4), r);
                let m2 = _mm_max_ps(r, _mm_movehl_ps(r, r));
                let m1 = _mm_max_ss(m2, _mm_shuffle_ps(m2, m2, 1));
                *maxes.get_unchecked_mut($j) = _mm_cvtss_f32(m1);
            };
        }
        store!(0, a0);
        store!(1, a1);
        store!(2, a2);
        store!(3, a3);
        store!(4, a4);
        store!(5, a5);
        store!(6, a6);
        store!(7, a7);
    }
    #[cfg(not(any(
        all(target_arch = "aarch64", target_feature = "neon"),
        all(target_arch = "x86_64", target_feature = "sse2")
    )))]
    for j in 0..8 {
        let v = rectified_one_scalar(taps_t, &hist[j..j + TAPS], 4);
        let mut mv = 0.0f32;
        for &x in &v[..4] {
            if x > mv { mv = x; }
        }
        out[j].copy_from_slice(&v[..4]);
        maxes[j] = mv;
    }
}

/// Sum of the 4 rectified phase magnitudes for 8 consecutive samples at `factor == 4`.
#[inline]
pub(crate) fn rectified_sum_8_f4(taps_t: &[[f32; MAX_FACTOR]; TAPS], hist: &[f32]) -> [f64; 8] {
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        use core::arch::aarch64::*;
        debug_assert!(hist.len() >= TAPS - 1 + 8);
        let hp = hist.as_ptr();
        let z = vdupq_n_f32(0.0);
        let (mut a0, mut a1, mut a2, mut a3, mut a4, mut a5, mut a6, mut a7) = (z, z, z, z, z, z, z, z);
        for k in 0..TAPS {
            let t0 = vld1q_f32(taps_t.get_unchecked(k).as_ptr());
            let base = hp.add(TAPS - 1 - k);
            let h0 = vld1q_f32(base);
            let h1 = vld1q_f32(base.add(4));
            a0 = vaddq_f32(a0, vmulq_laneq_f32::<0>(t0, h0));
            a1 = vaddq_f32(a1, vmulq_laneq_f32::<1>(t0, h0));
            a2 = vaddq_f32(a2, vmulq_laneq_f32::<2>(t0, h0));
            a3 = vaddq_f32(a3, vmulq_laneq_f32::<3>(t0, h0));
            a4 = vaddq_f32(a4, vmulq_laneq_f32::<0>(t0, h1));
            a5 = vaddq_f32(a5, vmulq_laneq_f32::<1>(t0, h1));
            a6 = vaddq_f32(a6, vmulq_laneq_f32::<2>(t0, h1));
            a7 = vaddq_f32(a7, vmulq_laneq_f32::<3>(t0, h1));
        }
        let fmax = vdupq_n_f32(f32::MAX);
        [
            sum4_f64(0.0, vminnmq_f32(vabsq_f32(a0), fmax)),
            sum4_f64(0.0, vminnmq_f32(vabsq_f32(a1), fmax)),
            sum4_f64(0.0, vminnmq_f32(vabsq_f32(a2), fmax)),
            sum4_f64(0.0, vminnmq_f32(vabsq_f32(a3), fmax)),
            sum4_f64(0.0, vminnmq_f32(vabsq_f32(a4), fmax)),
            sum4_f64(0.0, vminnmq_f32(vabsq_f32(a5), fmax)),
            sum4_f64(0.0, vminnmq_f32(vabsq_f32(a6), fmax)),
            sum4_f64(0.0, vminnmq_f32(vabsq_f32(a7), fmax)),
        ]
    }
    #[cfg(not(all(target_arch = "aarch64", target_feature = "neon")))]
    {
        let mut batch = [[0.0f32; 4]; 8];
        let mut maxes = [0.0f32; 8];
        rectified_8_f4(taps_t, hist, &mut batch, &mut maxes);
        let mut out = [0.0f64; 8];
        for (o, v) in out.iter_mut().zip(&batch) {
            let mut s = 0.0f64;
            for &x in v {
                s += f64::from(x);
            }
            *o = s;
        }
        out
    }
}

/// Rectified outputs for 8 consecutive samples at `factor == 2` (2 samples per NEON lane).
#[inline]
pub(crate) fn rectified_8_f2(taps_t: &[[f32; MAX_FACTOR]; TAPS], hist: &[f32], out: &mut [[f32; 2]; 8], maxes: &mut [f32; 8]) {
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        use core::arch::aarch64::*;
        debug_assert!(hist.len() >= TAPS - 1 + 8);
        let hp = hist.as_ptr();
        let z = vdupq_n_f32(0.0);
        let (mut p0, mut p1, mut p2, mut p3) = (z, z, z, z);
        for k in 0..TAPS {
            let t2 = vld1_f32(taps_t.get_unchecked(k).as_ptr());
            let t = vcombine_f32(t2, t2);
            let base = hp.add(TAPS - 1 - k);
            let h0 = vld1q_f32(base);
            let h1 = vld1q_f32(base.add(4));
            p0 = vaddq_f32(p0, vmulq_f32(t, vzip1q_f32(h0, h0)));
            p1 = vaddq_f32(p1, vmulq_f32(t, vzip2q_f32(h0, h0)));
            p2 = vaddq_f32(p2, vmulq_f32(t, vzip1q_f32(h1, h1)));
            p3 = vaddq_f32(p3, vmulq_f32(t, vzip2q_f32(h1, h1)));
        }
        let fmax = vdupq_n_f32(f32::MAX);
        let ptr = out.as_mut_ptr() as *mut f32;
        macro_rules! store2 {
            ($j:expr, $v:expr) => {
                let r = vminnmq_f32(vabsq_f32($v), fmax);
                vst1q_f32(ptr.add($j * 2), r);
                *maxes.get_unchecked_mut($j) = vgetq_lane_f32::<0>(r).max(vgetq_lane_f32::<1>(r));
                *maxes.get_unchecked_mut($j + 1) = vgetq_lane_f32::<2>(r).max(vgetq_lane_f32::<3>(r));
            };
        }
        store2!(0, p0);
        store2!(2, p1);
        store2!(4, p2);
        store2!(6, p3);
    }
    #[cfg(not(all(target_arch = "aarch64", target_feature = "neon")))]
    for j in 0..8 {
        let v = rectified_one_scalar(taps_t, &hist[j..j + TAPS], 2);
        out[j] = [v[0], v[1]];
        maxes[j] = v[0].max(v[1]);
    }
}

/// Decay both stages by `release` for `steps` detector steps in exact order.
#[inline]
fn decay_steps<const STEPS: usize>(stage: &mut [f64; 2], release: f64) {
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        use core::arch::aarch64::*;
        let mut y = vld1q_f64(stage.as_ptr());
        let r = vdupq_n_f64(release);
        for _ in 0..STEPS {
            y = vmulq_f64(y, r);
        }
        vst1q_f64(stage.as_mut_ptr(), y);
    }
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    unsafe {
        use core::arch::x86_64::*;
        let mut y = _mm_loadu_pd(stage.as_ptr());
        let r = _mm_set1_pd(release);
        for _ in 0..STEPS {
            y = _mm_mul_pd(y, r);
        }
        _mm_storeu_pd(stage.as_mut_ptr(), y);
    }
    #[cfg(not(any(
        all(target_arch = "aarch64", target_feature = "neon"),
        all(target_arch = "x86_64", target_feature = "sse2")
    )))]
    for _ in 0..STEPS {
        stage[0] *= release;
        stage[1] *= release;
    }
}

/// Magnitude of one interpolated phase of `history` (newest sample first).
/// Used by unit tests as the scalar bit-exact reference.
#[cfg(test)]
#[inline]
pub(crate) fn rectified(phase: &[f32; TAPS], history: &[f32; TAPS]) -> f64 {
    let v: f32 = phase.iter().zip(history).map(|(a, b)| a * b).sum();
    f64::from(v.abs().min(f32::MAX))
}

/// Where one stage settles on a steady sine of unit peak: the charge taken
/// near each crest equals the discharge over the rest of the cycle.
/// `lambda` is the discharge rate in nepers per second.
fn settled(tau: f64, lambda: f64) -> f64 {
    let balance = |y: f64| {
        let angle = y.acos();
        let charge = (2.0 / PI) * ((1.0 - y * y).sqrt() - y * angle) / tau;
        charge - lambda * y * (1.0 - 2.0 * angle / PI)
    };
    let (mut low, mut high) = (0.0f64, 1.0f64);
    for _ in 0..60 {
        let mid = 0.5 * (low + high);
        if balance(mid) > 0.0 {
            low = mid;
        } else {
            high = mid;
        }
    }
    0.5 * (low + high)
}

/// One channel of PPM detector. No allocation; `Copy`.
/// # Example
///
/// ```
/// use openplugin_dsp::{Ppm, PpmType};
///
/// let rate = 48_000.0;
/// let mut ppm = Ppm::new(rate, PpmType::Ebu);
/// let tone: Vec<f32> = (0..48_000)
///     .map(|n| 0.5 * (2.0 * std::f32::consts::PI * 1_000.0 * n as f32 / rate).sin())
///     .collect();
/// ppm.process(&tone);
/// assert!((ppm.level_dbfs() - -6.02).abs() < 0.5); // a steady tone reads its peak
/// ```
#[derive(Clone, Copy, Debug)]
pub struct Ppm {
    kind: PpmType,
    factor: usize,
    taps_t: [[f32; MAX_FACTOR]; TAPS],
    /// Chronological double ring of length `2 * TAPS`; `history[pos + 1..pos + TAPS]` are the 15 newest samples.
    history: [f32; 2 * TAPS],
    pos: usize,
    /// Per detector step: charge coefficient of each stage.
    attack: [f64; 2],
    /// Stage weight times the calibration that makes a steady sine read its peak.
    gain: [f64; 2],
    /// Per detector step: discharge factor.
    release: f64,
    /// Conservative lower bound on `release^factor` (guards the decay-only fast path).
    release_lo: f64,
    /// Conservative floor above which `factor` decay steps cannot reach `STAGE_FLOOR`.
    floor_hi: f64,
    stage: [f64; 2],
    level: f32,
}

impl Ppm {
    /// A meter of `kind` for `sample_rate` (Hz, clamped to the SDK range). Plain
    /// state, no allocation.
    pub fn new(sample_rate: f32, kind: PpmType) -> Self {
        let rate = crate::rate::effective_rate(sample_rate);
        let factor = rectifier_factor(rate);
        let detector_rate = f64::from(rate) * factor as f64;
        let (db, seconds) = kind.return_time();
        let lambda = f64::from(db) / f64::from(seconds) * std::f64::consts::LN_10 / 20.0;
        let stages = kind.stages();
        let steady: f64 = stages.iter().map(|&(weight, tau)| weight * settled(tau, lambda)).sum();
        let release = (-lambda / detector_rate).exp();
        let release_lo = release.powi(factor as i32) * (1.0 - 1.0e-12);
        let floor_hi = STAGE_FLOOR / release_lo * 1.0001;
        Self {
            kind,
            factor,
            taps_t: if factor > 1 { interpolator_t(factor) } else { [[0.0; MAX_FACTOR]; TAPS] },
            history: [0.0; 2 * TAPS],
            pos: 0,
            attack: stages.map(|(_, tau)| 1.0 - (-1.0 / (tau * detector_rate)).exp()),
            gain: stages.map(|(weight, _)| weight / steady),
            release,
            release_lo,
            floor_hi,
            stage: [0.0; 2],
            level: 0.0,
        }
    }

    /// The meter type.
    pub fn kind(&self) -> PpmType {
        self.kind
    }

    /// The oversampling factor of the rectifier (8, 4, 2 or 1 by rate).
    pub fn oversampling(&self) -> usize {
        self.factor
    }

    /// Returns the meter to rest.
    pub fn reset(&mut self) {
        self.history = [0.0; 2 * TAPS];
        self.pos = 0;
        self.stage = [0.0; 2];
        self.level = 0.0;
    }

    /// One sample; returns the linear reading.
    #[inline]
    pub fn next(&mut self, x: f32) -> f32 {
        let x = if x.is_finite() { x } else { 0.0 };
        let mut stage = self.stage;
        match self.factor {
            1 => self.charge(&mut stage, f64::from(x.abs())),
            8 => {
                let start = push_hist(&mut self.history, &mut self.pos, x);
                let v = rectified_one(&self.taps_t, &self.history[start..start + TAPS], 8);
                let mut mv = 0.0f32;
                for &vp in &v {
                    if vp > mv { mv = vp; }
                }
                self.charge_phases_n::<8>(&mut stage, &v, mv);
            }
            4 => {
                let start = push_hist(&mut self.history, &mut self.pos, x);
                let v = rectified_one(&self.taps_t, &self.history[start..start + TAPS], 4);
                let mv = v[0].max(v[1]).max(v[2].max(v[3]));
                self.charge_phases_n::<4>(&mut stage, &v[..4], mv);
            }
            _ => {
                let start = push_hist(&mut self.history, &mut self.pos, x);
                let v = rectified_one(&self.taps_t, &self.history[start..start + TAPS], 2);
                let mv = v[0].max(v[1]);
                self.charge_phases_n::<2>(&mut stage, &v[..2], mv);
            }
        }
        self.stage = stage;
        self.level = crate::finite_f32(self.gain[0] * stage[0] + self.gain[1] * stage[1]);
        self.level
    }

    /// One detector step: each stage charges towards `v` while it is above
    /// the stage, and otherwise falls at the return rate.
    #[inline]
    fn charge(&self, stage: &mut [f64; 2], v: f64) {
        for (y, attack) in stage.iter_mut().zip(self.attack) {
            if v > *y {
                *y += (v - *y) * attack;
            } else {
                *y *= self.release;
                if *y < STAGE_FLOOR {
                    *y = 0.0;
                }
            }
        }
    }

    /// Run `charge` for `N` phase values in `v` (with `max_v = max(v)`).
    /// When every phase is guaranteed below both decaying stages and neither
    /// can hit `STAGE_FLOOR`, apply the exact sequential decay multiplies.
    #[inline]
    fn charge_phases_n<const N: usize>(&self, stage: &mut [f64; 2], v: &[f32], max_v: f32) {
        let mv = f64::from(max_v);
        if mv == 0.0 && stage[0] == 0.0 && stage[1] == 0.0 {
            return;
        }
        if stage[0] >= self.floor_hi && stage[1] >= self.floor_hi {
            if mv <= stage[0] * self.release_lo && mv <= stage[1] * self.release_lo {
                decay_steps::<N>(stage, self.release);
                return;
            }
            // Stages cannot drop below STAGE_FLOOR in N steps: skip floor checks.
            #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
            unsafe {
                use core::arch::aarch64::*;
                let mut y = vld1q_f64(stage.as_ptr());
                let atk = vld1q_f64(self.attack.as_ptr());
                let rel = vdupq_n_f64(self.release);
                for &vp in &v[..N] {
                    let vf = vdupq_n_f64(f64::from(vp));
                    let mask = vcgtq_f64(vf, y);
                    let y_atk = vaddq_f64(y, vmulq_f64(vsubq_f64(vf, y), atk));
                    let y_rel = vmulq_f64(y, rel);
                    y = vbslq_f64(mask, y_atk, y_rel);
                }
                vst1q_f64(stage.as_mut_ptr(), y);
                return;
            }
            #[cfg(not(all(target_arch = "aarch64", target_feature = "neon")))]
            {
                let r = self.release;
                let (a0, a1) = (self.attack[0], self.attack[1]);
                let (mut y0, mut y1) = (stage[0], stage[1]);
                for &vp in &v[..N] {
                    let vf = f64::from(vp);
                    if vf > y0 { y0 += (vf - y0) * a0; } else { y0 *= r; }
                    if vf > y1 { y1 += (vf - y1) * a1; } else { y1 *= r; }
                }
                *stage = [y0, y1];
                return;
            }
        }
        for &vp in &v[..N] {
            self.charge(stage, f64::from(vp));
        }
    }

    #[inline(never)]
    fn process_short(&mut self, block: &[f32]) -> f32 {
        let mut stage = self.stage;
        let factor = self.factor;
        match factor {
            8 => {
                for &raw in block {
                    let x = if raw.is_finite() { raw } else { 0.0 };
                    let start = push_hist(&mut self.history, &mut self.pos, x);
                    let v = rectified_one(&self.taps_t, &self.history[start..start + TAPS], 8);
                    let mut mv = 0.0f32;
                    for &vp in &v {
                        if vp > mv { mv = vp; }
                    }
                    self.charge_phases_n::<8>(&mut stage, &v, mv);
                }
            }
            4 => {
                for &raw in block {
                    let x = if raw.is_finite() { raw } else { 0.0 };
                    let start = push_hist(&mut self.history, &mut self.pos, x);
                    let v = rectified_one(&self.taps_t, &self.history[start..start + TAPS], 4);
                    let mv = v[0].max(v[1]).max(v[2].max(v[3]));
                    self.charge_phases_n::<4>(&mut stage, &v[..4], mv);
                }
            }
            _ => {
                for &raw in block {
                    let x = if raw.is_finite() { raw } else { 0.0 };
                    let start = push_hist(&mut self.history, &mut self.pos, x);
                    let v = rectified_one(&self.taps_t, &self.history[start..start + TAPS], 2);
                    let mv = v[0].max(v[1]);
                    self.charge_phases_n::<2>(&mut stage, &v[..2], mv);
                }
            }
        }
        self.stage = stage;
        self.level = crate::finite_f32(self.gain[0] * stage[0] + self.gain[1] * stage[1]);
        self.level
    }

    /// Outlined so `factor == 1` and short blocks avoid allocating the chunk stack buffers.
    #[inline(never)]
    fn process_block(&mut self, block: &[f32]) -> f32 {
        let factor = self.factor;
        let mut hist = [0.0f32; TAPS - 1 + BLOCK_CHUNK];
        load_hist(&self.history, self.pos, &mut hist);
        let mut stage = self.stage;
        for chunk in block.chunks(BLOCK_CHUNK) {
            let len = chunk.len();
            for (dst, &src) in hist[TAPS - 1..TAPS - 1 + len].iter_mut().zip(chunk) {
                *dst = if src.is_finite() { src } else { 0.0 };
            }
            let mut i = 0usize;
            if factor == 8 {
                let mut batch = [[0.0f32; 8]; 8];
                let mut maxes = [0.0f32; 8];
                while i + 8 <= len {
                    rectified_8_f8(&self.taps_t, &hist[i..i + TAPS - 1 + 8], &mut batch, &mut maxes);
                    for j in 0..8 {
                        self.charge_phases_n::<8>(&mut stage, &batch[j], maxes[j]);
                    }
                    i += 8;
                }
            } else if factor == 4 {
                let mut batch = [[0.0f32; 4]; 8];
                let mut maxes = [0.0f32; 8];
                while i + 8 <= len {
                    rectified_8_f4(&self.taps_t, &hist[i..i + TAPS - 1 + 8], &mut batch, &mut maxes);
                    for j in 0..8 {
                        self.charge_phases_n::<4>(&mut stage, &batch[j], maxes[j]);
                    }
                    i += 8;
                }
            } else {
                let mut batch = [[0.0f32; 2]; 8];
                let mut maxes = [0.0f32; 8];
                while i + 8 <= len {
                    rectified_8_f2(&self.taps_t, &hist[i..i + TAPS - 1 + 8], &mut batch, &mut maxes);
                    for j in 0..8 {
                        self.charge_phases_n::<2>(&mut stage, &batch[j], maxes[j]);
                    }
                    i += 8;
                }
            }
            while i < len {
                let v = rectified_one(&self.taps_t, &hist[i..i + TAPS], factor);
                let mut mv = 0.0f32;
                for &vp in &v[..factor] {
                    if vp > mv { mv = vp; }
                }
                match factor {
                    8 => self.charge_phases_n::<8>(&mut stage, &v, mv),
                    4 => self.charge_phases_n::<4>(&mut stage, &v[..4], mv),
                    _ => self.charge_phases_n::<2>(&mut stage, &v[..2], mv),
                }
                i += 1;
            }
            hist.copy_within(len..len + TAPS - 1, 0);
        }
        store_hist(&mut self.history, &mut self.pos, &hist[..TAPS - 1]);
        self.stage = stage;
        self.level = crate::finite_f32(self.gain[0] * stage[0] + self.gain[1] * stage[1]);
        self.level
    }

    /// A block; returns the reading at its end.
    pub fn process(&mut self, block: &[f32]) -> f32 {
        if block.is_empty() {
            return self.level;
        }
        if self.factor == 1 {
            let mut stage = self.stage;
            for &x in block {
                let x = if x.is_finite() { x } else { 0.0 };
                self.charge(&mut stage, f64::from(x.abs()));
            }
            self.stage = stage;
            self.level = crate::finite_f32(self.gain[0] * stage[0] + self.gain[1] * stage[1]);
            return self.level;
        }
        if block.len() < 8 {
            return self.process_short(block);
        }
        self.process_block(block)
    }

    /// Linear reading now.
    pub fn level(&self) -> f32 {
        self.level
    }

    /// Reading in dBFS (-120 floor).
    pub fn level_dbfs(&self) -> f32 {
        if self.level <= 1e-6 {
            -120.0
        } else {
            20.0 * self.level.log10()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    /// The rates every requirement is checked at.
    const RATES: [f64; 4] = [44_100.0, 48_000.0, 96_000.0, 192_000.0];
    const TYPE_I: [PpmType; 2] = [PpmType::Din, PpmType::Nordic];
    const TYPE_II: [PpmType; 2] = [PpmType::Ebu, PpmType::Bbc];

    fn db(ratio: f64) -> f64 {
        20.0 * ratio.max(1e-12).log10()
    }

    /// Largest reading over the last quarter of 0.6 s of a unit sine.
    fn steady(kind: PpmType, fs: f64, f: f64, phase: f64) -> f64 {
        let mut p = Ppm::new(fs as f32, kind);
        let n = (0.6 * fs) as usize;
        let mut max = 0.0f64;
        for i in 0..n {
            let y = p.next((TAU * f * i as f64 / fs + phase).sin() as f32);
            if i >= n * 3 / 4 {
                max = max.max(f64::from(y));
            }
        }
        max
    }

    /// Largest reading for one burst of `ms` of a unit sine that starts at
    /// `phase`, `offset` of a sample after a sample instant; 20 ms of silence follow.
    fn burst_peak(kind: PpmType, fs: f64, f: f64, ms: f64, phase: f64, offset: f64) -> f64 {
        let mut p = Ppm::new(fs as f32, kind);
        let n = ((ms + 20.0) * 0.001 * fs) as usize;
        let mut max = 0.0f64;
        for i in 0..n {
            let t = (i as f64 - offset) / fs;
            let x = if t >= 0.0 && t < ms * 0.001 { (TAU * f * t + phase).sin() } else { 0.0 };
            max = max.max(f64::from(p.next(x as f32)));
        }
        max
    }

    /// One row of a tone-burst table: at every rate, for a burst that starts
    /// at a zero crossing and one that starts at a crest, on and between
    /// sample instants, the reading against the steady reading of the same
    /// tone is `want` +/- `tolerance` dB. The tone is 5 kHz, or 10 kHz for
    /// bursts of 0.5 ms and less (Tech 3205-E table 2, footnote).
    fn burst_row(kinds: [PpmType; 2], ms: f64, want: f64, tolerance: f64) {
        let f = if ms <= 0.5 { 10_000.0 } else { 5_000.0 };
        for kind in kinds {
            for fs in RATES {
                let reference = steady(kind, fs, f, 0.3);
                for phase in [0.0, TAU / 4.0] {
                    for offset in [0.0, 0.5] {
                        let got = db(burst_peak(kind, fs, f, ms, phase, offset) / reference);
                        assert!(
                            (got - want).abs() <= tolerance,
                            "{kind:?} at {fs} Hz, {ms} ms burst (phase {phase:.2}, offset {offset}): {got:.2} dB, wanted {want} +/- {tolerance}"
                        );
                    }
                }
            }
        }
    }

    // Type II, EBU Tech 3205-E table 2, with the table's tolerances.

    #[test]
    fn type_ii_100_ms_burst_reads_0_db() {
        burst_row(TYPE_II, 100.0, 0.0, 0.5);
    }

    #[test]
    fn type_ii_10_ms_burst_reads_minus_2_db() {
        burst_row(TYPE_II, 10.0, -2.0, 0.5);
    }

    #[test]
    fn type_ii_5_ms_burst_reads_minus_4_db() {
        burst_row(TYPE_II, 5.0, -4.0, 0.75);
    }

    #[test]
    fn type_ii_1_5_ms_burst_reads_minus_9_db() {
        burst_row(TYPE_II, 1.5, -9.0, 1.0);
    }

    #[test]
    fn type_ii_0_5_ms_burst_reads_minus_17_db() {
        burst_row(TYPE_II, 0.5, -17.0, 2.0);
    }

    // Type I, the public table (see the module documentation); tolerances are ours.

    #[test]
    fn type_i_100_ms_burst_reads_0_db() {
        burst_row(TYPE_I, 100.0, 0.0, 0.5);
    }

    #[test]
    fn type_i_10_ms_burst_reads_minus_1_db() {
        burst_row(TYPE_I, 10.0, -1.0, 0.5);
    }

    #[test]
    fn type_i_5_ms_burst_reads_minus_2_db() {
        burst_row(TYPE_I, 5.0, -2.0, 0.5);
    }

    #[test]
    fn type_i_3_ms_burst_reads_minus_4_db() {
        burst_row(TYPE_I, 3.0, -4.0, 0.75);
    }

    #[test]
    fn type_i_0_4_ms_burst_reads_minus_15_db() {
        burst_row(TYPE_I, 0.4, -15.0, 2.0);
    }

    /// Integration time: the burst that reads 2 dB low. Tech 3205-E 3.3 allows
    /// 10 +/- 2 ms; held here to +/- 1 ms, and Type I to 5 +/- 1 ms.
    #[test]
    fn integration_time_is_the_burst_that_reads_2_db_low() {
        for kind in [PpmType::Din, PpmType::Nordic, PpmType::Ebu, PpmType::Bbc] {
            let nominal = f64::from(kind.integration_ms());
            for fs in RATES {
                let reference = steady(kind, fs, 5000.0, 0.3);
                let short = db(burst_peak(kind, fs, 5000.0, nominal - 1.0, 0.0, 0.0) / reference);
                let long = db(burst_peak(kind, fs, 5000.0, nominal + 1.0, 0.0, 0.0) / reference);
                assert!(short < -2.0 && long > -2.0, "{kind:?} at {fs} Hz: {short:.2} dB at -1 ms, {long:.2} dB at +1 ms");
            }
        }
    }

    /// The readings are those of the cycle-averaged charging law the constants
    /// were derived from (module documentation), integrated here independently.
    #[test]
    fn bursts_follow_the_derived_charging_law() {
        fn charged(time_in_tau: f64) -> f64 {
            let g = |y: f64| (2.0 / PI) * ((1.0 - y * y).sqrt() - y * y.acos());
            let steps = 20_000;
            let h = time_in_tau / steps as f64;
            let mut y = 0.0;
            for _ in 0..steps {
                y += h * g(y + 0.5 * h * g(y));
            }
            y
        }
        for (kind, bursts) in [(PpmType::Din, [10.0, 5.0, 3.0]), (PpmType::Ebu, [10.0, 5.0, 1.5])] {
            let (decibels, seconds) = kind.return_time();
            let lambda = f64::from(decibels) / f64::from(seconds) * std::f64::consts::LN_10 / 20.0;
            let stages = kind.stages();
            let reference: f64 = stages.iter().map(|&(w, tau)| w * settled(tau, lambda)).sum();
            for ms in bursts {
                let law: f64 = stages.iter().map(|&(w, tau)| w * charged(ms * 0.001 / tau)).sum();
                let predicted = db(law / reference);
                for fs in RATES {
                    let got = db(burst_peak(kind, fs, 5000.0, ms, 0.0, 0.0) / steady(kind, fs, 5000.0, 0.3));
                    assert!((got - predicted).abs() < 0.1, "{kind:?} {ms} ms at {fs} Hz: {got:.3} dB, the law gives {predicted:.3}");
                }
            }
        }
    }

    /// Return time (Tech 3205-E 3.10; IEC Type I as quoted): from a steady
    /// 1 kHz reading, the fall of 24 dB takes 2.8 s (Type II) and of 20 dB
    /// 1.7 s (Type I), tolerance +/- 0.3 s; held here to +/- 0.02 s. The speed
    /// is constant: half the fall takes half the time.
    #[test]
    fn return_times_match_the_standard() {
        for kind in [PpmType::Din, PpmType::Nordic, PpmType::Ebu, PpmType::Bbc] {
            let (fall, seconds) = kind.return_time();
            let (fall, seconds) = (f64::from(fall), f64::from(seconds));
            for fs in RATES {
                let mut p = Ppm::new(fs as f32, kind);
                for i in 0..fs as usize {
                    p.next((TAU * 1000.0 * i as f64 / fs).sin() as f32);
                }
                let start = f64::from(p.level());
                let (mut half, mut full) = (0.0, 0.0);
                let mut n = 0usize;
                while full == 0.0 {
                    let down = -db(f64::from(p.next(0.0)) / start);
                    n += 1;
                    if half == 0.0 && down >= fall / 2.0 {
                        half = n as f64 / fs;
                    }
                    if down >= fall {
                        full = n as f64 / fs;
                    }
                    assert!(n < 10 * fs as usize);
                }
                assert!((full - seconds).abs() < 0.02, "{kind:?} at {fs} Hz: {full:.3} s for {fall} dB, wanted {seconds}");
                assert!((half - seconds / 2.0).abs() < 0.02, "{kind:?} at {fs} Hz: {half:.3} s for half the fall");
            }
        }
    }

    /// Tech 3205-E 3.8 and 3.9: a 1 kHz tone switched on reads within 1 dB of
    /// its steady reading inside 150 ms and never more than 0.5 dB above it.
    /// Held here to 40 ms and 0.05 dB.
    #[test]
    fn delay_time_and_overswing() {
        for kind in [PpmType::Din, PpmType::Nordic, PpmType::Ebu, PpmType::Bbc] {
            for fs in RATES {
                let reference = steady(kind, fs, 1000.0, 0.0);
                let mut p = Ppm::new(fs as f32, kind);
                let (mut max, mut delay) = (0.0f64, None);
                for i in 0..fs as usize {
                    let y = f64::from(p.next((TAU * 1000.0 * i as f64 / fs).sin() as f32));
                    max = max.max(y);
                    if delay.is_none() && db(y / reference) >= -1.0 {
                        delay = Some(i as f64 / fs);
                    }
                }
                let delay = delay.expect("reaches -1 dB");
                assert!(delay < 0.040, "{kind:?} at {fs} Hz: {delay} s to within 1 dB");
                assert!(db(max / reference) < 0.05, "{kind:?} at {fs} Hz: overswing {} dB", db(max / reference));
            }
        }
    }

    /// A steady 1 kHz sine reads its own level: with alignment at -18 dBFS
    /// (EBU R 68) a -18 dBFS tone is TEST on the EBU and Nordic scales, 4 on
    /// the BBC scale and -9 on the DIN scale, within 0.05 dB.
    #[test]
    fn alignment_tone_reads_the_reference_mark() {
        let amplitude = 10f64.powf(-18.0 / 20.0);
        for (kind, mark, per_db) in [(PpmType::Ebu, 0.0, 1.0), (PpmType::Nordic, 0.0, 1.0), (PpmType::Din, -9.0, 1.0), (PpmType::Bbc, 4.0, 0.25)] {
            for fs in RATES {
                let mut p = Ppm::new(fs as f32, kind);
                for i in 0..fs as usize {
                    p.next((amplitude * (TAU * 1000.0 * i as f64 / fs).sin()) as f32);
                }
                let dbfs = p.level_dbfs();
                assert!((dbfs + 18.0).abs() < 0.05, "{kind:?} at {fs} Hz: {dbfs} dBFS for a -18 dBFS tone");
                let shown = kind.display(dbfs, -18.0);
                assert!((shown - mark).abs() < 0.05 * per_db, "{kind:?} at {fs} Hz: shows {shown}, wanted {mark}");
            }
        }
    }

    /// Tech 3205-E 2.3: within +/- 0.3 dB of the 1 kHz reading from 31.5 Hz to
    /// 16 kHz, here also for a tone at a quarter of the sample rate sampled at
    /// 45 degrees, whose sample peaks are 3 dB under its true peak.
    #[test]
    fn steady_reading_is_flat_from_31_5_hz_to_16_khz() {
        for kind in [PpmType::Din, PpmType::Ebu] {
            for fs in RATES {
                let reference = steady(kind, fs, 1000.0, 0.3);
                assert!(db(reference).abs() < 0.05, "{kind:?} at {fs} Hz: 1 kHz reads {} dBFS", db(reference));
                for f in [31.5, 125.0, 4000.0, 12_000.0, 16_000.0] {
                    for phase in [0.0, TAU / 8.0] {
                        let got = db(steady(kind, fs, f, phase) / reference);
                        assert!(got.abs() <= 0.3, "{kind:?} at {fs} Hz, {f} Hz tone: {got:.3} dB re 1 kHz");
                    }
                }
                if fs / 4.0 <= 16_000.0 {
                    let got = db(steady(kind, fs, fs / 4.0, TAU / 8.0) / reference);
                    assert!(got.abs() <= 0.3, "{kind:?} at {fs} Hz, fs/4 at 45 degrees: {got:.3} dB re 1 kHz");
                }
            }
        }
    }

    /// Tech 3205-E 2.4: a tone with the crests of one polarity cut to 25 %
    /// (DC removed) reads the same either way up, within 0.5 dB; here 0.01 dB.
    #[test]
    fn reading_does_not_depend_on_polarity() {
        let per = 4096;
        let mean = (0..per).map(|j| (TAU * j as f64 / per as f64).sin().max(-0.25)).sum::<f64>() / per as f64;
        for kind in [PpmType::Din, PpmType::Ebu] {
            for fs in RATES {
                let mut readings = [0.0f64; 2];
                for (reading, sign) in readings.iter_mut().zip([1.0, -1.0]) {
                    let mut p = Ppm::new(fs as f32, kind);
                    for i in 0..(fs / 2.0) as usize {
                        let s = (TAU * 1000.0 * i as f64 / fs).sin().max(-0.25) - mean;
                        *reading = reading.max(f64::from(p.next((sign * s) as f32)));
                    }
                }
                let difference = db(readings[0] / readings[1]).abs();
                assert!(difference < 0.01, "{kind:?} at {fs} Hz: {difference} dB between polarities");
            }
        }
    }

    /// Tech 3205-E 3.5: 10 ms bursts at falling levels read lower by the same
    /// number of dB (within 1 dB; the model is linear, so 0.01 dB).
    #[test]
    fn burst_readings_scale_with_level() {
        for fs in RATES {
            let full = burst_peak(PpmType::Ebu, fs, 5000.0, 10.0, 0.0, 0.0);
            for down in [10.0, 20.0, 40.0] {
                let gain = 10f64.powf(-down / 20.0);
                let mut p = Ppm::new(fs as f32, PpmType::Ebu);
                let mut max = 0.0f64;
                for i in 0..(0.03 * fs) as usize {
                    let t = i as f64 / fs;
                    let x = if t < 0.01 { gain * (TAU * 5000.0 * t).sin() } else { 0.0 };
                    max = max.max(f64::from(p.next(x as f32)));
                }
                assert!((db(max / full) + down).abs() < 0.01, "at {fs} Hz, {down} dB down: {}", db(max / full));
            }
        }
    }

    /// Not a requirement of the public texts (normal mode): 10 ms bursts every
    /// 100 ms read between the single burst and the steady tone, the same at
    /// every rate.
    #[test]
    fn repeated_bursts_read_between_one_burst_and_steady() {
        for kind in [PpmType::Din, PpmType::Ebu] {
            let mut readings = [0.0f64; 4];
            for (reading, fs) in readings.iter_mut().zip(RATES) {
                let mut p = Ppm::new(fs as f32, kind);
                let mut max = 0.0f64;
                for i in 0..fs as usize {
                    let t = (i as f64 / fs) % 0.1;
                    let x = if t < 0.01 { (TAU * 5000.0 * t).sin() } else { 0.0 };
                    max = max.max(f64::from(p.next(x as f32)));
                }
                let reference = steady(kind, fs, 5000.0, 0.3);
                *reading = db(max / reference);
                let single = db(burst_peak(kind, fs, 5000.0, 10.0, 0.0, 0.0) / reference);
                assert!(*reading > single && *reading < 0.0, "{kind:?} at {fs} Hz: {reading} dB repeated, {single} dB single");
            }
            let spread = readings.iter().fold(f64::MIN, |a, &b| a.max(b)) - readings.iter().fold(f64::MAX, |a, &b| a.min(b));
            assert!(spread < 0.1, "{kind:?}: {readings:?}");
        }
    }

    #[test]
    fn oversampling_follows_the_rate() {
        for (rate, factor) in [(8_000.0, 8), (44_100.0, 8), (48_000.0, 8), (88_200.0, 4), (96_000.0, 4), (176_400.0, 2), (192_000.0, 2), (352_800.0, 1), (384_000.0, 1)] {
            assert_eq!(Ppm::new(rate, PpmType::Ebu).oversampling(), factor, "{rate}");
        }
        // The plain path (no interpolation) has the same ballistics.
        let reference = steady(PpmType::Ebu, 384_000.0, 5000.0, 0.3);
        let got = db(burst_peak(PpmType::Ebu, 384_000.0, 5000.0, 10.0, 0.0, 0.0) / reference);
        assert!((got + 2.0).abs() <= 0.5, "{got}");
        assert!(db(reference).abs() < 0.05);
    }

    #[test]
    fn scales_map_alignment_and_maximum() {
        let align = -18.0;
        let pml = align + 9.0;
        assert_eq!(PpmType::Ebu.display(align, align), 0.0);
        assert_eq!(PpmType::Ebu.display(pml, align), 9.0);
        assert_eq!(PpmType::Nordic.display(pml, align), 9.0);
        assert_eq!(PpmType::Din.display(align, align), -9.0);
        assert_eq!(PpmType::Din.display(pml, align), 0.0);
        assert_eq!(PpmType::Bbc.display(align, align), 4.0);
        assert_eq!(PpmType::Bbc.display(align + 8.0, align), 6.0);
    }

    #[test]
    fn ignores_non_finite_and_resets() {
        let mut p = Ppm::new(48_000.0, PpmType::Ebu);
        assert_eq!(p.next(f32::NAN), 0.0);
        assert_eq!(p.next(f32::INFINITY), 0.0);
        p.process(&[1.0; 4800]);
        assert!(p.level_dbfs() > -1.0);
        p.reset();
        assert_eq!(p.level_dbfs(), -120.0);
        assert_eq!(p.next(0.0), 0.0);
    }

    /// The largest finite samples overflow the interpolator; the stages must
    /// stay finite, or the meter would read infinity until it is reset.
    #[test]
    fn the_largest_samples_do_not_stick() {
        for fs in [48_000.0, 384_000.0] {
            let mut p = Ppm::new(fs, PpmType::Ebu);
            for n in 0..64 {
                p.next(if n % 3 == 0 { f32::MIN } else { f32::MAX });
            }
            assert!(p.stage.iter().all(|y| y.is_finite()), "at {fs} Hz: {:?}", p.stage);
        }
        let mut p = Ppm::new(48_000.0, PpmType::Ebu);
        assert!((0..96_000).all(|_| p.next(f32::MAX).is_finite()));
    }

    /// Tech 3205-E 3.4: a pulse of one polarity lasting 100 us reads at least
    /// 10 dB under one of 1 ms. The nearest whole number of samples, rounded up
    /// (the harder case), stands for 100 us.
    #[test]
    fn a_100_us_pulse_reads_10_db_under_a_1_ms_pulse() {
        for kind in TYPE_II {
            for fs in RATES {
                let peak = |samples: usize| {
                    let mut p = Ppm::new(fs as f32, kind);
                    let rest = (0.02 * fs) as usize;
                    (0..samples + rest).fold(0.0f64, |max, i| max.max(f64::from(p.next(if i < samples { 1.0 } else { 0.0 }))))
                };
                let got = db(peak((1e-4 * fs).ceil() as usize) / peak((1e-3 * fs).round() as usize));
                assert!(got <= -10.0, "{kind:?} at {fs} Hz: {got:.2} dB");
                assert!(got > -19.0, "{kind:?} at {fs} Hz: the pulse reads at all, {got:.2} dB");
            }
        }
    }

    /// Silence takes the reading to exactly zero: no denormals are left to decay.
    #[test]
    fn silence_ends_at_exactly_zero() {
        for kind in [PpmType::Din, PpmType::Ebu] {
            let mut p = Ppm::new(48_000.0, kind);
            p.process(&[0.5; 480]);
            let mut n = 0usize;
            while p.next(0.0) != 0.0 {
                n += 1;
                assert!(n < 48_000 * 40, "{kind:?} never reaches zero");
            }
            assert!(p.stage.iter().all(|&y| y == 0.0));
        }
    }
    fn ref_ppm_run(rate: f32, kind: PpmType, blocks: &[&[f32]], reset_after: Option<usize>) -> Vec<u32> {
        let eff = crate::rate::effective_rate(rate);
        let factor = rectifier_factor(eff);
        let detector_rate = f64::from(eff) * factor as f64;
        let (db, seconds) = kind.return_time();
        let lambda = f64::from(db) / f64::from(seconds) * std::f64::consts::LN_10 / 20.0;
        let stages = kind.stages();
        let steady: f64 = stages.iter().map(|&(w, tau)| w * settled(tau, lambda)).sum();
        let taps = if factor > 1 { interpolator(factor) } else { [[0.0; TAPS]; MAX_FACTOR] };
        let attack = stages.map(|(_, tau)| 1.0 - (-1.0 / (tau * detector_rate)).exp());
        let gain = stages.map(|(w, _)| w / steady);
        let release = (-lambda / detector_rate).exp();
        let mut history = [0.0f32; TAPS];
        let mut stage = [0.0f64; 2];
        let mut level = 0.0f32;
        let mut out = Vec::new();
        for (bi, block) in blocks.iter().enumerate() {
            if reset_after == Some(bi) {
                history = [0.0; TAPS];
                stage = [0.0; 2];
                level = 0.0;
            }
            for &raw in *block {
                let x = if raw.is_finite() { raw } else { 0.0 };
                let step = |stage: &mut [f64; 2], v: f64| {
                    for (y, a) in stage.iter_mut().zip(attack) {
                        if v > *y {
                            *y += (v - *y) * a;
                        } else {
                            *y *= release;
                            if *y < STAGE_FLOOR {
                                *y = 0.0;
                            }
                        }
                    }
                };
                if factor == 1 {
                    step(&mut stage, f64::from(x.abs()));
                } else {
                    history.copy_within(0..TAPS - 1, 1);
                    history[0] = x;
                    for phase in &taps[..factor] {
                        step(&mut stage, rectified(phase, &history));
                    }
                }
                level = crate::finite_f32(gain[0] * stage[0] + gain[1] * stage[1]);
            }
            out.push(level.to_bits());
        }
        out
    }

    #[test]
    fn fast_path_matches_scalar_reference_bit_for_bit() {
        let mut seed = 0x1234_5678u32;
        let mut next_f32 = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
        };
        let mut sig = Vec::new();
        sig.extend((0..128).map(|_| 0.0f32));
        sig.extend((0..64).map(|_| 0.5f32));
        sig.extend((0..200).map(|_| 0.0f32));
        sig.extend([f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.0, 0.0]);
        sig.extend((0..32).map(|n| if n % 3 == 0 { f32::MIN } else { f32::MAX }));
        sig.extend((0..600).map(|_| next_f32()));
        sig.extend((0..300).map(|_| 1.0e-12f32));
        sig.extend((0..100).map(|_| 0.0f32));
        let sizes = [0usize, 1, 2, 3, 4, 7, 8, 9, 15, 16, 17, 37, 64, 65, 129, 256];
        let mut blocks = Vec::new();
        let mut at = 0usize;
        for &sz in &sizes {
            if at + sz <= sig.len() {
                blocks.push(&sig[at..at + sz]);
                at += sz;
            }
        }
        blocks.push(&sig[at..]);
        for rate in [48_000.0f32, 96_000.0, 192_000.0, 384_000.0] {
            for kind in [PpmType::Ebu, PpmType::Din] {
                let mut ppm = Ppm::new(rate, kind);
                let mut got = Vec::new();
                for (bi, b) in blocks.iter().enumerate() {
                    if bi == 10 {
                        ppm.reset();
                    }
                    got.push(ppm.process(b).to_bits());
                }
                let want = ref_ppm_run(rate, kind, &blocks, Some(10));
                assert_eq!(got, want, "{rate} Hz {kind:?}");
            }
        }
    }
}
