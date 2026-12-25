//! A static gain curve that lifts: the counterpart of [`crate::GainComputer`],
//! which only turns down.
//!
//! - [`UpwardMode::Above`] raises what is over the threshold. It undoes a
//!   compressor with the same threshold and ratio.
//! - [`UpwardMode::Below`] raises what is under the threshold (upward
//!   compression). It undoes an expander.
//!
//! Own definition, with the quadratic soft knee of [`crate::gain_computer`]
//! (Giannoulis et al. 2012). With level `L`, threshold `T`, ratio `r` and knee
//! `W`, `u` is `L - T` and the slope `s` is `r - 1` above the threshold; below
//! it `u` is `T - L` and `s` is `1 - 1/r`. The lift is 0 up to `u = -W/2`,
//! `s (u + W/2)^2 / (2W)` inside the knee and `s u` beyond it, and never more
//! than the range.
//!
//! For one frequency band that lifts see [`crate::DynamicEqBand`]; this is the
//! curve for a whole signal. It is only the curve: the level comes from an
//! [`crate::EnvelopeFollower`], which also gives attack and release.
//!
//! # Example
//!
//! ```
//! use openplugin_dsp::envelope::db_to_amp;
//! use openplugin_dsp::{EnvelopeFollower, UpwardCurve, UpwardMode};
//!
//! // Raises everything under -30 dB, by at most 9 dB, and leaves noise under -60 dB alone.
//! let mut curve = UpwardCurve::new(UpwardMode::Below, -30.0, 3.0, 6.0);
//! curve.range_db = 9.0;
//! let mut follower = EnvelopeFollower::new(48_000.0);
//!
//! let mut audio = vec![0.01f32; 4_800]; // -40 dB
//! for x in &mut audio {
//!     let level = follower.process(*x);
//!     *x *= db_to_amp(curve.static_gain_db(level));
//! }
//! assert!(audio[4_799] > 0.02); // 6.7 dB louder
//! ```

use crate::envelope::FLOOR_DB;

/// Which side of the threshold an [`UpwardCurve`] raises. The same two values as
/// [`crate::DynEqMode`], and a type of its own on purpose: there they say when a band
/// acts, in either direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum UpwardMode {
    /// Raise the level above the threshold: `ratio` dB out for each dB in.
    Above,
    /// Raise the level below the threshold: 1 dB out for each `ratio` dB in.
    Below,
}

/// Static curve of an upward gain, in dB. See the module documentation.
///
/// Every value is safe: one that is out of range is clamped where it is used, and NaN
/// means no lift, or 0 dB for the threshold and no floor for `floor_db`.
/// Plain data, no allocation; realtime-safe.
///
/// ```
/// use openplugin_dsp::{DynamicsMode, GainComputer, UpwardCurve, UpwardMode};
///
/// // 3:1 above -18 dB, and back.
/// let down = GainComputer::new(DynamicsMode::Compressor, -18.0, 3.0, 0.0);
/// let up = UpwardCurve::new(UpwardMode::Above, -18.0, 3.0, 0.0);
/// let compressed = down.static_output_db(-6.0); // -14 dB
/// assert!((compressed + up.static_gain_db(compressed) - -6.0).abs() < 1e-3);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct UpwardCurve {
    /// Above or below the threshold.
    pub mode: UpwardMode,
    /// Threshold, dB.
    pub threshold_db: f32,
    /// 1 (no effect) to infinity, as in [`crate::GainComputer`].
    pub ratio: f32,
    /// Width of the quadratic soft knee centred on the threshold; 0 is a hard knee.
    pub knee_db: f32,
    /// Largest lift, 0 to 120 dB.
    pub range_db: f32,
    /// [`UpwardMode::Below`] only: no lift at this level and under it, so that noise and
    /// silence stay down. Above it the lift grows by at most 1 dB per dB.
    pub floor_db: f32,
}

impl UpwardCurve {
    /// A curve with a range of 12 dB and a floor of -60 dB. Does not allocate.
    pub fn new(mode: UpwardMode, threshold_db: f32, ratio: f32, knee_db: f32) -> Self {
        Self { mode, threshold_db, ratio, knee_db, range_db: 12.0, floor_db: -60.0 }
    }

    /// The lift in dB for an input level in dB: 0 to `range_db`.
    pub fn static_gain_db(&self, level_db: f32) -> f32 {
        if level_db.is_nan() {
            return 0.0;
        }
        let within = |x: f32, low: f32, high: f32, nan: f32| if x.is_nan() { nan } else { x.clamp(low, high) };
        let level = level_db.clamp(FLOOR_DB, 400.0);
        let threshold = within(self.threshold_db, FLOOR_DB, 400.0, 0.0);
        let ratio = within(self.ratio, 1.0, 1.0e6, 1.0);
        let w = within(self.knee_db, 0.0, 400.0, 0.0);
        let (u, slope, most) = match self.mode {
            UpwardMode::Above => (level - threshold, ratio - 1.0, f32::INFINITY),
            UpwardMode::Below => (threshold - level, 1.0 - 1.0 / ratio, level - self.floor_db.max(FLOOR_DB)),
        };
        let lift = if 2.0 * u <= -w {
            0.0
        } else if 2.0 * u < w {
            slope * (u + w / 2.0) * (u + w / 2.0) / (2.0 * w)
        } else {
            slope * u
        };
        lift.min(within(self.range_db, 0.0, 120.0, 0.0)).min(most).max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DynamicsMode, GainComputer};

    const T: f32 = -18.0;

    /// No range and no floor in the way.
    fn open(mode: UpwardMode, ratio: f32, knee_db: f32) -> UpwardCurve {
        UpwardCurve { range_db: 120.0, floor_db: FLOOR_DB, ..UpwardCurve::new(mode, T, ratio, knee_db) }
    }

    /// Levels from 50 dB under the threshold to 30 dB over it.
    fn levels() -> impl Iterator<Item = f32> {
        (-5_000..=3_000).map(|i| T + i as f32 * 0.01)
    }

    #[test]
    fn the_slopes_beyond_the_knee() {
        for (ratio, knee) in [(2.0, 0.0), (3.0, 6.0), (1.0, 4.0)] {
            for level in levels() {
                let over = level - T;
                let above = level + open(UpwardMode::Above, ratio, knee).static_gain_db(level);
                let below = level + open(UpwardMode::Below, ratio, knee).static_gain_db(level);
                let (raised, lifted) = (T + ratio * over, T + over / ratio);
                if over >= knee / 2.0 {
                    assert!((above - raised).abs() < 1e-3 && below == level, "{ratio}:1 at {over}: {above}, {below}");
                }
                if over <= -knee / 2.0 {
                    assert!((below - lifted).abs() < 1e-3 && above == level, "{ratio}:1 at {over}: {above}, {below}");
                }
            }
        }
    }

    #[test]
    fn it_undoes_the_compressor_and_the_expander() {
        for (ratio, knee) in [(3.0, 0.0), (3.0, 6.0), (8.0, 3.0)] {
            let down = |mode| {
                let mut curve = GainComputer::new(mode, T, ratio, knee);
                curve.range_db = 1_000.0;
                curve
            };
            for level in levels() {
                let over = level - T;
                // A compressor moves a level just over its knee into the knee of this curve.
                if over <= -knee / 2.0 || over > ratio * knee / 2.0 {
                    let x = down(DynamicsMode::Compressor).static_output_db(level);
                    let back = x + open(UpwardMode::Above, ratio, knee).static_gain_db(x);
                    assert!((back - level).abs() < 1e-3, "compressor {ratio}:1, knee {knee}, at {over}: {back}");
                }
                let x = down(DynamicsMode::Expander).static_output_db(level);
                if over.abs() >= knee / 2.0 && x > -100.0 {
                    let back = x + open(UpwardMode::Below, ratio, knee).static_gain_db(x);
                    assert!((back - level).abs() < 1e-3, "expander {ratio}:1, knee {knee}, at {over}: {back}");
                }
            }
        }
    }

    #[test]
    fn no_step_at_the_knee_the_range_or_the_floor() {
        for mode in [UpwardMode::Above, UpwardMode::Below] {
            for knee in [0.0, 6.0] {
                let curve = UpwardCurve { floor_db: -50.0, ..UpwardCurve::new(mode, T, 4.0, knee) };
                let steepest = if mode == UpwardMode::Above { 3.0 } else { 1.0 };
                for level in levels() {
                    let step = (curve.static_gain_db(level + 0.01) - curve.static_gain_db(level)).abs();
                    assert!(step <= steepest * 0.01 + 1e-4, "{mode:?}, knee {knee}, at {level}: {step}");
                }
            }
            // The slope is continuous too: 0 on one side of the knee, that of the ratio on the other.
            let (curve, side) = (open(mode, 4.0, 6.0), if mode == UpwardMode::Above { 1.0 } else { -1.0 });
            let slope = |u: f32| (curve.static_gain_db(T + side * (u + 0.05)) - curve.static_gain_db(T + side * (u - 0.05))) / 0.1;
            let full = if mode == UpwardMode::Above { 3.0 } else { 0.75 };
            assert!(slope(-3.0).abs() < 0.03 && (slope(3.0) - full).abs() < 0.03, "{mode:?}: {} {}", slope(-3.0), slope(3.0));
        }
    }

    #[test]
    fn nothing_at_the_floor_and_in_silence() {
        let mut curve = UpwardCurve::new(UpwardMode::Below, -30.0, 4.0, 6.0);
        for level in [-60.0, -61.0, FLOOR_DB, f32::NEG_INFINITY, f32::NAN] {
            assert_eq!(curve.static_gain_db(level), 0.0, "at {level}");
        }
        assert_eq!(curve.static_gain_db(-48.0), 12.0);
        for floor in [f32::NAN, f32::NEG_INFINITY] {
            curve.floor_db = floor;
            assert_eq!(curve.static_gain_db(f32::NEG_INFINITY), 0.0);
        }
    }

    #[test]
    fn no_value_leaves_the_range() {
        let odd = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -1.0, 1.0, 1.0e30, -1.0e30, 1.0e-30, f32::from_bits(1)];
        let mut state = 42u64;
        let mut next = || {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (state >> 40) as f32 / (1u64 << 24) as f32
        };
        for _ in 0..200_000 {
            let mut pick = |low: f32, high: f32| {
                let v = next();
                if v < 0.25 { odd[(v * 40.0) as usize] } else { low + (high - low) * next() }
            };
            let mode = if pick(0.0, 1.0) > 0.5 { UpwardMode::Above } else { UpwardMode::Below };
            let curve = UpwardCurve {
                mode,
                threshold_db: pick(-80.0, 0.0),
                ratio: pick(1.0, 20.0),
                knee_db: pick(0.0, 24.0),
                range_db: pick(0.0, 36.0),
                floor_db: pick(-120.0, -20.0),
            };
            let level = pick(-140.0, 20.0);
            let most = if curve.range_db.is_nan() { 0.0 } else { curve.range_db.clamp(0.0, 120.0) };
            let lift = curve.static_gain_db(level);
            assert!((0.0..=most).contains(&lift), "{curve:?} at {level}: {lift}");
        }
    }
}
