//! Lookup table built off the audio thread and read on it.

use crate::utility::lerp;

/// A function sampled at evenly spaced points and read with linear
/// interpolation.
///
/// [`new`](Self::new) allocates and calls the function once per point: build
/// it in `prepare`, not on the audio thread. [`value`](Self::value) allocates
/// nothing and does not panic.
///
/// # Example
///
/// ```
/// use openplugin_dsp::LookupTable;
///
/// let table = LookupTable::new(5, 0.0..=4.0, |x| x * x).unwrap();
/// assert_eq!(table.value(0.0), 0.0);
/// assert_eq!(table.value(4.0), 16.0);
/// assert_eq!(table.value(0.5), 0.5); // halfway between 0 and 1
/// ```
#[derive(Clone, Debug)]
pub struct LookupTable {
    values: Vec<f32>,
    start: f32,
    end: f32,
}

impl LookupTable {
    /// Sample `function` at `points` evenly spaced x values over
    /// `start..=end`. The first and last values are exactly `function(start)`
    /// and `function(end)`.
    ///
    /// Returns `None` if `points` is less than 2, if either end or the width of
    /// the range is not finite, or if `start >= end` (an empty or zero-width range). Non-finite values
    /// from `function` are stored as `0.0`.
    ///
    /// Allocates and calls `function` `points` times: call off the audio thread.
    pub fn new(points: usize, range: std::ops::RangeInclusive<f32>, function: impl Fn(f32) -> f32) -> Option<Self> {
        let (start, end) = range.into_inner();
        if points < 2 || start >= end || !(end - start).is_finite() {
            return None;
        }
        let last = points - 1;
        let mut values = Vec::with_capacity(points);
        for index in 0..points {
            let x = if index == 0 {
                start
            } else if index == last {
                end
            } else {
                start + (end - start) * (index as f32 / last as f32)
            };
            let value = function(x);
            values.push(if value.is_finite() { value } else { 0.0 });
        }
        Some(Self { values, start, end })
    }

    /// The interpolated table value at `x`.
    ///
    /// `x` outside `start..=end` returns the value at that end. A non-finite
    /// `x` returns `0.0`. Does not allocate and does not panic.
    #[inline]
    pub fn value(&self, x: f32) -> f32 {
        if !x.is_finite() {
            return 0.0;
        }
        if x <= self.start {
            return self.values[0];
        }
        if x >= self.end {
            return self.values[self.values.len() - 1];
        }
        let last = (self.values.len() - 1) as f32;
        let position = (x - self.start) / (self.end - self.start) * last;
        let index = (position.floor() as usize).min(self.values.len() - 2);
        lerp(self.values[index], self.values[index + 1], position - index as f32)
    }
}
