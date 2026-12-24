//! A and C frequency weighting for level measurements.
//!
//! The curves of IEC 61672-1: C is flat with a 12 dB/octave roll-off at both
//! ends (a double pole at 20.6 Hz and one at 12.2 kHz), and A adds poles at
//! 107.7 Hz and 737.9 Hz, so it follows the ear's low sensitivity to quiet bass.
//! Both are 0 dB at 1 kHz.
//!
//! Each pole becomes one first-order section by the bilinear transform,
//! prewarped to its own frequency. Below 2 kHz the result is the analogue curve
//! to 0.1 dB; above, the bilinear transform bends it. Digital minus analogue,
//! in dB, for both weightings (within 0.02):
//!
//! | Rate | 4 kHz | 8 kHz | 10 kHz | 16 kHz |
//! |---|---|---|---|---|
//! | 44.1 kHz | +0.35 | +0.85 | +0.73 | -4.16 |
//! | 48 kHz | +0.30 | +0.70 | +0.59 | -3.03 |
//! | 96 kHz | +0.07 | +0.16 | +0.12 | -0.48 |
//! | 192 kHz | +0.02 | +0.04 | +0.03 | -0.11 |
//!
//! At 44.1 kHz the A curve is 19 dB low at 20 kHz. Run the filter at 96 kHz or
//! more where the top octave matters. No accuracy class of the standard is
//! claimed.

use std::f64::consts::PI;

/// The double low pole, the two poles only A has, and the double high pole, Hz.
const F1: f64 = 20.598997;
const F2: f64 = 107.65265;
const F3: f64 = 737.86223;
const F4: f64 = 12_194.217;

/// Which weighting curve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Weighting {
    /// A weighting: -19.1 dB at 100 Hz, -2.5 dB at 10 kHz.
    A,
    /// C weighting: -0.3 dB at 100 Hz, -4.4 dB at 10 kHz.
    C,
}

/// A first-order section in transposed direct form II.
#[derive(Clone, Copy, Debug, Default)]
struct Section {
    b0: f64,
    b1: f64,
    a1: f64,
    z: f64,
}

/// Power gain of the analogue curve at `hz`, before the 0 dB point is set.
fn analogue_power(low_poles: &[f64], hz: f64) -> f64 {
    let square = hz * hz;
    let high = F4 * F4 / (square + F4 * F4);
    low_poles
        .iter()
        .map(|f| square / (square + f * f))
        .product::<f64>()
        * high
        * high
}

/// A or C weighting of one channel. Put it in front of a level meter.
/// Plain state, no allocation; realtime-safe.
///
/// # Example
///
/// ```
/// use openplugin_dsp::{BlockLevel, Weighting, WeightingFilter};
///
/// let rate = 48_000.0;
/// let mut filter = WeightingFilter::new(rate, Weighting::A);
/// let mut hum: Vec<f32> = (0..48_000)
///     .map(|n| (2.0 * std::f32::consts::PI * 100.0 * n as f32 / rate).sin())
///     .collect();
/// filter.process(&mut hum);
/// let mut level = BlockLevel::new(rate);
/// level.push_stereo(&hum, &hum);
/// // A full-scale sine is -3 dBFS RMS; at 100 Hz the A curve takes off 19 dB.
/// assert!((level.short_db() - -22.1).abs() < 0.5);
/// ```
#[derive(Clone, Debug)]
pub struct WeightingFilter {
    sections: [Section; 6],
    /// Sections in use: 6 for A, 4 for C.
    count: usize,
    gain: f64,
    sample_rate: f64,
}

impl WeightingFilter {
    /// A cleared filter for `sample_rate` in Hz (clamped to the SDK's range).
    /// Poles above 0.49 of the rate move there.
    pub fn new(sample_rate: f32, kind: Weighting) -> Self {
        let sample_rate = f64::from(crate::rate::effective_rate(sample_rate));
        let low_poles: &[f64] = match kind {
            Weighting::A => &[F1, F1, F2, F3],
            Weighting::C => &[F1, F1],
        };
        let warp = |hz: f64| (PI * hz.min(0.49 * sample_rate) / sample_rate).tan();
        let mut sections = [Section::default(); 6];
        let high_pass = low_poles.iter().map(|&f| (warp(f), false));
        for (section, (k, low_pass)) in sections
            .iter_mut()
            .zip(high_pass.chain([(warp(F4), true); 2]))
        {
            let g = 1.0 / (1.0 + k);
            let (b0, b1) = if low_pass { (k * g, k * g) } else { (g, -g) };
            *section = Section {
                b0,
                b1,
                a1: (k - 1.0) * g,
                z: 0.0,
            };
        }
        let mut filter = Self {
            sections,
            count: low_poles.len() + 2,
            gain: 1.0,
            sample_rate,
        };
        // 0 dB at 1 kHz. A rate too low for that point is set to the curve at a
        // quarter of the rate.
        let hz = (0.25 * sample_rate).min(1_000.0);
        let wanted = analogue_power(low_poles, hz) / analogue_power(low_poles, 1_000.0);
        filter.gain = (wanted / filter.power(hz)).sqrt();
        filter
    }

    /// Power gain at `hz`, from the coefficients. Written with half angles, so
    /// it stays exact near 0 Hz.
    fn power(&self, hz: f64) -> f64 {
        let (sin, cos) = (PI * hz / self.sample_rate).sin_cos();
        let at = |b0: f64, b1: f64| (b0 + b1).powi(2) * cos * cos + (b0 - b1).powi(2) * sin * sin;
        let sections = &self.sections[..self.count];
        sections
            .iter()
            .map(|s| at(s.b0, s.b1) / at(1.0, s.a1))
            .product::<f64>()
            * self.gain
            * self.gain
    }

    /// Gain of the digital filter at `hz`, in dB: what the audio goes through,
    /// including its distance from the analogue curve.
    pub fn response_db(&self, hz: f32) -> f32 {
        (10.0 * self.power(f64::from(hz)).max(1e-300).log10()) as f32
    }

    /// Clears the state.
    pub fn reset(&mut self) {
        for section in &mut self.sections {
            section.z = 0.0;
        }
    }

    /// One sample. A non-finite sample counts as 0.
    #[inline]
    pub fn next(&mut self, x: f32) -> f32 {
        let mut x = if x.is_finite() { f64::from(x) } else { 0.0 };
        for s in &mut self.sections[..self.count] {
            let y = s.b0 * x + s.z;
            let z = s.b1 * x - s.a1 * y;
            s.z = if z.abs() < 1e-12 { 0.0 } else { z };
            x = y;
        }
        // The curve is above 0 dB around 2.5 kHz: the largest inputs would not fit.
        (x * self.gain).clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32
    }

    /// Weights a block in place.
    pub fn process(&mut self, block: &mut [f32]) {
        for x in block {
            *x = self.next(*x);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// IEC 61672-1, from its pole frequencies.
    const HZ: [f32; 7] = [31.5, 100.0, 1_000.0, 4_000.0, 8_000.0, 10_000.0, 16_000.0];
    const CURVES: [(Weighting, [f32; 7]); 2] = [
        (
            Weighting::A,
            [-39.52, -19.14, 0.0, 0.96, -1.15, -2.49, -6.71],
        ),
        (
            Weighting::C,
            [-3.03, -0.30, 0.0, -0.83, -3.05, -4.41, -8.63],
        ),
    ];
    /// Digital minus analogue at the same frequencies: the table in the docs.
    const ERRORS: [(f32, [f32; 7]); 4] = [
        (44_100.0, [0.0, 0.0, 0.0, 0.35, 0.85, 0.73, -4.16]),
        (48_000.0, [0.0, 0.0, 0.0, 0.30, 0.70, 0.59, -3.03]),
        (96_000.0, [0.0, 0.0, 0.0, 0.07, 0.16, 0.12, -0.48]),
        (192_000.0, [0.0, 0.0, 0.0, 0.02, 0.04, 0.03, -0.11]),
    ];

    #[test]
    fn the_curves_are_the_standard_plus_the_documented_error() {
        for (kind, curve) in CURVES {
            for (rate, errors) in ERRORS {
                let filter = WeightingFilter::new(rate, kind);
                assert!(filter.response_db(1_000.0).abs() < 1e-4);
                for ((hz, target), error) in HZ.into_iter().zip(curve).zip(errors) {
                    let got = filter.response_db(hz);
                    assert!(
                        (got - target - error).abs() < 0.05,
                        "{kind:?} at {rate}, {hz} Hz: {got} dB, wanted {target} {error:+}"
                    );
                }
            }
        }
        let top = WeightingFilter::new(44_100.0, Weighting::A).response_db(20_000.0);
        assert!((top - (-9.34 - 19.3)).abs() < 0.1, "{top}");
    }

    #[test]
    fn a_sine_gets_the_gain_that_response_db_gives() {
        for (kind, _) in CURVES {
            for rate in [44_100.0f32, 96_000.0] {
                for hz in [50.0, 1_000.0, 12_000.0] {
                    let mut filter = WeightingFilter::new(rate, kind);
                    // One second to settle, one second (whole cycles) to measure.
                    let mut power = 0.0f64;
                    for n in 0..2 * rate as usize {
                        let y =
                            filter.next((2.0 * PI * hz * n as f64 / f64::from(rate)).sin() as f32);
                        if n >= rate as usize {
                            power += f64::from(y).powi(2);
                        }
                    }
                    let got = 10.0 * (2.0 * power / f64::from(rate)).log10() as f32;
                    let want = filter.response_db(hz as f32);
                    assert!(
                        (got - want).abs() < 0.001,
                        "{kind:?} at {rate}, {hz} Hz: measured {got} dB, {want} dB"
                    );
                }
            }
        }
    }

    #[test]
    fn every_rate_and_input_is_safe() {
        for rate in [0.0, 1_000.0, 2_000.0, 8_000.0, 768_000.0, f32::NAN] {
            for (kind, _) in CURVES {
                let mut filter = WeightingFilter::new(rate, kind);
                assert!(
                    [0.0, 100.0, 24_000.0, f32::NAN]
                        .iter()
                        .all(|&hz| filter.response_db(hz).is_finite())
                );
                assert_eq!(filter.next(f32::NAN), 0.0);
                assert_eq!(filter.next(f32::INFINITY), 0.0);
                for n in 0..10_000 {
                    assert!(
                        filter
                            .next(if n % 20 < 10 { f32::MAX } else { f32::MIN })
                            .is_finite()
                    );
                }
                filter.reset();
                filter.process(&mut [0.5; 64]);
                let mut silence = vec![0.0; filter.sample_rate as usize];
                filter.process(&mut silence);
                assert_eq!(
                    filter.next(0.0),
                    0.0,
                    "{kind:?} at {rate}: silence ends at exactly 0"
                );
            }
        }
    }

    /// At 1 kHz rate there is no 1 kHz tone; the curve still sits at its level.
    #[test]
    fn a_rate_below_the_reference_tone_keeps_the_level() {
        let filter = WeightingFilter::new(1_000.0, Weighting::A);
        assert!(
            (filter.response_db(250.0) - -8.67).abs() < 0.02,
            "{}",
            filter.response_db(250.0)
        );
    }
}
