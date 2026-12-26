//! Recursive half-band filter for 2x oversampling with very little delay.
//!
//! The low-pass is `H(z) = (A0(z^2) + z^-1 A1(z^2)) / 2`, where `A0` and `A1`
//! are cascades of first-order all-passes `(a + z^-1) / (1 + a z^-1)`. Both run
//! at the base rate, so a pass costs one multiply per coefficient and base
//! sample. Structure and use for interpolation and decimation: R. A. Valenzuela
//! and A. G. Constantinides, "Digital signal processing schemes for efficient
//! interpolation and decimation", IEE Proc. G 130(6), 1983. The coefficients
//! are those of the elliptic half-band low-pass, whose pass-band ripple follows
//! from the stop band and is far below audibility.
//!
//! The price is the phase: the delay grows towards the pass-band edge. For the
//! example below a round trip delays 100 Hz by 3.6 base samples, 10 kHz by 4.4,
//! 20 kHz by 11.5 and the edge at 22.08 kHz by 19.7. Where the phase has to
//! stay linear use [`crate::LinearPhaseOversampler`].

use std::f64::consts::{FRAC_PI_4, PI, TAU};

/// Most coefficients a design may use.
const MAX_COEFFS: usize = 16;

/// Why [`IirHalfband::design`] refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum IirHalfbandError {
    /// A value is not finite, the pass band does not end between 0 and the
    /// base Nyquist frequency, or the stop band is not 10 to 130 dB.
    BadSpec,
    /// The transition is too narrow for this stop band: it would take more
    /// than 16 coefficients.
    TooSteep,
}

/// 2x oversampling with a recursive half-band filter; see the module
/// documentation. One instance per channel holds separate state for the way up
/// and the way down. Plain state: nothing here allocates.
///
/// # Example
///
/// ```
/// use openplugin_dsp::IirHalfband;
///
/// let mut os = IirHalfband::design(48_000.0, 22_080.0, 90.0).unwrap();
/// let input = [0.5f32; 256];
/// let mut oversampled = [0.0f32; 512];
/// os.upsample_2x(&input, &mut oversampled);
/// // ... the non-linear stage runs at 96 kHz here ...
/// let mut output = [0.0f32; 256];
/// os.downsample_2x(&oversampled, &mut output);
/// assert!((output[255] - 0.5).abs() < 1e-3); // DC passes at unity
///
/// let round_trip = 2.0 * os.group_delay_base_samples(100.0, 48_000.0);
/// assert!((round_trip - 3.57).abs() < 0.01);
/// ```
#[derive(Clone, Debug)]
pub struct IirHalfband {
    /// Rising; the even ones belong to `A0`, the odd ones to `A1`.
    coeffs: [f64; MAX_COEFFS],
    count: usize,
    up: [[f64; 2]; MAX_COEFFS],
    down: [[f64; 2]; MAX_COEFFS],
    /// The last odd oversampled input, which `A1` meets one sample late.
    late: f64,
}

impl IirHalfband {
    /// Design for a base rate `sample_rate`, pass-band edge `passband_hz`
    /// (below the base Nyquist, e.g. 20 kHz at 44.1 kHz) and stop-band
    /// attenuation `stopband_db` (10 to 130). The stop band starts at
    /// `sample_rate - passband_hz`. Does not allocate, but is for `prepare`,
    /// not for the audio thread.
    pub fn design(
        sample_rate: f64,
        passband_hz: f64,
        stopband_db: f64,
    ) -> Result<Self, IirHalfbandError> {
        if !(sample_rate.is_finite()
            && passband_hz > 0.0
            && passband_hz < sample_rate / 2.0
            && (10.0..=130.0).contains(&stopband_db))
        {
            return Err(IirHalfbandError::BadSpec);
        }
        // Closer to Nyquist the series below is not accurate.
        if passband_hz > 0.4995 * sample_rate {
            return Err(IirHalfbandError::TooSteep);
        }
        // Selectivity of the analogue prototype: the ratio of the prewarped
        // edges, which lie mirrored about a quarter of the high rate.
        let k = (FRAC_PI_4 * 2.0 * passband_hz / sample_rate).tan().powi(2);
        let k_prime = ((1.0 - k) * (1.0 + k)).sqrt();
        // Nome of the elliptic functions, by the usual series in e. The form
        // of e avoids the difference 1 - sqrt(k') for small k.
        let e = 0.5 * k * k / ((1.0 + k_prime) * (1.0 + k_prime.sqrt()).powi(2));
        let q = e + 2.0 * e.powi(5) + 15.0 * e.powi(9) + 150.0 * e.powi(13);
        // Degree equation; in a half-band the ripple is fixed by the stop band.
        let stop = 10f64.powf(stopband_db / 10.0) - 1.0;
        let order = ((16.0 * stop * stop).ln() / -q.ln()).ceil();
        if !order.is_finite() {
            return Err(IirHalfbandError::BadSpec);
        }
        // An odd order of at least 3 has (order - 1) / 2 coefficients.
        let count = (order.max(3.0) / 2.0).floor();
        if count > MAX_COEFFS as f64 {
            return Err(IirHalfbandError::TooSteep);
        }
        let count = count as usize;
        let mut coeffs = [0.0; MAX_COEFFS];
        for (i, coeff) in coeffs[..count].iter_mut().enumerate() {
            // sn() at this pole by its theta series; q < 0.5, so 8 terms do.
            let angle = PI * (i + 1) as f64 / (2 * count + 1) as f64;
            let (mut num, mut den) = (0.0, 0.5);
            for m in 0..8 {
                let sign = if m % 2 == 0 { 1.0 } else { -1.0 };
                num += sign * q.powi(m * (m + 1)) * (f64::from(2 * m + 1) * angle).sin();
                if m > 0 {
                    den += sign * q.powi(m * m) * (f64::from(2 * m) * angle).cos();
                }
            }
            let sn2 = q.sqrt() * (num / den).powi(2);
            let pole = ((1.0 - sn2 * k) * (1.0 - sn2 / k)).sqrt() / (1.0 + sn2);
            *coeff = (1.0 - pole) / (1.0 + pole);
        }
        if !coeffs[..count].iter().all(|a| *a > 0.0 && *a < 1.0) {
            return Err(IirHalfbandError::BadSpec);
        }
        let clear = [[0.0; 2]; MAX_COEFFS];
        Ok(Self { coeffs, count, up: clear, down: clear, late: 0.0 })
    }

    /// Clears the filter state of both directions.
    pub fn reset(&mut self) {
        self.up = [[0.0; 2]; MAX_COEFFS];
        self.down = [[0.0; 2]; MAX_COEFFS];
        self.late = 0.0;
    }

    /// Group delay of one pass in base-rate samples at `freq_hz` (a round trip
    /// is twice this).
    pub fn group_delay_base_samples(&self, freq_hz: f64, sample_rate: f64) -> f64 {
        let cos = (TAU * freq_hz / sample_rate).cos();
        let sections: f64 = self.coeffs[..self.count]
            .iter()
            .map(|a| (1.0 - a * a) / (1.0 + 2.0 * a * cos + a * a))
            .sum();
        // The two branches average, and the odd one is half a base sample late.
        0.5 * sections + 0.25
    }

    /// Doubles the rate: two output samples per input sample, for as many
    /// input samples as both slices hold. Non-finite input counts as 0.
    pub fn upsample_2x(&mut self, input: &[f32], output: &mut [f32]) {
        if input.len() >= 4 && output.len() >= 8 && self.count > 0 {
            let n = input.len().min(output.len() / 2);
            if n >= self.count.div_ceil(2) {
                self.wave_up(input, output);
                return;
            }
        }
        self.plain_up(input, output);
    }

    /// Halves the rate: one output sample per two input samples, for as many
    /// output samples as both slices hold. Non-finite input counts as 0.
    pub fn downsample_2x(&mut self, oversampled: &[f32], output: &mut [f32]) {
        if oversampled.len() >= 8 && output.len() >= 4 && self.count > 0 {
            let n = (oversampled.len() / 2).min(output.len());
            if n >= self.count.div_ceil(2) {
                self.wave_down(oversampled, output);
                return;
            }
        }
        self.plain_down(oversampled, output);
    }

    fn plain_up(&mut self, input: &[f32], output: &mut [f32]) {
        let coeffs = &self.coeffs[..self.count];
        #[cfg(target_arch = "x86_64")]
        for (x, pair) in input.iter().zip(output.chunks_exact_mut(2)) {
            let x = clean(*x);
            let (y0, y1) = lanes(coeffs, &mut self.up, x, x);
            pair[0] = crate::finite_f32(y0);
            pair[1] = crate::finite_f32(y1);
        }
        #[cfg(not(target_arch = "x86_64"))]
        for (x, pair) in input.iter().zip(output.chunks_exact_mut(2)) {
            let x = clean(*x);
            pair[0] = crate::finite_f32(branch(coeffs, &mut self.up, 0, x));
            pair[1] = crate::finite_f32(branch(coeffs, &mut self.up, 1, x));
        }
    }

    fn plain_down(&mut self, oversampled: &[f32], output: &mut [f32]) {
        let coeffs = &self.coeffs[..self.count];
        #[cfg(target_arch = "x86_64")]
        for (pair, y) in oversampled.chunks_exact(2).zip(output) {
            let (even, odd) = lanes(coeffs, &mut self.down, clean(pair[0]), self.late);
            self.late = clean(pair[1]);
            *y = crate::finite_f32(0.5 * (even + odd));
        }
        #[cfg(not(target_arch = "x86_64"))]
        for (pair, y) in oversampled.chunks_exact(2).zip(output) {
            let even = branch(coeffs, &mut self.down, 0, clean(pair[0]));
            let odd = branch(coeffs, &mut self.down, 1, self.late);
            self.late = clean(pair[1]);
            *y = crate::finite_f32(0.5 * (even + odd));
        }
    }

    #[inline(never)]
    fn wave_up(&mut self, input: &[f32], output: &mut [f32]) {
        let n = input.len().min(output.len() / 2);
        let mut dir = Up { input: &input[..n], output: &mut output[..2 * n] };
        wave_dispatch(&self.coeffs[..self.count], &mut self.up, n, &mut dir);
    }

    #[inline(always)]
    fn wave_down(&mut self, input: &[f32], output: &mut [f32]) {
        let n = (input.len() / 2).min(output.len());
        let mut dir = Down { input: &input[..2 * n], output: &mut output[..n], late: self.late };
        wave_dispatch(&self.coeffs[..self.count], &mut self.down, n, &mut dir);
        self.late = dir.late;
    }
}

/// 0 for a value that is not finite, and for one too small to matter.
#[inline]
fn clean(x: f32) -> f64 {
    if x.is_finite() { flush(f64::from(x)) } else { 0.0 }
}

#[inline]
fn flush(x: f64) -> f64 {
    if x.abs() < 1e-12 { 0.0 } else { x }
}

/// Two `f64` lanes, each doing the IEEE operation of the scalar code on its own
/// lane, with no fused multiply-add. NEON on aarch64, SSE2 on x86_64, plain
/// pairs elsewhere.
#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
mod v2 {
    use core::arch::aarch64::*;

    #[derive(Clone, Copy)]
    pub(super) struct V2(float64x2_t);

    impl V2 {
        #[inline(always)]
        pub fn zero() -> Self { Self::splat(0.0) }
        #[inline(always)]
        pub fn splat(a: f64) -> Self { unsafe { V2(vdupq_n_f64(a)) } }
        #[inline(always)]
        pub fn two(a: f64, b: f64) -> Self { unsafe { V2(vsetq_lane_f64::<1>(b, vdupq_n_f64(a))) } }
        #[inline(always)]
        pub fn sub(self, o: Self) -> Self { unsafe { V2(vsubq_f64(self.0, o.0)) } }
        #[inline(always)]
        pub fn mul(self, o: Self) -> Self { unsafe { V2(vmulq_f64(self.0, o.0)) } }
        #[inline(always)]
        pub fn add(self, o: Self) -> Self { unsafe { V2(vaddq_f64(self.0, o.0)) } }
        #[inline(always)]
        pub fn abs(self) -> Self { unsafe { V2(vabsq_f64(self.0)) } }
        #[inline(always)]
        pub fn lt(self, o: Self) -> Self { unsafe { V2(vreinterpretq_f64_u64(vcltq_f64(self.0, o.0))) } }
        #[inline(always)]
        pub fn select(mask: Self, yes: Self, no: Self) -> Self {
            unsafe { V2(vbslq_f64(vreinterpretq_u64_f64(mask.0), yes.0, no.0)) }
        }
        #[inline(always)]
        pub fn lanes(self) -> [f64; 2] {
            unsafe { [vgetq_lane_f64::<0>(self.0), vgetq_lane_f64::<1>(self.0)] }
        }
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
mod v2 {
    use core::arch::x86_64::*;

    #[derive(Clone, Copy)]
    pub(super) struct V2(__m128d);

    impl V2 {
        #[inline(always)]
        pub fn zero() -> Self { Self::splat(0.0) }
        #[inline(always)]
        pub fn splat(a: f64) -> Self { unsafe { V2(_mm_set1_pd(a)) } }
        #[inline(always)]
        pub fn two(a: f64, b: f64) -> Self { unsafe { V2(_mm_set_pd(b, a)) } }
        #[inline(always)]
        pub fn sub(self, o: Self) -> Self { unsafe { V2(_mm_sub_pd(self.0, o.0)) } }
        #[inline(always)]
        pub fn mul(self, o: Self) -> Self { unsafe { V2(_mm_mul_pd(self.0, o.0)) } }
        #[inline(always)]
        pub fn add(self, o: Self) -> Self { unsafe { V2(_mm_add_pd(self.0, o.0)) } }
        #[inline(always)]
        pub fn abs(self) -> Self {
            unsafe { V2(_mm_and_pd(self.0, _mm_castsi128_pd(_mm_set1_epi64x(0x7fff_ffff_ffff_ffff)))) }
        }
        #[inline(always)]
        pub fn lt(self, o: Self) -> Self { unsafe { V2(_mm_cmplt_pd(self.0, o.0)) } }
        #[inline(always)]
        pub fn select(mask: Self, yes: Self, no: Self) -> Self {
            unsafe { V2(_mm_or_pd(_mm_and_pd(mask.0, yes.0), _mm_andnot_pd(mask.0, no.0))) }
        }
        #[inline(always)]
        pub fn lanes(self) -> [f64; 2] {
            let mut out = [0.0; 2];
            unsafe { _mm_storeu_pd(out.as_mut_ptr(), self.0) };
            out
        }
    }
}

#[cfg(not(any(
    all(target_arch = "aarch64", target_feature = "neon"),
    all(target_arch = "x86_64", target_feature = "sse2")
)))]
mod v2 {
    #[derive(Clone, Copy)]
    pub(super) struct V2([f64; 2]);

    impl V2 {
        #[inline(always)]
        pub fn zero() -> Self { Self([0.0; 2]) }
        #[inline(always)]
        pub fn splat(a: f64) -> Self { Self([a, a]) }
        #[inline(always)]
        pub fn two(a: f64, b: f64) -> Self { Self([a, b]) }
        #[inline(always)]
        pub fn sub(self, o: Self) -> Self { Self([self.0[0] - o.0[0], self.0[1] - o.0[1]]) }
        #[inline(always)]
        pub fn mul(self, o: Self) -> Self { Self([self.0[0] * o.0[0], self.0[1] * o.0[1]]) }
        #[inline(always)]
        pub fn add(self, o: Self) -> Self { Self([self.0[0] + o.0[0], self.0[1] + o.0[1]]) }
        #[inline(always)]
        pub fn abs(self) -> Self { Self([self.0[0].abs(), self.0[1].abs()]) }
        #[inline(always)]
        pub fn lt(self, o: Self) -> Self {
            let m = |c: bool| f64::from_bits(0u64.wrapping_sub(c as u64));
            Self([m(self.0[0] < o.0[0]), m(self.0[1] < o.0[1])])
        }
        #[inline(always)]
        pub fn select(mask: Self, yes: Self, no: Self) -> Self {
            Self([
                f64::from_bits((mask.0[0].to_bits() & yes.0[0].to_bits()) | (!mask.0[0].to_bits() & no.0[0].to_bits())),
                f64::from_bits((mask.0[1].to_bits() & yes.0[1].to_bits()) | (!mask.0[1].to_bits() & no.0[1].to_bits())),
            ])
        }
        #[inline(always)]
        pub fn lanes(self) -> [f64; 2] { self.0 }
    }
}

use v2::V2;

#[inline(always)]
fn flush2(v: V2) -> V2 {
    let small = v.abs().lt(V2::splat(1e-12));
    V2::select(small, V2::zero(), v)
}

/// One section pair in two lanes: `y = a * (x - y1) + x1`, flush, then `[x, y]`.
#[inline(always)]
fn step_pair(a: V2, x: V2, x1: &mut V2, y1: &mut V2) -> V2 {
    let y = flush2(a.mul(x.sub(*y1)).add(*x1));
    *x1 = x;
    *y1 = y;
    y
}

/// One direction's input and output streams for the wavefront kernel.
trait Dir {
    fn input(&mut self, t: usize) -> V2;
    fn output(&mut self, t: usize, y: V2);
}

struct Up<'a> {
    input: &'a [f32],
    output: &'a mut [f32],
}

impl Dir for Up<'_> {
    #[inline(always)]
    fn input(&mut self, t: usize) -> V2 {
        V2::splat(clean(self.input[t]))
    }
    #[inline(always)]
    fn output(&mut self, t: usize, y: V2) {
        let [e, o] = y.lanes();
        self.output[2 * t] = crate::finite_f32(e);
        self.output[2 * t + 1] = crate::finite_f32(o);
    }
}

struct Down<'a> {
    input: &'a [f32],
    output: &'a mut [f32],
    late: f64,
}

impl Dir for Down<'_> {
    #[inline(always)]
    fn input(&mut self, t: usize) -> V2 {
        let even = clean(self.input[2 * t]);
        let odd = self.late;
        self.late = clean(self.input[2 * t + 1]);
        V2::two(even, odd)
    }
    #[inline(always)]
    fn output(&mut self, t: usize, y: V2) {
        let [e, o] = y.lanes();
        self.output[t] = crate::finite_f32(0.5 * (e + o));
    }
}

/// Wavefront across the section pairs: pair `j` at step `s` takes what pair
/// `j - 1` put out at step `s - 1`. Steps with all pairs busy are the steady
/// loop; the prologue and epilogue steps have only the pairs in flight.
#[inline(always)]
fn wave<const P: usize, D: Dir>(coeffs: &[f64], state: &mut [[f64; 2]; MAX_COEFFS], n: usize, dir: &mut D) {
    let count = coeffs.len();
    let mut a = [V2::zero(); P];
    let mut x1 = [V2::zero(); P];
    let mut y1 = [V2::zero(); P];
    let mut pipe = [V2::zero(); P];
    for j in 0..P {
        let e = 2 * j;
        let odd = e + 1 < count;
        a[j] = V2::two(coeffs[e], if odd { coeffs[e + 1] } else { 0.0 });
        x1[j] = V2::two(state[e][0], if odd { state[e + 1][0] } else { 0.0 });
        y1[j] = V2::two(state[e][1], if odd { state[e + 1][1] } else { 0.0 });
    }
    let odd_mask = if count % 2 == 1 { V2::two(0.0, f64::from_bits(u64::MAX)) } else { V2::zero() };
    for s in 0..P - 1 {
        let inp = dir.input(s);
        for j in (0..=s).rev() {
            let x = if j == 0 { inp } else { pipe[j - 1] };
            pipe[j] = step_pair(a[j], x, &mut x1[j], &mut y1[j]);
        }
    }
    if P == 1 {
        for s in 0..n {
            let inp = dir.input(s);
            let y = step_pair(a[0], inp, &mut x1[0], &mut y1[0]);
            let y_out = V2::select(odd_mask, inp, y);
            dir.output(s, y_out);
        }
    } else {
        for s in P - 1..n {
            let inp = dir.input(s);
            let x_last = pipe[P - 2];
            let y_last = step_pair(a[P - 1], x_last, &mut x1[P - 1], &mut y1[P - 1]);
            let y_out = V2::select(odd_mask, x_last, y_last);
            pipe[P - 1] = y_out;
            for j in (1..P - 1).rev() {
                let x = pipe[j - 1];
                pipe[j] = step_pair(a[j], x, &mut x1[j], &mut y1[j]);
            }
            pipe[0] = step_pair(a[0], inp, &mut x1[0], &mut y1[0]);
            dir.output(s - (P - 1), y_out);
        }
        for s in n..n + P - 1 {
            let lo = s - (n - 1);
            let x_last = pipe[P - 2];
            let y_last = step_pair(a[P - 1], x_last, &mut x1[P - 1], &mut y1[P - 1]);
            let y_out = V2::select(odd_mask, x_last, y_last);
            pipe[P - 1] = y_out;
            for j in (lo..P - 1).rev() {
                let x = pipe[j - 1];
                pipe[j] = step_pair(a[j], x, &mut x1[j], &mut y1[j]);
            }
            dir.output(s - (P - 1), y_out);
        }
    }
    for j in 0..P {
        let [xe, xo] = x1[j].lanes();
        let [ye, yo] = y1[j].lanes();
        let e = 2 * j;
        state[e][0] = xe;
        state[e][1] = ye;
        if e + 1 < count {
            state[e + 1][0] = xo;
            state[e + 1][1] = yo;
        }
    }
}

fn wave_dispatch<D: Dir>(coeffs: &[f64], state: &mut [[f64; 2]; MAX_COEFFS], n: usize, dir: &mut D) {
    match coeffs.len().div_ceil(2) {
        1 => wave::<1, D>(coeffs, state, n, dir),
        2 => wave::<2, D>(coeffs, state, n, dir),
        3 => wave::<3, D>(coeffs, state, n, dir),
        4 => wave::<4, D>(coeffs, state, n, dir),
        5 => wave::<5, D>(coeffs, state, n, dir),
        6 => wave::<6, D>(coeffs, state, n, dir),
        7 => wave::<7, D>(coeffs, state, n, dir),
        8 => wave::<8, D>(coeffs, state, n, dir),
        _ => {}
    }
}

#[cfg(target_arch = "x86_64")]
#[inline]
fn lanes(coeffs: &[f64], state: &mut [[f64; 2]; MAX_COEFFS], mut x0: f64, mut x1: f64) -> (f64, f64) {
    let mut i = 0;
    while i < coeffs.len() {
        x0 = step(coeffs[i], x0, &mut state[i]);
        if i + 1 < coeffs.len() {
            x1 = step(coeffs[i + 1], x1, &mut state[i + 1]);
        }
        i += 2;
    }
    (x0, x1)
}

#[cfg(target_arch = "x86_64")]
#[inline]
fn step(a: f64, x: f64, s: &mut [f64; 2]) -> f64 {
    let y = flush(a * (x - s[1]) + s[0]);
    s[0] = x;
    s[1] = y;
    y
}

#[cfg(not(target_arch = "x86_64"))]
#[inline]
fn branch(coeffs: &[f64], state: &mut [[f64; 2]; MAX_COEFFS], first: usize, mut x: f64) -> f64 {
    for (a, [x1, y1]) in coeffs.iter().zip(state).skip(first).step_by(2) {
        let y = flush(a * (x - *y1) + *x1);
        *x1 = x;
        *y1 = y;
        x = y;
    }
    x
}

#[cfg(test)]
mod tests {
    use super::*;

    fn standard() -> IirHalfband {
        IirHalfband::design(48_000.0, 22_080.0, 90.0).unwrap()
    }

    /// Level in dB and delay in high-rate samples of one pass, from the impulse
    /// response the upsampler gives. `freq` is in cycles per high-rate sample.
    fn response(h: &[f32], freq: f64) -> (f64, f64) {
        let (mut re, mut im, mut n_re, mut n_im) = (0.0, 0.0, 0.0, 0.0);
        for (n, v) in h.iter().enumerate() {
            let (s, c) = (TAU * freq * n as f64).sin_cos();
            let v = 0.5 * f64::from(*v);
            re += v * c;
            im -= v * s;
            n_re += n as f64 * v * c;
            n_im -= n as f64 * v * s;
        }
        let power = re * re + im * im;
        (10.0 * power.log10(), (n_re * re + n_im * im) / power)
    }

    fn impulse_response() -> Vec<f32> {
        let mut input = vec![0.0f32; 1_024];
        input[0] = 1.0;
        let mut h = vec![0.0f32; 2_048];
        standard().upsample_2x(&input, &mut h);
        h
    }

    #[test]
    fn the_coefficients_are_the_elliptic_half_band() {
        let want = [0.040633, 0.150505, 0.300757, 0.460775, 0.609524, 0.738504, 0.849224, 0.949743];
        let got = standard();
        assert_eq!(got.count, want.len());
        for (g, w) in got.coeffs.iter().zip(want) {
            assert!((g - w).abs() < 1e-6, "{g} instead of {w}");
        }
    }

    #[test]
    fn pass_band_stop_band_and_delay() {
        let h = impulse_response();
        let os = standard();
        for i in 0..=500 {
            let hz = 22_080.0 * f64::from(i) / 500.0;
            let (level, delay) = response(&h, hz / 96_000.0);
            assert!(level.abs() < 0.001, "{level} dB at {hz} Hz");
            let want = 2.0 * os.group_delay_base_samples(hz, 48_000.0);
            assert!((delay - want).abs() < 0.01, "{delay} against {want} at {hz} Hz");
            let hz = 25_920.0 + 22_080.0 * f64::from(i) / 500.0;
            let (level, _) = response(&h, hz / 96_000.0);
            assert!(level < -90.0, "{level} dB at {hz} Hz");
        }
        for (hz, want) in [(100.0, 3.567), (10_000.0, 4.42), (20_000.0, 11.5), (22_080.0, 19.7)] {
            let got = 2.0 * os.group_delay_base_samples(hz, 48_000.0);
            assert!((got - want).abs() < 0.05, "{got} instead of {want} at {hz} Hz");
        }
    }

    #[test]
    fn a_round_trip_delays_a_low_tone_as_reported() {
        let step = TAU * 100.0 / 48_000.0;
        let input: Vec<f32> = (0..9_600).map(|n| (step * n as f64).sin() as f32).collect();
        let (mut high, mut output) = (vec![0.0f32; 19_200], vec![0.0f32; 9_600]);
        let mut os = standard();
        os.upsample_2x(&input, &mut high);
        os.downsample_2x(&high, &mut output);
        let (mut re, mut im) = (0.0, 0.0);
        for (n, y) in output.iter().enumerate().skip(4_800) {
            let (s, c) = (step * n as f64).sin_cos();
            re += f64::from(*y) * s;
            im -= f64::from(*y) * c;
        }
        let delay = im.atan2(re) / step;
        let want = 2.0 * os.group_delay_base_samples(100.0, 48_000.0);
        assert!((delay - want).abs() < 0.01, "{delay} against {want}");
        assert!((re.hypot(im) / 2_400.0 - 1.0).abs() < 1e-5);
    }

    #[test]
    fn block_sizes_do_not_matter_and_silence_empties_the_state() {
        let input: Vec<f32> = (0..4_000).map(|n| ((n * n) as f32 * 0.37).sin()).collect();
        let run = |size: usize| {
            let mut os = standard();
            let mut output = vec![0.0f32; input.len()];
            for (x, y) in input.chunks(size).zip(output.chunks_mut(size)) {
                let mut high = vec![0.0f32; 2 * x.len()];
                os.upsample_2x(x, &mut high);
                os.downsample_2x(&high, y);
            }
            (os, output.iter().map(|y| y.to_bits()).collect::<Vec<_>>())
        };
        let (mut os, whole) = run(4_000);
        assert!(run(1).1 == whole && run(7).1 == whole && run(512).1 == whole);
        let (mut high, mut output) = (vec![0.0f32; 4_000], vec![0.0f32; 2_000]);
        os.upsample_2x(&[0.0; 2_000], &mut high);
        os.downsample_2x(&high, &mut output);
        assert!(os.up.iter().chain(&os.down).flatten().all(|s| *s == 0.0));
        assert_eq!(output[1_999], 0.0);
    }

    /// The pre-lane version of `upsample_2x`, for the bit-for-bit comparison.
    fn ref_branch(coeffs: &[f64], state: &mut [[f64; 2]; MAX_COEFFS], first: usize, mut x: f64) -> f64 {
        for (a, [x1, y1]) in coeffs.iter().zip(state).skip(first).step_by(2) {
            let y = flush(a * (x - *y1) + *x1);
            *x1 = x;
            *y1 = y;
            x = y;
        }
        x
    }

    fn ref_upsample(os: &mut IirHalfband, input: &[f32], output: &mut [f32]) {
        let coeffs = &os.coeffs[..os.count];
        for (x, pair) in input.iter().zip(output.chunks_exact_mut(2)) {
            let x = clean(*x);
            pair[0] = crate::finite_f32(ref_branch(coeffs, &mut os.up, 0, x));
            pair[1] = crate::finite_f32(ref_branch(coeffs, &mut os.up, 1, x));
        }
    }

    fn ref_downsample(os: &mut IirHalfband, oversampled: &[f32], output: &mut [f32]) {
        let coeffs = &os.coeffs[..os.count];
        for (pair, y) in oversampled.chunks_exact(2).zip(output) {
            let even = ref_branch(coeffs, &mut os.down, 0, clean(pair[0]));
            let odd = ref_branch(coeffs, &mut os.down, 1, os.late);
            os.late = clean(pair[1]);
            *y = crate::finite_f32(0.5 * (even + odd));
        }
    }

    fn same(a: &[f32], b: &[f32]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
    }

    #[test]
    fn the_lanes_match_the_plain_form_for_every_count_and_block_size() {
        let mut seed = 0x1234_5678u64;
        for count in 1..=MAX_COEFFS {
            let mut coeffs = [0.0; MAX_COEFFS];
            for (i, c) in coeffs[..count].iter_mut().enumerate() {
                *c = 0.04 + 0.90 * (i as f64 + 1.0) / (count as f64 + 1.0);
            }
            let make = || IirHalfband { coeffs, count, up: [[0.0; 2]; MAX_COEFFS], down: [[0.0; 2]; MAX_COEFFS], late: 0.0 };
            let (mut os, mut plain) = (make(), make());
            for round in 0..24 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let len = match round % 8 {
                    0 => 0,
                    1 => 1,
                    2 => 2,
                    3 => 3,
                    4 => 4,
                    5 => 7,
                    6 => 16,
                    _ => (seed % 48) as usize,
                };
                let input: Vec<f32> = (0..len)
                    .map(|n| (((seed.wrapping_add(n as u64 * 37)) >> 40) as f32 / (1u32 << 24) as f32 - 0.5) * 0.4)
                    .collect();
                let mut a = vec![7.0f32; 2 * len + 1];
                let mut b = a.clone();
                os.upsample_2x(&input, &mut a);
                ref_upsample(&mut plain, &input, &mut b);
                assert!(same(&a, &b), "up count {count} round {round}");
                let high: Vec<f32> = (0..2 * len + 1)
                    .map(|n| (((seed.wrapping_add(n as u64 * 53)) >> 40) as f32 / (1u32 << 24) as f32 - 0.5) * 0.4)
                    .collect();
                let mut c = vec![7.0f32; len + 1];
                let mut d = c.clone();
                os.downsample_2x(&high, &mut c);
                ref_downsample(&mut plain, &high, &mut d);
                assert!(same(&c, &d), "down count {count} round {round}");
                assert_eq!(os.late.to_bits(), plain.late.to_bits());
                for i in 0..MAX_COEFFS {
                    assert_eq!(os.up[i].map(f64::to_bits), plain.up[i].map(f64::to_bits), "up state count {count} round {round} section {i}");
                    assert_eq!(os.down[i].map(f64::to_bits), plain.down[i].map(f64::to_bits), "down state count {count} round {round} section {i}");
                }
            }
        }
    }

    #[test]
    fn bad_input_and_short_buffers() {
        let run = |bad: f32| {
            let mut os = standard();
            let (mut high, mut output) = ([0.0f32; 16], [0.0f32; 8]);
            os.upsample_2x(&[0.5, bad, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5], &mut high);
            high[5] = bad;
            os.downsample_2x(&high, &mut output);
            output
        };
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(run(bad), run(0.0));
        }
        let mut os = standard();
        let mut high = [7.0f32; 5];
        os.upsample_2x(&[0.0; 8], &mut high); // room for two input samples
        assert_eq!(high, [0.0, 0.0, 0.0, 0.0, 7.0]);
        let mut output = [7.0f32; 4];
        os.downsample_2x(&high[..4], &mut output);
        assert_eq!(output, [0.0, 0.0, 7.0, 7.0]);
    }

    #[test]
    fn designs_in_range_work_and_others_are_refused() {
        for rate in [44_100.0, 48_000.0, 192_000.0] {
            for edge in [0.001, 0.1, 0.3, 0.45] {
                for db in [10.0, 60.0, 100.0] {
                    let mut os = IirHalfband::design(rate, edge * rate, db).unwrap();
                    let mut input = [0.0f32; 512];
                    input[0] = 1.0;
                    let mut h = [0.0f32; 1_024];
                    os.upsample_2x(&input, &mut h);
                    for i in 0..=50 {
                        let up_to = edge * f64::from(i) / 50.0;
                        let (level, _) = response(&h, 0.5 - 0.5 * up_to);
                        assert!(level < 0.1 - db, "{level} dB for {rate} {edge} {db}");
                    }
                }
            }
        }
        for (rate, edge, db) in [
            (f64::NAN, 20_000.0, 90.0),
            (f64::INFINITY, 20_000.0, 90.0),
            (48_000.0, f64::NAN, 90.0),
            (48_000.0, 0.0, 90.0),
            (48_000.0, 24_000.0, 90.0),
            (-48_000.0, 20_000.0, 90.0),
            (48_000.0, 20_000.0, 5.0),
            (48_000.0, 20_000.0, f64::NAN),
            (48_000.0, 1e-300, 90.0),
        ] {
            assert_eq!(IirHalfband::design(rate, edge, db).unwrap_err(), IirHalfbandError::BadSpec);
        }
        assert_eq!(
            IirHalfband::design(48_000.0, 23_999.0, 120.0).unwrap_err(),
            IirHalfbandError::TooSteep
        );
        assert_eq!(
            IirHalfband::design(48_000.0, 23_999.9, 10.0).unwrap_err(),
            IirHalfbandError::TooSteep
        );
    }

    #[test]
    fn the_largest_samples_stay_finite() {
        let mut band = IirHalfband::design(48_000.0, 20_000.0, 90.0).unwrap();
        let input: Vec<f32> = (0..64).map(|n| if n / 8 % 2 == 0 { f32::MAX } else { f32::MIN }).collect();
        let (mut up, mut down) = (vec![0.0; 128], vec![0.0; 64]);
        band.upsample_2x(&input, &mut up);
        band.downsample_2x(&up, &mut down);
        assert!(up.iter().chain(&down).all(|y| y.is_finite()));
    }
}
