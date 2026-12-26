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

use std::array::from_fn;
use std::f64::consts::{FRAC_PI_4, PI, TAU};
use std::ops::Range;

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
        let n = input.len().min(output.len() / 2);
        if n >= WAVE_MIN {
            let (input, output) = (&input[..n], &mut output[..2 * n]);
            let read = |t| [clean(input[t]); 2];
            return wave(&self.coeffs, self.count, &mut self.up, n, read, |t, [even, odd]| {
                output[2 * t] = crate::finite_f32(even);
                output[2 * t + 1] = crate::finite_f32(odd);
            });
        }
        let coeffs = &self.coeffs[..self.count];
        for (x, pair) in input.iter().zip(output.chunks_exact_mut(2)) {
            let x = clean(*x);
            pair[0] = crate::finite_f32(branch(coeffs, &mut self.up, 0, x));
            pair[1] = crate::finite_f32(branch(coeffs, &mut self.up, 1, x));
        }
    }

    /// Halves the rate: one output sample per two input samples, for as many
    /// output samples as both slices hold. Non-finite input counts as 0.
    pub fn downsample_2x(&mut self, oversampled: &[f32], output: &mut [f32]) {
        let n = (oversampled.len() / 2).min(output.len());
        if n >= WAVE_MIN {
            let (input, output) = (&oversampled[..2 * n], &mut output[..n]);
            let late = std::mem::replace(&mut self.late, clean(input[2 * n - 1]));
            let read = |t| [clean(input[2 * t]), if t == 0 { late } else { clean(input[2 * t - 1]) }];
            return wave(&self.coeffs, self.count, &mut self.down, n, read, |t, [even, odd]| {
                output[t] = crate::finite_f32(0.5 * (even + odd));
            });
        }
        let coeffs = &self.coeffs[..self.count];
        for (pair, y) in oversampled.chunks_exact(2).zip(output) {
            let even = branch(coeffs, &mut self.down, 0, clean(pair[0]));
            let odd = branch(coeffs, &mut self.down, 1, self.late);
            self.late = clean(pair[1]);
            *y = crate::finite_f32(0.5 * (even + odd));
        }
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

/// Every second all-pass from `first` on, in series: `[last input, last output]`
/// per section.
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

/// Shortest block for [`wave`]; at least its largest `P`.
const WAVE_MIN: usize = MAX_COEFFS / 2;

/// Both branches of `n` samples at once, bit for bit what [`branch`] gives. The sections with the
/// same place in `A0` and `A1` are a pair with one lane each. Pair `j` works `j` samples behind the
/// first, so in one step no pair waits for another.
#[inline(never)] // keeps the callers small for short blocks
fn wave(
    coeffs: &[f64; MAX_COEFFS],
    count: usize,
    state: &mut [[f64; 2]; MAX_COEFFS],
    n: usize,
    read: impl FnMut(usize) -> [f64; 2],
    write: impl FnMut(usize, [f64; 2]),
) {
    match count.div_ceil(2) {
        1 => pairs::<1>(coeffs, count, state, n, read, write),
        2 => pairs::<2>(coeffs, count, state, n, read, write),
        3 => pairs::<3>(coeffs, count, state, n, read, write),
        4 => pairs::<4>(coeffs, count, state, n, read, write),
        5 => pairs::<5>(coeffs, count, state, n, read, write),
        6 => pairs::<6>(coeffs, count, state, n, read, write),
        7 => pairs::<7>(coeffs, count, state, n, read, write),
        _ => pairs::<8>(coeffs, count, state, n, read, write),
    }
}

#[inline(never)]
fn pairs<const P: usize>(
    coeffs: &[f64; MAX_COEFFS],
    count: usize,
    state: &mut [[f64; 2]; MAX_COEFFS],
    n: usize,
    mut read: impl FnMut(usize) -> [f64; 2],
    mut write: impl FnMut(usize, [f64; 2]),
) {
    let a: [_; P] = from_fn(|j| [coeffs[2 * j], coeffs[2 * j + 1]]);
    let mut held: [[_; P]; 2] = from_fn(|k| from_fn(|j| [state[2 * j][k], state[2 * j + 1][k]]));
    // In an odd count the last pair has no section for `A1`, whose lane passes it unchanged.
    let mut write = |t, x: [f64; 2], y: [f64; 2]| write(t, [y[0], if count % 2 == 1 { x[1] } else { y[1] }]);
    steps(&a, &mut held, 0..P - 1, |s| 0..s + 1, &mut read, &mut write);
    steps(&a, &mut held, P - 1..n, |_| 0..P, &mut read, &mut write);
    steps(&a, &mut held, n..n + P - 1, |s| s + 1 - n..P, &mut read, &mut write);
    for (i, state) in state[..count].iter_mut().enumerate() {
        *state = [held[0][i / 2][i % 2], held[1][i / 2][i % 2]];
    }
}

/// Some steps of [`pairs`], each with the pairs that are `busy` in it, the last one first: it takes
/// what the one before it put out in the step before. `held` has the last inputs and outputs.
#[inline(always)]
fn steps<const P: usize>(
    a: &[[f64; 2]; P],
    held: &mut [[[f64; 2]; P]; 2],
    range: Range<usize>,
    busy: impl Fn(usize) -> Range<usize>,
    read: &mut impl FnMut(usize) -> [f64; 2],
    write: &mut impl FnMut(usize, [f64; 2], [f64; 2]),
) {
    // Copies per call: with all pairs busy every index is a constant, and they stay in registers.
    let [mut x1, mut y1] = *held;
    for s in range {
        for j in busy(s).rev() {
            let x = if j == 0 { read(s) } else { y1[j - 1] };
            let y = from_fn(|l| flush(a[j][l] * (x[l] - y1[j][l]) + x1[j][l]));
            (x1[j], y1[j]) = (x, y);
            if j == P - 1 {
                write(s - j, x, y);
            }
        }
    }
    *held = [x1, y1];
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
        let run = |count: usize, size: usize| {
            let mut os = standard();
            os.count = count;
            os.coeffs = from_fn(|i| if i < count { (i + 1) as f64 / (count + 1) as f64 } else { 0.0 });
            let mut output = vec![0.0f32; input.len()];
            for (x, y) in input.chunks(size).zip(output.chunks_mut(size)) {
                let mut high = vec![0.0f32; 2 * x.len()];
                os.upsample_2x(x, &mut high);
                os.downsample_2x(&high, y);
            }
            (os, output.iter().map(|y| y.to_bits()).collect::<Vec<_>>())
        };
        for count in 1..=MAX_COEFFS {
            let (mut os, whole) = run(count, 4_000);
            // Below WAVE_MIN the plain form works, from there on `wave`.
            for size in [1, WAVE_MIN - 1, WAVE_MIN, 13, 512] {
                let (other, output) = run(count, size);
                assert!(output == whole, "count {count}, blocks of {size}");
                assert_eq!((other.up, other.down, other.late), (os.up, os.down, os.late));
            }
            let (mut high, mut output) = (vec![0.0f32; 4_000], vec![0.0f32; 2_000]);
            os.upsample_2x(&[0.0; 2_000], &mut high);
            os.downsample_2x(&high, &mut output);
            assert!(os.up.iter().chain(&os.down).flatten().all(|s| *s == 0.0));
            assert_eq!(output[1_999], 0.0);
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
