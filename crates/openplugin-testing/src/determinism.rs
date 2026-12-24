//! Checks that the output depends on the input alone: not on the block sizes, and not on what was
//! played before `reset`.

use openplugin_core::Plugin;

use crate::conformance::Plan;
use crate::rig::Rig;
use crate::rng::{derive_seed, Rng};

/// How the determinism checks play: [`check_block_invariance`], [`check_reset_is_fresh`] and the
/// other checks that compare two renders.
///
/// The struct may get more fields, so set them on a default:
///
/// ```
/// use openplugin_testing::DeterminismOptions;
///
/// let mut options = DeterminismOptions::default();
/// options.sample_rate = 96_000.0;
/// options.tolerance = 1e-5;
/// assert_eq!(options.max_block, 512);
/// ```
#[non_exhaustive]
#[derive(Clone, Debug)]
pub struct DeterminismOptions {
    /// Seed of the noise and of the random block sizes. Default `0x0BE05EED`.
    pub seed: u64,
    /// Sample rate in Hz, one the plugin accepts. Default 48 kHz.
    pub sample_rate: f32,
    /// Length of the signal in frames. Default 48,000.
    pub frames: usize,
    /// The `max_block` given to `prepare`, and the longest block played. Default 512.
    pub max_block: usize,
    /// Largest difference between two samples that still counts as equal. Default 0: the samples
    /// must be the same number (-0.0 equals 0.0).
    ///
    /// Raise it only for a difference you can explain. A plugin that updates its controls once
    /// per block gives another output for another block size, and that is allowed: measure how
    /// far apart its renders are and write the reason beside the number.
    pub tolerance: f32,
}

impl Default for DeterminismOptions {
    fn default() -> Self {
        Self { seed: 0x0BE0_5EED, sample_rate: 48_000.0, frames: 48_000, max_block: 512, tolerance: 0.0 }
    }
}

impl DeterminismOptions {
    pub(crate) fn rig<P: Plugin>(&self, plugin: P) -> Rig<P> {
        Rig::new(plugin, self.sample_rate, self.max_block)
    }
}

/// The first sample that differs between two renders.
///
/// ```
/// # use example_editor::EditorGain as MyPlugin;
/// use openplugin_testing::{check_block_invariance, DeterminismOptions};
///
/// if let Err(m) = check_block_invariance(MyPlugin::default, &DeterminismOptions::default()) {
///     panic!("{}: channel {}, frame {}: {} instead of {}", m.case, m.channel, m.frame, m.got, m.expected);
/// }
/// ```
#[non_exhaustive]
#[derive(Clone, Debug)]
pub struct Mismatch {
    /// Which render differed, such as `"blocks of random size"`.
    pub case: String,
    /// The output channel, from 0.
    pub channel: usize,
    /// The sample's position in the whole signal.
    pub frame: usize,
    /// The sample of the reference render.
    pub expected: f32,
    /// The sample of the render that differed.
    pub got: f32,
}

/// The earliest frame at which two renders differ. NaN and infinity never count as equal.
pub(crate) fn compare(case: &str, expected: &[Vec<f32>], got: &[Vec<f32>], tolerance: f32) -> Result<(), Mismatch> {
    let differs = |a: f32, b: f32| (a - b).is_nan() || tolerance.is_nan() || (a - b).abs() > tolerance;
    let first = expected
        .iter()
        .zip(got)
        .enumerate()
        .filter_map(|(channel, (a, b))| a.iter().zip(b).position(|(&a, &b)| differs(a, b)).map(|frame| (frame, channel)))
        .min();
    match first {
        None => Ok(()),
        Some((frame, channel)) => {
            Err(Mismatch { case: case.to_string(), channel, frame, expected: expected[channel][frame], got: got[channel][frame] })
        }
    }
}

/// Check that the output does not depend on how the host cuts the signal into blocks.
///
/// Plays the same signal in blocks of `max_block`, 1, 64 and random sizes, a fresh instance each
/// time, and compares every render with the first. The plugin runs in its default layout with its
/// default parameters, which do not change during the run. The signal is noise at -12 dBFS from
/// [`DeterminismOptions::seed`], on the sidechain too, and a plugin with a note input holds one
/// note from the start. No block is longer than `max_block`.
///
/// This is not part of [`conformance`](crate::conformance()), because a plugin that updates its
/// controls once per block is allowed to differ: see [`DeterminismOptions::tolerance`]. A plugin
/// whose output is random by design cannot pass.
pub fn check_block_invariance<P: Plugin>(make: impl Fn() -> P, options: &DeterminismOptions) -> Result<(), Mismatch> {
    let play = |plan: Plan| {
        let mut rig = options.rig(make());
        let signal = rig.noise(options.seed, options.frames);
        let mut rng = Rng::new(derive_seed(options.seed, "blocks"));
        let max_block = rig.max_block;
        rig.render(&signal, options.frames, || plan.next(&mut rng, max_block), |_, _| {})
    };
    let expected = play(Plan::Fixed(options.max_block));
    for (case, plan) in [("blocks of 1", Plan::Fixed(1)), ("blocks of 64", Plan::Fixed(64)), ("blocks of random size", Plan::Random)] {
        compare(case, &expected, &play(plan), options.tolerance)?;
    }
    Ok(())
}

/// Check that a plugin after `reset` plays like a new one.
///
/// One instance plays noise, gets `reset`, and then plays a second signal. A fresh instance plays
/// only the second one. The two renders of it must be equal. The `reset` check of
/// [`conformance`](crate::conformance()) hears only a tail that goes on; this one also finds a
/// filter, an envelope or a counter that `reset` forgot. Layout, parameters and signal are those
/// of [`check_block_invariance`], in blocks of `max_block`.
///
/// An oscillator or a noise source that runs on through `reset` by design cannot pass.
pub fn check_reset_is_fresh<P: Plugin>(make: impl Fn() -> P, options: &DeterminismOptions) -> Result<(), Mismatch> {
    let mut used = options.rig(make());
    let before = used.noise(derive_seed(options.seed, "before reset"), options.frames);
    let signal = used.noise(options.seed, options.frames);
    let whole = || options.max_block;
    used.render(&before, options.frames, whole, |_, _| {});
    used.plugin.reset();
    let got = used.render(&signal, options.frames, whole, |_, _| {});
    let expected = options.rig(make()).render(&signal, options.frames, whole, |_, _| {});
    compare("after reset", &expected, &got, options.tolerance)
}

#[cfg(test)]
mod tests {
    use super::compare;

    #[test]
    fn nan_never_counts_as_equal() {
        assert!(compare("same", &[vec![0.5]], &[vec![0.5]], 0.0).is_ok());
        assert!(compare("nan sample", &[vec![f32::NAN]], &[vec![f32::NAN]], 1.0).is_err());
        assert!(compare("nan tolerance", &[vec![0.0]], &[vec![1.0]], f32::NAN).is_err());
    }
}
