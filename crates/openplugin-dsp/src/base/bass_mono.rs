//! Bass mono: takes the stereo difference out of the low end.
//!
//! With `side = (L - R) / 2` and `low` a one-pole low-pass of it, the outputs
//! are `L - amount * low` and `R + amount * low`. The sum `L + R` is not
//! touched, so a mono signal passes unchanged. The low-pass is the trapezoidal
//! one-pole with a prewarped cutoff (Zavalishin, "The Art of VA Filter
//! Design"), so the side falls at 6 dB per octave below the frequency:
//! -3 dB at it, -10 dB at a third and -20 dB at a tenth, at every sample rate.

use crate::rate::effective_rate;
use openplugin_core::OnePole;

/// Narrows a stereo pair to mono below a frequency; see the module
/// documentation. Both settings glide over about 10 ms. Plain state, no
/// allocation.
///
/// # Example
///
/// ```
/// use openplugin_dsp::BassMono;
///
/// let mut bass = BassMono::new(48_000.0);
/// bass.set_frequency(150.0);
/// let (mut left, mut right) = (vec![0.5f32; 48_000], vec![-0.5f32; 48_000]);
/// bass.process(&mut left, &mut right);
/// assert!(left[47_999].abs() < 1e-3); // a constant difference is all bass
/// ```
#[derive(Clone, Copy, Debug)]
pub struct BassMono {
    sample_rate: f32,
    amount_target: f32,
    gain_target: f32,
    amount: OnePole,
    gain: OnePole,
    state: f64,
}

impl BassMono {
    /// 120 Hz at amount 1, for `sample_rate` Hz. Does not allocate.
    pub fn new(sample_rate: f32) -> Self {
        let sample_rate = effective_rate(sample_rate);
        let mut glide = OnePole::new();
        glide.set_time(sample_rate, 10.0);
        let mut bass = Self {
            sample_rate,
            amount_target: 1.0,
            gain_target: 0.0,
            amount: glide,
            gain: glide,
            state: 0.0,
        };
        bass.set_frequency(120.0);
        bass.reset();
        bass
    }

    /// Where the side is down by 3 dB, in Hz: 10 Hz to 0.45 of the sample
    /// rate. Ignored if it is not finite. Calls `tan`: once per change, not per
    /// sample.
    pub fn set_frequency(&mut self, hz: f32) {
        if hz.is_finite() {
            let hz = hz.clamp(10.0, 0.45 * self.sample_rate);
            let g = (std::f32::consts::PI * hz / self.sample_rate).tan();
            self.gain_target = g / (1.0 + g);
        }
    }

    /// How much of the low side is taken out: 0 (none) to 1 (all). Ignored if
    /// it is not finite. At 0, once the glide has ended, finite input passes
    /// with the same bits.
    pub fn set_amount(&mut self, amount: f32) {
        if amount.is_finite() {
            self.amount_target = amount.clamp(0.0, 1.0);
        }
    }

    /// Clears the filter and ends both glides at their targets.
    pub fn reset(&mut self) {
        self.amount.reset(self.amount_target);
        self.gain.reset(self.gain_target);
        self.state = 0.0;
    }

    /// Processes a stereo pair in place, as many frames as both slices hold.
    /// Non-finite input counts as 0.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (left, right) in left.iter_mut().zip(right) {
            for sample in [&mut *left, &mut *right] {
                if !sample.is_finite() {
                    *sample = 0.0;
                }
            }
            let (l, r) = (f64::from(*left), f64::from(*right));
            let step = (0.5 * (l - r) - self.state) * f64::from(self.gain.next_value(self.gain_target));
            let low = self.state + step;
            self.state = low + step;
            if self.state.abs() < 1e-12 {
                self.state = 0.0;
            }
            let mut amount = self.amount.next_value(self.amount_target);
            if self.amount_target == 0.0 && amount < 1e-6 {
                // The glide alone never gets to 0.
                self.amount.reset(0.0);
                amount = 0.0;
            }
            let amount = f64::from(amount);
            // Skipped at 0, where the subtraction could still turn -0.0 into 0.0.
            if amount > 0.0 {
                *left = crate::finite_f32(l - amount * low);
                *right = crate::finite_f32(r + amount * low);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f64, rate: f32, len: usize) -> Vec<f32> {
        let step = std::f64::consts::TAU * hz / f64::from(rate);
        (0..len).map(|n| (0.5 * (step * n as f64).sin()) as f32).collect()
    }

    fn noise(seed: u32, len: usize) -> Vec<f32> {
        let mut state = seed;
        (0..len)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 8) as f32 / (1u32 << 23) as f32 - 1.0
            })
            .collect()
    }

    #[test]
    fn the_largest_samples_stay_finite() {
        let mut b = BassMono::new(48_000.0);
        for x in [f32::MIN, f32::MAX] {
            let (mut l, mut r) = (vec![x; 48_000], vec![-x; 48_000]);
            b.process(&mut l, &mut r);
            assert!(l.iter().chain(&r).all(|s| s.is_finite()));
        }
    }

    fn bits(samples: &[f32]) -> Vec<u32> {
        samples.iter().map(|s| s.to_bits()).collect()
    }

    #[test]
    fn the_side_falls_as_a_one_pole() {
        for rate in [44_100.0f32, 48_000.0, 192_000.0] {
            for (hz, want) in [(12.0, -20.043), (40.0, -10.0), (120.0, -3.010), (1_000.0, -0.062)] {
                let second = rate as usize;
                let input = sine(hz, rate, 2 * second);
                let (mut left, mut right) = (input.clone(), input.iter().map(|s| -s).collect::<Vec<_>>());
                BassMono::new(rate).process(&mut left, &mut right);
                let energy = |s: &[f32]| s[second..].iter().map(|v| f64::from(*v).powi(2)).sum::<f64>();
                let db = 10.0 * (energy(&left) / energy(&input)).log10();
                assert!((db - want).abs() < 0.02, "{hz} Hz at {rate}: {db} dB instead of {want}");
                assert_eq!(left, right.iter().map(|s| -s).collect::<Vec<_>>());
            }
        }
    }

    #[test]
    fn mono_and_mid_pass_unchanged() {
        let (left, right) = (noise(1, 20_000), noise(2, 20_000));
        for amount in [0.0, 0.4, 1.0] {
            let mut bass = BassMono::new(48_000.0);
            bass.set_amount(amount);
            // From a cleared filter: an earlier side would still ring out.
            let (mut a, mut b) = (left.clone(), left.clone());
            bass.process(&mut a, &mut b);
            assert_eq!((&a, &b), (&left, &left));

            let (mut a, mut b) = (left.clone(), right.clone());
            bass.process(&mut a, &mut b);
            for i in 0..left.len() {
                let error = 0.5 * (f64::from(a[i]) + f64::from(b[i]) - f64::from(left[i]) - f64::from(right[i]));
                assert!(error.abs() < 1e-6, "{error} at {i}");
            }
        }
    }

    #[test]
    fn amount_zero_keeps_the_bits() {
        let (mut left, right) = (noise(3, 48_000), noise(4, 48_000));
        left[7] = -0.0;
        let same_bits = |bass: &mut BassMono| {
            let (mut a, mut b) = (left.clone(), right.clone());
            bass.process(&mut a, &mut b);
            bits(&a) == bits(&left) && bits(&b) == bits(&right)
        };
        let mut bass = BassMono::new(48_000.0);
        assert!(!same_bits(&mut bass));
        bass.set_amount(0.0);
        bass.reset();
        assert!(same_bits(&mut bass));

        // The glide gets there as well, within a second.
        let mut bass = BassMono::new(48_000.0);
        bass.set_amount(0.0);
        assert!(!same_bits(&mut bass));
        assert!(same_bits(&mut bass));
    }

    #[test]
    fn a_jump_of_the_amount_does_not_click() {
        let input = sine(50.0, 48_000.0, 9_600);
        let steps = |s: &[f32]| s.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        for at in (4_800..5_760).step_by(60) {
            for (from, to) in [(0.0, 1.0), (1.0, 0.0)] {
                let mut bass = BassMono::new(48_000.0);
                bass.set_amount(from);
                bass.reset();
                let (mut left, mut right) = (input.clone(), input.iter().map(|s| -s).collect::<Vec<_>>());
                bass.process(&mut left[..at], &mut right[..at]);
                bass.set_amount(to);
                bass.process(&mut left[at..], &mut right[at..]);
                let (got, own) = (steps(&left[at - 1..at + 480]), steps(&input));
                // The glide adds a little slope; without it the step is about 100 times `own`.
                assert!(got <= 1.25 * own, "{got} against {own}, {from} to {to} at {at}");
            }
        }
    }

    #[test]
    fn bad_input_and_settings_are_ignored() {
        let mut bass = BassMono::new(f32::NAN);
        bass.set_frequency(f32::NAN);
        bass.set_amount(f32::INFINITY);
        let (mut left, mut right) = ([0.5, f32::NAN, 0.5, 0.5], [0.0, f32::INFINITY, f32::NEG_INFINITY, 0.0]);
        let (mut a, mut b) = ([0.5, 0.0, 0.5, 0.5], [0.0f32; 4]);
        BassMono::new(48_000.0).process(&mut a, &mut b);
        bass.process(&mut left, &mut right);
        assert_eq!((left, right), (a, b));
        // Out of range is clamped, and the filter stays stable there.
        for hz in [-5.0, 1e9] {
            bass.set_frequency(hz);
            let (mut left, mut right) = (noise(5, 4_800), noise(6, 4_800));
            bass.process(&mut left, &mut right);
            assert!(left.iter().chain(&right).all(|s| s.abs() < 4.0));
        }
    }
}
