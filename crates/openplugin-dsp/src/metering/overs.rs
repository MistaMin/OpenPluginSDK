//! Overs counter with a clip latch.
//!
//! One sample at full scale is not yet a clip: a peak may just touch it. A
//! run of them is, so recorders count an over when several samples in a row
//! reach full scale. [`OverCounter`] does that for one channel, by default for
//! three samples at or beyond 1.0 of either sign.
//!
//! This looks at the samples only. Peaks between the samples are the business
//! of [`crate::TruePeakMeter`].

/// Counts overs in one channel and remembers that there was one.
///
/// A run counts once, on the sample that completes it, however long it goes
/// on, and it continues across blocks, so the count does not depend on the
/// block size. A NaN ends a run. An infinite sample counts as over: unlike the
/// other meters, which read non-finite input as 0, a clip light has to show it.
/// Plain state, no allocation; realtime-safe.
///
/// # Example
///
/// ```
/// use openplugin_dsp::OverCounter;
///
/// let mut overs = OverCounter::default(); // 3 samples at 1.0
/// assert_eq!(overs.process(&[0.5, 1.0, 1.0]), 0);
/// assert_eq!(overs.process(&[1.0, 1.0, 0.5]), 1); // the run went on
/// assert!(overs.is_clipped());
/// overs.reset(); // the user clicks the clip light
/// assert_eq!((overs.count(), overs.is_clipped()), (0, false));
/// ```
#[derive(Clone, Debug)]
pub struct OverCounter {
    run: u32,
    threshold: f32,
    /// Length of the current run; stops at `run`.
    length: u32,
    count: u32,
}

impl Default for OverCounter {
    fn default() -> Self {
        Self::new(3, 1.0)
    }
}

impl OverCounter {
    /// Counts runs of `run` samples (at least 1) whose magnitude is `threshold`
    /// or more. A threshold that is not a positive finite number is 1.0.
    pub fn new(run: u32, threshold: f32) -> Self {
        Self {
            run: run.max(1),
            threshold: if threshold.is_finite() && threshold > 0.0 {
                threshold
            } else {
                1.0
            },
            length: 0,
            count: 0,
        }
    }

    /// Feeds a block; returns the overs completed in it.
    pub fn process(&mut self, block: &[f32]) -> u32 {
        let mut found = 0;
        for x in block {
            if x.abs() < self.threshold || x.is_nan() {
                self.length = 0;
            } else if self.length < self.run {
                self.length += 1;
                found += u32::from(self.length == self.run);
            }
        }
        self.count = self.count.saturating_add(found);
        found
    }

    /// Overs since the last [`reset`](Self::reset); stops at `u32::MAX`.
    pub fn count(&self) -> u32 {
        self.count
    }

    /// Whether there was an over since the last [`reset`](Self::reset).
    pub fn is_clipped(&self) -> bool {
        self.count > 0
    }

    /// Clears the count, the latch and the run in progress.
    pub fn reset(&mut self) {
        self.length = 0;
        self.count = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overs(signal: &[f32]) -> u32 {
        OverCounter::default().process(signal)
    }

    #[test]
    fn a_run_counts_once_when_it_is_long_enough() {
        assert_eq!(overs(&[1.0; 2]), 0);
        assert_eq!(overs(&[1.0; 3]), 1);
        assert_eq!(overs(&[1.0; 300]), 1);
        assert_eq!(overs(&[1.0, 1.0, 1.0, 0.999, 1.0, 1.0, 1.0]), 2);
        assert_eq!(overs(&[-1.0, 1.0, -1.0]), 1, "negative full scale counts");
    }

    #[test]
    fn the_count_does_not_depend_on_the_block_size() {
        let signal: Vec<f32> = (0..5_000)
            .map(|n| 1.2 * (n as f32 * 0.05).sin() * (n as f32 * 0.0013).cos())
            .collect();
        let whole = overs(&signal);
        assert!(whole > 10, "the signal clips: {whole}");
        for size in [1, 7, 512] {
            let mut counter = OverCounter::default();
            let sum: u32 = signal
                .chunks(size)
                .map(|block| counter.process(block))
                .sum();
            assert_eq!((sum, counter.count()), (whole, whole), "blocks of {size}");
        }
    }

    #[test]
    fn nan_ends_a_run_and_infinity_is_over() {
        assert_eq!(overs(&[1.0, 1.0, f32::NAN, 1.0, 1.0]), 0);
        assert_eq!(overs(&[f32::INFINITY, f32::NEG_INFINITY, 1.0]), 1);
    }

    #[test]
    fn the_latch_holds_until_reset() {
        let mut counter = OverCounter::default();
        counter.process(&[1.0; 3]);
        counter.process(&[0.0; 48_000]);
        assert!(counter.is_clipped());
        counter.process(&[1.0; 2]);
        counter.reset();
        assert!(!counter.is_clipped());
        assert_eq!(counter.process(&[1.0]), 0, "reset ends the run in progress");
    }

    #[test]
    fn odd_settings_are_made_usable() {
        assert_eq!(OverCounter::new(0, 0.5).process(&[0.5, 0.0, 0.7]), 2);
        for threshold in [f32::NAN, f32::INFINITY, 0.0, -1.0] {
            assert_eq!(
                OverCounter::new(1, threshold).process(&[0.99, 1.0]),
                1,
                "{threshold}"
            );
        }
        let mut full = OverCounter {
            count: u32::MAX,
            ..OverCounter::default()
        };
        assert_eq!(full.process(&[1.0; 3]), 1);
        assert_eq!(full.count(), u32::MAX);
    }
}
