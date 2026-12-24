//! Hann weight and a rectangular RMS window.
//!
//! `dasp_window` and `dasp_rms` (MIT OR Apache-2.0) are these two shapes.
//! The RMS window is allocated in [`WindowRms::new`]. `push` does not allocate.
//! This is a sliding average of squares, not the ballistic meter in `MeterBank`.
#![allow(deprecated)] // this module defines the deprecated items

/// Raised cosine. `phase` is the 0..1 position in the window.
#[deprecated(since = "1.0.0", note = "use `WindowKind::Hann`")]
pub fn hann(phase: f32) -> f32 {
    if !phase.is_finite() {
        return 0.0;
    }
    let phase = phase.clamp(0.0, 1.0);
    0.5 * (1.0 - (phase * std::f32::consts::TAU).cos())
}

/// A rectangular sliding RMS window; see the module documentation.
///
/// After a sample far above full scale (about +120 dBFS or more) the reading
/// can stay off for up to two windows, then it is right again.
///
/// # Example
///
/// ```
/// use openplugin_dsp::WindowRms;
///
/// let mut rms = WindowRms::new(4);
/// let mut level = 0.0;
/// for _ in 0..4 {
///     level = rms.push(0.5);
/// }
/// assert!((level - 0.5).abs() < 1e-6);
/// ```
#[derive(Clone, Debug)]
pub struct WindowRms {
    squares: Vec<f32>,
    index: usize,
    // f64: an f32 running sum keeps rounding residue after loud material.
    sum: f64,
    /// The squares since `index` was last 0.
    fresh: f64,
}

impl WindowRms {
    /// A window of `window` samples (at least 1). Allocates.
    pub fn new(window: usize) -> Self {
        Self {
            squares: vec![0.0; window.max(1)],
            index: 0,
            sum: 0.0,
            fresh: 0.0,
        }
    }

    /// Clears the window.
    pub fn reset(&mut self) {
        self.squares.fill(0.0);
        self.index = 0;
        self.sum = 0.0;
        self.fresh = 0.0;
    }

    /// Push one sample and return the window RMS.
    pub fn push(&mut self, sample: f32) -> f32 {
        let sample = if sample.is_finite() { sample } else { 0.0 };
        let square = (sample * sample).min(f32::MAX);
        let evicted = self.squares[self.index];
        self.sum = (self.sum - f64::from(evicted) + f64::from(square)).max(0.0);
        self.fresh += f64::from(square);
        self.squares[self.index] = square;
        self.index += 1;
        if self.index == self.squares.len() {
            self.index = 0;
            // `fresh` is the whole window summed anew, so rounding from loud
            // samples that have left it cannot stay.
            self.sum = self.fresh;
            self.fresh = 0.0;
        }
        (self.sum / self.squares.len() as f64).sqrt() as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hann_is_zero_at_the_ends_and_one_in_the_middle() {
        assert!(hann(0.0).abs() < 1e-5);
        assert!(hann(1.0).abs() < 1e-5);
        assert!((hann(0.5) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn constant_signal_rms_settles_on_its_magnitude() {
        let mut rms = WindowRms::new(4);
        let mut last = 0.0;
        for _ in 0..4 {
            last = rms.push(0.5);
        }
        assert!((last - 0.5).abs() < 1e-5);
    }

    #[test]
    fn silence_after_ten_minutes_of_loud_noise_reads_near_silence() {
        // With an f32 sum this read -66.7 dBFS instead of silence.
        let rate = 48_000;
        let mut rms = WindowRms::new(rate);
        let mut seed = 1u32;
        for _ in 0..rate * 600 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            rms.push((seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0);
        }
        let mut last = 1.0;
        for _ in 0..rate * 2 {
            last = rms.push(0.0);
        }
        assert!(last < 1e-6, "{} dBFS", 20.0 * last.log10());
    }

    #[test]
    fn a_loud_sample_is_forgotten_two_windows_later() {
        const WINDOW: usize = 4_800;
        // A tone of 0.1 at 1 kHz and 48 kHz, one loud sample, then the tone or silence.
        let level = |loud: f32, tone_goes_on: bool| {
            let mut rms = WindowRms::new(WINDOW);
            let tone = |n: usize| 0.1 * (std::f32::consts::TAU * (n % 48) as f32 / 48.0).sin();
            for n in 0..WINDOW {
                rms.push(tone(n));
            }
            let mut last = rms.push(loud);
            assert!(last.is_finite(), "{loud} reads {last}");
            for n in 0..2 * WINDOW {
                last = rms.push(if tone_goes_on { tone(n) } else { 0.0 });
            }
            last
        };
        let mut wrong = Vec::new();
        for loud in [1e6, 3e7, 1e8, 1e10, -1e18, 1e20, f32::MAX] {
            let tone_db = 20.0 * level(loud, true).log10();
            let silence = level(loud, false);
            if (tone_db + 23.01).abs() > 0.01 || silence != 0.0 {
                wrong.push((loud, tone_db, silence));
            }
        }
        assert!(wrong.is_empty(), "(loud sample, tone in dB, silence): {wrong:?}");
    }

    #[test]
    fn silence_after_very_loud_noise_reads_exactly_zero() {
        const WINDOW: usize = 4_800;
        let mut rms = WindowRms::new(WINDOW);
        let mut seed = 1u32;
        for _ in 0..100 * WINDOW {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            rms.push(1e4 * ((seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0));
        }
        let mut last = 1.0;
        for _ in 0..2 * WINDOW {
            last = rms.push(0.0);
        }
        assert!(last == 0.0, "{} dBFS", 20.0 * last.log10());
    }
}
