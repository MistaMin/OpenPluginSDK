//! Feedback delay network reverb after Jot and Chaigne.
//!
//! Sources:
//! - J.-M. Jot and A. Chaigne, "Digital delay networks for designing
//!   artificial reverberators", 90th AES Convention, preprint 3030, 1991:
//!   the network `x(n+1) = A * (delay lines of x)` with a lossless (here
//!   orthogonal) feedback matrix `A`, and the absorption filters that give
//!   each line the gain its delay length and the target reverberation time
//!   call for.
//! - J.-M. Jot, "Efficient models for reverberation and distance rendering
//!   in computer music and virtual audio reality", ICMC 1997: the
//!   frequency-dependent form of that rule.
//! - Householder reflection `A = I - (2/N) * 1 * 1^T` and the normalised
//!   Walsh-Hadamard matrix `H / sqrt(N)` are both orthogonal, so the network
//!   is lossless until the absorption filters are inserted (Jot's
//!   "unitary feedback matrix" condition; Rocchesso and Smith, "Circulant and
//!   elliptic feedback delay networks for artificial reverberation", IEEE
//!   Trans. Speech and Audio 5(1), 1997, treat the same family).
//! - First-order allpass (Thiran) fractional delay for the optional modulation,
//!   chosen because its gain is exactly one at every frequency; gentle delay modulation breaks up the fixed modes of the network, the
//!   remedy of Griesinger and of Dattorro for metallic ringing.
//!
//! # Structure
//!
//! `N` (8 or 16) delay lines whose lengths are distinct primes (hence
//! mutually prime) near geometrically spaced targets of 20 to 60 ms times
//! the size setting, computed for the real sample rate. Each line passes an
//! absorption filter, then the orthogonal matrix recirculates the vector.
//! Stereo input is injected with orthogonal sign patterns and the two outputs
//! are tapped with two other orthogonal patterns, so identical inputs still
//! yield decorrelated outputs.
//!
//! # Decay time (Jot's rule)
//!
//! A line of `m` samples must lose `60 * m / (fs * RT60)` dB per pass, i.e.
//! have gain `10^(-3 m / (fs * RT60))` (`-60 dB` after `RT60` seconds). Here
//! the target is given at three reference frequencies (default 125 Hz,
//! 1 kHz, 8 kHz) and realised per line as a mid gain times two first-order
//! shelving filters (a low shelf with its pole at four times the low
//! reference, a high shelf at a quarter of the high reference). The shelf
//! gains are solved so the cascade's magnitude equals the Jot target at the
//! three reference frequencies exactly (a short fixed-point iteration whose
//! magnitudes are the exact digital responses), and the whole cascade is then
//! capped below unity at every frequency, so the loop gain is below one and the
//! network is stable at any setting. Between and beyond the references the
//! decay time is that of the smooth first-order interpolation.
//!
//! Everything is allocated in [`FdnReverb::new`] / [`FdnReverb::set_sample_rate`].
//! Setters and `process*` never allocate.

use crate::early::EarlyReflections;
use crate::rate::effective_rate;
use crate::reverb_common::{PreDelay, Ring, apply_width, clean, next_prime};

use std::f64::consts::PI;

/// Four-line (f32) and two-line (f64) lanes. Every operation is the same IEEE
/// operation in the same order as the scalar code, without fused multiply-add.
#[cfg(target_arch = "aarch64")]
mod lanes {
    use core::arch::aarch64::*;

    #[derive(Clone, Copy)]
    pub(super) struct F4(float32x4_t);

    impl F4 {
        #[inline(always)]
        pub fn load(a: &[f32]) -> Self {
            assert!(a.len() >= 4);
            // SAFETY: callers pass at least four floats; unaligned loads are allowed.
            F4(unsafe { vld1q_f32(a.as_ptr()) })
        }
        #[inline(always)]
        pub fn store(self, a: &mut [f32]) {
            assert!(a.len() >= 4);
            // SAFETY: callers pass at least four floats.
            unsafe { vst1q_f32(a.as_mut_ptr(), self.0) }
        }
        #[inline(always)]
        pub fn new(x: [f32; 4]) -> Self {
            // SAFETY: `x` has four floats.
            F4(unsafe { vld1q_f32(x.as_ptr()) })
        }
        #[inline(always)]
        pub fn splat(x: f32) -> Self {
            // SAFETY: NEON is part of the aarch64 baseline.
            F4(unsafe { vdupq_n_f32(x) })
        }
        #[inline(always)]
        pub fn add(self, o: Self) -> Self {
            // SAFETY: NEON is part of the aarch64 baseline.
            F4(unsafe { vaddq_f32(self.0, o.0) })
        }
        #[inline(always)]
        pub fn sub(self, o: Self) -> Self {
            // SAFETY: NEON is part of the aarch64 baseline.
            F4(unsafe { vsubq_f32(self.0, o.0) })
        }
        #[inline(always)]
        pub fn mul(self, o: Self) -> Self {
            // SAFETY: NEON is part of the aarch64 baseline.
            F4(unsafe { vmulq_f32(self.0, o.0) })
        }
        #[inline(always)]
        pub fn div(self, o: Self) -> Self {
            // SAFETY: NEON is part of the aarch64 baseline.
            F4(unsafe { vdivq_f32(self.0, o.0) })
        }
        #[inline(always)]
        pub fn clamp(self, lo: f32, hi: f32) -> Self {
            // SAFETY: NEON is part of the aarch64 baseline.
            unsafe {
                let (lv, hv) = (vdupq_n_f32(lo), vdupq_n_f32(hi));
                let r = vbslq_f32(vcltq_f32(self.0, lv), lv, self.0);
                F4(vbslq_f32(vcgtq_f32(self.0, hv), hv, r))
            }
        }
        #[inline(always)]
        pub fn flush(self, lo: f32, hi: f32) -> Self {
            // SAFETY: NEON is part of the aarch64 baseline.
            unsafe {
                let a = vabsq_f32(self.0);
                let m = vandq_u32(vcgeq_f32(a, vdupq_n_f32(lo)), vcltq_f32(a, vdupq_n_f32(hi)));
                F4(vbslq_f32(m, self.0, vdupq_n_f32(0.0)))
            }
        }
        #[inline(always)]
        pub fn to_i32(self) -> I4 {
            // SAFETY: NEON is part of the aarch64 baseline.
            I4(unsafe { vcvtq_s32_f32(self.0) })
        }
        #[inline(always)]
        pub fn from_i32(x: I4) -> Self {
            // SAFETY: NEON is part of the aarch64 baseline.
            F4(unsafe { vcvtq_f32_s32(x.0) })
        }
        #[inline(always)]
        pub fn same_bits(self, o: Self) -> bool {
            // SAFETY: NEON is part of the aarch64 baseline.
            unsafe {
                let m = vceqq_u32(vreinterpretq_u32_f32(self.0), vreinterpretq_u32_f32(o.0));
                vminvq_u32(m) == u32::MAX
            }
        }
    }

    #[derive(Clone, Copy)]
    pub(super) struct I4(int32x4_t);

    impl I4 {
        #[inline(always)]
        pub fn load(a: &[u32]) -> Self {
            assert!(a.len() >= 4);
            // SAFETY: callers pass at least four indices.
            I4(unsafe { vld1q_s32(a.as_ptr().cast::<i32>()) })
        }
        #[inline(always)]
        pub fn store(self, a: &mut [u32]) {
            assert!(a.len() >= 4);
            // SAFETY: callers pass at least four indices.
            unsafe { vst1q_s32(a.as_mut_ptr().cast::<i32>(), self.0) }
        }
    }

    #[derive(Clone, Copy)]
    pub(super) struct D2(float64x2_t);

    impl D2 {
        #[inline(always)]
        pub fn load(a: &[f64]) -> Self {
            assert!(a.len() >= 2);
            // SAFETY: callers pass at least two doubles.
            D2(unsafe { vld1q_f64(a.as_ptr()) })
        }
        #[inline(always)]
        pub fn store(self, a: &mut [f64]) {
            assert!(a.len() >= 2);
            // SAFETY: callers pass at least two doubles.
            unsafe { vst1q_f64(a.as_mut_ptr(), self.0) }
        }
        #[inline(always)]
        pub fn add(self, o: Self) -> Self {
            // SAFETY: NEON is part of the aarch64 baseline.
            D2(unsafe { vaddq_f64(self.0, o.0) })
        }
        #[inline(always)]
        pub fn sub(self, o: Self) -> Self {
            // SAFETY: NEON is part of the aarch64 baseline.
            D2(unsafe { vsubq_f64(self.0, o.0) })
        }
        #[inline(always)]
        pub fn mul(self, o: Self) -> Self {
            // SAFETY: NEON is part of the aarch64 baseline.
            D2(unsafe { vmulq_f64(self.0, o.0) })
        }
        #[inline(always)]
        pub fn flush64(self, lo: f64, hi: f64) -> Self {
            // SAFETY: NEON is part of the aarch64 baseline.
            unsafe {
                let a = vabsq_f64(self.0);
                let m = vandq_u64(vcgeq_f64(a, vdupq_n_f64(lo)), vcltq_f64(a, vdupq_n_f64(hi)));
                D2(vbslq_f64(m, self.0, vdupq_n_f64(0.0)))
            }
        }
        #[inline(always)]
        pub fn from_f32(a: &[f32]) -> Self {
            assert!(a.len() >= 2);
            // SAFETY: callers pass at least two floats.
            D2(unsafe { vcvt_f64_f32(vld1_f32(a.as_ptr())) })
        }
        #[inline(always)]
        pub fn to_f32_store(self, a: &mut [f32]) {
            assert!(a.len() >= 2);
            // SAFETY: callers pass at least two floats.
            unsafe { vst1_f32(a.as_mut_ptr(), vcvt_f32_f64(self.0)) }
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod lanes {
    use core::arch::x86_64::*;

    #[derive(Clone, Copy)]
    pub(super) struct F4(__m128);

    impl F4 {
        #[inline(always)]
        pub fn load(a: &[f32]) -> Self {
            assert!(a.len() >= 4);
            // SAFETY: callers pass at least four floats; unaligned loads are allowed.
            F4(unsafe { _mm_loadu_ps(a.as_ptr()) })
        }
        #[inline(always)]
        pub fn store(self, a: &mut [f32]) {
            assert!(a.len() >= 4);
            // SAFETY: callers pass at least four floats.
            unsafe { _mm_storeu_ps(a.as_mut_ptr(), self.0) }
        }
        #[inline(always)]
        pub fn new(x: [f32; 4]) -> Self {
            // SAFETY: `x` has four floats.
            F4(unsafe { _mm_loadu_ps(x.as_ptr()) })
        }
        #[inline(always)]
        pub fn splat(x: f32) -> Self {
            // SAFETY: SSE2 is part of the x86_64 baseline.
            F4(unsafe { _mm_set1_ps(x) })
        }
        #[inline(always)]
        pub fn add(self, o: Self) -> Self {
            // SAFETY: SSE2 is part of the x86_64 baseline.
            F4(unsafe { _mm_add_ps(self.0, o.0) })
        }
        #[inline(always)]
        pub fn sub(self, o: Self) -> Self {
            // SAFETY: SSE2 is part of the x86_64 baseline.
            F4(unsafe { _mm_sub_ps(self.0, o.0) })
        }
        #[inline(always)]
        pub fn mul(self, o: Self) -> Self {
            // SAFETY: SSE2 is part of the x86_64 baseline.
            F4(unsafe { _mm_mul_ps(self.0, o.0) })
        }
        #[inline(always)]
        pub fn div(self, o: Self) -> Self {
            // SAFETY: SSE2 is part of the x86_64 baseline.
            F4(unsafe { _mm_div_ps(self.0, o.0) })
        }
        #[inline(always)]
        pub fn clamp(self, lo: f32, hi: f32) -> Self {
            // SAFETY: SSE2 is part of the x86_64 baseline.
            unsafe {
                let (lv, hv) = (_mm_set1_ps(lo), _mm_set1_ps(hi));
                let m = _mm_cmplt_ps(self.0, lv);
                let r = _mm_or_ps(_mm_and_ps(m, lv), _mm_andnot_ps(m, self.0));
                let m = _mm_cmpgt_ps(self.0, hv);
                F4(_mm_or_ps(_mm_and_ps(m, hv), _mm_andnot_ps(m, r)))
            }
        }
        #[inline(always)]
        pub fn flush(self, lo: f32, hi: f32) -> Self {
            // SAFETY: SSE2 is part of the x86_64 baseline.
            unsafe {
                let a = _mm_and_ps(self.0, _mm_castsi128_ps(_mm_set1_epi32(0x7fff_ffff)));
                let m = _mm_and_ps(_mm_cmpge_ps(a, _mm_set1_ps(lo)), _mm_cmplt_ps(a, _mm_set1_ps(hi)));
                let z = _mm_setzero_ps();
                F4(_mm_or_ps(_mm_and_ps(m, self.0), _mm_andnot_ps(m, z)))
            }
        }
        #[inline(always)]
        pub fn to_i32(self) -> I4 {
            // SAFETY: SSE2 is part of the x86_64 baseline.
            I4(unsafe { _mm_cvttps_epi32(self.0) })
        }
        #[inline(always)]
        pub fn from_i32(x: I4) -> Self {
            // SAFETY: SSE2 is part of the x86_64 baseline.
            F4(unsafe { _mm_cvtepi32_ps(x.0) })
        }
        #[inline(always)]
        pub fn same_bits(self, o: Self) -> bool {
            // SAFETY: SSE2 is part of the x86_64 baseline.
            unsafe {
                let m = _mm_cmpeq_epi32(_mm_castps_si128(self.0), _mm_castps_si128(o.0));
                _mm_movemask_epi8(m) == 0xffff
            }
        }
    }

    #[derive(Clone, Copy)]
    pub(super) struct I4(__m128i);

    impl I4 {
        #[inline(always)]
        pub fn load(a: &[u32]) -> Self {
            assert!(a.len() >= 4);
            // SAFETY: callers pass at least four indices.
            I4(unsafe { _mm_loadu_si128(a.as_ptr().cast::<__m128i>()) })
        }
        #[inline(always)]
        pub fn store(self, a: &mut [u32]) {
            assert!(a.len() >= 4);
            // SAFETY: callers pass at least four indices.
            unsafe { _mm_storeu_si128(a.as_mut_ptr().cast::<__m128i>(), self.0) }
        }
    }

    #[derive(Clone, Copy)]
    pub(super) struct D2(__m128d);

    impl D2 {
        #[inline(always)]
        pub fn load(a: &[f64]) -> Self {
            assert!(a.len() >= 2);
            // SAFETY: callers pass at least two doubles.
            D2(unsafe { _mm_loadu_pd(a.as_ptr()) })
        }
        #[inline(always)]
        pub fn store(self, a: &mut [f64]) {
            assert!(a.len() >= 2);
            // SAFETY: callers pass at least two doubles.
            unsafe { _mm_storeu_pd(a.as_mut_ptr(), self.0) }
        }
        #[inline(always)]
        pub fn add(self, o: Self) -> Self {
            // SAFETY: SSE2 is part of the x86_64 baseline.
            D2(unsafe { _mm_add_pd(self.0, o.0) })
        }
        #[inline(always)]
        pub fn sub(self, o: Self) -> Self {
            // SAFETY: SSE2 is part of the x86_64 baseline.
            D2(unsafe { _mm_sub_pd(self.0, o.0) })
        }
        #[inline(always)]
        pub fn mul(self, o: Self) -> Self {
            // SAFETY: SSE2 is part of the x86_64 baseline.
            D2(unsafe { _mm_mul_pd(self.0, o.0) })
        }
        #[inline(always)]
        pub fn flush64(self, lo: f64, hi: f64) -> Self {
            // SAFETY: SSE2 is part of the x86_64 baseline.
            unsafe {
                let abs = _mm_castsi128_pd(_mm_set1_epi64x(i64::MAX));
                let a = _mm_and_pd(self.0, abs);
                let m = _mm_and_pd(_mm_cmpge_pd(a, _mm_set1_pd(lo)), _mm_cmplt_pd(a, _mm_set1_pd(hi)));
                let z = _mm_setzero_pd();
                D2(_mm_or_pd(_mm_and_pd(m, self.0), _mm_andnot_pd(m, z)))
            }
        }
        #[inline(always)]
        pub fn from_f32(a: &[f32]) -> Self {
            assert!(a.len() >= 2);
            // SAFETY: callers pass at least two floats.
            unsafe {
                let v = _mm_castsi128_ps(_mm_loadl_epi64(a.as_ptr().cast::<__m128i>()));
                D2(_mm_cvtps_pd(v))
            }
        }
        #[inline(always)]
        pub fn to_f32_store(self, a: &mut [f32]) {
            assert!(a.len() >= 2);
            // SAFETY: callers pass at least two floats.
            unsafe {
                let v = _mm_cvtpd_ps(self.0);
                _mm_storel_pd(a.as_mut_ptr().cast::<f64>(), _mm_castps_pd(v));
            }
        }
    }
}

#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
mod lanes {
    #[derive(Clone, Copy)]
    pub(super) struct F4([f32; 4]);

    impl F4 {
        pub fn load(a: &[f32]) -> Self {
            assert!(a.len() >= 4);
            F4([a[0], a[1], a[2], a[3]])
        }
        pub fn store(self, a: &mut [f32]) {
            assert!(a.len() >= 4);
            a[..4].copy_from_slice(&self.0);
        }
        pub fn new(x: [f32; 4]) -> Self {
            F4(x)
        }
        pub fn splat(x: f32) -> Self {
            F4([x; 4])
        }
        pub fn add(self, o: Self) -> Self {
            F4([self.0[0] + o.0[0], self.0[1] + o.0[1], self.0[2] + o.0[2], self.0[3] + o.0[3]])
        }
        pub fn sub(self, o: Self) -> Self {
            F4([self.0[0] - o.0[0], self.0[1] - o.0[1], self.0[2] - o.0[2], self.0[3] - o.0[3]])
        }
        pub fn mul(self, o: Self) -> Self {
            F4([self.0[0] * o.0[0], self.0[1] * o.0[1], self.0[2] * o.0[2], self.0[3] * o.0[3]])
        }
        pub fn div(self, o: Self) -> Self {
            F4([self.0[0] / o.0[0], self.0[1] / o.0[1], self.0[2] / o.0[2], self.0[3] / o.0[3]])
        }
        pub fn clamp(self, lo: f32, hi: f32) -> Self {
            let f = |x: f32| {
                if x < lo {
                    lo
                } else if x > hi {
                    hi
                } else {
                    x
                }
            };
            F4([f(self.0[0]), f(self.0[1]), f(self.0[2]), f(self.0[3])])
        }
        pub fn flush(self, lo: f32, hi: f32) -> Self {
            let f = |x: f32| {
                let a = x.abs();
                if (lo..hi).contains(&a) { x } else { 0.0 }
            };
            F4([f(self.0[0]), f(self.0[1]), f(self.0[2]), f(self.0[3])])
        }
        pub fn to_i32(self) -> I4 {
            I4([self.0[0] as i32, self.0[1] as i32, self.0[2] as i32, self.0[3] as i32])
        }
        pub fn from_i32(x: I4) -> Self {
            F4([x.0[0] as f32, x.0[1] as f32, x.0[2] as f32, x.0[3] as f32])
        }
        pub fn same_bits(self, o: Self) -> bool {
            (0..4).all(|i| self.0[i].to_bits() == o.0[i].to_bits())
        }
    }

    #[derive(Clone, Copy)]
    pub(super) struct I4([i32; 4]);

    impl I4 {
        pub fn load(a: &[u32]) -> Self {
            assert!(a.len() >= 4);
            I4([a[0] as i32, a[1] as i32, a[2] as i32, a[3] as i32])
        }
        pub fn store(self, a: &mut [u32]) {
            assert!(a.len() >= 4);
            for i in 0..4 {
                a[i] = self.0[i] as u32;
            }
        }
    }

    #[derive(Clone, Copy)]
    pub(super) struct D2([f64; 2]);

    impl D2 {
        pub fn load(a: &[f64]) -> Self {
            assert!(a.len() >= 2);
            D2([a[0], a[1]])
        }
        pub fn store(self, a: &mut [f64]) {
            assert!(a.len() >= 2);
            a[0] = self.0[0];
            a[1] = self.0[1];
        }
        pub fn add(self, o: Self) -> Self {
            D2([self.0[0] + o.0[0], self.0[1] + o.0[1]])
        }
        pub fn sub(self, o: Self) -> Self {
            D2([self.0[0] - o.0[0], self.0[1] - o.0[1]])
        }
        pub fn mul(self, o: Self) -> Self {
            D2([self.0[0] * o.0[0], self.0[1] * o.0[1]])
        }
        pub fn flush64(self, lo: f64, hi: f64) -> Self {
            let f = |x: f64| {
                let a = x.abs();
                if (lo..hi).contains(&a) { x } else { 0.0 }
            };
            D2([f(self.0[0]), f(self.0[1])])
        }
        pub fn from_f32(a: &[f32]) -> Self {
            assert!(a.len() >= 2);
            D2([f64::from(a[0]), f64::from(a[1])])
        }
        pub fn to_f32_store(self, a: &mut [f32]) {
            assert!(a.len() >= 2);
            a[0] = self.0[0] as f32;
            a[1] = self.0[1] as f32;
        }
    }
}

use lanes::{D2, F4, I4};

/// Lowest and highest decay time accepted, in seconds.
pub const FDN_RT60_RANGE: (f32, f32) = (0.05, 600.0);
/// Size (delay length scale) range.
pub const FDN_SIZE_RANGE: (f32, f32) = (0.2, 4.0);
/// Longest pre-delay, in milliseconds.
pub const FDN_MAX_PREDELAY_MS: f32 = 500.0;
/// Decay time used for every band while frozen. Finite, so the loop gain stays
/// below one and the output is bounded; 60 dB takes under three hours.
pub const FDN_FREEZE_RT60: f32 = 10_000.0;

const BASE_MIN_MS: f64 = 20.0;
const BASE_MAX_MS: f64 = 60.0;
const MOD_MAX_MS: f32 = 0.15;
const SLEW: f32 = 0.02;
/// Output gain: with input gain `1/sqrt(N)` a diffuse field of line variance
/// `1/(N (1 - G^2))` sums to `0.25 / (1 - G^2)`, about 0 dB re the input for
/// a per-pass energy loss `G^2 = 0.75`.
const OUT_GAIN: f32 = 0.5;

/// Feedback matrix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FdnMatrix {
    /// `I - (2/N) 1 1^T`: a reflection, O(N) per sample.
    Householder,
    /// Normalised Walsh-Hadamard transform: O(N log N), fully mixing.
    Hadamard,
}

#[derive(Clone, Copy, Debug)]
struct Shelf {
    b0: f64,
    b1: f64,
    a1: f64,
}

impl Shelf {
    const IDENTITY: Self = Self { b0: 1.0, b1: 0.0, a1: 0.0 };

    /// `H(s) = (s + k)/(s + 1)` in units of the pole frequency, bilinear with
    /// `kk = tan(pi fc / fs)`: gain `k` at DC, 1 at Nyquist.
    fn low(k: f64, kk: f64) -> Self {
        if (k - 1.0).abs() < 1e-9 {
            return Self::IDENTITY;
        }
        let n = 1.0 / (1.0 + kk);
        Self { b0: (1.0 + k * kk) * n, b1: (k * kk - 1.0) * n, a1: (kk - 1.0) * n }
    }

    /// `H(s) = (k s + 1)/(s + 1)`: gain 1 at DC, `k` at Nyquist.
    fn high(k: f64, kk: f64) -> Self {
        if (k - 1.0).abs() < 1e-9 {
            return Self::IDENTITY;
        }
        let n = 1.0 / (1.0 + kk);
        Self { b0: (k + kk) * n, b1: (kk - k) * n, a1: (kk - 1.0) * n }
    }
}

#[derive(Clone, Copy, Debug)]
struct Absorb {
    g: f64,
    lo: Shelf,
    hi: Shelf,
}

/// The absorption filters of all lines, field by field so that two lines run
/// side by side in one pair of f64 lanes.
#[derive(Clone, Copy, Debug)]
struct AbsorbLines {
    g: [f64; 16],
    lo_b0: [f64; 16],
    lo_b1: [f64; 16],
    lo_a1: [f64; 16],
    lo_s: [f64; 16],
    hi_b0: [f64; 16],
    hi_b1: [f64; 16],
    hi_a1: [f64; 16],
    hi_s: [f64; 16],
}

impl AbsorbLines {
    const NEUTRAL: Self = Self {
        g: [1.0; 16],
        lo_b0: [1.0; 16],
        lo_b1: [0.0; 16],
        lo_a1: [0.0; 16],
        lo_s: [0.0; 16],
        hi_b0: [1.0; 16],
        hi_b1: [0.0; 16],
        hi_a1: [0.0; 16],
        hi_s: [0.0; 16],
    };
}

fn mag_low(k: f64, w: f64) -> f64 {
    ((w * w + k * k) / (w * w + 1.0)).sqrt()
}

fn mag_high(k: f64, w: f64) -> f64 {
    ((k * k * w * w + 1.0) / (w * w + 1.0)).sqrt()
}

/// Jot's per-line absorption for a line of `delay` samples: gain `10^(-3 delay/(fs RT))`
/// at each of the three reference frequencies, realised as `g * low shelf * high shelf`.
/// The returned design takes the delay: what all lines share is computed once.
fn design_absorption(fs: f64, rt: [f64; 3], refs: [f64; 3]) -> impl Fn(f64) -> Absorb {
    let fh = refs[2].min(0.45 * fs);
    let fm = refs[1].min(fh / 1.2);
    let fl = refs[0].min(fm / 1.2).max(1.0);
    let kl_pole = (PI * (4.0 * fl).min(0.45 * fs) / fs).tan();
    let kh_pole = (PI * (fh / 4.0) / fs).tan();
    let w = move |f: f64, kk: f64| (PI * f / fs).tan() / kk;
    let (wl_l, wl_m, wl_h) = (w(fl, kl_pole), w(fm, kl_pole), w(fh, kl_pole));
    let (wh_l, wh_m, wh_h) = (w(fl, kh_pole), w(fm, kh_pole), w(fh, kh_pole));
    let grid: [(f64, f64); 96] = std::array::from_fn(|i| {
        let f = 5.0 * ((0.4999 * fs / 5.0).ln() * i as f64 / 95.0).exp();
        (w(f, kl_pole), w(f, kh_pole))
    });

    move |delay| {
        // Natural log of the target gain at each reference.
        let t: Vec3 = [
            -3.0 * delay / (fs * rt[0]) * std::f64::consts::LN_10,
            -3.0 * delay / (fs * rt[1]) * std::f64::consts::LN_10,
            -3.0 * delay / (fs * rt[2]) * std::f64::consts::LN_10,
        ];
        let mut kl = (t[0] - t[1]).exp();
        let mut kh = (t[2] - t[1]).exp();
        let mut ln_g = t[1];
        for _ in 0..24 {
            ln_g = t[1] - mag_low(kl, wl_m).ln() - mag_high(kh, wh_m).ln();
            let want_l = (t[0] - ln_g - mag_high(kh, wh_l).ln()).exp();
            let k2 = want_l * want_l * (wl_l * wl_l + 1.0) - wl_l * wl_l;
            kl = k2.max(4.0e-4).sqrt();
            let want_h = (t[2] - ln_g - mag_low(kl, wl_h).ln()).exp();
            let k2 = (want_h * want_h * (wh_h * wh_h + 1.0) - 1.0) / (wh_h * wh_h);
            kh = k2.max(4.0e-4).sqrt();
        }
        let mut g = ln_g.exp();

        // Passivity: the cascade must stay below unity everywhere.
        let mut worst = (g * kl).max(g * kh);
        for &(wl, wh) in &grid {
            let m = g * mag_low(kl, wl) * mag_high(kh, wh);
            worst = worst.max(m);
        }
        const CAP: f64 = 0.999_99;
        if worst > CAP {
            g *= CAP / worst;
        }
        Absorb { g, lo: Shelf::low(kl, kl_pole), hi: Shelf::high(kh, kh_pole) }
    }
}

type Vec3 = [f64; 3];

fn parity(x: usize) -> f32 {
    if x.count_ones() & 1 == 0 { 1.0 } else { -1.0 }
}

/// 8 or 16 line feedback delay network reverb, stereo in and out.
///
/// The output is the wet signal only (early reflections plus the tail); mix
/// it with the dry path yourself.
/// `new` and `set_sample_rate` allocate; `process` and the other setters do
/// not.
///
/// # Example
///
/// ```
/// use openplugin_dsp::{FdnMatrix, FdnReverb};
///
/// let mut reverb = FdnReverb::new(48_000.0, 8);
/// reverb.set_rt60(2.5, 2.0, 1.2); // seconds at the low, mid and high references
/// reverb.set_matrix(FdnMatrix::Hadamard);
/// reverb.set_predelay_ms(20.0);
/// let mut left = vec![0.0f32; 9_600];
/// let mut right = vec![0.0f32; 9_600];
/// left[0] = 1.0;
/// reverb.process(&mut left, &mut right);
/// assert!(right.iter().any(|s| s.abs() > 1e-4)); // the tail reaches both sides
/// assert!(left.iter().chain(&right).all(|s| s.is_finite()));
/// ```
#[derive(Clone, Debug)]
pub struct FdnReverb {
    sample_rate: f32,
    n: usize,
    lines: [Ring; 16],
    delays: [usize; 16],
    delays_f32: [f32; 16],
    max_d: f32,
    d_cur: [f32; 16],
    interp: [f32; 16],
    absorb: AbsorbLines,
    // Last all-pass index and coefficient per line, keyed on the delay bits.
    eta_d: [f32; 16],
    eta_i: [u32; 16],
    eta: [f32; 16],
    lfo_phase: [f32; 16],
    lfo_inc: [f32; 16],
    in_l: [f32; 16],
    in_r: [f32; 16],
    out_l: [f32; 16],
    out_r: [f32; 16],
    pre: PreDelay,
    early: EarlyReflections,
    // settings
    matrix: FdnMatrix,
    size: f32,
    rt60: [f32; 3],
    refs: [f32; 3],
    mod_depth: f32,
    mod_rate: f32,
    mod_samples: f32,
    width: f32,
    frozen: bool,
    in_gain: f32,
    in_coef: f32,
}

impl FdnReverb {
    /// Builds a network of `lines` delay lines (8 or 16; any other value is
    /// rounded to the nearest of the two) for `sample_rate`. Defaults: size 1,
    /// decay 2.5 s / 2 s / 1 s at 125 Hz / 1 kHz / 8 kHz, Householder matrix,
    /// modulation depth 0.25 at 0.8 Hz, width 1, pre-delay 0, early level 0.
    /// Allocates.
    pub fn new(sample_rate: f32, lines: usize) -> Self {
        let n = if lines >= 12 { 16 } else { 8 };
        let mut s = Self {
            sample_rate: 48_000.0,
            n,
            lines: std::array::from_fn(|_| Ring::new(0)),
            delays: [0; 16],
            delays_f32: [0.0; 16],
            max_d: 0.0,
            d_cur: [0.0; 16],
            interp: [0.0; 16],
            absorb: AbsorbLines::NEUTRAL,
            eta_d: [0.0; 16],
            eta_i: [0; 16],
            eta: [0.0; 16],
            lfo_phase: [0.0; 16],
            lfo_inc: [0.0; 16],
            in_l: [0.0; 16],
            in_r: [0.0; 16],
            out_l: [0.0; 16],
            out_r: [0.0; 16],
            pre: PreDelay::new(48_000.0, 1.0, 0.0),
            early: EarlyReflections::new(48_000.0),
            matrix: FdnMatrix::Householder,
            size: 1.0,
            rt60: [2.5, 2.0, 1.0],
            refs: [125.0, 1000.0, 8000.0],
            mod_depth: 0.25,
            mod_rate: 0.8,
            mod_samples: 0.0,
            width: 1.0,
            frozen: false,
            in_gain: 1.0,
            in_coef: 0.0,
        };
        s.early.set_level(0.0);
        s.build(sample_rate);
        s
    }

    /// Re-targets the network to a new rate: reallocates the buffers and
    /// clears the tail, keeps every setting. Not for the audio thread.
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let pre_ms = self.pre_delay_ms();
        let level = self.early.level();
        self.build(sample_rate);
        self.set_predelay_ms(pre_ms);
        self.early.set_level(level);
    }

    fn pre_delay_ms(&self) -> f32 {
        self.pre.target_samples() as f32 * 1000.0 / self.sample_rate
    }

    fn build(&mut self, sample_rate: f32) {
        let fs = effective_rate(sample_rate);
        self.sample_rate = fs;
        let n = self.n;
        let max_len = (f64::from(FDN_SIZE_RANGE.1) * BASE_MAX_MS * f64::from(fs) / 1000.0 * 1.1) as usize + 96 + (MOD_MAX_MS * 0.001 * fs) as usize * 2;
        for l in &mut self.lines[..n] {
            *l = Ring::new(max_len);
        }
        self.delays = [0; 16];
        self.delays_f32 = [0.0; 16];
        self.max_d = self.lines[0].max_delay();
        self.d_cur = [0.0; 16];
        self.interp = [0.0; 16];
        self.absorb = AbsorbLines::NEUTRAL;
        self.eta_d = [0.0; 16];
        self.eta_i = [0; 16];
        self.eta = [0.0; 16];
        self.lfo_phase = [0.0; 16];
        self.lfo_inc = [0.0; 16];
        let mut early = EarlyReflections::new(fs);
        early.set_level(self.early.level());
        early.set_pattern(crate::early::EarlyPattern::SmallRoom);
        self.early = early;
        self.pre = PreDelay::new(fs, FDN_MAX_PREDELAY_MS, 0.0);
        for i in 0..n {
            self.in_l[i] = parity(i & 3) / (n as f32).sqrt();
            self.in_r[i] = parity(i & 5) / (n as f32).sqrt();
            self.out_l[i] = parity(i & 1) * OUT_GAIN;
            self.out_r[i] = parity((i >> 1) & 1) * OUT_GAIN;
        }
        self.in_coef = 1.0 - (-1.0 / (0.01 * fs)).exp();
        self.in_gain = if self.frozen { 0.0 } else { 1.0 };
        self.layout_delays();
        self.start_reads();
        self.update_mod();
        self.design();
    }

    /// Read positions at the current lengths and the modulation at its start.
    fn start_reads(&mut self) {
        for i in 0..self.n {
            self.d_cur[i] = self.delays[i] as f32;
            // Radians, spread over a whole turn: the shifts of all lines together start at zero.
            self.lfo_phase[i] = std::f32::consts::TAU * i as f32 / self.n as f32;
        }
    }

    /// Picks prime delay lengths for the current size and rate.
    fn layout_delays(&mut self) {
        let n = self.n;
        let fs = f64::from(self.sample_rate);
        let mut prev = 0usize;
        for i in 0..n {
            let frac = i as f64 / (n - 1) as f64;
            let ms = BASE_MIN_MS * (BASE_MAX_MS / BASE_MIN_MS).powf(frac) * f64::from(self.size);
            let target = ((ms * fs / 1000.0).round() as usize).max(8);
            let mut p = next_prime(target);
            if p <= prev {
                p = next_prime(prev + 1);
            }
            self.delays[i] = p;
            self.delays_f32[i] = p as f32;
            prev = p;
        }
    }

    fn update_mod(&mut self) {
        let fs = self.sample_rate;
        let shortest = self.delays.first().copied().unwrap_or(8) as f32;
        let max_excursion = (shortest * 0.25 - 2.0).max(0.0);
        self.mod_samples = (self.mod_depth * MOD_MAX_MS * 0.001 * fs).min(max_excursion);
        let n = self.n;
        for i in 0..n {
            let spread = 0.7 + 0.6 * i as f32 / (n - 1) as f32;
            self.lfo_inc[i] = std::f32::consts::TAU * self.mod_rate * spread / fs;
        }
    }

    fn effective_rt(&self) -> [f64; 3] {
        if self.frozen {
            [f64::from(FDN_FREEZE_RT60); 3]
        } else {
            [f64::from(self.rt60[0]), f64::from(self.rt60[1]), f64::from(self.rt60[2])]
        }
    }

    fn design(&mut self) {
        let rt = self.effective_rt();
        let refs = [f64::from(self.refs[0]), f64::from(self.refs[1]), f64::from(self.refs[2])];
        let fs = f64::from(self.sample_rate);
        let line = design_absorption(fs, rt, refs);
        for i in 0..self.n {
            // Keep the filter states across redesigns; only the coefficients move.
            let new = line(self.delays[i] as f64);
            self.absorb.g[i] = new.g;
            self.absorb.lo_b0[i] = new.lo.b0;
            self.absorb.lo_b1[i] = new.lo.b1;
            self.absorb.lo_a1[i] = new.lo.a1;
            self.absorb.hi_b0[i] = new.hi.b0;
            self.absorb.hi_b1[i] = new.hi.b1;
            self.absorb.hi_a1[i] = new.hi.a1;
        }
    }

    /// Number of delay lines (8 or 16).
    pub fn lines(&self) -> usize {
        self.n
    }

    /// The real sample rate in use.
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// Current delay line lengths in samples (distinct primes, so mutually prime).
    pub fn delay_lengths(&self) -> &[usize] {
        &self.delays[..self.n]
    }

    /// Reverberation time, in seconds for -60 dB, at the three reference
    /// frequencies. Values are clamped to [`FDN_RT60_RANGE`]; NaN is ignored.
    pub fn set_rt60(&mut self, low: f32, mid: f32, high: f32) {
        let mut v = self.rt60;
        for (slot, x) in v.iter_mut().zip([low, mid, high]) {
            if x.is_finite() {
                *slot = x.clamp(FDN_RT60_RANGE.0, FDN_RT60_RANGE.1);
            }
        }
        if v != self.rt60 {
            self.rt60 = v;
            self.design();
        }
    }

    /// The decay time settings (low, mid, high), seconds.
    pub fn rt60(&self) -> (f32, f32, f32) {
        (self.rt60[0], self.rt60[1], self.rt60[2])
    }

    /// The frequencies at which the three decay times hold (Hz, increasing;
    /// they are kept at least 1.2x apart and below 0.45 of the sample rate).
    pub fn set_reference_hz(&mut self, low: f32, mid: f32, high: f32) {
        let mut v = self.refs;
        for (slot, x) in v.iter_mut().zip([low, mid, high]) {
            if x.is_finite() && x > 1.0 {
                *slot = x;
            }
        }
        if v != self.refs {
            self.refs = v;
            self.design();
        }
    }

    /// Delay length scale, `0.2..=4.0`. The lines glide to their new lengths
    /// (at most 2 % pitch bend), so turning it does not click.
    pub fn set_size(&mut self, size: f32) {
        let clamped = size.clamp(FDN_SIZE_RANGE.0, FDN_SIZE_RANGE.1);
        if size.is_finite() && clamped != self.size {
            self.size = clamped;
            self.layout_delays();
            self.update_mod();
            self.design();
        }
    }

    /// Selects the feedback matrix. Takes effect at the next sample.
    pub fn set_matrix(&mut self, matrix: FdnMatrix) {
        self.matrix = matrix;
    }

    /// Modulation depth `0.0..=1.0` (up to 0.15 ms peak excursion, limited to a
    /// quarter of the shortest line) and rate in hertz (`0.05..=5`; each line
    /// runs at 0.7 to 1.3 times the rate).
    pub fn set_modulation(&mut self, depth: f32, rate_hz: f32) {
        if depth.is_finite() {
            self.mod_depth = depth.clamp(0.0, 1.0);
        }
        if rate_hz.is_finite() {
            self.mod_rate = rate_hz.clamp(0.05, 5.0);
        }
        self.update_mod();
    }

    /// Pre-delay in milliseconds, `0..=500`; glides when changed.
    pub fn set_predelay_ms(&mut self, ms: f32) {
        self.pre.set_ms(self.sample_rate, ms);
    }

    /// Stereo width of the wet output: `0.0` mono, `1.0` as built, up to `2.0`.
    pub fn set_width(&mut self, width: f32) {
        if width.is_finite() {
            self.width = width.clamp(0.0, 2.0);
        }
    }

    /// Freeze: input is faded out over about 10 ms and every band decays with
    /// [`FDN_FREEZE_RT60`] so the tail holds. Loop gain stays below one, so the
    /// output is bounded.
    pub fn set_freeze(&mut self, frozen: bool) {
        if self.frozen != frozen {
            self.frozen = frozen;
            self.design();
        }
    }

    /// Whether freeze is on.
    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    /// The early reflections stage (added to the wet output, fed by the
    /// pre-delayed input). Its level starts at 0, i.e. off.
    pub fn early_mut(&mut self) -> &mut EarlyReflections {
        &mut self.early
    }

    /// Samples after the input stops until the wet output is 60 dB down: the
    /// longest decay time, the pre-delay, and the longest line. While
    /// [`Self::is_frozen`] the tail is infinite; report `Tail::Infinite`.
    pub fn tail_samples(&self) -> usize {
        let rt = self.rt60.iter().fold(0.0f32, |a, b| a.max(*b));
        let longest = self.delays[self.n - 1];
        let early = self.early.longest_tap_samples();
        (rt * self.sample_rate).ceil() as usize + self.pre.target_samples() + longest.max(early)
    }

    /// Clears every delay and filter state, ends a glide of the size and starts
    /// the modulation again, so the output is that of a new instance with the
    /// same settings.
    pub fn reset(&mut self) {
        for l in &mut self.lines {
            l.clear();
        }
        self.start_reads();
        self.interp.fill(0.0);
        self.absorb.lo_s = [0.0; 16];
        self.absorb.hi_s = [0.0; 16];
        self.pre.reset();
        self.early.reset();
        self.in_gain = if self.frozen { 0.0 } else { 1.0 };
    }

    /// One stereo frame in, the wet frame out.
    pub fn process_frame(&mut self, in_l: f32, in_r: f32) -> (f32, f32) {
        let target = if self.frozen { 0.0 } else { 1.0 };
        self.in_gain += (target - self.in_gain) * self.in_coef;
        let (pl, pr) = self.pre.process(clean(in_l), clean(in_r));
        let (pl, pr) = (pl * self.in_gain, pr * self.in_gain);
        let (el, er) = self.early.process_frame(pl, pr);
        let (wl, wr) = match self.n {
            16 => self.lines_frame::<16>(pl, pr),
            _ => self.lines_frame::<8>(pl, pr),
        };
        let (ol, or) = (wl + el, wr + er);
        if !(ol.is_finite() && or.is_finite()) {
            self.reset();
            return (0.0, 0.0);
        }
        apply_width(ol, or, self.width)
    }

    /// The delay lines, absorption, feedback matrix and injection for `N` lines.
    fn lines_frame<const N: usize>(&mut self, pl: f32, pr: f32) -> (f32, f32) {
        let mod_samples = self.mod_samples;
        let mut shifts = [0.0f32; N];
        if mod_samples > 0.0 {
            let lfo_phase = &mut self.lfo_phase[..N];
            let lfo_inc = &self.lfo_inc[..N];
            for i in 0..N {
                let ph = lfo_phase[i];
                let mut next = ph + lfo_inc[i];
                if next > std::f32::consts::TAU {
                    next -= std::f32::consts::TAU;
                }
                lfo_phase[i] = next;
                shifts[i] = ph.sin() * mod_samples;
            }
        }

        let mut raw = [0.0f32; N];
        let d_cur = &mut self.d_cur[..N];
        let delays = &self.delays_f32[..N];
        let interp = &mut self.interp[..N];
        let lines = &mut self.lines[..N];
        let eta_d = &mut self.eta_d[..N];
        let eta_i = &mut self.eta_i[..N];
        let eta_c = &mut self.eta[..N];
        let max_d = self.max_d;
        let mut idx = [0u32; 4];
        for i in (0..N).step_by(4) {
            let c = F4::load(&d_cur[i..]);
            let t = F4::load(&delays[i..]);
            let step = t.sub(c).clamp(-SLEW, SLEW);
            let c = c.add(step);
            c.store(&mut d_cur[i..]);
            let d = c.add(F4::load(&shifts[i..])).clamp(2.0, max_d);
            let (ii, eta) = if d.same_bits(F4::load(&eta_d[i..])) {
                (I4::load(&eta_i[i..]), F4::load(&eta_c[i..]))
            } else {
                let ii = d.sub(F4::splat(0.5)).to_i32();
                let delta = d.sub(F4::from_i32(ii));
                let eta = F4::splat(1.0).sub(delta).div(F4::splat(1.0).add(delta));
                d.store(&mut eta_d[i..]);
                ii.store(&mut eta_i[i..]);
                eta.store(&mut eta_c[i..]);
                (ii, eta)
            };
            ii.store(&mut idx);
            let a = F4::new([lines[i].at(idx[0] as usize), lines[i + 1].at(idx[1] as usize), lines[i + 2].at(idx[2] as usize), lines[i + 3].at(idx[3] as usize)]);
            let b = F4::new([
                lines[i].at(idx[0] as usize + 1),
                lines[i + 1].at(idx[1] as usize + 1),
                lines[i + 2].at(idx[2] as usize + 1),
                lines[i + 3].at(idx[3] as usize + 1),
            ]);
            let state = F4::load(&interp[i..]);
            let y = eta.mul(a).add(b).sub(eta.mul(state));
            y.flush(1.0e-20, 1.0e18).store(&mut interp[i..]);
            y.store(&mut raw[i..]);
        }

        let mut y = [0.0f32; N];
        let absorb = &mut self.absorb;
        for i in (0..N).step_by(2) {
            let x = D2::from_f32(&raw[i..]);
            let ylo = D2::load(&absorb.lo_b0[i..]).mul(x).add(D2::load(&absorb.lo_s[i..]));
            let s = D2::load(&absorb.lo_b1[i..]).mul(x).sub(D2::load(&absorb.lo_a1[i..]).mul(ylo));
            s.flush64(1.0e-30, 1.0e18).store(&mut absorb.lo_s[i..]);
            let yhi = D2::load(&absorb.hi_b0[i..]).mul(ylo).add(D2::load(&absorb.hi_s[i..]));
            let s = D2::load(&absorb.hi_b1[i..]).mul(ylo).sub(D2::load(&absorb.hi_a1[i..]).mul(yhi));
            s.flush64(1.0e-30, 1.0e18).store(&mut absorb.hi_s[i..]);
            yhi.mul(D2::load(&absorb.g[i..])).to_f32_store(&mut y[i..]);
        }

        let mut wl = 0.0;
        let mut wr = 0.0;
        let out_l = &self.out_l[..N];
        let out_r = &self.out_r[..N];
        for i in 0..N {
            let v = y[i];
            wl += v * out_l[i];
            wr += v * out_r[i];
        }

        match self.matrix {
            FdnMatrix::Householder => {
                let mut s = 0.0;
                for v in y.iter() {
                    s += *v;
                }
                s *= 2.0 / N as f32;
                for v in y.iter_mut() {
                    *v -= s;
                }
            }
            FdnMatrix::Hadamard => {
                let mut h = 1;
                while h < N {
                    let mut i = 0;
                    while i < N {
                        for j in i..i + h {
                            let (a, b) = (y[j], y[j + h]);
                            y[j] = a + b;
                            y[j + h] = a - b;
                        }
                        i += 2 * h;
                    }
                    h *= 2;
                }
                let norm = 1.0 / (N as f32).sqrt();
                for v in y.iter_mut() {
                    *v *= norm;
                }
            }
        }

        let in_l = &self.in_l[..N];
        let in_r = &self.in_r[..N];
        let plv = F4::splat(pl);
        let prv = F4::splat(pr);
        let mut z = [0.0f32; N];
        for i in (0..N).step_by(4) {
            let inj = F4::load(&in_l[i..]).mul(plv).add(F4::load(&in_r[i..]).mul(prv));
            let zz = F4::load(&y[i..]).add(inj).flush(1.0e-20, 1.0e18);
            zz.store(&mut z[i..]);
        }
        for (line, &v) in self.lines.iter_mut().zip(&z) {
            line.push(v);
        }
        (wl, wr)
    }

    /// In place: the buffers (equal length expected; the shorter governs) are
    /// replaced by the wet signal.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let (a, b) = self.process_frame(*l, *r);
            *l = a;
            *r = b;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gcd(a: usize, b: usize) -> usize {
        if b == 0 { a } else { gcd(b, a % b) }
    }

    #[test]
    fn lengths_are_mutually_prime_at_every_rate_and_size() {
        for &lines in &[8usize, 16] {
            for &fs in &[1_000.0f32, 8_000.0, 44_100.0, 48_000.0, 96_000.0, 192_000.0] {
                for &size in &[0.2f32, 1.0, 4.0] {
                    let mut r = FdnReverb::new(fs, lines);
                    r.set_size(size);
                    let d = r.delay_lengths();
                    assert_eq!(d.len(), lines);
                    for i in 0..d.len() {
                        for j in i + 1..d.len() {
                            assert_eq!(gcd(d[i], d[j]), 1, "{fs} {size}: {} {}", d[i], d[j]);
                        }
                    }
                    assert!(d.windows(2).all(|w| w[0] < w[1]));
                }
            }
        }
    }

    #[test]
    fn lengths_scale_with_rate_and_size() {
        let a = FdnReverb::new(48_000.0, 8);
        let b = FdnReverb::new(96_000.0, 8);
        let ratio = b.delay_lengths()[7] as f32 / a.delay_lengths()[7] as f32;
        assert!((ratio - 2.0).abs() < 0.01);
        let mut c = FdnReverb::new(48_000.0, 8);
        c.set_size(2.0);
        let ratio = c.delay_lengths()[3] as f32 / a.delay_lengths()[3] as f32;
        assert!((ratio - 2.0).abs() < 0.02);
    }

    #[test]
    fn absorption_hits_the_jot_gain_at_the_references() {
        let fs = 48_000.0;
        let d = 1999.0;
        let rt = [3.0, 2.0, 0.8];
        let a = design_absorption(fs, rt, [125.0, 1000.0, 8000.0])(d);
        // Evaluate the digital response of the realised filters.
        let resp = |f: f64| {
            let wv = 2.0 * PI * f / fs;
            let z1 = (wv.cos(), -wv.sin());
            let sh = |s: &Shelf| {
                let num = (s.b0 + s.b1 * z1.0, s.b1 * z1.1);
                let den = (1.0 + s.a1 * z1.0, s.a1 * z1.1);
                ((num.0 * num.0 + num.1 * num.1) / (den.0 * den.0 + den.1 * den.1)).sqrt()
            };
            a.g * sh(&a.lo) * sh(&a.hi)
        };
        for (f, r) in [(125.0, 3.0), (1000.0, 2.0), (8000.0, 0.8)] {
            let want = 10f64.powf(-3.0 * d / (fs * r));
            assert!((resp(f) / want - 1.0).abs() < 2e-3, "{f}: {} vs {want}", resp(f));
        }
    }

    #[test]
    fn the_modulation_of_the_lines_starts_spread_over_a_whole_turn() {
        for lines in [8usize, 16] {
            let r = FdnReverb::new(48_000.0, lines);
            let sum: f32 = r.lfo_phase[..lines].iter().map(|p| p.sin()).sum();
            assert!(sum.abs() < 1e-6 * lines as f32, "{lines} lines: the sines add up to {sum}");
        }
    }

    /// Left and right of `frames` frames after a unit impulse, as bits.
    fn impulse_bits(r: &mut FdnReverb, frames: usize) -> Vec<(u32, u32)> {
        (0..frames)
            .map(|i| {
                let x = if i == 0 { 1.0 } else { 0.0 };
                let (a, b) = r.process_frame(x, x);
                (a.to_bits(), b.to_bits())
            })
            .collect()
    }

    /// One second of noise, `reset`, then an impulse: two seconds with the bits of a fresh
    /// instance. A size change during the noise leaves the lines gliding, and `reset` ends that.
    #[test]
    fn reset_starts_again_like_a_fresh_instance() {
        let fs = 8_000.0f32;
        for lines in [8usize, 16] {
            for matrix in [FdnMatrix::Householder, FdnMatrix::Hadamard] {
                for (size, depth) in [(1.0f32, 0.25f32), (1.7, 0.0), (1.7, 0.25)] {
                    let case = format!("{lines} lines, {matrix:?}, size {size}, depth {depth}");
                    let mut used = FdnReverb::new(fs, lines);
                    let mut fresh = used.clone();
                    for r in [&mut used, &mut fresh] {
                        r.set_matrix(matrix);
                        r.set_modulation(depth, 0.8);
                    }
                    let mut seed = 7u32;
                    for i in 0..fs as usize {
                        if i == fs as usize / 2 {
                            used.set_size(size);
                        }
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        let x = (seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0;
                        used.process_frame(x, -0.5 * x);
                    }
                    used.reset();
                    if size != 1.0 {
                        fresh.set_size(size);
                        fresh.reset(); // or it would glide from size 1
                    }
                    let frames = 2 * fs as usize;
                    let (a, b) = (impulse_bits(&mut used, frames), impulse_bits(&mut fresh, frames));
                    let first = a.iter().zip(&b).position(|(x, y)| x != y);
                    assert_eq!(first, None, "{case}: first different frame");
                }
            }
        }
    }

    #[test]
    fn output_is_wet_only_and_nan_safe() {
        let mut r = FdnReverb::new(48_000.0, 8);
        let (a, b) = r.process_frame(1.0, 1.0);
        assert!(a == 0.0 && b == 0.0, "no direct path");
        let mut r = FdnReverb::new(48_000.0, 8);
        for _ in 0..2000 {
            let (a, b) = r.process_frame(f32::NAN, f32::INFINITY);
            assert!(a == 0.0 && b == 0.0);
        }
    }

    /// The line loop, absorption, matrix and injection without lanes or cache.
    fn plain_frame(f: &mut FdnReverb, in_l: f32, in_r: f32) -> (f32, f32) {
        let target = if f.frozen { 0.0 } else { 1.0 };
        f.in_gain += (target - f.in_gain) * f.in_coef;
        let (pl, pr) = f.pre.process(clean(in_l), clean(in_r));
        let (pl, pr) = (pl * f.in_gain, pr * f.in_gain);
        let (el, er) = f.early.process_frame(pl, pr);
        let n = f.n;
        let mut y = [0.0f32; 16];
        let mut wl = 0.0;
        let mut wr = 0.0;
        for i in 0..n {
            let c = f.d_cur[i];
            let t = f.delays[i] as f32;
            f.d_cur[i] = c + (t - c).clamp(-SLEW, SLEW);
            let shift = if f.mod_samples > 0.0 {
                let ph = f.lfo_phase[i];
                let mut next = ph + f.lfo_inc[i];
                if next > std::f32::consts::TAU {
                    next -= std::f32::consts::TAU;
                }
                f.lfo_phase[i] = next;
                ph.sin() * f.mod_samples
            } else {
                0.0
            };
            let d = (f.d_cur[i] + shift).clamp(2.0, f.lines[i].max_delay());
            let ii = (d - 0.5) as usize;
            let delta = d - ii as f32;
            let eta = (1.0 - delta) / (1.0 + delta);
            let raw = eta * f.lines[i].at(ii) + f.lines[i].at(ii + 1) - eta * f.interp[i];
            f.interp[i] = crate::reverb_common::flush(raw);
            let tick = |b0: f64, b1: f64, a1: f64, s: &mut f64, x: f64| {
                let y = b0 * x + *s;
                let st = b1 * x - a1 * y;
                let a = st.abs();
                *s = if (1.0e-30..1.0e18).contains(&a) { st } else { 0.0 };
                y
            };
            let x = f64::from(raw);
            let ylo = tick(f.absorb.lo_b0[i], f.absorb.lo_b1[i], f.absorb.lo_a1[i], &mut f.absorb.lo_s[i], x);
            let yhi = tick(f.absorb.hi_b0[i], f.absorb.hi_b1[i], f.absorb.hi_a1[i], &mut f.absorb.hi_s[i], ylo);
            let v = (yhi * f.absorb.g[i]) as f32;
            y[i] = v;
            wl += v * f.out_l[i];
            wr += v * f.out_r[i];
        }
        match f.matrix {
            FdnMatrix::Householder => {
                let mut s = 0.0;
                for v in &y[..n] {
                    s += *v;
                }
                s *= 2.0 / n as f32;
                for v in &mut y[..n] {
                    *v -= s;
                }
            }
            FdnMatrix::Hadamard => {
                let mut h = 1;
                while h < n {
                    let mut i = 0;
                    while i < n {
                        for j in i..i + h {
                            let (a, b) = (y[j], y[j + h]);
                            y[j] = a + b;
                            y[j + h] = a - b;
                        }
                        i += 2 * h;
                    }
                    h *= 2;
                }
                let norm = 1.0 / (n as f32).sqrt();
                for v in &mut y[..n] {
                    *v *= norm;
                }
            }
        }
        for (i, &v) in y[..n].iter().enumerate() {
            let inj = f.in_l[i] * pl + f.in_r[i] * pr;
            f.lines[i].push(crate::reverb_common::flush(v + inj));
        }
        let (ol, or) = (wl + el, wr + er);
        if !(ol.is_finite() && or.is_finite()) {
            f.reset();
            return (0.0, 0.0);
        }
        apply_width(ol, or, f.width)
    }

    #[test]
    fn lanes_and_cache_match_the_plain_frame() {
        for lines in [8usize, 16] {
            for matrix in [FdnMatrix::Householder, FdnMatrix::Hadamard] {
                for (size, depth) in [(1.0f32, 0.25f32), (1.7, 0.0), (1.3, 0.5)] {
                    let mut a = FdnReverb::new(8_000.0, lines);
                    let mut b = a.clone();
                    for r in [&mut a, &mut b] {
                        r.set_matrix(matrix);
                        r.set_size(size);
                        r.set_modulation(depth, 0.8);
                        r.early_mut().set_level(0.4);
                        r.set_predelay_ms(5.0);
                        r.set_width(0.7);
                        r.set_rt60(1.5, 1.0, 0.5);
                    }
                    let mut seed = 3u32;
                    let mut next = || {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        (seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0
                    };
                    for i in 0..4_000 {
                        if i == 1_000 {
                            for r in [&mut a, &mut b] {
                                r.set_size(2.1);
                            }
                        }
                        if i == 2_000 {
                            for r in [&mut a, &mut b] {
                                r.reset();
                            }
                        }
                        if i == 3_000 {
                            for r in [&mut a, &mut b] {
                                r.set_modulation(0.0, 0.8);
                                r.set_rt60(2.0, 1.5, 0.7);
                            }
                        }
                        let (l, r) = (next(), next());
                        let got = a.process_frame(l, r);
                        let want = plain_frame(&mut b, l, r);
                        assert_eq!(got.0.to_bits(), want.0.to_bits(), "{lines} {matrix:?} {size} {depth} frame {i} L");
                        assert_eq!(got.1.to_bits(), want.1.to_bits(), "{lines} {matrix:?} {size} {depth} frame {i} R");
                    }
                }
            }
        }
    }

    #[test]
    fn repeated_reference_hz_matches_a_redesign() {
        for lines in [8usize, 16] {
            let mut a = FdnReverb::new(48_000.0, lines);
            let mut b = a.clone();
            for r in [&mut a, &mut b] {
                r.set_rt60(2.0, 1.5, 0.8);
                r.set_size(1.3);
                r.early_mut().set_level(0.3);
                r.set_modulation(0.3, 1.0);
            }
            // `a` keeps the same references; `b` moves them away and back, forcing a redesign.
            a.set_reference_hz(125.0, 1000.0, 8000.0);
            b.set_reference_hz(300.0, 1200.0, 6000.0);
            b.set_reference_hz(125.0, 1000.0, 8000.0);
            let mut seed = 11u32;
            let mut next = || {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0
            };
            for i in 0..2_000 {
                if i == 500 {
                    for r in [&mut a, &mut b] {
                        r.reset();
                    }
                }
                if i == 1_000 {
                    for r in [&mut a, &mut b] {
                        r.set_rt60(1.2, 0.9, 0.4);
                        r.set_size(0.8);
                    }
                    a.set_reference_hz(125.0, 1000.0, 8000.0);
                    b.set_reference_hz(200.0, 1000.0, 8000.0);
                    b.set_reference_hz(125.0, 1000.0, 8000.0);
                }
                let (l, r) = (next(), next());
                let (ga, gb) = (a.process_frame(l, r), b.process_frame(l, r));
                assert_eq!(ga.0.to_bits(), gb.0.to_bits(), "{lines} frame {i} L");
                assert_eq!(ga.1.to_bits(), gb.1.to_bits(), "{lines} frame {i} R");
            }
        }
    }

    #[test]
    fn repeated_size_and_rt60_match_a_single_set() {
        for lines in [8usize, 16] {
            let mut a = FdnReverb::new(48_000.0, lines);
            let mut b = a.clone();
            for r in [&mut a, &mut b] {
                r.set_matrix(FdnMatrix::Householder);
                r.set_size(1.3);
                r.set_rt60(2.0, 1.5, 0.8);
                r.set_modulation(0.3, 1.0);
                r.set_predelay_ms(5.0);
                r.early_mut().set_level(0.4);
            }
            // Second calls with the same values and with NaN must change nothing.
            a.set_size(1.3);
            a.set_size(f32::NAN);
            a.set_rt60(2.0, 1.5, 0.8);
            a.set_rt60(f32::NAN, f32::NAN, f32::NAN);
            a.set_rt60(f32::NAN, 1.5, 0.8);
            let mut seed = 17u32;
            let mut next = || {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0
            };
            for i in 0..2_000 {
                if i == 500 {
                    for r in [&mut a, &mut b] {
                        r.reset();
                    }
                }
                if i == 1_000 {
                    for r in [&mut a, &mut b] {
                        r.set_size(2.0);
                        r.set_rt60(1.2, 0.9, 0.4);
                    }
                    a.set_size(2.0);
                    a.set_size(f32::NAN);
                    a.set_rt60(1.2, 0.9, 0.4);
                    a.set_rt60(f32::NAN, f32::NAN, f32::NAN);
                }
                let (l, r) = (next(), next());
                let (ga, gb) = (a.process_frame(l, r), b.process_frame(l, r));
                assert_eq!(ga.0.to_bits(), gb.0.to_bits(), "{lines} frame {i} L");
                assert_eq!(ga.1.to_bits(), gb.1.to_bits(), "{lines} frame {i} R");
            }
        }
    }

    #[test]
    fn setters_ignore_nan() {
        let mut r = FdnReverb::new(48_000.0, 16);
        r.set_rt60(f32::NAN, f32::INFINITY, -4.0);
        let (l, m, h) = r.rt60();
        assert_eq!((l, m), (2.5, 2.0));
        assert_eq!(h, FDN_RT60_RANGE.0);
        r.set_size(f32::NAN);
        r.set_width(f32::NAN);
        r.set_modulation(f32::NAN, f32::NAN);
        r.set_predelay_ms(f32::NAN);
    }
}
