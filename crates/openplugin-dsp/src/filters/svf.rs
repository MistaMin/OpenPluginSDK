//! Topology-preserving-transform (TPT) state-variable filter.
//!
//! The structure is the zero-delay-feedback trapezoidal-integrator SVF of
//! Vadim Zavalishin, "The Art of VA Filter Design" (Native Instruments, 2012,
//! rev. 2.1+), chapter 4, in the state/coefficient arrangement of Andrew Simper,
//! "Linear Trapezoidal Integrated State Variable Filter with Low Noise
//! Optimisation" (Cytomic technical paper, 2013). The equations here were
//! re-derived from those papers; no third-party code was consulted.
//!
//! Two integrators hold the state (`ic1eq`, `ic2eq`). With `g = tan(pi f / fs)`
//! and `k = 1 / Q`:
//!
//! ```text
//! a1 = 1 / (1 + g (g + k)),  a2 = g a1,  a3 = g a2
//! v3 = x - ic2;  v1 = a1 ic1 + a2 v3;  v2 = ic2 + a2 ic1 + a3 v3
//! ic1 = 2 v1 - ic1;  ic2 = 2 v2 - ic2
//! y = m0 x + m1 v1 + m2 v2
//! ```
//!
//! `v1` is the band-pass (peak gain `1 / k`) and `v2` the low-pass; the
//! high-pass is `x - k v1 - v2`. The modes differ only in the mix `m0, m1, m2`
//! (and for the shelves in `g`). The filter is the bilinear transform of the
//! analog prototype, pre-warped so the analog frequency `f` lands exactly on the
//! digital `f`; its magnitude at digital frequency `w` therefore equals the
//! analog prototype at `tan(w/2) / g`. It cramps toward Nyquist like the RBJ
//! biquad (use [`crate::MatchedBiquad`] when that matters).
//!
//! Unlike a direct-form biquad, the coefficients may change on every sample:
//! the state variables are the integrator outputs (energy-like quantities), so
//! a jump in cutoff or Q does not inject the transient a direct-form state does
//! and the filter stays stable for any `g > 0`, `k > 0`.
//!
//! # Real-time and error behaviour
//!
//! No allocation. The state is `f64`. A non-finite input sample is treated as
//! `0.0` (so NaN or infinity never reaches the state); a result outside the
//! `f32` range (only possible from absurdly large finite input) resets the
//! state and outputs `0.0`. State and output below `1e-30` are flushed to zero
//! (denormal protection). [`Svf::configure`] ignores a call whose frequency, Q
//! or gain is NaN or infinite and keeps the previous coefficients.

use crate::rate::effective_rate;
use std::f64::consts::PI;

/// Magnitudes below this are flushed to zero (about -600 dB).
pub(crate) const FLUSH: f64 = 1e-30;

#[inline]
pub(crate) fn flush(v: f64) -> f64 {
    if v.abs() < FLUSH {
        0.0
    } else {
        v
    }
}

#[inline]
pub(crate) fn sanitize_in(x: f32) -> f64 {
    if x.is_finite() {
        f64::from(x)
    } else {
        0.0
    }
}

/// `Some(y as f32)` when `y` is finite and fits in an `f32`.
#[inline]
pub(crate) fn finite_out(y: f64) -> Option<f32> {
    let y = flush(y);
    if y.abs() <= f64::from(f32::MAX) {
        Some(y as f32)
    } else {
        None
    }
}

/// Two `f64` lanes of one SVF step. Each operation is the IEEE one of
/// [`Svf::step`] on its own lane, in the same order; there is no fused
/// multiply-add and no reordered sum, so the bits are the scalar ones.
/// aarch64 uses NEON and x86_64 SSE2; every other target runs two plain
/// `f64`s.
pub(crate) trait Lane: Copy {
    /// Two `f32` lanes, the width an SVF hands to the next section.
    type F32: Copy;
    fn splat(a: f64) -> Self;
    fn two(a: f64, b: f64) -> Self;
    fn load(s: &[f64], i: usize) -> Self;
    fn store(self, s: &mut [f64], i: usize);
    fn load_f32(s: &[f32], i: usize) -> Self;
    fn store_f32(v: Self::F32, s: &mut [f32], i: usize);
    fn from_f32(v: Self::F32) -> Self;
    fn to_f32(self) -> Self::F32;
    fn add(self, b: Self) -> Self;
    fn sub(self, b: Self) -> Self;
    fn mul(self, b: Self) -> Self;
    fn abs(self) -> Self;
    fn le(self, b: Self) -> Self;
    fn lt(self, b: Self) -> Self;
    fn select(mask: Self, yes: Self, no: Self) -> Self;
    fn and(self, b: Self) -> Self;
    /// True when every lane's mask is all ones.
    fn all(self) -> bool;
}

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
#[allow(unused_unsafe)]
mod lane {
    use core::arch::aarch64::*;

    #[derive(Clone, Copy)]
    pub(crate) struct Wide(float64x2_t);

    // SAFETY (whole impl): NEON is a target feature of this build, and every
    // intrinsic works on values or on the caller's slices only.
    impl super::Lane for Wide {
        type F32 = float32x2_t;
        #[inline(always)]
        fn splat(a: f64) -> Self {
            Wide(unsafe { vdupq_n_f64(a) })
        }
        #[inline(always)]
        fn two(a: f64, b: f64) -> Self {
            Wide(unsafe { vsetq_lane_f64::<1>(b, vdupq_n_f64(a)) })
        }
        #[inline(always)]
        fn load(s: &[f64], i: usize) -> Self {
            debug_assert!(i + 2 <= s.len());
            Wide(unsafe { vld1q_f64(s.as_ptr().add(i)) })
        }
        #[inline(always)]
        fn store(self, s: &mut [f64], i: usize) {
            debug_assert!(i + 2 <= s.len());
            unsafe { vst1q_f64(s.as_mut_ptr().add(i), self.0) }
        }
        #[inline(always)]
        fn load_f32(s: &[f32], i: usize) -> Self {
            debug_assert!(i + 2 <= s.len());
            Wide(unsafe { vcvt_f64_f32(vld1_f32(s.as_ptr().add(i))) })
        }
        #[inline(always)]
        fn store_f32(v: Self::F32, s: &mut [f32], i: usize) {
            debug_assert!(i + 2 <= s.len());
            unsafe { vst1_f32(s.as_mut_ptr().add(i), v) }
        }
        #[inline(always)]
        fn from_f32(v: Self::F32) -> Self {
            Wide(unsafe { vcvt_f64_f32(v) })
        }
        #[inline(always)]
        fn to_f32(self) -> Self::F32 {
            unsafe { vcvt_f32_f64(self.0) }
        }
        #[inline(always)]
        fn add(self, b: Self) -> Self {
            Wide(unsafe { vaddq_f64(self.0, b.0) })
        }
        #[inline(always)]
        fn sub(self, b: Self) -> Self {
            Wide(unsafe { vsubq_f64(self.0, b.0) })
        }
        #[inline(always)]
        fn mul(self, b: Self) -> Self {
            Wide(unsafe { vmulq_f64(self.0, b.0) })
        }
        #[inline(always)]
        fn abs(self) -> Self {
            Wide(unsafe { vabsq_f64(self.0) })
        }
        #[inline(always)]
        fn le(self, b: Self) -> Self {
            Wide(unsafe { vreinterpretq_f64_u64(vcleq_f64(self.0, b.0)) })
        }
        #[inline(always)]
        fn lt(self, b: Self) -> Self {
            Wide(unsafe { vreinterpretq_f64_u64(vcltq_f64(self.0, b.0)) })
        }
        #[inline(always)]
        fn select(mask: Self, yes: Self, no: Self) -> Self {
            Wide(unsafe { vbslq_f64(vreinterpretq_u64_f64(mask.0), yes.0, no.0) })
        }
        #[inline(always)]
        fn and(self, b: Self) -> Self {
            Wide(unsafe {
                vreinterpretq_f64_u64(vandq_u64(
                    vreinterpretq_u64_f64(self.0),
                    vreinterpretq_u64_f64(b.0),
                ))
            })
        }
        #[inline(always)]
        fn all(self) -> bool {
            unsafe { vminvq_u32(vreinterpretq_u32_f64(self.0)) == u32::MAX }
        }
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[allow(unused_unsafe)]
mod lane {
    use core::arch::x86_64::*;

    #[derive(Clone, Copy)]
    pub(crate) struct Wide(__m128d);

    // SAFETY (whole impl): SSE2 is a target feature of this build, and every
    // intrinsic works on values or on the caller's slices only.
    impl super::Lane for Wide {
        type F32 = __m128;
        #[inline(always)]
        fn splat(a: f64) -> Self {
            Wide(unsafe { _mm_set1_pd(a) })
        }
        #[inline(always)]
        fn two(a: f64, b: f64) -> Self {
            // `_mm_set_pd` takes the high lane first.
            Wide(unsafe { _mm_set_pd(b, a) })
        }
        #[inline(always)]
        fn load(s: &[f64], i: usize) -> Self {
            debug_assert!(i + 2 <= s.len());
            Wide(unsafe { _mm_loadu_pd(s.as_ptr().add(i)) })
        }
        #[inline(always)]
        fn store(self, s: &mut [f64], i: usize) {
            debug_assert!(i + 2 <= s.len());
            unsafe { _mm_storeu_pd(s.as_mut_ptr().add(i), self.0) }
        }
        #[inline(always)]
        fn load_f32(s: &[f32], i: usize) -> Self {
            debug_assert!(i + 2 <= s.len());
            unsafe {
                let p = s.as_ptr().add(i) as *const __m128i;
                Wide(_mm_cvtps_pd(_mm_castsi128_ps(_mm_loadl_epi64(p))))
            }
        }
        #[inline(always)]
        fn store_f32(v: Self::F32, s: &mut [f32], i: usize) {
            debug_assert!(i + 2 <= s.len());
            unsafe {
                _mm_storel_epi64(s.as_mut_ptr().add(i) as *mut __m128i, _mm_castps_si128(v))
            }
        }
        #[inline(always)]
        fn from_f32(v: Self::F32) -> Self {
            Wide(unsafe { _mm_cvtps_pd(v) })
        }
        #[inline(always)]
        fn to_f32(self) -> Self::F32 {
            unsafe { _mm_cvtpd_ps(self.0) }
        }
        #[inline(always)]
        fn add(self, b: Self) -> Self {
            Wide(unsafe { _mm_add_pd(self.0, b.0) })
        }
        #[inline(always)]
        fn sub(self, b: Self) -> Self {
            Wide(unsafe { _mm_sub_pd(self.0, b.0) })
        }
        #[inline(always)]
        fn mul(self, b: Self) -> Self {
            Wide(unsafe { _mm_mul_pd(self.0, b.0) })
        }
        #[inline(always)]
        fn abs(self) -> Self {
            Wide(unsafe {
                _mm_and_pd(
                    self.0,
                    _mm_castsi128_pd(_mm_set1_epi64x(0x7fff_ffff_ffff_ffff)),
                )
            })
        }
        #[inline(always)]
        fn le(self, b: Self) -> Self {
            Wide(unsafe { _mm_cmple_pd(self.0, b.0) })
        }
        #[inline(always)]
        fn lt(self, b: Self) -> Self {
            Wide(unsafe { _mm_cmplt_pd(self.0, b.0) })
        }
        #[inline(always)]
        fn select(mask: Self, yes: Self, no: Self) -> Self {
            Wide(unsafe {
                _mm_or_pd(_mm_and_pd(mask.0, yes.0), _mm_andnot_pd(mask.0, no.0))
            })
        }
        #[inline(always)]
        fn and(self, b: Self) -> Self {
            Wide(unsafe { _mm_and_pd(self.0, b.0) })
        }
        #[inline(always)]
        fn all(self) -> bool {
            unsafe { _mm_movemask_pd(self.0) == 3 }
        }
    }
}

#[cfg(not(any(
    all(target_arch = "aarch64", target_feature = "neon"),
    all(target_arch = "x86_64", target_feature = "sse2")
)))]
mod lane {
    #[derive(Clone, Copy)]
    pub(crate) struct Wide([f64; 2]);

    impl super::Lane for Wide {
        type F32 = [f32; 2];
        #[inline(always)]
        fn splat(a: f64) -> Self {
            Wide([a, a])
        }
        #[inline(always)]
        fn two(a: f64, b: f64) -> Self {
            Wide([a, b])
        }
        #[inline(always)]
        fn load(s: &[f64], i: usize) -> Self {
            debug_assert!(i + 2 <= s.len());
            Wide([s[i], s[i + 1]])
        }
        #[inline(always)]
        fn store(self, s: &mut [f64], i: usize) {
            debug_assert!(i + 2 <= s.len());
            s[i] = self.0[0];
            s[i + 1] = self.0[1];
        }
        #[inline(always)]
        fn load_f32(s: &[f32], i: usize) -> Self {
            debug_assert!(i + 2 <= s.len());
            Wide([f64::from(s[i]), f64::from(s[i + 1])])
        }
        #[inline(always)]
        fn store_f32(v: Self::F32, s: &mut [f32], i: usize) {
            debug_assert!(i + 2 <= s.len());
            s[i] = v[0];
            s[i + 1] = v[1];
        }
        #[inline(always)]
        fn from_f32(v: Self::F32) -> Self {
            Wide([f64::from(v[0]), f64::from(v[1])])
        }
        #[inline(always)]
        fn to_f32(self) -> Self::F32 {
            [self.0[0] as f32, self.0[1] as f32]
        }
        #[inline(always)]
        fn add(self, b: Self) -> Self {
            Wide([self.0[0] + b.0[0], self.0[1] + b.0[1]])
        }
        #[inline(always)]
        fn sub(self, b: Self) -> Self {
            Wide([self.0[0] - b.0[0], self.0[1] - b.0[1]])
        }
        #[inline(always)]
        fn mul(self, b: Self) -> Self {
            Wide([self.0[0] * b.0[0], self.0[1] * b.0[1]])
        }
        #[inline(always)]
        fn abs(self) -> Self {
            Wide([self.0[0].abs(), self.0[1].abs()])
        }
        #[inline(always)]
        fn le(self, b: Self) -> Self {
            let m = |c: bool| f64::from_bits(if c { u64::MAX } else { 0 });
            Wide([m(self.0[0] <= b.0[0]), m(self.0[1] <= b.0[1])])
        }
        #[inline(always)]
        fn lt(self, b: Self) -> Self {
            let m = |c: bool| f64::from_bits(if c { u64::MAX } else { 0 });
            Wide([m(self.0[0] < b.0[0]), m(self.0[1] < b.0[1])])
        }
        #[inline(always)]
        fn select(mask: Self, yes: Self, no: Self) -> Self {
            let s = |m: f64, y: f64, n: f64| {
                f64::from_bits((m.to_bits() & y.to_bits()) | (!m.to_bits() & n.to_bits()))
            };
            Wide([s(mask.0[0], yes.0[0], no.0[0]), s(mask.0[1], yes.0[1], no.0[1])])
        }
        #[inline(always)]
        fn and(self, b: Self) -> Self {
            let a = |x: f64, y: f64| f64::from_bits(x.to_bits() & y.to_bits());
            Wide([a(self.0[0], b.0[0]), a(self.0[1], b.0[1])])
        }
        #[inline(always)]
        fn all(self) -> bool {
            self.0.iter().all(|v| v.to_bits() == u64::MAX)
        }
    }
}

pub(crate) use lane::Wide as LaneV;

#[inline(always)]
fn lane_flush<L: Lane>(v: L) -> L {
    L::select(v.abs().lt(L::splat(FLUSH)), L::splat(0.0), v)
}

/// One [`Svf::process_sample`] step for two lanes: the same operations, in
/// the same order, as `sanitize_in`, `step` and `finite_out`, including the
/// flush and the reset on overflow. `x` must already be finite.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn lane_step<L: Lane>(
    x: L,
    a1: L,
    a2: L,
    a3: L,
    m0: L,
    m1: L,
    m2: L,
    ic1: &mut L,
    ic2: &mut L,
) -> L::F32 {
    let c1 = *ic1;
    let c2 = *ic2;
    let v3 = x.sub(c2);
    let v1 = a1.mul(c1).add(a2.mul(v3));
    let v2 = c2.add(a2.mul(c1)).add(a3.mul(v3));
    let r1 = v1.add(v1).sub(c1);
    let r2 = v2.add(v2).sub(c2);
    let y = m0.mul(x).add(m1.mul(v1)).add(m2.mul(v2));
    let ay = y.abs();
    let tiny = L::splat(FLUSH);
    let normal = tiny
        .le(ay)
        .and(ay.le(L::splat(f64::from(f32::MAX))))
        .and(tiny.le(r1.abs()))
        .and(tiny.le(r2.abs()))
        .all();
    if normal {
        *ic1 = r1;
        *ic2 = r2;
        return y.to_f32();
    }
    let n1 = lane_flush(r1);
    let n2 = lane_flush(r2);
    let fy = L::select(ay.lt(tiny), L::splat(0.0), y);
    let ok = ay.le(L::splat(f64::from(f32::MAX)));
    *ic1 = L::select(ok, n1, L::splat(0.0));
    *ic2 = L::select(ok, n2, L::splat(0.0));
    L::select(ok, fy, L::splat(0.0)).to_f32()
}

/// One `OnePoleFilter::process_sample` step for two lanes, with the same
/// flush and reset on overflow as the scalar path. The normal path tests the
/// plain state and flushes only in the slow path. `low_mask` is all ones in
/// the low-pass lane and zero in the high-pass lane.
#[inline(always)]
pub(crate) fn lane_step_pole<L: Lane>(x: L, g: L, s: &mut L, low_mask: L) -> L::F32 {
    let v = x.sub(*s).mul(g);
    let lp = v.add(*s);
    let r = lp.add(v);
    let y = L::select(low_mask, lp, x.sub(lp));
    let ay = y.abs();
    let tiny = L::splat(FLUSH);
    let normal = tiny
        .le(ay)
        .and(ay.le(L::splat(f64::from(f32::MAX))))
        .and(tiny.le(r.abs()))
        .all();
    if normal {
        *s = r;
        return y.to_f32();
    }
    let ns = lane_flush(r);
    let fy = L::select(ay.lt(tiny), L::splat(0.0), y);
    let ok = ay.le(L::splat(f64::from(f32::MAX)));
    *s = L::select(ok, ns, L::splat(0.0));
    L::select(ok, fy, L::splat(0.0)).to_f32()
}

/// Response of an [`Svf`]. `f` is the corner or centre frequency, `Q` the
/// quality, `A = 10^(gain_db / 40)`. Transfer functions use `s` normalised to
/// `2 pi f`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SvfMode {
    /// `1 / (s^2 + s/Q + 1)`.
    LowPass,
    /// `s^2 / (s^2 + s/Q + 1)`.
    HighPass,
    /// `(s/Q) / (s^2 + s/Q + 1)`; gain 1 at `f`.
    BandPass,
    /// `(s^2 + 1) / (s^2 + s/Q + 1)`.
    Notch,
    /// `(s^2 - 1) / (s^2 + s/Q + 1)` (high-pass minus low-pass); magnitude `2Q` at `f`.
    Peak,
    /// `(s^2 - s/Q + 1) / (s^2 + s/Q + 1)`.
    AllPass,
    /// RBJ-form bell, `(s^2 + s A/Q + 1) / (s^2 + s/(A Q) + 1)`; `gain_db` at `f`.
    Bell,
    /// Low shelf, `A (s^2 + s sqrt(A)/Q + A) / (A s^2 + s sqrt(A)/Q + 1)`; `gain_db` below `f`.
    LowShelf,
    /// High shelf, `A (A s^2 + s sqrt(A)/Q + 1) / (s^2 + s sqrt(A)/Q + A)`; `gain_db` above `f`.
    HighShelf,
}

/// TPT state-variable filter. See the [module documentation](self).
/// Plain state, no allocation; safe to reconfigure every sample.
///
/// # Example
///
/// ```
/// use openplugin_dsp::{Svf, SvfMode};
///
/// let mut svf = Svf::new();
/// svf.configure(SvfMode::LowPass, 48_000.0, 1_000.0, 0.707, 0.0);
/// let mut y = 0.0;
/// for _ in 0..4_800 {
///     y = svf.process_sample(1.0);
/// }
/// assert!((y - 1.0).abs() < 1e-3);
/// let (low, band, high) = svf.process_split(1.0); // all three outputs at once
/// assert!((low - 1.0).abs() < 1e-3 && band.abs() < 1e-3 && high.abs() < 1e-3);
/// ```
#[derive(Debug, Clone)]
pub struct Svf {
    a1: f64,
    a2: f64,
    a3: f64,
    k: f64,
    m0: f64,
    m1: f64,
    m2: f64,
    ic1: f64,
    ic2: f64,
}

impl Default for Svf {
    fn default() -> Self {
        Self::new()
    }
}

impl Svf {
    /// A pass-through filter until [`Svf::configure`] is called.
    pub fn new() -> Self {
        Self {
            a1: 1.0,
            a2: 0.0,
            a3: 0.0,
            k: 1.0,
            m0: 1.0,
            m1: 0.0,
            m2: 0.0,
            ic1: 0.0,
            ic2: 0.0,
        }
    }

    /// Clears the state; keeps the coefficients.
    pub fn reset(&mut self) {
        self.ic1 = 0.0;
        self.ic2 = 0.0;
    }

    /// Sets the response. Cheap enough to call every sample (one `tan`, plus a
    /// `powf` for the gain modes). `sample_rate` goes through
    /// [`effective_rate`]; `freq` is clamped to 1 Hz..0.499 fs, `q` to
    /// 0.01..1000 and `gain_db` to +-60 dB (used only by the bell and shelves).
    /// A NaN or infinite `freq`, `q` or `gain_db` leaves the filter unchanged.
    pub fn configure(&mut self, mode: SvfMode, sample_rate: f32, freq: f32, q: f32, gain_db: f32) {
        if !(freq.is_finite() && q.is_finite() && gain_db.is_finite()) {
            return;
        }
        let fs = f64::from(effective_rate(sample_rate));
        let f = f64::from(freq).clamp(1.0, 0.499 * fs);
        let q = f64::from(q).clamp(0.01, 1000.0);
        let g0 = (PI * f / fs).tan();
        let k0 = 1.0 / q;
        let amp = |db: f32| 10f64.powf(f64::from(db).clamp(-60.0, 60.0) / 40.0);
        let (g, k, m0, m1, m2) = match mode {
            SvfMode::LowPass => (g0, k0, 0.0, 0.0, 1.0),
            SvfMode::HighPass => (g0, k0, 1.0, -k0, -1.0),
            SvfMode::BandPass => (g0, k0, 0.0, k0, 0.0),
            SvfMode::Notch => (g0, k0, 1.0, -k0, 0.0),
            SvfMode::Peak => (g0, k0, 1.0, -k0, -2.0),
            SvfMode::AllPass => (g0, k0, 1.0, -2.0 * k0, 0.0),
            SvfMode::Bell => {
                let a = amp(gain_db);
                let k = k0 / a;
                (g0, k, 1.0, k * (a * a - 1.0), 0.0)
            }
            SvfMode::LowShelf => {
                let a = amp(gain_db);
                (g0 / a.sqrt(), k0, 1.0, k0 * (a - 1.0), a * a - 1.0)
            }
            SvfMode::HighShelf => {
                let a = amp(gain_db);
                (g0 * a.sqrt(), k0, a * a, k0 * (1.0 - a) * a, 1.0 - a * a)
            }
        };
        self.a1 = 1.0 / (1.0 + g * (g + k));
        self.a2 = g * self.a1;
        self.a3 = g * self.a2;
        self.k = k;
        self.m0 = m0;
        self.m1 = m1;
        self.m2 = m2;
    }

    /// `[a1, a2, a3, m0, m1, m2]` of the configured response, for the lane engine.
    #[inline]
    pub(crate) fn lane_coeffs(&self) -> [f64; 6] {
        [self.a1, self.a2, self.a3, self.m0, self.m1, self.m2]
    }

    /// One integrator step. Returns `(v1, v2)`: band-pass (peak gain `1/k`) and
    /// low-pass. `x` must be finite.
    #[inline]
    fn step(&mut self, x: f64) -> (f64, f64) {
        let v3 = x - self.ic2;
        let v1 = self.a1 * self.ic1 + self.a2 * v3;
        let v2 = self.ic2 + self.a2 * self.ic1 + self.a3 * v3;
        self.ic1 = flush(2.0 * v1 - self.ic1);
        self.ic2 = flush(2.0 * v2 - self.ic2);
        (v1, v2)
    }

    /// Filters one sample with the configured mode.
    #[inline]
    pub fn process_sample(&mut self, x: f32) -> f32 {
        let x = sanitize_in(x);
        let (v1, v2) = self.step(x);
        match finite_out(self.m0 * x + self.m1 * v1 + self.m2 * v2) {
            Some(y) => y,
            None => {
                self.reset();
                0.0
            }
        }
    }

    /// Filters one sample and returns the three basic outputs at the configured
    /// cutoff and Q regardless of the mode: `(low_pass, band_pass, high_pass)`,
    /// with the band-pass normalised to unit peak gain. They satisfy
    /// `low + band + high == x` exactly (up to rounding).
    #[inline]
    pub fn process_split(&mut self, x: f32) -> (f32, f32, f32) {
        let x = sanitize_in(x);
        let (v1, v2) = self.step(x);
        let hp = x - self.k * v1 - v2;
        match (finite_out(v2), finite_out(self.k * v1), finite_out(hp)) {
            (Some(l), Some(b), Some(h)) => (l, b, h),
            _ => {
                self.reset();
                (0.0, 0.0, 0.0)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lane_step_matches_svf_through_fast_slow_and_overflow() {
        let mut scalar = [Svf::new(), Svf::new()];
        for s in &mut scalar {
            s.configure(SvfMode::Bell, 48_000.0, 1_000.0, 1.0, 60.0);
        }
        let c = scalar[0].lane_coeffs();
        let (a1, a2, a3, m0, m1, m2) = (
            LaneV::splat(c[0]),
            LaneV::splat(c[1]),
            LaneV::splat(c[2]),
            LaneV::splat(c[3]),
            LaneV::splat(c[4]),
            LaneV::splat(c[5]),
        );
        let mut ic1 = LaneV::splat(0.0);
        let mut ic2 = LaneV::splat(0.0);
        let mut rng = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng >> 40) as f32 / 16_777_216.0 - 1.0
        };
        let mut overflowed = false;
        for i in 0..4000 {
            let (x0, x1) = match i {
                700 => (f32::MAX, 0.25),
                1000 => (f32::NAN, 0.5),
                1001 => (f32::INFINITY, -0.5),
                1002 => (f32::NEG_INFINITY, 1e-40),
                1003 => (1e-40, f32::NAN),
                _ => (next(), next()),
            };
            let clean = [
                if x0.is_finite() { x0 } else { 0.0 },
                if x1.is_finite() { x1 } else { 0.0 },
            ];
            let y = lane_step(
                LaneV::load_f32(&clean, 0),
                a1, a2, a3, m0, m1, m2,
                &mut ic1, &mut ic2,
            );
            let mut out = [0.0f32; 2];
            LaneV::store_f32(y, &mut out, 0);
            let old = [scalar[0].process_sample(x0), scalar[1].process_sample(x1)];
            for (l, (a, b)) in out.iter().zip(old.iter()).enumerate() {
                assert_eq!(a.to_bits(), b.to_bits(), "i {i} lane {l}");
            }
            if i == 700 {
                assert_eq!(out[0], 0.0);
                assert!(old[0] == 0.0);
                assert!(out[1] != 0.0);
                overflowed = true;
            }
        }
        assert!(overflowed);
    }
}
