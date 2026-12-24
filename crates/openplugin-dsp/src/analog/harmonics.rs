//! Harmonic content of a static curve, for the saturation display of an editor.

use std::f64::consts::PI;

/// The size of DC and of harmonics 1 to 5 of `curve(amplitude * cos t)`:
/// index 0 is DC, index 1 the fundamental, each as a peak amplitude of at
/// least 0. All zeros when `amplitude` or a value of the curve is not finite.
///
/// The curve is evaluated 128 times over half a cycle, so this is for an
/// editor or a parameter change, not for every sample. It sees a static curve
/// only: no filter and no memory. Does not allocate.
///
/// # Example
///
/// ```
/// use openplugin_dsp::curve_harmonics;
///
/// let h = curve_harmonics(f64::tanh, 1.0);
/// assert!((h[1] - 0.8117).abs() < 1e-4);
/// assert!(h[2] < 1e-12); // an odd curve has odd harmonics only
/// assert!((h[3] - 0.0542).abs() < 1e-4);
/// ```
pub fn curve_harmonics(curve: impl Fn(f64) -> f64, amplitude: f64) -> [f64; 6] {
    // The second half of the cycle mirrors the first, and for the same reason
    // there are no sine terms: 128 points here are 256 over the whole cycle.
    const POINTS: usize = 128;
    let mut sums = [0.0f64; 6];
    for i in 0..POINTS {
        let cos = (PI * (i as f64 + 0.5) / POINTS as f64).cos();
        let y = curve(amplitude * cos);
        // Chebyshev: cos((n + 1) t) = 2 cos(t) cos(n t) - cos((n - 1) t).
        let (mut now, mut next) = (1.0, cos);
        for sum in &mut sums {
            *sum += y * now;
            (now, next) = (next, 2.0 * cos * next - now);
        }
    }
    // A non-finite curve value stays in every sum it entered.
    if !amplitude.is_finite() || sums.iter().any(|sum| !sum.is_finite()) {
        return [0.0; 6];
    }
    let mut sizes = sums.map(|sum| (sum / (POINTS / 2) as f64).abs());
    sizes[0] *= 0.5;
    sizes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(name: &str, got: [f64; 6], want: [f64; 6], tolerance: f64) {
        for (n, (g, w)) in got.iter().zip(want).enumerate() {
            assert!((g - w).abs() <= tolerance, "{name}, harmonic {n}: {g} instead of {w}");
        }
    }

    #[test]
    fn known_curves() {
        // cos^3 t = (3 cos t + cos 3t) / 4 and cos^2 t = (1 + cos 2t) / 2.
        let cubic = curve_harmonics(|u| u - u * u * u / 3.0, 1.0);
        check("cubic", cubic, [0.0, 0.75, 0.0, 1.0 / 12.0, 0.0, 0.0], 1e-12);
        let square = curve_harmonics(|u| u + 0.1 * u * u, 1.0);
        check("square", square, [0.05, 1.0, 0.05, 0.0, 0.0, 0.0], 1e-12);
        let line = curve_harmonics(|u| -2.0 * u, 0.25);
        check("line", line, [0.0, 0.5, 0.0, 0.0, 0.0, 0.0], 1e-12);
        let tanh = curve_harmonics(f64::tanh, 1.0);
        check("tanh", tanh, [0.0, 0.811676, 0.0, 0.054246, 0.0, 0.004517], 1e-6);
    }

    #[test]
    fn non_finite_values_give_zeros() {
        for amplitude in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(curve_harmonics(f64::tanh, amplitude), [0.0; 6]);
        }
        for bad in [f64::NAN, f64::INFINITY] {
            assert_eq!(curve_harmonics(|u| if u > 0.9 { bad } else { u }, 1.0), [0.0; 6]);
        }
    }
}
