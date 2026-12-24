//! Measurements of a rendered signal, for a plugin's own tests.

use std::f64::consts::TAU;

/// Weakest tone that is measured: -200 dBFS.
const NO_TONE: f64 = 1e-10;

/// A tone fitted to a signal.
struct Tone {
    amplitude: f64,
    /// Mean square of what is not the tone and not DC.
    rest: f64,
}

/// Least squares on a constant, a sine and a cosine, and both of these times a ramp from -1 to 1.
/// A slow change of level or phase goes into the ramp and DC into the constant.
fn fit(samples: &[f32], freq_hz: f64, sample_rate: f64) -> Option<Tone> {
    let len = samples.len() as f64;
    let in_range = freq_hz > 0.0 && freq_hz < 0.5 * sample_rate && freq_hz * len >= 10.0 * sample_rate;
    if !in_range || samples.iter().any(|s| !s.is_finite()) {
        return None;
    }
    let basis = |i: usize| {
        let i = i as f64;
        let (sin, cos) = (TAU * (i * freq_hz / sample_rate).fract()).sin_cos();
        let ramp = 2.0 * i / (len - 1.0) - 1.0;
        [1.0, sin, cos, ramp * sin, ramp * cos]
    };
    // The normal equations, with the right-hand side as the last column.
    let mut m = [[0.0f64; 6]; 5];
    for (i, &x) in samples.iter().enumerate() {
        let b = basis(i);
        for (row, &by) in m.iter_mut().zip(&b) {
            for (cell, with) in row.iter_mut().zip(b.iter().chain([&f64::from(x)])) {
                *cell += by * with;
            }
        }
    }
    // Gauss-Jordan elimination. The matrix is symmetric and positive definite: no pivoting.
    for k in 0..5 {
        if m[k][k] < 1e-9 * len {
            return None;
        }
        let pivot = m[k].map(|cell| cell / m[k][k]);
        for (r, row) in m.iter_mut().enumerate() {
            let factor = row[k];
            for (cell, p) in row.iter_mut().zip(&pivot) {
                *cell = if r == k { *p } else { *cell - factor * p };
            }
        }
    }
    let weights = m.map(|row| row[5]);
    let residual = |(i, &x): (usize, &f32)| f64::from(x) - basis(i).iter().zip(&weights).map(|(b, w)| b * w).sum::<f64>();
    let rest = samples.iter().enumerate().map(|s| residual(s).powi(2)).sum::<f64>() / len;
    let amplitude = weights[1].hypot(weights[2]);
    (amplitude >= NO_TONE).then_some(Tone { amplitude, rest })
}

/// Total harmonic distortion plus noise: everything in `samples` that is not the tone at
/// `freq_hz`, relative to the tone, in dB.
///
/// The tone is found by least squares, so it needs no whole number of periods and no window. DC
/// does not count, and neither does a tone whose level changes slowly in a straight line, as
/// after a compressor that still settles. Cut off the start of the render yourself, where a
/// filter or a delay fills up.
///
/// `None` for fewer than 10 periods, a frequency that is not between 0 and half the rate, a
/// sample that is not finite, or no tone (under -200 dBFS).
///
/// ```
/// use openplugin_testing::thd_n_db;
///
/// // One percent of third harmonic is -40 dB.
/// let phase = |i: i32| std::f64::consts::TAU * 997.0 * f64::from(i) / 48_000.0;
/// let bent: Vec<f32> = (0..48_000).map(|i| (phase(i).sin() + 0.01 * (3.0 * phase(i)).sin()) as f32).collect();
/// assert!((thd_n_db(&bent, 997.0, 48_000.0).unwrap() + 40.0).abs() < 0.05);
/// ```
pub fn thd_n_db(samples: &[f32], freq_hz: f64, sample_rate: f64) -> Option<f64> {
    fit(samples, freq_hz, sample_rate).map(|t| 10.0 * (2.0 * t.rest / (t.amplitude * t.amplitude)).log10())
}

/// The peak amplitude of the tone at `freq_hz` in `samples`, whatever else is in there. For a
/// tone whose level changes slowly it is the level in the middle.
///
/// `None` in the same cases as [`thd_n_db`].
///
/// ```
/// use openplugin_testing::tone_amplitude;
///
/// let tone: Vec<f32> = (0..4_800).map(|i| (0.5 * (f64::from(i) * 0.1).sin()) as f32).collect();
/// let freq = 0.1 * 48_000.0 / std::f64::consts::TAU;
/// assert!((tone_amplitude(&tone, freq, 48_000.0).unwrap() - 0.5).abs() < 1e-6);
/// ```
pub fn tone_amplitude(samples: &[f32], freq_hz: f64, sample_rate: f64) -> Option<f64> {
    fit(samples, freq_hz, sample_rate).map(|t| t.amplitude)
}
