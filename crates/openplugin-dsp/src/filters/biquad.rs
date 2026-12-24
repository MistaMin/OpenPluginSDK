//! Robert Bristow-Johnson (RBJ) audio EQ cookbook biquad filter.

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
    let pw = |c: [f64; 3]| {
        (c[0] + c[1] + c[2]).powi(2) * p0
            + (c[0] - c[1] + c[2]).powi(2) * p1
            - 4.0 * c[0] * c[2] * p2
    };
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
        Self {
            b0: 1.0,
            ..Default::default()
        }
    }

    /// Clears the filter state and keeps the coefficients.
    pub fn reset(&mut self) {
        self.x1 = 0.0;
        self.x2 = 0.0;
        self.y1 = 0.0;
        self.y2 = 0.0;
    }

    /// Computes coefficients based on RBJ formulas.
    pub fn configure(
        &mut self,
        filter_type: FilterType,
        sample_rate: f32,
        freq: f32,
        q: f32,
        gain_db: f32,
    ) {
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
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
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
}
