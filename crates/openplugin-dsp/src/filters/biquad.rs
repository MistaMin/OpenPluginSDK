//! Robert Bristow-Johnson (RBJ) audio EQ cookbook biquad filter.
//!
//! For multi-band series cascades, [`Biquad::process_cascade_mono`] and
//! [`Biquad::process_cascade_stereo`] run every band and channel in its own lane,
//! with band `k` working `k` samples behind band `0` inside the block (no added
//! latency), matching [`Biquad::process_sample`] band by band bit for bit.

use std::f64::consts::PI;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
/// Response computed by [`Biquad::configure`].
///
/// `q` is the cookbook's Q for every type; `gain_db` is used by `Peaking`,
/// `LowShelf` and `HighShelf` only.
pub enum FilterType {
    /// 12 dB/octave low-pass, unity gain at DC.
    LowPass,
    /// 12 dB/octave high-pass, unity gain at Nyquist.
    HighPass,
    /// Band-pass with 0 dB peak gain at `freq`.
    BandPass,
    /// Notch at `freq`, unity gain away from it.
    Notch,
    /// Bell of `gain_db` at `freq`.
    Peaking,
    /// Shelf of `gain_db` below `freq`.
    LowShelf,
    /// Shelf of `gain_db` above `freq`.
    HighShelf,
}

/// Coefficients and state are `f64`: in `f32` a 20 to 40 Hz shelf or
/// low-pass is off by up to 1 dB at 96 and 192 kHz.
#[derive(Debug, Clone, Default)]
/// A second-order section in transposed direct form with RBJ cookbook
/// coefficients.
///
/// One instance per channel. No allocation. Non-finite parameters to
/// [`configure`](Self::configure) keep the previous coefficients.
///
/// # Example
///
/// ```
/// use openplugin_dsp::{Biquad, FilterType};
///
/// let mut lowpass = Biquad::new();
/// lowpass.configure(FilterType::LowPass, 48_000.0, 1_000.0, 0.707, 0.0);
///
/// let mut y = 0.0;
/// for _ in 0..4_800 {
///     y = lowpass.process_sample(1.0);
/// }
/// assert!((y - 1.0).abs() < 1e-3); // unity gain at DC
/// ```
pub struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

/// Magnitude at `freq` Hz of `b` over `[1, a1, a2]` running at `rate` Hz.
/// `sin^2(w/2)` in place of `cos(w)` keeps it exact at low frequencies.
pub(crate) fn magnitude(b: [f64; 3], a: [f64; 2], rate: f64, freq: f32) -> f64 {
    let w = 2.0 * PI * f64::from(freq) / rate;
    let s = (0.5 * w).sin().powi(2);
    let (p0, p1, p2) = (1.0 - s, s, 4.0 * s * (1.0 - s));
    let pw = |c: [f64; 3]| (c[0] + c[1] + c[2]).powi(2) * p0 + (c[0] - c[1] + c[2]).powi(2) * p1 - 4.0 * c[0] * c[2] * p2;
    (pw(b) / pw([1.0, a[0], a[1]])).max(0.0).sqrt()
}

/// Samples in which the slower pole of `[1, a1, a2]` decays by `db` dB.
pub(crate) fn ring_samples([a1, a2]: [f64; 2], db: f32) -> f32 {
    let square = a1 * a1 - 4.0 * a2;
    let radius = if square < 0.0 { a2.sqrt() } else { 0.5 * (a1.abs() + square.sqrt()) };
    if radius == 0.0 {
        0.0
    } else if radius < 1.0 {
        (f64::from(db.max(0.0)) / 20.0 * std::f64::consts::LN_10 / -radius.ln()) as f32
    } else {
        f32::INFINITY
    }
}

impl Biquad {
    /// A pass-through filter (`b0 = 1`) with cleared state, until
    /// [`configure`](Self::configure) is called.
    pub fn new() -> Self {
        Self { b0: 1.0, ..Default::default() }
    }

    /// Clears the filter state and keeps the coefficients.
    pub fn reset(&mut self) {
        self.x1 = 0.0;
        self.x2 = 0.0;
        self.y1 = 0.0;
        self.y2 = 0.0;
    }

    /// Computes coefficients based on RBJ formulas.
    pub fn configure(&mut self, filter_type: FilterType, sample_rate: f32, freq: f32, q: f32, gain_db: f32) {
        // A NaN or infinite parameter keeps the previous coefficients.
        if !(sample_rate.is_finite() && freq.is_finite() && q.is_finite() && gain_db.is_finite()) {
            return;
        }
        let sr = f64::from(sample_rate.max(1000.0));
        let f0 = f64::from(freq).clamp(10.0, sr * 0.499);
        let q = f64::from(q.max(0.01));
        let w0 = 2.0 * PI * f0 / sr;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        // 1 - cos(w0) without the cancellation near w0 = 0.
        let one_minus_cos = 2.0 * (0.5 * w0).sin().powi(2);
        let alpha = sin_w0 / (2.0 * q);
        let a = 10.0_f64.powf(f64::from(gain_db) / 40.0);

        let (b0, b1, b2, a0, a1, a2) = match filter_type {
            FilterType::LowPass => {
                let b1 = one_minus_cos;
                let b0 = b1 * 0.5;
                let b2 = b0;
                let a0 = 1.0 + alpha;
                let a1 = -2.0 * cos_w0;
                let a2 = 1.0 - alpha;
                (b0, b1, b2, a0, a1, a2)
            }
            FilterType::HighPass => {
                let b0 = (1.0 + cos_w0) * 0.5;
                let b1 = -(1.0 + cos_w0);
                let b2 = b0;
                let a0 = 1.0 + alpha;
                let a1 = -2.0 * cos_w0;
                let a2 = 1.0 - alpha;
                (b0, b1, b2, a0, a1, a2)
            }
            FilterType::BandPass => {
                let b0 = alpha;
                let b1 = 0.0;
                let b2 = -alpha;
                let a0 = 1.0 + alpha;
                let a1 = -2.0 * cos_w0;
                let a2 = 1.0 - alpha;
                (b0, b1, b2, a0, a1, a2)
            }
            FilterType::Notch => {
                let b0 = 1.0;
                let b1 = -2.0 * cos_w0;
                let b2 = 1.0;
                let a0 = 1.0 + alpha;
                let a1 = -2.0 * cos_w0;
                let a2 = 1.0 - alpha;
                (b0, b1, b2, a0, a1, a2)
            }
            FilterType::Peaking => {
                let b0 = 1.0 + alpha * a;
                let b1 = -2.0 * cos_w0;
                let b2 = 1.0 - alpha * a;
                let a0 = 1.0 + alpha / a;
                let a1 = -2.0 * cos_w0;
                let a2 = 1.0 - alpha / a;
                (b0, b1, b2, a0, a1, a2)
            }
            FilterType::LowShelf => {
                let a_plus = a + 1.0;
                let a_minus = a - 1.0;
                let sqrt_a_2_alpha = 2.0 * a.sqrt() * alpha;
                let b0 = a * (a_plus - a_minus * cos_w0 + sqrt_a_2_alpha);
                let b1 = 2.0 * a * (a_minus - a_plus * cos_w0);
                let b2 = a * (a_plus - a_minus * cos_w0 - sqrt_a_2_alpha);
                let a0 = a_plus + a_minus * cos_w0 + sqrt_a_2_alpha;
                let a1 = -2.0 * (a_minus + a_plus * cos_w0);
                let a2 = a_plus + a_minus * cos_w0 - sqrt_a_2_alpha;
                (b0, b1, b2, a0, a1, a2)
            }
            FilterType::HighShelf => {
                let a_plus = a + 1.0;
                let a_minus = a - 1.0;
                let sqrt_a_2_alpha = 2.0 * a.sqrt() * alpha;
                let b0 = a * (a_plus + a_minus * cos_w0 + sqrt_a_2_alpha);
                let b1 = -2.0 * a * (a_minus + a_plus * cos_w0);
                let b2 = a * (a_plus + a_minus * cos_w0 - sqrt_a_2_alpha);
                let a0 = a_plus - a_minus * cos_w0 + sqrt_a_2_alpha;
                let a1 = 2.0 * (a_minus - a_plus * cos_w0);
                let a2 = a_plus - a_minus * cos_w0 - sqrt_a_2_alpha;
                (b0, b1, b2, a0, a1, a2)
            }
        };

        let inv_a0 = 1.0 / a0;
        let c = [b0 * inv_a0, b1 * inv_a0, b2 * inv_a0, a1 * inv_a0, a2 * inv_a0];
        if !c.iter().all(|v| v.is_finite()) {
            return;
        }
        [self.b0, self.b1, self.b2, self.a1, self.a2] = c;
    }

    /// Magnitude of the configured response at `freq` Hz for a filter
    /// configured at `sample_rate`. Evaluates the coefficients, not the state.
    ///
    /// ```
    /// use openplugin_dsp::{Biquad, FilterType};
    ///
    /// let mut bell = Biquad::new();
    /// bell.configure(FilterType::Peaking, 48_000.0, 1_000.0, 1.0, 6.0);
    /// let db = 20.0 * bell.magnitude_at(48_000.0, 1_000.0).log10();
    /// assert!((db - 6.0).abs() < 1e-3);
    /// ```
    pub fn magnitude_at(&self, sample_rate: f32, freq: f32) -> f64 {
        // The rate `configure` uses.
        let rate = f64::from(sample_rate.max(1000.0));
        magnitude([self.b0, self.b1, self.b2], [self.a1, self.a2], rate, freq)
    }

    /// Samples the filter rings on until it has fallen by `db` dB, for a tail
    /// length. 0 before the filter is configured, infinite if it does not decay.
    ///
    /// An estimate from the slower pole alone. A low-pass is then `db` below its
    /// own peak to within 10 dB, but only 61 dB below for `db` = 90 near Q 0.5,
    /// where the two poles meet. Filters in series ring longer than any one of
    /// them. Leave a margin.
    pub fn ring_samples(&self, db: f32) -> f32 {
        ring_samples([self.a1, self.a2], db)
    }

    /// Filters one sample.
    ///
    /// A NaN or infinite input sample is treated as silence, so it never reaches the state.
    /// If the output still leaves the finite range, the state is cleared and 0.0 is returned,
    /// so one bad sample cannot silence the filter until the host resets it.
    #[inline]
    pub fn process_sample(&mut self, x: f32) -> f32 {
        let x = if x.is_finite() { f64::from(x) } else { 0.0 };
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2 - self.a1 * self.y1 - self.a2 * self.y2;
        if !(y as f32).is_finite() {
            self.reset();
            return 0.0;
        }
        // Denormal prevention: flush every state variable below 1e-30.
        let flush = |v: f64| if v.abs() < 1e-30 { 0.0 } else { v };
        self.x2 = self.x1;
        self.x1 = flush(x);
        self.y2 = self.y1;
        self.y1 = flush(y);
        self.y1 as f32
    }

    /// Filters one channel in place through `N` bands in series.
    ///
    /// Band `k` works `k` samples behind band `0` inside the block with no
    /// added latency, matching calling [`process_sample`](Self::process_sample)
    /// band by band bit for bit, including coefficient changes between blocks,
    /// non-finite input, overflow reset and denormal flushing.
    #[inline(always)]
    pub fn process_cascade_mono<const N: usize>(bands: [&mut Biquad; N], buf: &mut [f32]) {
        cascade_mono(bands, buf);
    }

    /// Filters two channels in place through `N` bands in series.
    ///
    /// Every band and channel runs in its own lane, with band `k` working `k`
    /// samples behind band `0` inside the block (no added latency), matching
    /// calling [`process_sample`](Self::process_sample) band by band bit for
    /// bit, including coefficient changes between blocks, non-finite input,
    /// overflow reset and denormal flushing.
    ///
    /// Processes `left_buf.len().min(right_buf.len())` frames.
    #[inline(always)]
    pub fn process_cascade_stereo<const N: usize>(left: [&mut Biquad; N], right: [&mut Biquad; N], left_buf: &mut [f32], right_buf: &mut [f32]) {
        cascade_stereo(left, right, left_buf, right_buf);
    }
}

/// Largest `f64` magnitude that narrows to a finite `f32` (just below the
/// round-to-nearest-even midpoint between `f32::MAX` and `2^128`).
const MAX_F32_F64: f64 = f64::from_bits(0x47ef_ffff_efff_ffff);

#[inline(always)]
fn clean_input(x: f32) -> f64 {
    if x.is_finite() { f64::from(x) } else { 0.0 }
}

#[inline(always)]
fn mask_true(cond: bool) -> u64 {
    0u64.wrapping_sub(cond as u64)
}

#[cold]
#[inline(never)]
fn cold() {}

#[inline(always)]
fn sel0(v: f64, mask: u64) -> f64 {
    if mask == 0 {
        cold();
        0.0
    } else {
        v
    }
}

/// Two `f64` lanes with the exact IEEE operations of `process_sample`, one
/// per channel: NEON on aarch64, SSE2 on x86_64, scalar pairs elsewhere.
#[cfg(target_arch = "aarch64")]
mod v2 {
    use std::arch::aarch64::*;

    #[derive(Clone, Copy)]
    pub struct V2(pub float64x2_t);

    impl V2 {
        #[inline(always)]
        pub fn pair(a: f64, b: f64) -> Self {
            // SAFETY: NEON is part of the aarch64 baseline and lane 1 exists in a 2-lane vector.
            unsafe { V2(vsetq_lane_f64::<1>(b, vdupq_n_f64(a))) }
        }
        #[inline(always)]
        pub fn splat(a: f64) -> Self {
            // SAFETY: NEON is part of the aarch64 baseline.
            unsafe { V2(vdupq_n_f64(a)) }
        }
        #[inline(always)]
        pub fn zero() -> Self {
            Self::splat(0.0)
        }
        #[inline(always)]
        pub fn mul(self, o: Self) -> Self {
            // SAFETY: NEON is part of the aarch64 baseline; lane-wise IEEE multiply only.
            unsafe { V2(vmulq_f64(self.0, o.0)) }
        }
        #[inline(always)]
        pub fn add(self, o: Self) -> Self {
            // SAFETY: NEON is part of the aarch64 baseline; lane-wise IEEE add only.
            unsafe { V2(vaddq_f64(self.0, o.0)) }
        }
        #[inline(always)]
        pub fn sub(self, o: Self) -> Self {
            // SAFETY: NEON is part of the aarch64 baseline; lane-wise IEEE subtract only.
            unsafe { V2(vsubq_f64(self.0, o.0)) }
        }
        #[inline(always)]
        pub fn abs(self) -> Self {
            // SAFETY: NEON is part of the aarch64 baseline; clears only the sign bits.
            unsafe { V2(vabsq_f64(self.0)) }
        }
        #[inline(always)]
        pub fn le(self, o: Self) -> Self {
            // SAFETY: NEON is part of the aarch64 baseline; ordered compare, NaN is false.
            unsafe { V2(vreinterpretq_f64_u64(vcleq_f64(self.0, o.0))) }
        }
        #[inline(always)]
        pub fn ge(self, o: Self) -> Self {
            // SAFETY: NEON is part of the aarch64 baseline; ordered compare, NaN is false.
            unsafe { V2(vreinterpretq_f64_u64(vcgeq_f64(self.0, o.0))) }
        }
        #[inline(always)]
        pub fn and(self, o: Self) -> Self {
            // SAFETY: NEON is part of the aarch64 baseline; bitwise AND of the lane bits.
            unsafe { V2(vreinterpretq_f64_u64(vandq_u64(vreinterpretq_u64_f64(self.0), vreinterpretq_u64_f64(o.0)))) }
        }
        #[inline(always)]
        pub fn all(self) -> bool {
            // SAFETY: NEON is part of the aarch64 baseline; reads the two mask lanes as integers.
            unsafe {
                let bits = vreinterpretq_u64_f64(self.0);
                (vgetq_lane_u64::<0>(bits) & vgetq_lane_u64::<1>(bits)) == u64::MAX
            }
        }
        #[inline(always)]
        pub fn to_f32(self) -> float32x2_t {
            // SAFETY: NEON is part of the aarch64 baseline; narrows each lane as Rust `as f32`.
            unsafe { vcvt_f32_f64(self.0) }
        }
        #[inline(always)]
        pub fn from_f32(a: float32x2_t) -> Self {
            // SAFETY: NEON is part of the aarch64 baseline; widens each lane exactly.
            unsafe { V2(vcvt_f64_f32(a)) }
        }
        #[inline(always)]
        pub fn f32_lanes(a: float32x2_t) -> [f32; 2] {
            // SAFETY: NEON is part of the aarch64 baseline; lanes 0 and 1 exist.
            unsafe { [vget_lane_f32::<0>(a), vget_lane_f32::<1>(a)] }
        }
        #[inline(always)]
        pub fn f64_lanes(a: Self) -> [f64; 2] {
            // SAFETY: NEON is part of the aarch64 baseline; lanes 0 and 1 exist.
            unsafe { [vgetq_lane_f64::<0>(a.0), vgetq_lane_f64::<1>(a.0)] }
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod v2 {
    use std::arch::x86_64::*;

    #[derive(Clone, Copy)]
    pub struct V2(pub __m128d);

    impl V2 {
        #[inline(always)]
        pub fn pair(a: f64, b: f64) -> Self {
            // SAFETY: SSE2 is part of the x86_64 baseline; low lane is a, high lane is b.
            unsafe { V2(_mm_set_pd(b, a)) }
        }
        #[inline(always)]
        pub fn splat(a: f64) -> Self {
            // SAFETY: SSE2 is part of the x86_64 baseline.
            unsafe { V2(_mm_set1_pd(a)) }
        }
        #[inline(always)]
        pub fn zero() -> Self {
            Self::splat(0.0)
        }
        #[inline(always)]
        pub fn mul(self, o: Self) -> Self {
            // SAFETY: SSE2 is part of the x86_64 baseline; lane-wise IEEE multiply only.
            unsafe { V2(_mm_mul_pd(self.0, o.0)) }
        }
        #[inline(always)]
        pub fn add(self, o: Self) -> Self {
            // SAFETY: SSE2 is part of the x86_64 baseline; lane-wise IEEE add only.
            unsafe { V2(_mm_add_pd(self.0, o.0)) }
        }
        #[inline(always)]
        pub fn sub(self, o: Self) -> Self {
            // SAFETY: SSE2 is part of the x86_64 baseline; lane-wise IEEE subtract only.
            unsafe { V2(_mm_sub_pd(self.0, o.0)) }
        }
        #[inline(always)]
        pub fn abs(self) -> Self {
            // SAFETY: SSE2 is part of the x86_64 baseline; clears only the sign bits.
            unsafe { V2(_mm_andnot_pd(_mm_set1_pd(-0.0), self.0)) }
        }
        #[inline(always)]
        pub fn le(self, o: Self) -> Self {
            // SAFETY: SSE2 is part of the x86_64 baseline; ordered compare, NaN is false.
            unsafe { V2(_mm_cmple_pd(self.0, o.0)) }
        }
        #[inline(always)]
        pub fn ge(self, o: Self) -> Self {
            // SAFETY: SSE2 is part of the x86_64 baseline; ordered compare, NaN is false.
            unsafe { V2(_mm_cmpge_pd(self.0, o.0)) }
        }
        #[inline(always)]
        pub fn and(self, o: Self) -> Self {
            // SAFETY: SSE2 is part of the x86_64 baseline; bitwise AND of the lane bits.
            unsafe { V2(_mm_and_pd(self.0, o.0)) }
        }
        #[inline(always)]
        pub fn all(self) -> bool {
            // SAFETY: SSE2 is part of the x86_64 baseline; reads the two mask sign bits.
            unsafe { _mm_movemask_pd(self.0) == 3 }
        }
        #[inline(always)]
        pub fn to_f32(self) -> __m128 {
            // SAFETY: SSE2 is part of the x86_64 baseline; narrows each lane as Rust `as f32`.
            unsafe { _mm_cvtpd_ps(self.0) }
        }
        #[inline(always)]
        pub fn from_f32(a: __m128) -> Self {
            // SAFETY: SSE2 is part of the x86_64 baseline; widens the low two lanes exactly.
            unsafe { V2(_mm_cvtps_pd(a)) }
        }
        #[inline(always)]
        pub fn f32_lanes(a: __m128) -> [f32; 2] {
            // SAFETY: SSE2 is part of the x86_64 baseline; reads the low two f32 lanes.
            let bits = unsafe { _mm_cvtsi128_si64(_mm_castps_si128(a)) } as u64;
            [f32::from_bits(bits as u32), f32::from_bits((bits >> 32) as u32)]
        }
        #[inline(always)]
        pub fn f64_lanes(a: Self) -> [f64; 2] {
            let mut out = [0.0; 2];
            // SAFETY: SSE2 is part of the x86_64 baseline; stores to a local [f64; 2].
            unsafe { _mm_storeu_pd(out.as_mut_ptr(), a.0) };
            out
        }
    }
}

#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
mod v2 {
    #[derive(Clone, Copy)]
    pub struct V2([f64; 2]);

    impl V2 {
        #[inline(always)]
        pub fn pair(a: f64, b: f64) -> Self {
            V2([a, b])
        }
        #[inline(always)]
        pub fn splat(a: f64) -> Self {
            V2([a, a])
        }
        #[inline(always)]
        pub fn zero() -> Self {
            Self::splat(0.0)
        }
        #[inline(always)]
        fn map(self, o: Self, f: impl Fn(f64, f64) -> f64) -> Self {
            V2([f(self.0[0], o.0[0]), f(self.0[1], o.0[1])])
        }
        #[inline(always)]
        pub fn mul(self, o: Self) -> Self {
            self.map(o, |a, b| a * b)
        }
        #[inline(always)]
        pub fn add(self, o: Self) -> Self {
            self.map(o, |a, b| a + b)
        }
        #[inline(always)]
        pub fn sub(self, o: Self) -> Self {
            self.map(o, |a, b| a - b)
        }
        #[inline(always)]
        pub fn abs(self) -> Self {
            V2([self.0[0].abs(), self.0[1].abs()])
        }
        #[inline(always)]
        pub fn le(self, o: Self) -> Self {
            V2([mask(self.0[0] <= o.0[0]), mask(self.0[1] <= o.0[1])])
        }
        #[inline(always)]
        pub fn ge(self, o: Self) -> Self {
            V2([mask(self.0[0] >= o.0[0]), mask(self.0[1] >= o.0[1])])
        }
        #[inline(always)]
        pub fn and(self, o: Self) -> Self {
            V2([f64::from_bits(self.0[0].to_bits() & o.0[0].to_bits()), f64::from_bits(self.0[1].to_bits() & o.0[1].to_bits())])
        }
        #[inline(always)]
        pub fn all(self) -> bool {
            (self.0[0].to_bits() & self.0[1].to_bits()) == u64::MAX
        }
        #[inline(always)]
        pub fn to_f32(self) -> [f32; 2] {
            [self.0[0] as f32, self.0[1] as f32]
        }
        #[inline(always)]
        pub fn from_f32(a: [f32; 2]) -> Self {
            V2([f64::from(a[0]), f64::from(a[1])])
        }
        #[inline(always)]
        pub fn f32_lanes(a: [f32; 2]) -> [f32; 2] {
            a
        }
        #[inline(always)]
        pub fn f64_lanes(a: Self) -> [f64; 2] {
            a.0
        }
    }

    #[inline(always)]
    fn mask(cond: bool) -> f64 {
        f64::from_bits(0u64.wrapping_sub(cond as u64))
    }
}

use v2::V2;

#[inline(always)]
#[allow(clippy::neg_cmp_op_on_partial_ord)] // NaN must take the reset path too.
fn over_limit(v: f64) -> bool {
    !(v <= MAX_F32_F64)
}

/// Computes once and flushes x and y on the way.
#[inline(always)]
fn fast_sample_once(b: &mut Biquad, x: f32) -> f32 {
    let v = f64::from(x);
    let ax = v.abs();
    let (x, x1) = if (1e-30..=MAX_F32_F64).contains(&ax) {
        (v, v)
    } else {
        cold();
        (if ax <= MAX_F32_F64 { v } else { 0.0 }, 0.0)
    };
    let y = b.b0 * x + b.b1 * b.x1 + b.b2 * b.x2 - b.a1 * b.y1 - b.a2 * b.y2;
    let ay = y.abs();
    if over_limit(ay) {
        cold();
        b.reset();
        return 0.0;
    }
    b.x2 = b.x1;
    b.x1 = x1;
    b.y2 = b.y1;
    b.y1 = sel0(y, mask_true(ay >= 1e-30));
    b.y1 as f32
}

/// Same maths with a direct hot-path store; faster for some band counts.
#[inline(always)]
#[allow(clippy::manual_range_contains)] // `contains` here changes LLVM's hot-path codegen.
fn fast_sample_direct(b: &mut Biquad, x: f32) -> f32 {
    let xf = f64::from(x);
    let ax = xf.abs();
    if (1e-30..=MAX_F32_F64).contains(&ax) {
        let y = b.b0 * xf + b.b1 * b.x1 + b.b2 * b.x2 - b.a1 * b.y1 - b.a2 * b.y2;
        let ay = y.abs();
        if (1e-30..=MAX_F32_F64).contains(&ay) {
            b.x2 = b.x1;
            b.x1 = xf;
            b.y2 = b.y1;
            b.y1 = y;
            return y as f32;
        }
    }
    let x = if ax <= MAX_F32_F64 { xf } else { 0.0 };
    let x1 = if ax >= 1e-30 && ax <= MAX_F32_F64 { xf } else { 0.0 };
    let y = b.b0 * x + b.b1 * b.x1 + b.b2 * b.x2 - b.a1 * b.y1 - b.a2 * b.y2;
    let ay = y.abs();
    if over_limit(ay) {
        b.reset();
        return 0.0;
    }
    b.x2 = b.x1;
    b.x1 = x1;
    b.y2 = b.y1;
    b.y1 = sel0(y, mask_true(ay >= 1e-30));
    b.y1 as f32
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn fast_sample_old(b: &mut Biquad, x: f32) -> f32 {
    if x.is_finite() {
        let xf = f64::from(x);
        let ax = xf.abs();
        if (1e-30..=MAX_F32_F64).contains(&ax) {
            let y = b.b0 * xf + b.b1 * b.x1 + b.b2 * b.x2 - b.a1 * b.y1 - b.a2 * b.y2;
            let ay = y.abs();
            if (1e-30..=MAX_F32_F64).contains(&ay) {
                b.x2 = b.x1;
                b.x1 = xf;
                b.y2 = b.y1;
                b.y1 = y;
                return y as f32;
            }
        }
    }
    b.process_sample(x)
}

#[inline(always)]
fn fast_sample<const N: usize>(b: &mut Biquad, x: f32) -> f32 {
    #[cfg(target_arch = "x86_64")]
    if N == 3 {
        return fast_sample_old(b, x);
    }
    #[cfg(target_arch = "aarch64")]
    let direct = N == 4 || N == 8;
    #[cfg(target_arch = "x86_64")]
    let direct = N == 1 || N == 2 || N == 8;
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    let direct = true;
    if direct { fast_sample_direct(b, x) } else { fast_sample_once(b, x) }
}

#[inline(always)]
fn plain_mono<const N: usize>(mut bands: [&mut Biquad; N], buf: &mut [f32]) {
    if N == 1 {
        for s in buf {
            *s = fast_sample::<N>(bands[0], *s);
        }
    } else if N == 2 {
        for s in buf {
            let y = fast_sample::<N>(bands[0], *s);
            *s = fast_sample::<N>(bands[1], y);
        }
    } else if N == 4 {
        for s in buf {
            let y = fast_sample::<N>(bands[0], *s);
            let y = fast_sample::<N>(bands[1], y);
            let y = fast_sample::<N>(bands[2], y);
            *s = fast_sample::<N>(bands[3], y);
        }
    } else if N == 8 {
        for s in buf {
            let y = fast_sample::<N>(bands[0], *s);
            let y = fast_sample::<N>(bands[1], y);
            let y = fast_sample::<N>(bands[2], y);
            let y = fast_sample::<N>(bands[3], y);
            let y = fast_sample::<N>(bands[4], y);
            let y = fast_sample::<N>(bands[5], y);
            let y = fast_sample::<N>(bands[6], y);
            *s = fast_sample::<N>(bands[7], y);
        }
    } else if N == 3 && cfg!(target_arch = "x86_64") && buf.len() == 1 {
        for s in buf {
            let mut v = *s;
            for b in &mut bands {
                v = fast_sample_once(b, v);
            }
            *s = v;
        }
    } else {
        for s in buf {
            let mut v = *s;
            for b in &mut bands {
                v = fast_sample::<N>(b, v);
            }
            *s = v;
        }
    }
}

#[inline(always)]
fn plain_stereo<const N: usize>(mut left: [&mut Biquad; N], mut right: [&mut Biquad; N], left_buf: &mut [f32], right_buf: &mut [f32]) {
    let n = left_buf.len().min(right_buf.len());
    if N == 1 {
        for s in &mut left_buf[..n] {
            *s = fast_sample::<N>(left[0], *s);
        }
        for s in &mut right_buf[..n] {
            *s = fast_sample::<N>(right[0], *s);
        }
    } else if N == 2 {
        for s in &mut left_buf[..n] {
            let y = fast_sample::<N>(left[0], *s);
            *s = fast_sample::<N>(left[1], y);
        }
        for s in &mut right_buf[..n] {
            let y = fast_sample::<N>(right[0], *s);
            *s = fast_sample::<N>(right[1], y);
        }
    } else if N == 4 {
        for s in &mut left_buf[..n] {
            let y = fast_sample::<N>(left[0], *s);
            let y = fast_sample::<N>(left[1], y);
            let y = fast_sample::<N>(left[2], y);
            *s = fast_sample::<N>(left[3], y);
        }
        for s in &mut right_buf[..n] {
            let y = fast_sample::<N>(right[0], *s);
            let y = fast_sample::<N>(right[1], y);
            let y = fast_sample::<N>(right[2], y);
            *s = fast_sample::<N>(right[3], y);
        }
    } else if N == 8 {
        for s in &mut left_buf[..n] {
            let y = fast_sample::<N>(left[0], *s);
            let y = fast_sample::<N>(left[1], y);
            let y = fast_sample::<N>(left[2], y);
            let y = fast_sample::<N>(left[3], y);
            let y = fast_sample::<N>(left[4], y);
            let y = fast_sample::<N>(left[5], y);
            let y = fast_sample::<N>(left[6], y);
            *s = fast_sample::<N>(left[7], y);
        }
        for s in &mut right_buf[..n] {
            let y = fast_sample::<N>(right[0], *s);
            let y = fast_sample::<N>(right[1], y);
            let y = fast_sample::<N>(right[2], y);
            let y = fast_sample::<N>(right[3], y);
            let y = fast_sample::<N>(right[4], y);
            let y = fast_sample::<N>(right[5], y);
            let y = fast_sample::<N>(right[6], y);
            *s = fast_sample::<N>(right[7], y);
        }
    } else if N == 3 && cfg!(target_arch = "x86_64") && n == 1 {
        for s in &mut left_buf[..n] {
            let mut v = *s;
            for b in &mut left {
                v = fast_sample_once(b, v);
            }
            *s = v;
        }
        for s in &mut right_buf[..n] {
            let mut v = *s;
            for b in &mut right {
                v = fast_sample_once(b, v);
            }
            *s = v;
        }
    } else {
        for s in &mut left_buf[..n] {
            let mut v = *s;
            for b in &mut left {
                v = fast_sample::<N>(b, v);
            }
            *s = v;
        }
        for s in &mut right_buf[..n] {
            let mut v = *s;
            for b in &mut right {
                v = fast_sample::<N>(b, v);
            }
            *s = v;
        }
    }
}

#[inline(always)]
fn use_plain_mono<const N: usize>(frames: usize) -> bool {
    if N == 1 {
        !cfg!(target_arch = "aarch64")
    } else if N == 2 {
        frames < 8
    } else if N == 3 {
        frames < if cfg!(target_arch = "aarch64") { 64 } else { 8 }
    } else if N == 4 {
        frames < 32
    } else if N == 5 || N == 8 {
        frames < if cfg!(target_arch = "aarch64") { 32 } else { 16 }
    } else {
        frames < 16
    }
}

#[inline(always)]
fn use_plain_stereo<const N: usize>(frames: usize) -> bool {
    if N == 0 {
        false
    } else if N == 1 {
        cfg!(target_arch = "aarch64") && frames < 32
    } else if N == 2 {
        cfg!(target_arch = "aarch64") && frames < 2
    } else if N == 3 {
        frames < if cfg!(target_arch = "aarch64") { 8 } else { 4 }
    } else if N == 5 {
        frames < 4
    } else {
        frames < 8
    }
}

#[inline(never)]
fn mono_silent<const N: usize>(bands: &[&mut Biquad; N], buf: &[f32]) -> bool {
    for b in bands {
        if (b.x1.to_bits() | b.x2.to_bits() | b.y1.to_bits() | b.y2.to_bits()) != 0 {
            return false;
        }
    }
    buf.iter().all(|s| s.to_bits() == 0)
}

#[inline(never)]
fn stereo_silent<const N: usize>(left: &[&mut Biquad; N], right: &[&mut Biquad; N], left_buf: &[f32], right_buf: &[f32]) -> bool {
    for k in 0..N {
        let (l, r) = (&*left[k], &*right[k]);
        if (l.x1.to_bits() | l.x2.to_bits() | l.y1.to_bits() | l.y2.to_bits() | r.x1.to_bits() | r.x2.to_bits() | r.y1.to_bits() | r.y2.to_bits()) != 0 {
            return false;
        }
    }
    left_buf.iter().all(|s| s.to_bits() == 0) && right_buf.iter().all(|s| s.to_bits() == 0)
}

struct StereoLanes<const N: usize> {
    b0: [V2; N],
    b1: [V2; N],
    b2: [V2; N],
    a1: [V2; N],
    a2: [V2; N],
    x1: [V2; N],
    x2: [V2; N],
    y1: [V2; N],
    y2: [V2; N],
    prev: [V2; N],
}

impl<const N: usize> StereoLanes<N> {
    fn new() -> Self {
        Self {
            b0: [V2::zero(); N],
            b1: [V2::zero(); N],
            b2: [V2::zero(); N],
            a1: [V2::zero(); N],
            a2: [V2::zero(); N],
            x1: [V2::zero(); N],
            x2: [V2::zero(); N],
            y1: [V2::zero(); N],
            y2: [V2::zero(); N],
            prev: [V2::zero(); N],
        }
    }

    #[inline(always)]
    fn step<const ALL: bool>(&mut self, inp: V2, t: usize, n: usize) -> V2 {
        let max = V2::splat(MAX_F32_F64);
        let tiny = V2::splat(1e-30);
        let mut out = V2::zero();
        for k in (0..N).rev() {
            let x = if k == 0 { inp } else { self.prev[k - 1] };
            // A band's output is 0 or at least 1e-30, so only the block's input needs the flush.
            let fx = if k == 0 { x.and(x.abs().ge(tiny)) } else { x };
            let px1 = self.x1[k];
            let px2 = self.x2[k];
            let py1 = self.y1[k];
            let py2 = self.y2[k];
            let y = self.b0[k].mul(x).add(self.b1[k].mul(px1)).add(self.b2[k].mul(px2)).sub(self.a1[k].mul(py1)).sub(self.a2[k].mul(py2));
            let ay = y.abs();
            let good = ay.ge(tiny).and(ay.le(max));
            let active = ALL || (t >= k && t - k < n);
            let ny1 = if good.all() {
                if active {
                    self.x2[k] = px1;
                    self.x1[k] = fx;
                    self.y2[k] = py1;
                    self.y1[k] = y;
                }
                y
            } else {
                let ok = ay.le(max);
                let fy = y.and(ay.ge(tiny));
                let nx2 = px1.and(ok);
                let nx1 = fx.and(ok);
                let ny2 = py1.and(ok);
                let ny1 = fy.and(ok);
                if active {
                    self.x2[k] = nx2;
                    self.x1[k] = nx1;
                    self.y2[k] = ny2;
                    self.y1[k] = ny1;
                }
                ny1
            };
            let o32 = ny1.to_f32();
            let next = V2::from_f32(o32);
            if k == N - 1 {
                out = next;
            } else {
                self.prev[k] = next;
            }
        }
        out
    }
}

#[inline(always)]
fn cascade_stereo<const N: usize>(left: [&mut Biquad; N], right: [&mut Biquad; N], left_buf: &mut [f32], right_buf: &mut [f32]) {
    if N == 0 {
        return;
    }
    let n = left_buf.len().min(right_buf.len());
    if n == 0 {
        return;
    }
    if left_buf[0].to_bits() == 0 && right_buf[0].to_bits() == 0 && stereo_silent(&left, &right, &left_buf[..n], &right_buf[..n]) {
        return;
    }
    if use_plain_stereo::<N>(n) {
        plain_stereo(left, right, left_buf, right_buf);
        return;
    }
    cascade_stereo_lanes(left, right, left_buf, right_buf);
}

#[inline(always)]
fn drive_stereo_lanes<const N: usize>(lanes: &mut StereoLanes<N>, left_buf: &mut [f32], right_buf: &mut [f32], n: usize) {
    let lead = N - 1;
    if n >= N {
        for t in 0..lead {
            let inp = V2::pair(clean_input(left_buf[t]), clean_input(right_buf[t]));
            lanes.step::<false>(inp, t, n);
        }
        for t in lead..n {
            let inp = V2::pair(clean_input(left_buf[t]), clean_input(right_buf[t]));
            let out = lanes.step::<true>(inp, t, n);
            let [ol, or] = V2::f32_lanes(out.to_f32());
            let oi = t - lead;
            left_buf[oi] = ol;
            right_buf[oi] = or;
        }
        for t in n..n + lead {
            let out = lanes.step::<false>(V2::zero(), t, n);
            let [ol, or] = V2::f32_lanes(out.to_f32());
            let oi = t - lead;
            left_buf[oi] = ol;
            right_buf[oi] = or;
        }
    } else {
        for t in 0..n + lead {
            let inp = if t < n { V2::pair(clean_input(left_buf[t]), clean_input(right_buf[t])) } else { V2::zero() };
            let out = lanes.step::<false>(inp, t, n);
            if t >= lead {
                let [ol, or] = V2::f32_lanes(out.to_f32());
                let oi = t - lead;
                left_buf[oi] = ol;
                right_buf[oi] = or;
            }
        }
    }
}

#[inline(never)]
fn cascade_stereo_lanes<const N: usize>(left: [&mut Biquad; N], right: [&mut Biquad; N], left_buf: &mut [f32], right_buf: &mut [f32]) {
    let n = left_buf.len().min(right_buf.len());
    let left_buf = &mut left_buf[..n];
    let right_buf = &mut right_buf[..n];
    let mut lanes = StereoLanes::<N>::new();
    for k in 0..N {
        let (bl, br) = (&*left[k], &*right[k]);
        lanes.b0[k] = V2::pair(bl.b0, br.b0);
        lanes.b1[k] = V2::pair(bl.b1, br.b1);
        lanes.b2[k] = V2::pair(bl.b2, br.b2);
        lanes.a1[k] = V2::pair(bl.a1, br.a1);
        lanes.a2[k] = V2::pair(bl.a2, br.a2);
        lanes.x1[k] = V2::pair(bl.x1, br.x1);
        lanes.x2[k] = V2::pair(bl.x2, br.x2);
        lanes.y1[k] = V2::pair(bl.y1, br.y1);
        lanes.y2[k] = V2::pair(bl.y2, br.y2);
    }
    drive_stereo_lanes(&mut lanes, left_buf, right_buf, n);
    for k in 0..N {
        let [xl1, xr1] = V2::f64_lanes(lanes.x1[k]);
        let [xl2, xr2] = V2::f64_lanes(lanes.x2[k]);
        let [yl1, yr1] = V2::f64_lanes(lanes.y1[k]);
        let [yl2, yr2] = V2::f64_lanes(lanes.y2[k]);
        left[k].x1 = xl1;
        right[k].x1 = xr1;
        left[k].x2 = xl2;
        right[k].x2 = xr2;
        left[k].y1 = yl1;
        right[k].y1 = yr1;
        left[k].y2 = yl2;
        right[k].y2 = yr2;
    }
}

struct MonoLanes<const N: usize> {
    b0: [f64; N],
    b1: [f64; N],
    b2: [f64; N],
    a1: [f64; N],
    a2: [f64; N],
    x1: [f64; N],
    x2: [f64; N],
    y1: [f64; N],
    y2: [f64; N],
    prev: [f64; N],
}

impl<const N: usize> MonoLanes<N> {
    fn new() -> Self {
        Self {
            b0: [0.0; N],
            b1: [0.0; N],
            b2: [0.0; N],
            a1: [0.0; N],
            a2: [0.0; N],
            x1: [0.0; N],
            x2: [0.0; N],
            y1: [0.0; N],
            y2: [0.0; N],
            prev: [0.0; N],
        }
    }

    #[inline(always)]
    fn step<const ALL: bool>(&mut self, inp: f64, t: usize, n: usize) -> f32 {
        let mut out = 0.0;
        for k in (0..N).rev() {
            let x = if k == 0 { inp } else { self.prev[k - 1] };
            let px1 = self.x1[k];
            let px2 = self.x2[k];
            let py1 = self.y1[k];
            let py2 = self.y2[k];
            let y = self.b0[k] * x + self.b1[k] * px1 + self.b2[k] * px2 - self.a1[k] * py1 - self.a2[k] * py2;
            let ay = y.abs();
            let ok = mask_true(ay <= MAX_F32_F64);
            // Keeping exact +0.0 out of the flush branch avoids mispredicts on
            // dithered zeros for the 2-band cascade; -0.0 still takes the flush.
            let fx = if cfg!(target_arch = "aarch64") && N == 2 {
                sel0(x, mask_true(x.abs() >= 1e-30 || x.to_bits() == 0))
            } else {
                sel0(x, mask_true(x.abs() >= 1e-30))
            };
            let fy = sel0(y, mask_true(ay >= 1e-30));
            let nx2 = sel0(px1, ok);
            let nx1 = sel0(fx, ok);
            let ny2 = sel0(py1, ok);
            let ny1 = sel0(fy, ok);
            if ALL || (t >= k && t - k < n) {
                self.x2[k] = nx2;
                self.x1[k] = nx1;
                self.y2[k] = ny2;
                self.y1[k] = ny1;
            }
            if k == N - 1 {
                out = ny1 as f32;
            } else {
                self.prev[k] = f64::from(ny1 as f32);
            }
        }
        out
    }
}

#[inline(always)]
fn cascade_mono<const N: usize>(bands: [&mut Biquad; N], buf: &mut [f32]) {
    if N == 0 {
        return;
    }
    let n = buf.len();
    if n == 0 {
        return;
    }
    if buf[0].to_bits() == 0 && mono_silent(&bands, buf) {
        return;
    }
    if use_plain_mono::<N>(n) {
        plain_mono(bands, buf);
        return;
    }
    cascade_mono_lanes(bands, buf);
}

#[inline(never)]
fn cascade_mono_lanes<const N: usize>(bands: [&mut Biquad; N], buf: &mut [f32]) {
    let n = buf.len();
    let buf = &mut buf[..n];
    let mut lanes = MonoLanes::<N>::new();
    for (k, b) in bands.iter().enumerate() {
        lanes.b0[k] = b.b0;
        lanes.b1[k] = b.b1;
        lanes.b2[k] = b.b2;
        lanes.a1[k] = b.a1;
        lanes.a2[k] = b.a2;
        lanes.x1[k] = b.x1;
        lanes.x2[k] = b.x2;
        lanes.y1[k] = b.y1;
        lanes.y2[k] = b.y2;
    }
    let lead = N - 1;
    if n >= N {
        for (t, &sample) in buf.iter().take(lead).enumerate() {
            lanes.step::<false>(clean_input(sample), t, n);
        }
        for t in lead..n {
            let out = lanes.step::<true>(clean_input(buf[t]), t, n);
            buf[t - lead] = out;
        }
        for t in n..n + lead {
            let out = lanes.step::<false>(0.0, t, n);
            buf[t - lead] = out;
        }
    } else {
        for t in 0..n + lead {
            let inp = if t < n { clean_input(buf[t]) } else { 0.0 };
            let out = lanes.step::<false>(inp, t, n);
            if t >= lead {
                buf[t - lead] = out;
            }
        }
    }
    for (k, b) in bands.into_iter().enumerate() {
        b.x1 = lanes.x1[k];
        b.x2 = lanes.x2[k];
        b.y1 = lanes.y1[k];
        b.y2 = lanes.y2[k];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn configured() -> Biquad {
        let mut b = Biquad::new();
        b.configure(FilterType::LowPass, 48000.0, 1000.0, 0.707, 0.0);
        b
    }

    #[test]
    fn non_finite_parameters_keep_previous_coefficients() {
        let good = configured();
        for (sr, f, q, g) in [
            (f32::NAN, 1000.0, 0.7, 0.0),
            (48000.0, f32::NAN, 0.7, 0.0),
            (48000.0, f32::INFINITY, 0.7, 0.0),
            (48000.0, 1000.0, f32::NEG_INFINITY, 0.0),
            (48000.0, 1000.0, 0.7, f32::NAN),
            (f32::INFINITY, 1000.0, 0.7, 6.0),
        ] {
            let mut b = good.clone();
            b.configure(FilterType::Peaking, sr, f, q, g);
            assert_eq!((b.b0, b.b1, b.b2, b.a1, b.a2), (good.b0, good.b1, good.b2, good.a1, good.a2));
        }
    }

    #[test]
    fn extreme_finite_gain_never_installs_non_finite_coefficients() {
        let mut b = configured();
        b.configure(FilterType::LowShelf, 48000.0, 100.0, 0.7, 1.0e30);
        for v in [b.b0, b.b1, b.b2, b.a1, b.a2] {
            assert!(v.is_finite());
        }
    }

    #[test]
    fn tiny_state_is_flushed_for_x_and_y() {
        let mut b = configured();
        b.process_sample(1e-31);
        assert_eq!(b.x1, 0.0);
        assert_eq!(b.y1, 0.0);
        b.process_sample(0.0);
        assert_eq!((b.x1, b.x2, b.y1, b.y2), (0.0, 0.0, 0.0, 0.0));
    }

    /// Steady-state DC gain in dB, from the coefficients.
    fn dc_db(b: &Biquad) -> f64 {
        20.0 * ((b.b0 + b.b1 + b.b2) / (1.0 + b.a1 + b.a2)).abs().log10()
    }

    #[test]
    fn low_frequency_shelves_and_low_pass_hold_their_dc_gain_at_high_rates() {
        // Measured with f32 coefficients: +6.93, -11.01 and +1.18 dB.
        for (kind, rate, freq, gain, want) in [
            (FilterType::LowShelf, 192_000.0, 40.0, 6.0, 6.0),
            (FilterType::LowShelf, 48_000.0, 30.0, -12.0, -12.0),
            (FilterType::LowShelf, 192_000.0, 30.0, -12.0, -12.0),
            (FilterType::LowPass, 192_000.0, 20.0, 0.0, 0.0),
            (FilterType::LowPass, 96_000.0, 20.0, 0.0, 0.0),
            (FilterType::Peaking, 192_000.0, 30.0, 6.0, 0.0),
        ] {
            let mut b = Biquad::new();
            b.configure(kind, rate, freq, 0.707, gain);
            let got = dc_db(&b);
            assert!((got - want).abs() < 0.01, "{kind:?} {freq} Hz at {rate}: {got} dB");
            // And through the audio path: a long run of 1.0 settles there.
            let mut y = 0.0;
            for _ in 0..(rate as usize * 2) {
                y = b.process_sample(1.0);
            }
            let audio = 20.0 * f64::from(y).abs().log10();
            assert!((audio - want).abs() < 0.01, "{kind:?} {freq} Hz at {rate}: {audio} dB");
        }
    }

    #[test]
    fn magnitude_at_is_what_a_sine_gets() {
        for (kind, rate, hz) in [
            (FilterType::LowPass, 48_000.0f32, 5_000.0f32),
            (FilterType::Peaking, 44_100.0, 1_000.0),
            (FilterType::HighShelf, 96_000.0, 15_000.0),
            (FilterType::LowShelf, 192_000.0, 40.0),
        ] {
            let mut b = Biquad::new();
            b.configure(kind, rate, 1_000.0, 2.0, -9.0);
            let mut power = 0.0;
            // One second to settle, one second (whole cycles) to measure.
            for n in 0..2 * rate as usize {
                let y = b.process_sample((2.0 * PI * f64::from(hz) * n as f64 / f64::from(rate)).sin() as f32);
                if n >= rate as usize {
                    power += f64::from(y).powi(2);
                }
            }
            let measured = 10.0 * (2.0 * power / f64::from(rate)).log10();
            let got = 20.0 * b.magnitude_at(rate, hz).log10();
            assert!((got - measured).abs() < 0.01, "{kind:?} at {rate}, {hz} Hz: {got} dB, measured {measured} dB");
        }
        assert_eq!(Biquad::new().magnitude_at(48_000.0, 1_000.0), 1.0);
    }

    #[test]
    fn ring_time_is_the_decay_of_the_slower_pole() {
        for (hz, q, samples, below) in [
            (1_000.0f32, 10.0f32, 1_588.0f32, 80.0f64),
            (100.0, 0.707, 1_119.0, 80.0),
            (20.0, 0.3, 11_874.0, 80.0),
            (100.0, 0.5, 792.0, 60.0), // both poles in one place
        ] {
            let mut b = Biquad::new();
            b.configure(FilterType::LowPass, 48_000.0, hz, q, 0.0);
            let ring = b.ring_samples(90.0);
            assert!((ring / samples - 1.0).abs() < 0.01, "{hz} Hz Q {q}: {ring} samples");
            let impulse: Vec<f64> = (0..4 * ring as usize).map(|n| f64::from(b.process_sample(if n == 0 { 1.0 } else { 0.0 })).abs()).collect();
            let peak = |part: &[f64]| part.iter().copied().fold(0.0, f64::max);
            let left = 20.0 * (peak(&impulse[ring.ceil() as usize..]) / peak(&impulse)).log10();
            assert!(left <= -below, "{hz} Hz Q {q}: {left} dB after {ring} samples");
        }
        assert_eq!(Biquad::new().ring_samples(90.0), 0.0);
        assert_eq!(Biquad::new().ring_samples(f32::INFINITY), 0.0);
        assert_eq!(configured().ring_samples(f32::NAN), 0.0);
        let mut endless = Biquad::new();
        endless.configure(FilterType::LowPass, 48_000.0, 1_000.0, f32::MAX, 0.0);
        assert_eq!(endless.ring_samples(90.0), f32::INFINITY);
    }

    #[test]
    fn decaying_tail_reaches_exact_zero() {
        let mut b = configured();
        b.process_sample(1.0);
        let mut last = 1.0;
        for _ in 0..200_000 {
            last = b.process_sample(0.0);
            if last == 0.0 {
                break;
            }
        }
        assert_eq!(last, 0.0);
    }

    #[test]
    fn max_f32_f64_matches_narrowing_cast() {
        let base = MAX_F32_F64.to_bits();
        for b in (base - 4096)..=(base + 4096) {
            let x = f64::from_bits(b);
            assert_eq!(x.abs() <= MAX_F32_F64, (x as f32).is_finite());
            assert_eq!((-x).abs() <= MAX_F32_F64, ((-x) as f32).is_finite());
        }
        for x in [0.0, -0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY, f64::MAX, f64::MIN] {
            assert_eq!(x.abs() <= MAX_F32_F64, (x as f32).is_finite());
        }
    }

    fn make_band(idx: usize, rate: f32, shift: f32) -> Biquad {
        let kinds = [
            FilterType::LowPass,
            FilterType::HighPass,
            FilterType::BandPass,
            FilterType::Notch,
            FilterType::Peaking,
            FilterType::LowShelf,
            FilterType::HighShelf,
        ];
        let mut b = Biquad::new();
        let freq = 40.0 * (1.8_f32.powi(idx as i32)) * (1.0 + 0.1 * shift);
        let q = 0.4 + 0.7 * ((idx * 3) % 7) as f32;
        let gain = -15.0 + 5.0 * ((idx * 2 + 1) % 7) as f32 + shift;
        b.configure(kinds[idx % kinds.len()], rate, freq, q, gain);
        b
    }

    fn sample_stream(len: usize, seed: u64) -> Vec<f32> {
        let mut s = seed.max(1);
        let mut next = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            ((s >> 40) as f32 / (1u32 << 24) as f32) * 2.0 - 1.0
        };
        (0..len)
            .map(|i| match i % 29 {
                0 => f32::NAN,
                1 => f32::INFINITY,
                2 => f32::NEG_INFINITY,
                3 => -0.0,
                4 => 1e-31,
                5 => 1e-30,
                6 => -1e-30,
                7 => 1e-29,
                8 => f32::from_bits(1),
                9 => 1e38,
                10 => 0.0,
                _ => next() * if i % 11 == 0 { 1e-25 } else { 1.0 },
            })
            .collect()
    }

    fn assert_same_state(a: &Biquad, b: &Biquad) {
        assert_eq!(a.x1.to_bits(), b.x1.to_bits());
        assert_eq!(a.x2.to_bits(), b.x2.to_bits());
        assert_eq!(a.y1.to_bits(), b.y1.to_bits());
        assert_eq!(a.y2.to_bits(), b.y2.to_bits());
    }

    fn check_cascade<const N: usize>() {
        for rate in [44_100.0_f32, 48_000.0, 96_000.0] {
            let mut ref_l: [Biquad; N] = std::array::from_fn(|k| make_band(k, rate, 0.0));
            let mut ref_r: [Biquad; N] = std::array::from_fn(|k| make_band(k + 3, rate, 1.5));
            let mut blk_l = ref_l.clone();
            let mut blk_r = ref_r.clone();
            let mut ref_m = ref_l.clone();
            let mut blk_m = ref_l.clone();

            for (blk_i, len) in [0usize, 1, 2, 3, 7, 8, 9, 15, 32, 64, 512, 513].into_iter().enumerate() {
                if blk_i == 4 {
                    for b in &mut ref_l {
                        b.reset();
                    }
                    for b in &mut ref_r {
                        b.reset();
                    }
                    for b in &mut blk_l {
                        b.reset();
                    }
                    for b in &mut blk_r {
                        b.reset();
                    }
                    for b in &mut ref_m {
                        b.reset();
                    }
                    for b in &mut blk_m {
                        b.reset();
                    }
                } else if blk_i == 7 || blk_i == 10 {
                    let shift = blk_i as f32;
                    for k in 0..N {
                        let nb_l = make_band(k + blk_i, rate, shift);
                        let nb_r = make_band(k + blk_i + 2, rate, -shift);
                        for dst in [&mut ref_l[k], &mut blk_l[k], &mut ref_m[k], &mut blk_m[k]] {
                            [dst.b0, dst.b1, dst.b2, dst.a1, dst.a2] = [nb_l.b0, nb_l.b1, nb_l.b2, nb_l.a1, nb_l.a2];
                        }
                        for dst in [&mut ref_r[k], &mut blk_r[k]] {
                            [dst.b0, dst.b1, dst.b2, dst.a1, dst.a2] = [nb_r.b0, nb_r.b1, nb_r.b2, nb_r.a1, nb_r.a2];
                        }
                    }
                }
                let mut l_ref = sample_stream(len, 1 + blk_i as u64 * 17 + N as u64);
                let mut r_ref = sample_stream(len, 99 + blk_i as u64 * 31 + N as u64);
                let mut m_ref = l_ref.clone();
                let mut l_blk = l_ref.clone();
                let mut r_blk = r_ref.clone();
                let mut m_blk = m_ref.clone();

                // Reference: band by band with process_sample.
                for s in &mut l_ref {
                    for b in &mut ref_l {
                        *s = b.process_sample(*s);
                    }
                }
                for s in &mut r_ref {
                    for b in &mut ref_r {
                        *s = b.process_sample(*s);
                    }
                }
                for s in &mut m_ref {
                    for b in &mut ref_m {
                        *s = b.process_sample(*s);
                    }
                }

                Biquad::process_cascade_stereo(blk_l.each_mut(), blk_r.each_mut(), &mut l_blk, &mut r_blk);
                Biquad::process_cascade_mono(blk_m.each_mut(), &mut m_blk);

                for i in 0..len {
                    assert_eq!(l_blk[i].to_bits(), l_ref[i].to_bits(), "N={N} rate={rate} blk={blk_i} L[{i}]");
                    assert_eq!(r_blk[i].to_bits(), r_ref[i].to_bits(), "N={N} rate={rate} blk={blk_i} R[{i}]");
                    assert_eq!(m_blk[i].to_bits(), m_ref[i].to_bits(), "N={N} rate={rate} blk={blk_i} M[{i}]");
                }
                for k in 0..N {
                    assert_same_state(&blk_l[k], &ref_l[k]);
                    assert_same_state(&blk_r[k], &ref_r[k]);
                    assert_same_state(&blk_m[k], &ref_m[k]);
                }
            }
        }
    }

    #[test]
    fn cascade_matches_process_sample_bit_for_bit() {
        check_cascade::<0>();
        check_cascade::<1>();
        check_cascade::<2>();
        check_cascade::<3>();
        check_cascade::<4>();
        check_cascade::<8>();
    }

    #[test]
    fn cascade_stereo_stops_at_shorter_buffer() {
        let mut ref_l = [make_band(0, 48_000.0, 0.0), make_band(1, 48_000.0, 0.0)];
        let mut ref_r = [make_band(2, 48_000.0, 0.5), make_band(3, 48_000.0, 0.5)];
        let mut blk_l = ref_l.clone();
        let mut blk_r = ref_r.clone();
        let mut l = vec![0.1, -0.2, 0.3, -0.4, 0.5];
        let mut r = vec![0.2, 0.4, -0.1];
        let mut l_ref = l[..3].to_vec();
        let mut r_ref = r.clone();
        for s in &mut l_ref {
            for b in &mut ref_l {
                *s = b.process_sample(*s);
            }
        }
        for s in &mut r_ref {
            for b in &mut ref_r {
                *s = b.process_sample(*s);
            }
        }
        Biquad::process_cascade_stereo(blk_l.each_mut(), blk_r.each_mut(), &mut l, &mut r);
        assert_eq!(&l[..3], &l_ref[..]);
        assert_eq!(&l[3..], &[-0.4, 0.5]);
        assert_eq!(r, r_ref);
    }

    #[test]
    fn cascade_resets_only_the_overflowing_lane() {
        let mut ref_l = [Biquad::new(), Biquad::new()];
        let mut ref_r = [Biquad::new(), Biquad::new()];
        for b in ref_l.iter_mut().chain(ref_r.iter_mut()) {
            b.configure(FilterType::LowShelf, 48_000.0, 100.0, 0.707, 12.0);
        }
        let mut blk_l = ref_l.clone();
        let mut blk_r = ref_r.clone();
        let mut l_ref = vec![1e38, 0.2, 0.3, -0.1, 0.05];
        let mut r_ref = vec![0.1, 0.2, 0.3, -0.1, 0.05];
        let mut l_blk = l_ref.clone();
        let mut r_blk = r_ref.clone();
        for s in &mut l_ref {
            for b in &mut ref_l {
                *s = b.process_sample(*s);
            }
        }
        for s in &mut r_ref {
            for b in &mut ref_r {
                *s = b.process_sample(*s);
            }
        }
        Biquad::process_cascade_stereo(blk_l.each_mut(), blk_r.each_mut(), &mut l_blk, &mut r_blk);
        for i in 0..l_ref.len() {
            assert_eq!(l_blk[i].to_bits(), l_ref[i].to_bits());
            assert_eq!(r_blk[i].to_bits(), r_ref[i].to_bits());
        }
        for k in 0..2 {
            assert_same_state(&blk_l[k], &ref_l[k]);
            assert_same_state(&blk_r[k], &ref_r[k]);
        }
    }

    fn check_edge_case<const N: usize>(len: usize) {
        let mut ref_l: [Biquad; N] = std::array::from_fn(|k| make_band(k, 48_000.0, 0.0));
        let mut ref_r: [Biquad; N] = std::array::from_fn(|k| make_band(k + 2, 48_000.0, 0.4));
        let mut ref_m = ref_l.clone();
        let mut blk_l = ref_l.clone();
        let mut blk_r = ref_r.clone();
        let mut blk_m = ref_m.clone();
        let mut l: Vec<f32> = (0..len).map(|i| 0.2 * (i as f32 * 0.37).sin()).collect();
        let r: Vec<f32> = (0..len).map(|i| 0.15 * (i as f32 * 0.51).cos()).collect();
        if len >= 8 {
            let mid = len / 2;
            for (j, v) in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.0, 1e-31, f32::from_bits(1), 1e38].into_iter().enumerate() {
                l[(mid + j) % len] = v;
            }
        }
        let mut l_ref = l.clone();
        let mut r_ref = r.clone();
        let mut m_ref = l.clone();
        let mut l_blk = l.clone();
        let mut r_blk = r.clone();
        let mut m_blk = l;
        for s in &mut l_ref {
            for b in &mut ref_l {
                *s = b.process_sample(*s);
            }
        }
        for s in &mut r_ref {
            for b in &mut ref_r {
                *s = b.process_sample(*s);
            }
        }
        for s in &mut m_ref {
            for b in &mut ref_m {
                *s = b.process_sample(*s);
            }
        }
        Biquad::process_cascade_stereo(blk_l.each_mut(), blk_r.each_mut(), &mut l_blk, &mut r_blk);
        Biquad::process_cascade_mono(blk_m.each_mut(), &mut m_blk);
        for i in 0..len {
            assert_eq!(l_blk[i].to_bits(), l_ref[i].to_bits(), "L N={N} len={len} i={i}");
            assert_eq!(r_blk[i].to_bits(), r_ref[i].to_bits(), "R N={N} len={len} i={i}");
            assert_eq!(m_blk[i].to_bits(), m_ref[i].to_bits(), "M N={N} len={len} i={i}");
        }
        for k in 0..N {
            assert_same_state(&blk_l[k], &ref_l[k]);
            assert_same_state(&blk_r[k], &ref_r[k]);
            assert_same_state(&blk_m[k], &ref_m[k]);
        }
    }

    #[test]
    fn cascade_branches_match_process_sample_at_edges() {
        for &len in &[1, 2, 7, 8, 16, 32, 64] {
            check_edge_case::<1>(len);
            check_edge_case::<2>(len);
            check_edge_case::<4>(len);
            check_edge_case::<8>(len);
        }
    }

    #[test]
    fn cascade_fast_path_matches_at_overflow_limit() {
        let variants: [fn(&mut Biquad, f32) -> f32; 2] = [fast_sample_once, fast_sample_direct];
        for (vi, variant) in variants.into_iter().enumerate() {
            for bits in [MAX_F32_F64.to_bits(), MAX_F32_F64.to_bits() + 1, MAX_F32_F64.to_bits() | (1 << 63)] {
                let mut b = Biquad::new();
                b.b0 = f64::from_bits(bits);
                b.x1 = 1e-31;
                b.y2 = 1e-31;
                let mut ref_b = b.clone();
                for x in [1.0f32, -1.0, 0.5, 1e-31, 1e-30, -0.0, 0.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                    let got = variant(&mut b, x);
                    let want = ref_b.process_sample(x);
                    assert_eq!(got.to_bits(), want.to_bits(), "variant {vi} bits {bits:#x} x {x}");
                    assert_same_state(&b, &ref_b);
                }
                // A coefficient that cancels to a tiny output exercises y flushing
                // while x is still stored without flushing.
                let mut cancel = Biquad::new();
                cancel.b0 = 1.0;
                cancel.b1 = -1.0;
                cancel.x1 = 0.5;
                let mut ref_cancel = cancel.clone();
                for x in [0.5f32, 0.25, 0.0, -0.5] {
                    let got = variant(&mut cancel, x);
                    let want = ref_cancel.process_sample(x);
                    assert_eq!(got.to_bits(), want.to_bits(), "cancel variant {vi} x {x}");
                    assert_same_state(&cancel, &ref_cancel);
                }
            }
        }
    }

    #[test]
    fn cascade_lanes_masked_input_matches_process_sample() {
        for &len in &[64usize, 128] {
            let mut ref_l: [Biquad; 8] = std::array::from_fn(|k| make_band(k, 48_000.0, 0.0));
            let mut ref_r: [Biquad; 8] = std::array::from_fn(|k| make_band(k + 3, 48_000.0, 0.5));
            let mut ref_m = ref_l.clone();
            // Ring the state so output stays in the fast branch while input is 0.
            for b in ref_l.iter_mut().chain(ref_r.iter_mut()).chain(ref_m.iter_mut()) {
                for i in 0..16 {
                    let _ = b.process_sample(0.25 * ((i as f32) * 0.7).sin());
                }
            }
            let mut blk_l = ref_l.clone();
            let mut blk_r = ref_r.clone();
            let mut blk_m = ref_m.clone();
            let left: Vec<f32> = (0..len).map(|i| 0.2 * ((i as f32) * 0.31).sin()).collect();
            let mut right: Vec<f32> = (0..len)
                .map(|i| match i % 7 {
                    0 => 0.0,
                    1 => -0.0,
                    2 => 1e-31,
                    3 => f32::NAN,
                    4 => f32::INFINITY,
                    5 => -1e-30,
                    _ => 0.15 * ((i as f32) * 0.43).cos(),
                })
                .collect();
            let mut left_ref = left.clone();
            let mut right_ref = right.clone();
            let mut left_blk = left.clone();
            let mut right_blk = right.clone();
            let mut mono_ref = left.clone();
            let mut mono_blk = left.clone();
            for s in &mut left_ref {
                for b in &mut ref_l {
                    *s = b.process_sample(*s);
                }
            }
            for s in &mut right_ref {
                for b in &mut ref_r {
                    *s = b.process_sample(*s);
                }
            }
            for s in &mut mono_ref {
                for b in &mut ref_m {
                    *s = b.process_sample(*s);
                }
            }
            Biquad::process_cascade_stereo(blk_l.each_mut(), blk_r.each_mut(), &mut left_blk, &mut right_blk);
            Biquad::process_cascade_mono(blk_m.each_mut(), &mut mono_blk);
            for i in 0..len {
                assert_eq!(left_blk[i].to_bits(), left_ref[i].to_bits(), "lanes L len={len} i={i}");
                assert_eq!(right_blk[i].to_bits(), right_ref[i].to_bits(), "lanes R len={len} i={i}");
                assert_eq!(mono_blk[i].to_bits(), mono_ref[i].to_bits(), "lanes M len={len} i={i}");
            }
            for k in 0..8 {
                assert_same_state(&blk_l[k], &ref_l[k]);
                assert_same_state(&blk_r[k], &ref_r[k]);
                assert_same_state(&blk_m[k], &ref_m[k]);
            }
            // One silent channel: left rings in the fast branch, right stays zero.
            let mut ref_l2: [Biquad; 8] = std::array::from_fn(|k| make_band(k, 48_000.0, 0.0));
            let mut ref_r2: [Biquad; 8] = std::array::from_fn(|k| make_band(k + 3, 48_000.0, 0.5));
            for b in ref_l2.iter_mut().chain(ref_r2.iter_mut()) {
                for i in 0..16 {
                    let _ = b.process_sample(0.25 * ((i as f32) * 0.7).sin());
                }
            }
            let mut blk_l2 = ref_l2.clone();
            let mut blk_r2 = ref_r2.clone();
            let mut left2: Vec<f32> = (0..len).map(|i| 0.2 * ((i as f32) * 0.31).sin()).collect();
            right.fill(0.0);
            let mut right2 = right.clone();
            let mut left_ref2 = left2.clone();
            let mut right_ref2 = right2.clone();
            for s in &mut left_ref2 {
                for b in &mut ref_l2 {
                    *s = b.process_sample(*s);
                }
            }
            for s in &mut right_ref2 {
                for b in &mut ref_r2 {
                    *s = b.process_sample(*s);
                }
            }
            Biquad::process_cascade_stereo(blk_l2.each_mut(), blk_r2.each_mut(), &mut left2, &mut right2);
            for i in 0..len {
                assert_eq!(left2[i].to_bits(), left_ref2[i].to_bits(), "silent R L len={len} i={i}");
                assert_eq!(right2[i].to_bits(), right_ref2[i].to_bits(), "silent R R len={len} i={i}");
            }
            for k in 0..8 {
                assert_same_state(&blk_l2[k], &ref_l2[k]);
                assert_same_state(&blk_r2[k], &ref_r2[k]);
            }
        }
    }

    #[test]
    fn cascade_silence_zero_route_matches_process_sample() {
        for &len in &[1usize, 2, 8, 16, 64] {
            let mut ref_bands = [make_band(0, 48_000.0, 0.0), make_band(1, 48_000.0, 0.0)];
            let mut bands = ref_bands.clone();
            let mut buf = vec![0.0f32; len];
            let mut ref_buf = buf.clone();
            Biquad::process_cascade_mono(bands.each_mut(), &mut buf);
            for s in &mut ref_buf {
                for b in &mut ref_bands {
                    *s = b.process_sample(*s);
                }
            }
            for i in 0..len {
                assert_eq!(buf[i].to_bits(), ref_buf[i].to_bits());
            }
            for k in 0..2 {
                assert_same_state(&bands[k], &ref_bands[k]);
            }
            // A non-zero state or a -0.0 input must not take the zero route.
            for b in bands.iter_mut().chain(ref_bands.iter_mut()) {
                b.process_sample(0.5);
            }
            let mut buf: Vec<f32> = (0..len).map(|i| if i == len / 2 { -0.0 } else { 0.0 }).collect();
            let mut ref_buf = buf.clone();
            Biquad::process_cascade_mono(bands.each_mut(), &mut buf);
            for s in &mut ref_buf {
                for b in &mut ref_bands {
                    *s = b.process_sample(*s);
                }
            }
            for i in 0..len {
                assert_eq!(buf[i].to_bits(), ref_buf[i].to_bits());
            }
            for k in 0..2 {
                assert_same_state(&bands[k], &ref_bands[k]);
            }
        }
    }
}
