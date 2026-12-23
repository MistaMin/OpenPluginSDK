//! The two detector tones of a channel side by side: the 50 Hz tone in lane 0
//! and the 60 Hz tone in lane 1 of one two-lane `f64` vector, which is how
//! automatic mode runs them between two measurement block ends.
//!
//! Each lane does the operations of [`Tone::demodulate`] on its own tone's
//! values, in that order: one IEEE operation per lane and call, the sample
//! negated before it is multiplied, no fused multiply-add and no reordered
//! sum. The bits are therefore those of the scalar code, whatever carries the
//! lanes. The lanes are explicit vector values on aarch64 (NEON) and x86_64
//! (SSE2), where the compiler pairs only part of the same code written on
//! plain arrays, and a plain pair of `f64` on every other target.
//!
//! # The `unsafe` here
//!
//! Only the calls of the vector intrinsics below. Each of them takes and
//! returns values, none takes a pointer or touches memory, so the one
//! condition for calling them is that the processor has the instruction set.
//! Each implementation is compiled only where its instruction set is a
//! target feature of the build (`cfg(target_feature)`), so the code cannot
//! exist on a processor without it; no run-time detection is involved. The
//! floating-point control register (rounding, flush to zero, denormals are
//! zero) governs these vector instructions as it governs the scalar ones.

use super::{Cpx, Tone};

/// Two `f64` lanes. Every operation is the IEEE one, lane by lane.
pub(super) trait Two: Copy {
    /// `a` in lane 0, `b` in lane 1.
    fn two(a: f64, b: f64) -> Self;
    /// `a` in both lanes.
    fn splat(a: f64) -> Self;
    fn add(self, b: Self) -> Self;
    fn sub(self, b: Self) -> Self;
    fn mul(self, b: Self) -> Self;
    /// Lane 0, lane 1.
    fn get(self) -> [f64; 2];
}

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
#[allow(unused_unsafe)]
mod wide {
    use core::arch::aarch64::*;

    #[derive(Clone, Copy)]
    pub(super) struct Wide(float64x2_t);

    // SAFETY (whole impl): NEON is a target feature of this build (the `cfg`
    // above), and every intrinsic here works on values only.
    impl super::Two for Wide {
        #[inline(always)]
        fn two(a: f64, b: f64) -> Self {
            Wide(unsafe { vsetq_lane_f64::<1>(b, vdupq_n_f64(a)) })
        }
        #[inline(always)]
        fn splat(a: f64) -> Self {
            Wide(unsafe { vdupq_n_f64(a) })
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
        fn get(self) -> [f64; 2] {
            unsafe { [vgetq_lane_f64::<0>(self.0), vgetq_lane_f64::<1>(self.0)] }
        }
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[allow(unused_unsafe)]
mod wide {
    use core::arch::x86_64::*;

    #[derive(Clone, Copy)]
    pub(super) struct Wide(__m128d);

    // SAFETY (whole impl): SSE2 is a target feature of this build (the `cfg`
    // above), and every intrinsic here works on values only.
    impl super::Two for Wide {
        #[inline(always)]
        fn two(a: f64, b: f64) -> Self {
            // `_mm_set_pd` takes the high lane first.
            Wide(unsafe { _mm_set_pd(b, a) })
        }
        #[inline(always)]
        fn splat(a: f64) -> Self {
            Wide(unsafe { _mm_set1_pd(a) })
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
        fn get(self) -> [f64; 2] {
            unsafe { [_mm_cvtsd_f64(self.0), _mm_cvtsd_f64(_mm_unpackhi_pd(self.0, self.0))] }
        }
    }
}

/// The lanes as two plain `f64`: what every other target runs, and what the
/// tests compare the vector lanes with.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Copy)]
pub(super) struct Plain([f64; 2]);

impl Two for Plain {
    #[inline(always)]
    fn two(a: f64, b: f64) -> Self {
        Plain([a, b])
    }
    #[inline(always)]
    fn splat(a: f64) -> Self {
        Plain([a, a])
    }
    #[inline(always)]
    fn add(self, b: Self) -> Self {
        Plain([self.0[0] + b.0[0], self.0[1] + b.0[1]])
    }
    #[inline(always)]
    fn sub(self, b: Self) -> Self {
        Plain([self.0[0] - b.0[0], self.0[1] - b.0[1]])
    }
    #[inline(always)]
    fn mul(self, b: Self) -> Self {
        Plain([self.0[0] * b.0[0], self.0[1] * b.0[1]])
    }
    #[inline(always)]
    fn get(self) -> [f64; 2] {
        self.0
    }
}

#[cfg(any(
    all(target_arch = "aarch64", target_feature = "neon"),
    all(target_arch = "x86_64", target_feature = "sse2")
))]
use wide::Wide;
#[cfg(not(any(
    all(target_arch = "aarch64", target_feature = "neon"),
    all(target_arch = "x86_64", target_feature = "sse2")
)))]
use Plain as Wide;

/// A complex value per lane.
#[derive(Clone, Copy)]
struct Z<V> {
    re: V,
    im: V,
}

impl<V: Two> Z<V> {
    #[inline(always)]
    fn two(a: Cpx, b: Cpx) -> Self {
        Z {
            re: V::two(a.re, b.re),
            im: V::two(a.im, b.im),
        }
    }

    /// The value of lane `k`.
    #[inline(always)]
    fn lane(self, k: usize) -> Cpx {
        Cpx {
            re: self.re.get()[k],
            im: self.im.get()[k],
        }
    }
}

/// [`Tone::demodulate`] for both tones at once, statement for statement, over
/// samples that end neither tone's measurement block.
#[inline(always)]
fn run<V: Two>(tones: &mut [Tone; 2], dry: &[f64]) {
    let [a, b] = tones;
    let lp_fast = V::two(a.lp_fast, b.lp_fast);
    let lp_bank = V::two(a.lp_bank, b.lp_bank);
    let step_cos = V::two(a.step_cos, b.step_cos);
    let step_sin = V::two(a.step_sin, b.step_sin);
    let mut c1 = V::two(a.osc_cos, b.osc_cos);
    let mut s1 = V::two(a.osc_sin, b.osc_sin);
    let mut fast: [Z<V>; 4] = core::array::from_fn(|i| Z::two(a.fast[i], b.fast[i]));
    let mut harm: [(Z<V>, Z<V>); 4] = core::array::from_fn(|h| {
        (
            Z::two(a.harm[h].p1, b.harm[h].p1),
            Z::two(a.harm[h].p2, b.harm[h].p2),
        )
    });
    for x in dry {
        // The sample is negated first, as `-x * s1` is in the scalar code.
        let (x, minus_x) = (V::splat(*x), V::splat(-*x));

        let mut input = Z {
            re: x.mul(c1),
            im: minus_x.mul(s1),
        };
        for stage in &mut fast {
            stage.re = stage.re.add(lp_fast.mul(input.re.sub(stage.re)));
            stage.im = stage.im.add(lp_fast.mul(input.im.sub(stage.im)));
            input = *stage;
        }

        let (mut ck, mut sk) = (c1, s1);
        for (p1, p2) in &mut harm {
            p1.re = p1.re.add(lp_bank.mul(x.mul(ck).sub(p1.re)));
            p1.im = p1.im.add(lp_bank.mul(minus_x.mul(sk).sub(p1.im)));
            p2.re = p2.re.add(lp_bank.mul(p1.re.sub(p2.re)));
            p2.im = p2.im.add(lp_bank.mul(p1.im.sub(p2.im)));
            let next_c = ck.mul(c1).sub(sk.mul(s1));
            let next_s = sk.mul(c1).add(ck.mul(s1));
            ck = next_c;
            sk = next_s;
        }

        let next_cos = c1.mul(step_cos).sub(s1.mul(step_sin));
        let next_sin = s1.mul(step_cos).add(c1.mul(step_sin));
        c1 = next_cos;
        s1 = next_sin;
    }
    for (k, tone) in [a, b].into_iter().enumerate() {
        tone.osc_cos = c1.get()[k];
        tone.osc_sin = s1.get()[k];
        for (stage, lanes) in tone.fast.iter_mut().zip(&fast) {
            *stage = lanes.lane(k);
        }
        for (h, (p1, p2)) in tone.harm.iter_mut().zip(&harm) {
            h.p1 = p1.lane(k);
            h.p2 = p2.lane(k);
        }
        tone.block_left -= dry.len();
    }
}

/// Both tones over `dry`, which holds fewer samples than either tone has
/// left in its measurement block. No allocation; the loop is as long as
/// `dry`.
#[inline(never)]
pub(super) fn demodulate(tones: &mut [Tone; 2], dry: &[f64]) {
    run::<Wide>(tones, dry);
}

/// [`demodulate`] on plain pairs, whatever the target: the form of the
/// targets without vector lanes, for the tests.
#[cfg(test)]
pub(super) fn demodulate_plain(tones: &mut [Tone; 2], dry: &[f64]) {
    run::<Plain>(tones, dry);
}
