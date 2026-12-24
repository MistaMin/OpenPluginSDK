//! Antiderivative Anti-Aliasing (ADAA) algorithms.
//!
//! Provides first-order Residual ADAA (ADAA1) and second-order ADAA (ADAA2)
//! to suppress non-linear harmonic foldover without requiring extreme oversampling.
//!
//! Both average neighbouring samples, which costs treble. For quiet signals at
//! 20 kHz [`Adaa2Taylor::process_hard_clip`] loses 8.5 dB at 48 kHz and 9.2 dB
//! at 44.1 kHz, and [`ResidualAdaa1::process_soft_clip`] loses 2.0 dB at 96 kHz
//! (2x) and 0.5 dB at 192 kHz (4x). [`AdaaDroop`] in front gives it back.
//! [`ResidualAdaa1::process_tanh`] loses none: its linear path is an all-pass.
//!
//! For drive and bias pass `drive * x + bias` to `process_hard_clip`, and take
//! the constant the bias adds out of the output with a DC blocker.

use std::f32::consts::LN_2;

/// First-order Residual ADAA processor.
///
/// Splits the transfer function into linear pass-through and non-linear residual:
/// ```text
/// y = slope * x + r(x),   where r(x) = f(x) - slope * x
/// ```
/// The residual receives first-order ADAA averaging, while the linear path
/// uses a first-order all-pass (a = 1/3) to match the half-sample phase delay.
#[derive(Debug, Clone)]
/// One instance per channel; plain state, no allocation.
///
/// # Example
///
/// ```
/// use openplugin_dsp::ResidualAdaa1;
///
/// let mut adaa = ResidualAdaa1::new();
/// let mut block = [0.0f32, 0.4, 0.8, 0.4, 0.0];
/// for sample in &mut block {
///     *sample = adaa.process_tanh(*sample, 2.0);
/// }
/// assert!(block.iter().all(|s| s.is_finite()));
/// ```
pub struct ResidualAdaa1 {
    x_prev: f32,
    allpass_state: f32,
}

impl Default for ResidualAdaa1 {
    fn default() -> Self {
        Self::new()
    }
}

impl ResidualAdaa1 {
    /// A processor with cleared state. Does not allocate.
    pub fn new() -> Self {
        Self {
            x_prev: 0.0,
            allpass_state: 0.0,
        }
    }

    /// Clears the previous-sample and all-pass state, as after silence. Call it
    /// when the transport restarts.
    pub fn reset(&mut self) {
        self.x_prev = 0.0;
        self.allpass_state = 0.0;
    }

    /// Evaluates ADAA1 for a smooth `tanh` saturation curve with gain `k`.
    ///
    /// - `f(x) = tanh(k*x)`
    /// - Antiderivative `F(x) = ln(cosh(k*x)) / k`
    ///
    /// The output is not limited to ±1 for high tones at high drive: a sine of
    /// 0.8 at 48 kHz with `k` = 10 peaks at 1.17 for 5 kHz and 2.40 for 10 kHz.
    ///
    /// A non-finite `x` or `k` is treated as 0.
    #[inline]
    pub fn process_tanh(&mut self, x: f32, k: f32) -> f32 {
        let x = if x.is_finite() { x } else { 0.0 };
        let k = if k.is_finite() { k } else { 0.0 };
        let slope = k; // small-signal slope at x=0
        let delta = x - self.x_prev;

        // Linear path through all-pass (a = 1/3)
        let a = 1.0 / 3.0;
        let lin_in = slope * x;
        let lin = a * lin_in + self.allpass_state;
        self.allpass_state = lin_in - a * lin;

        // Non-linear residual evaluation
        let r_curr = (k * x).tanh() - lin_in;
        let r_prev = (k * self.x_prev).tanh() - slope * self.x_prev;

        let mean_r = if delta.abs() <= 1e-5 || k == 0.0 {
            // Small-step (and zero-gain) fallback to avoid 0/0 division
            r_curr
        } else {
            let f_curr = log_cosh(k * x) / k;
            let f_prev = log_cosh(k * self.x_prev) / k;
            let f_r_curr = f_curr - 0.5 * slope * x * x;
            let f_r_prev = f_prev - 0.5 * slope * self.x_prev * self.x_prev;
            let calculated = (f_r_curr - f_r_prev) / delta;
            // Safety clamp: Mean residual must remain bounded by endpoint values
            let lo = r_curr.min(r_prev) - 1e-5;
            let hi = r_curr.max(r_prev) + 1e-5;
            calculated.clamp(lo, hi)
        };

        let avg_lin = 0.5 * slope * (x + self.x_prev);
        self.x_prev = x;

        // Compression blending weight: w = c^8 / (c^8 + 0.3^8)
        let f_val = (k * x).tanh();
        let c = if lin_in.abs() > 1e-6 {
            (1.0 - f_val / lin_in).abs().clamp(0.0, 1.0)
        } else {
            0.0
        };
        let c8 = c.powi(8);
        let w = c8 / (c8 + 0.3_f32.powi(8));

        lin + mean_r + w * (avg_lin - lin)
    }

    /// Evaluates ADAA1 on a polynomial soft saturator:
    /// `f(x) = x - x^3 / 6.75` for `|x| <= 1.5`, clamped to `±1.0` outside.
    /// A non-finite `x` is treated as 0.
    #[inline]
    pub fn process_soft_clip(&mut self, x: f32) -> f32 {
        let x = if x.is_finite() { x } else { 0.0 };
        let delta = x - self.x_prev;
        let y = if delta.abs() <= 1e-5 {
            soft_clip_f(x)
        } else {
            let f_curr = soft_clip_antiderivative(x);
            let f_prev = soft_clip_antiderivative(self.x_prev);
            (f_curr - f_prev) / delta
        };
        self.x_prev = x;
        y
    }
}

/// Numerically stable `ln(cosh(x))` for ADAA calculations.
#[inline]
#[doc(hidden)]
pub fn log_cosh(x: f32) -> f32 {
    let ax = x.abs();
    if ax < 1e-4 {
        0.5 * x * x
    } else if ax > 12.0 {
        ax - LN_2
    } else {
        x.cosh().ln()
    }
}

#[inline]
fn soft_clip_f(x: f32) -> f32 {
    if x > 1.5 {
        1.0
    } else if x < -1.5 {
        -1.0
    } else {
        x - (x * x * x) / 6.75
    }
}

#[inline]
fn soft_clip_antiderivative(x: f32) -> f32 {
    let ax = x.abs();
    if ax > 1.5 {
        ax - 0.5625 // continuous boundary match at 1.5
    } else {
        0.5 * x * x - (x * x * x * x) / 27.0
    }
}

/// Second-order Antiderivative Anti-Aliasing (ADAA2) with Taylor series fallback.
#[derive(Debug, Clone)]
///
/// One instance per channel; plain state, no allocation.
///
/// # Example
///
/// ```
/// use openplugin_dsp::Adaa2Taylor;
///
/// let mut adaa = Adaa2Taylor::new();
/// let out: Vec<f32> = [0.0f32, 0.5, 2.0, 2.0, 2.0]
///     .iter()
///     .map(|&x| adaa.process_hard_clip(x))
///     .collect();
/// assert!(out.iter().all(|y| y.abs() <= 1.0));
/// ```
pub struct Adaa2Taylor {
    x1: f32,
    x2: f32,
}

impl Default for Adaa2Taylor {
    fn default() -> Self {
        Self::new()
    }
}

impl Adaa2Taylor {
    /// A processor with cleared state. Does not allocate.
    pub fn new() -> Self {
        Self { x1: 0.0, x2: 0.0 }
    }

    /// Clears the two stored input samples, as after silence.
    pub fn reset(&mut self) {
        self.x1 = 0.0;
        self.x2 = 0.0;
    }

    /// Evaluates ADAA2 for the cubic soft clipper `1.5u - 0.5u^3` for
    /// `|u| <= 1`, `±1` outside (the name is historical: it is not a hard
    /// clip). The output stays within ±1. A non-finite `x` is treated as 0.
    #[inline]
    pub fn process_hard_clip(&mut self, x: f32) -> f32 {
        let x = if x.is_finite() { x } else { 0.0 };
        let a = f64::from(x);
        let b = f64::from(self.x1);
        let c = f64::from(self.x2);

        let j_ab = evaluate_j(a, b);
        let j_cb = evaluate_j(c, b);

        self.x2 = self.x1;
        self.x1 = x;

        (j_ab + j_cb) as f32
    }
}

#[inline]
fn q1_clip(u: f64) -> f64 {
    let au = u.abs();
    if au <= 1.0 {
        0.75 * u * u - 0.125 * u.powi(4)
    } else {
        au - 0.375
    }
}

#[inline]
fn q2_clip(u: f64) -> f64 {
    let au = u.abs();
    if au <= 1.0 {
        0.25 * u.powi(3) - 0.025 * u.powi(5)
    } else {
        u.signum() * (0.5 * u * u - 0.375 * au + 0.1)
    }
}

// In f64: the divided difference loses its digits in f32 once |d| is below about 1e-2.
#[inline]
fn evaluate_j(a: f64, b: f64) -> f64 {
    let d = a - b;
    if d.abs() < 1e-4 {
        // Taylor expansion about b to eliminate 0/0 cancellation
        let mid = (a + 2.0 * b) / 3.0;
        let q_val = if mid.abs() <= 1.0 {
            1.5 * (mid - mid.powi(3) / 3.0)
        } else {
            mid.signum()
        };
        let q_d2 = if b.abs() <= 1.0 { -3.0 * b } else { 0.0 };
        0.5 * q_val + q_d2 * d * d / 72.0
    } else {
        (q2_clip(a) - q2_clip(b) - d * q1_clip(b)) / (d * d)
    }
}

/// Gives back the treble an ADAA stage loses; see the module documentation.
/// Run it on the input of the stage. After the stage it could lift the output
/// above the clip level.
///
/// Together with its stage the level is flat for quiet signals, within 0.01 dB
/// up to 20 kHz. The phase is not: [`Self::second_order`] with
/// `process_hard_clip` is an all-pass that delays by 0.58 samples at low
/// frequencies and 1.73 near Nyquist. The lift comes before the curve, 9.5 dB
/// at Nyquist for the second order, so loud treble clips earlier and part of
/// the gain in aliasing goes. For `process_hard_clip` at 48 kHz, by calculation:
///
/// | Sine | No ADAA | ADAA | With this in front |
/// |---|---|---|---|
/// | amplitude 2, 5 kHz | -19.6 dB | -28.4 dB | -27.4 dB |
/// | amplitude 0.5, 10 kHz | -33.1 dB | -43.4 dB | -38.1 dB |
///
/// One instance per channel; plain state, no allocation.
///
/// # Example
///
/// ```
/// use openplugin_dsp::{Adaa2Taylor, AdaaDroop};
///
/// let (mut droop, mut adaa) = (AdaaDroop::second_order(), Adaa2Taylor::new());
/// let mut block = [0.0f32, 0.5, 2.0, -2.0, 0.5];
/// for sample in &mut block {
///     *sample = adaa.process_hard_clip(droop.process(*sample));
/// }
/// assert!(block.iter().all(|y| y.abs() <= 1.0));
/// ```
#[derive(Debug, Clone)]
pub struct AdaaDroop {
    poles: [f64; 2],
    last: [f64; 2],
}

impl AdaaDroop {
    /// For [`ResidualAdaa1::process_soft_clip`] run at `oversampling` times 44.1
    /// or 48 kHz. Meant for 2 and above. At 0 or 1 it changes nothing: there it
    /// would have to lift the top by up to 25 dB.
    pub fn first_order(oversampling: usize) -> Self {
        let pole = match oversampling {
            0 | 1 => 0.0,
            2 | 3 => 0.9,
            _ => 0.8,
        };
        Self { poles: [pole, 0.0], last: [0.0; 2] }
    }

    /// For [`Adaa2Taylor::process_hard_clip`] at any rate: the exact inverse of
    /// its loss.
    pub fn second_order() -> Self {
        // The stage weighs three samples 1, 4, 1; this is the root of that.
        Self { poles: [2.0 - 3f64.sqrt(); 2], last: [0.0; 2] }
    }

    /// Clears the filter state, as after silence.
    pub fn reset(&mut self) {
        self.last = [0.0; 2];
    }

    /// One sample. A non-finite `x` is treated as 0.
    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let mut y = if x.is_finite() { f64::from(x) } else { 0.0 };
        for (pole, last) in self.poles.iter().zip(&mut self.last) {
            y += pole * (y - *last);
            *last = if y.abs() < 1e-12 { 0.0 } else { y };
        }
        crate::finite_f32(y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_adaa1_tanh_smoothness() {
        let mut adaa1 = ResidualAdaa1::new();
        let y1 = adaa1.process_tanh(0.1, 2.0);

        let mut adaa2 = ResidualAdaa1::new();
        let y2 = adaa2.process_tanh(0.10001, 2.0);

        assert!(!y1.is_nan());
        assert!(!y2.is_nan());
        assert!((y1 - y2).abs() < 1e-3);
    }

    #[test]
    fn test_adaa2_hard_clip() {
        let mut adaa2 = Adaa2Taylor::new();
        let y1 = adaa2.process_hard_clip(0.5);
        let y2 = adaa2.process_hard_clip(1.5);
        assert!(!y1.is_nan());
        assert!(!y2.is_nan());
    }

    #[test]
    fn adaa1_recovers_from_nan() {
        let fresh = ResidualAdaa1::new().process_tanh(0.1, 2.0);
        let mut a = ResidualAdaa1::new();
        a.process_tanh(f32::NAN, 2.0);
        a.process_tanh(f32::NAN, 2.0);
        assert_eq!(a.process_tanh(0.1, 2.0), fresh);
        for k in [f32::NAN, f32::INFINITY, 0.0] {
            assert!(a.process_tanh(0.2, k).is_finite());
            assert!(a.process_tanh(0.3, 2.0).is_finite());
        }

        let fresh = ResidualAdaa1::new().process_soft_clip(0.1);
        let mut a = ResidualAdaa1::new();
        a.process_soft_clip(f32::NAN);
        a.process_soft_clip(f32::INFINITY);
        assert_eq!(a.process_soft_clip(0.1), fresh);
    }

    /// Peak output of `process_tanh` for one second of a 0.8 sine.
    fn tanh_peak(rate: f64, freq: f64, drive: f32) -> f32 {
        let mut adaa = ResidualAdaa1::new();
        (0..rate as usize).fold(0.0, |peak: f32, n| {
            let x = 0.8 * (std::f64::consts::TAU * freq * n as f64 / rate).sin();
            peak.max(adaa.process_tanh(x as f32, drive).abs())
        })
    }

    #[test]
    fn adaa1_tanh_does_not_overshoot_when_driven() {
        // (rate, tone, drive, limit)
        let cases = [
            (48_000.0, 1_000.0, 5.0, 1.001),
            (48_000.0, 1_000.0, 10.0, 1.001),
            (48_000.0, 5_000.0, 10.0, 1.2),
            (44_100.0, 1_000.0, 10.0, 1.002),
            (44_100.0, 5_000.0, 10.0, 1.3),
        ];
        let peaks = cases.map(|(rate, freq, drive, _)| tanh_peak(rate, freq, drive));
        assert!(peaks.iter().zip(cases).all(|(peak, case)| *peak <= case.3), "{peaks:?}");
        let quiet = tanh_peak(48_000.0, 100.0, 2.0);
        assert!((quiet - 0.922).abs() <= 0.001, "{quiet}");
    }

    #[test]
    fn adaa2_counts_non_finite_input_as_zero() {
        let run = |bad: f32| {
            let mut adaa2 = Adaa2Taylor::new();
            [0.1, bad, 0.1, 0.2, 0.3].map(|x| adaa2.process_hard_clip(x))
        };
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(run(bad).map(f32::to_bits), run(0.0).map(f32::to_bits), "{bad}: {:?}", run(bad));
        }
    }

    #[test]
    fn adaa2_integrals_match_their_curve() {
        let curve = |u: f64| if u.abs() <= 1.0 { 1.5 * u - 0.5 * u.powi(3) } else { u.signum() };
        let slope = |f: fn(f64) -> f64, u: f64| (f(u + 1e-5) - f(u - 1e-5)) / 2e-5;
        for i in -300..=300 {
            let u = f64::from(i) / 100.0;
            assert!((slope(q2_clip, u) - q1_clip(u)).abs() < 1e-8, "q2 at {u}");
            assert!((slope(q1_clip, u) - curve(u)).abs() < 1e-8, "q1 at {u}");
        }
        for edge in [-1.0, 1.0] {
            for f in [q1_clip, q2_clip] {
                assert!((f(edge * (1.0 + 1e-12)) - f(edge)).abs() < 1e-11, "step at {edge}");
            }
        }
        // Both sides of the switch between the series and the divided difference.
        for i in -30..=30 {
            let b = f64::from(i) / 10.0;
            for d in [-1e-4, 1e-4] {
                let (series, divided) = (evaluate_j(b + 0.99999 * d, b), evaluate_j(b + 1.00001 * d, b));
                assert!((series - divided).abs() < 1e-7, "{series} and {divided} at {b}");
            }
        }
        let mut adaa2 = Adaa2Taylor::new();
        let held = [1.5, 3.0, 2.0].map(|x| adaa2.process_hard_clip(x));
        assert!((held[2] - 1.0).abs() < 1e-6, "{held:?}");
    }

    /// Level in dB of a quiet sine after `stage`, for a small-signal gain of 1.
    fn quiet_level(rate: f64, hz: f64, gain: f64, mut stage: impl FnMut(f32) -> f32) -> f64 {
        let step = std::f64::consts::TAU * hz / rate;
        // A tenth of a second holds whole cycles of every tone used here.
        let len = (rate / 10.0) as usize;
        let (mut re, mut im) = (0.0, 0.0);
        for n in 0..2 * len {
            let (sin, cos) = (step * n as f64).sin_cos();
            let y = f64::from(stage((0.01 * sin) as f32));
            if n >= len {
                re += y * sin;
                im += y * cos;
            }
        }
        20.0 * (re.hypot(im) * 2.0 / len as f64 / (0.01 * gain)).log10()
    }

    #[test]
    fn droop_gives_the_treble_back() {
        let second = |rate, hz, droop: bool| {
            let (mut pre, mut adaa) = (AdaaDroop::second_order(), Adaa2Taylor::new());
            quiet_level(rate, hz, 1.5, |x| adaa.process_hard_clip(if droop { pre.process(x) } else { x }))
        };
        let first = |rate, hz, factor| {
            let (mut pre, mut adaa) = (AdaaDroop::first_order(factor), ResidualAdaa1::new());
            quiet_level(rate, hz, 1.0, |x| adaa.process_soft_clip(pre.process(x)))
        };
        // The loss the module documentation gives.
        for (got, want) in [
            (second(48_000.0, 20_000.0, false), -8.45),
            (second(44_100.0, 20_000.0, false), -9.18),
            (first(96_000.0, 20_000.0, 1), -2.01),
            (first(192_000.0, 20_000.0, 0), -0.47),
        ] {
            assert!((got - want).abs() < 0.01, "{got} dB instead of {want}");
        }
        for hz in [20.0, 1_000.0, 5_000.0, 10_000.0, 15_000.0, 20_000.0] {
            for rate in [44_100.0, 48_000.0, 96_000.0] {
                let level = second(rate, hz, true);
                assert!(level.abs() < 0.01, "second order: {level} dB, {hz} Hz at {rate}");
            }
            for (rate, factor) in [(88_200.0, 2), (96_000.0, 2), (176_400.0, 4), (192_000.0, 4)] {
                let level = first(rate, hz, factor);
                assert!(level.abs() < 0.01, "first order: {level} dB, {hz} Hz at {rate}");
            }
        }
    }

    #[test]
    fn droop_keeps_the_clip_level_and_recovers() {
        let (mut pre, mut adaa) = (AdaaDroop::second_order(), Adaa2Taylor::new());
        let mut seed = 1u32;
        for _ in 0..48_000 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let x = 8.0 * ((seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0);
            let y = adaa.process_hard_clip(pre.process(x));
            assert!(y.abs() <= 1.0, "{y}");
        }
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(pre.process(bad).is_finite() && pre.process(0.1).is_finite());
        }
        pre.reset();
        let mut fresh = AdaaDroop::second_order();
        for x in [0.3, -0.2, 0.7] {
            assert_eq!(pre.process(x).to_bits(), fresh.process(x).to_bits());
        }
        // Silence empties the state.
        for _ in 0..100 {
            pre.process(0.0);
        }
        assert_eq!(pre.last, [0.0; 2]);
    }

    #[test]
    fn adaa2_stays_inside_the_clip_level_on_slow_sines() {
        for rate in [48_000.0_f64, 96_000.0, 192_000.0] {
            for freq in [50.0, 100.0, 440.0] {
                for amp in [0.9, 2.0] {
                    let mut adaa2 = Adaa2Taylor::new();
                    for n in 0..rate as usize {
                        let x = amp * (std::f64::consts::TAU * freq * n as f64 / rate).sin();
                        let y = adaa2.process_hard_clip(x as f32);
                        assert!(y.abs() <= 1.0, "{y} at {freq} Hz, {rate} Hz, amplitude {amp}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_droop_filter_stays_finite_for_the_largest_samples() {
        let mut droop = AdaaDroop::second_order();
        assert!((0..64).all(|n| droop.process(if n % 2 == 0 { f32::MAX } else { f32::MIN }).is_finite()));
    }
}
