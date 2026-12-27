//! Wet/dry mix with the dry path delayed by the plugin's latency.
//!
//! [`DryWet`] crossfades the processed signal with the input delayed by the
//! latency the plugin reports, so the two line up and the mix does not comb
//! filter. The mix glides over 10 ms so a change does not click. It is the
//! wet/dry counterpart of [`crate::SoftBypass`], which stays the bypass path.
//!
//! The mix law is linear: `output = delayed_dry * (1 - mix) + wet * mix`. At
//! mix 1.0 the output is the wet signal bit for bit and the dry signal
//! contributes nothing; at mix 0.0 it is the delayed dry signal bit for bit.
//! Non-finite dry samples are stored as `0.0` and non-finite wet samples become
//! `0.0`, as in [`crate::SoftBypass`].
//!
//! [`prepare`](DryWet::prepare) allocates; nothing after it does.

use crate::bypass::DelayFade;

/// Wet/dry mix with a latency-aligned dry path and a 10 ms glide.
///
/// # Example
///
/// ```
/// use openplugin_dsp::DryWet;
///
/// let mut mix = DryWet::prepare(1, 64, 48_000.0);
/// mix.set_latency(0);
/// mix.set_mix(0.0);
/// mix.snap();
///
/// let dry = [0.5f32; 8];
/// let mut wet = [0.0f32; 8];
/// mix.mix(&[&dry[..]], &mut [&mut wet[..]]);
/// assert_eq!(wet, dry);
/// ```
pub struct DryWet {
    line: DelayFade,
}

impl DryWet {
    /// `max_latency` is the longest delay [`set_latency`](Self::set_latency) may
    /// ask for, in samples. Starts fully wet. Allocates: call from `prepare`.
    pub fn prepare(channels: usize, max_latency: usize, sample_rate: f32) -> Self {
        Self { line: DelayFade::new(channels, max_latency, sample_rate, 0.01, 1.0) }
    }

    /// Delay of the dry path in samples: the latency the plugin reports. Clamped
    /// to the `max_latency` given to [`prepare`](Self::prepare). Does not allocate.
    /// The dry signal jumps to the new delay, which can click while it is heard:
    /// for a latency that changes while audio runs see [`crate::CrossfadeDelay`].
    pub fn set_latency(&mut self, latency: usize) {
        self.line.set_latency(latency);
    }

    /// The dry-path delay in samples.
    pub fn latency(&self) -> usize {
        self.line.latency()
    }

    /// Mix target: 0.0 is delayed dry, 1.0 is wet. Clamped to 0..=1; a
    /// non-finite value is ignored. The change glides over 10 ms.
    pub fn set_mix(&mut self, mix: f32) {
        if mix.is_finite() {
            self.line.target = mix.clamp(0.0, 1.0);
        }
    }

    /// Current mix position, 0.0 (dry) to 1.0 (wet), including the glide.
    pub fn mix_value(&self) -> f32 {
        self.line.value
    }

    /// Jump to the mix target. Tests and a transport stop use this.
    pub fn snap(&mut self) {
        self.line.value = self.line.target;
    }

    /// Clears the dry delay. The mix position is kept.
    pub fn reset(&mut self) {
        self.line.reset();
    }

    /// Replace `wet` with the mix of delayed `dry` and `wet`. `dry` is the
    /// unprocessed input for this block; pass it every block so the delay stays
    /// full.
    pub fn mix(&mut self, dry: &[&[f32]], wet: &mut [&mut [f32]]) {
        let frames = wet.first().map(|channel| channel.len()).unwrap_or(0);
        for frame in 0..frames {
            let wet_gain = self.line.value;
            let dry_gain = 1.0 - wet_gain;
            for index in 0..self.line.channels() {
                let input = dry.get(index).and_then(|channel| channel.get(frame)).copied().unwrap_or(0.0);
                let delayed = self.line.push(index, input);
                if let Some(sample) = wet.get_mut(index).and_then(|channel| channel.get_mut(frame)) {
                    let processed = if sample.is_finite() { *sample } else { 0.0 };
                    *sample = if wet_gain == 1.0 {
                        processed
                    } else if dry_gain == 1.0 {
                        delayed
                    } else {
                        delayed * dry_gain + processed * wet_gain
                    };
                }
            }
            self.line.advance();
        }
    }
}
