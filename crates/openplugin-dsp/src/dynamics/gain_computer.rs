//! Gain computer (compressor, expander, gate) and a linked, sidechain-capable
//! dynamics processor built on [`crate::envelope`].
//!
//! Source: D. Giannoulis, M. Massberg, J. D. Reiss, "Digital Dynamic Range
//! Compressor Design - A Tutorial and Analysis", J. Audio Eng. Soc. 60(6), 2012:
//! static characteristics with a quadratic soft knee (eqs. 4-5) and the
//! level-detector / gain-smoothing placements of section 2.3. The expander and
//! gate curves are the same construction mirrored below the threshold. The
//! hysteresis (a Schmitt trigger with a lower closing threshold) and the range
//! (a floor on the attenuation) are standard gate practice and are this
//! crate's own formulation.
//!
//! The older [`crate::Compressor`] stays as it was; this module is the
//! full-featured replacement.

use crate::envelope::{db_to_amp, Ballistics, Detection, Domain, EnvelopeFollower, Topology, FLOOR_DB};
use crate::rate::effective_rate;

/// What the gain computer does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DynamicsMode {
    /// Downward compression above the threshold. A ratio of infinity limits.
    Compressor,
    /// Downward expansion below the threshold (output falls `ratio` dB per dB).
    Expander,
    /// An expander with an (almost) infinite ratio: attenuates down to
    /// `range_db` below the threshold.
    Gate,
}

/// Static gain curve in dB, after Giannoulis et al. (2012).
///
/// All levels are in dB. [`gain_db`](Self::gain_db) returns the gain change
/// (zero or negative, never below `-range_db`) for an input level and carries
/// the gate's hysteresis state; [`static_gain_db`](Self::static_gain_db) is the
/// stateless curve.
/// Plain state, no allocation; realtime-safe.
///
/// # Example
///
/// ```
/// use openplugin_dsp::{DynamicsMode, GainComputer};
///
/// // 4:1 above -18 dB, hard knee.
/// let gc = GainComputer::new(DynamicsMode::Compressor, -18.0, 4.0, 0.0);
/// assert_eq!(gc.static_gain_db(-30.0), 0.0); // below the threshold
/// assert!((gc.static_gain_db(-6.0) - -9.0).abs() < 1e-4); // 12 dB over -> 3 dB over
/// ```
#[derive(Debug, Clone)]
pub struct GainComputer {
    /// Compressor, expander or gate.
    pub mode: DynamicsMode,
    /// Threshold, dB (dBFS for a full-scale detector).
    pub threshold_db: f32,
    /// 1 (no effect) to infinity (limiter / gate). Values below 1 count as 1.
    pub ratio: f32,
    /// Width of the quadratic soft knee centred on the threshold; 0 is a hard knee.
    pub knee_db: f32,
    /// Largest attenuation, positive dB.
    pub range_db: f32,
    /// Expander and gate: once open, they close only below `threshold - hysteresis`.
    pub hysteresis_db: f32,
    open: bool,
}

impl Default for GainComputer {
    fn default() -> Self {
        Self {
            mode: DynamicsMode::Compressor,
            threshold_db: -18.0,
            ratio: 4.0,
            knee_db: 6.0,
            range_db: 120.0,
            hysteresis_db: 0.0,
            open: false,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct CurveParams {
    mode: DynamicsMode,
    threshold_db: f32,
    knee_w: f32,
    slope: f32,
    exp_ratio: f32,
    range: f32,
    hysteresis: f32,
}

impl CurveParams {
    fn from_fields(
        mode: DynamicsMode,
        threshold_db: f32,
        knee_db: f32,
        ratio: f32,
        range_db: f32,
        hysteresis_db: f32,
    ) -> Self {
        let knee_w = knee_db.max(0.0);
        let r = if ratio.is_nan() { 1.0 } else { ratio.max(1.0) };
        Self {
            mode,
            threshold_db,
            knee_w,
            slope: if mode == DynamicsMode::Compressor { 1.0 / r - 1.0 } else { 0.0 }, // -1 for r = infinity
            exp_ratio: if mode == DynamicsMode::Compressor { 1.0 } else if mode == DynamicsMode::Gate || !r.is_finite() { 1.0e6 } else { r },
            range: range_db.max(0.0),
            hysteresis: hysteresis_db.max(0.0),
        }
    }
}

impl GainComputer {
    /// A gain computer with the given mode, threshold (dB), ratio and knee width
    /// (dB); range 120 dB and no hysteresis. Does not allocate.
    pub fn new(mode: DynamicsMode, threshold_db: f32, ratio: f32, knee_db: f32) -> Self {
        Self { mode, threshold_db, ratio, knee_db, ..Self::default() }
    }

    /// Closes the gate/expander hysteresis state.
    pub fn reset(&mut self) {
        self.open = false;
    }

    /// Whether the gate/expander is open (always `false` for a compressor).
    pub fn is_open(&self) -> bool {
        self.open
    }

    fn curve(&self, level_db: f32, threshold_db: f32) -> f32 {
        let x = if level_db.is_nan() { FLOOR_DB } else { level_db.clamp(FLOOR_DB, 400.0) };
        let w = self.knee_db.max(0.0);
        let r = if self.ratio.is_nan() { 1.0 } else { self.ratio.max(1.0) };
        let d = x - threshold_db;
        let g = match self.mode {
            DynamicsMode::Compressor => {
                let slope = 1.0 / r - 1.0; // -1 for r = infinity
                if 2.0 * d < -w {
                    0.0
                } else if w > 0.0 && 2.0 * d.abs() <= w {
                    slope * (d + w / 2.0) * (d + w / 2.0) / (2.0 * w)
                } else {
                    slope * d
                }
            }
            DynamicsMode::Expander | DynamicsMode::Gate => {
                let r = if self.mode == DynamicsMode::Gate || !r.is_finite() { 1.0e6 } else { r };
                if 2.0 * d > w {
                    0.0
                } else if w > 0.0 && 2.0 * d.abs() <= w {
                    (1.0 - r) * (d - w / 2.0) * (d - w / 2.0) / (2.0 * w)
                } else {
                    (r - 1.0) * d
                }
            }
        };
        g.clamp(-self.range_db.max(0.0), 0.0)
    }

    #[inline(always)]
    fn curve_with(level_db: f32, threshold_db: f32, c: CurveParams) -> f32 {
        let x = if level_db.is_nan() { FLOOR_DB } else { level_db.clamp(FLOOR_DB, 400.0) };
        let d = x - threshold_db;
        let g = match c.mode {
            DynamicsMode::Compressor => {
                if 2.0 * d < -c.knee_w {
                    0.0
                } else if c.knee_w > 0.0 && 2.0 * d.abs() <= c.knee_w {
                    c.slope * (d + c.knee_w / 2.0) * (d + c.knee_w / 2.0) / (2.0 * c.knee_w)
                } else {
                    c.slope * d
                }
            }
            DynamicsMode::Expander | DynamicsMode::Gate => {
                if 2.0 * d > c.knee_w {
                    0.0
                } else if c.knee_w > 0.0 && 2.0 * d.abs() <= c.knee_w {
                    (1.0 - c.exp_ratio) * (d - c.knee_w / 2.0) * (d - c.knee_w / 2.0) / (2.0 * c.knee_w)
                } else {
                    (c.exp_ratio - 1.0) * d
                }
            }
        };
        g.clamp(-c.range, 0.0)
    }

    /// Stateless curve: gain change in dB for `level_db`, using the closed
    /// threshold and no hysteresis.
    pub fn static_gain_db(&self, level_db: f32) -> f32 {
        self.curve(level_db, self.threshold_db)
    }

    /// Output level in dB for an input level, with the static curve applied.
    pub fn static_output_db(&self, level_db: f32) -> f32 {
        level_db + self.static_gain_db(level_db)
    }

    #[inline(always)]
    fn gain_db_with(&mut self, level_db: f32, c: CurveParams) -> f32 {
        match c.mode {
            DynamicsMode::Compressor => Self::curve_with(level_db, c.threshold_db, c),
            _ => {
                let x = if level_db.is_nan() { FLOOR_DB } else { level_db };
                if x >= c.threshold_db {
                    self.open = true;
                } else if x < c.threshold_db - c.hysteresis {
                    self.open = false;
                }
                let t = if self.open { c.threshold_db - c.hysteresis } else { c.threshold_db };
                Self::curve_with(level_db, t, c)
            }
        }
    }

    /// Gain change in dB (zero or negative), with hysteresis for the expander
    /// and gate. A closed gate opens when the level reaches the threshold; an
    /// open one closes below `threshold - hysteresis`, and while open its
    /// curve uses that lower threshold.
    pub fn gain_db(&mut self, level_db: f32) -> f32 {
        match self.mode {
            DynamicsMode::Compressor => self.curve(level_db, self.threshold_db),
            _ => {
                let hyst = self.hysteresis_db.max(0.0);
                let x = if level_db.is_nan() { FLOOR_DB } else { level_db };
                if x >= self.threshold_db {
                    self.open = true;
                } else if x < self.threshold_db - hyst {
                    self.open = false;
                }
                let t = if self.open { self.threshold_db - hyst } else { self.threshold_db };
                self.curve(level_db, t)
            }
        }
    }
}

/// How the channels' detector signals combine into one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Link {
    /// The largest rectified channel (the usual choice for stereo and surround).
    Max,
    /// The mean of the rectified channels.
    Average,
}

/// Where the attack/release ballistics act.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Smoothing {
    /// On the detected level, before the gain computer (the feed-forward
    /// level-detector form; what [`crate::Compressor`] does).
    Level,
    /// On the gain computer's output, in dB (the paper's "smooth" design).
    /// Attack is the gain moving toward more attenuation for a compressor, and
    /// toward opening for an expander or gate. `domain` does not apply: the
    /// smoothing is always in dB.
    Gain,
}

/// Settings for [`Dynamics`].
/// Times are in milliseconds and levels in dB. Out-of-range values are
/// clamped where they are used (a ratio below 1 counts as 1).
///
/// # Example
///
/// ```
/// use openplugin_dsp::{DynamicsMode, DynamicsParams};
///
/// let gate = DynamicsParams {
///     mode: DynamicsMode::Gate,
///     threshold_db: -50.0,
///     range_db: 40.0,
///     hysteresis_db: 6.0,
///     attack_ms: 1.0,
///     release_ms: 80.0,
///     ..DynamicsParams::default()
/// };
/// assert_eq!(gate.ratio, 4.0); // untouched fields keep their defaults
/// ```
#[derive(Debug, Clone, Copy)]
pub struct DynamicsParams {
    /// Compressor, expander or gate.
    pub mode: DynamicsMode,
    /// Threshold, dB.
    pub threshold_db: f32,
    /// Ratio, 1 to infinity; values below 1 count as 1.
    pub ratio: f32,
    /// Soft-knee width centred on the threshold, dB; 0 is a hard knee.
    pub knee_db: f32,
    /// Largest attenuation, positive dB.
    pub range_db: f32,
    /// Expander and gate: how far below the threshold the level must fall before
    /// they close again, dB.
    pub hysteresis_db: f32,
    /// Attack time, milliseconds.
    pub attack_ms: f32,
    /// Release time, milliseconds.
    pub release_ms: f32,
    /// Hold before release starts, milliseconds.
    pub hold_ms: f32,
    /// Make-up gain applied after the gain computer, dB.
    pub makeup_db: f32,
    /// Peak or RMS level detection.
    pub detection: Detection,
    /// RMS window (time constant) when `detection` is [`Detection::Rms`].
    pub rms_ms: f32,
    /// Whether the level ballistics run on the linear or the dB level.
    pub domain: Domain,
    /// Branching or decoupled attack/release.
    pub topology: Topology,
    /// Whether the ballistics act on the level or on the gain.
    pub smoothing: Smoothing,
    /// How the channels' detector levels combine.
    pub link: Link,
}

impl Default for DynamicsParams {
    fn default() -> Self {
        Self {
            mode: DynamicsMode::Compressor,
            threshold_db: -18.0,
            ratio: 4.0,
            knee_db: 6.0,
            range_db: 120.0,
            hysteresis_db: 0.0,
            attack_ms: 10.0,
            release_ms: 100.0,
            hold_ms: 0.0,
            makeup_db: 0.0,
            detection: Detection::Peak,
            rms_ms: 10.0,
            domain: Domain::Log,
            topology: Topology::Branching,
            smoothing: Smoothing::Level,
            link: Link::Max,
        }
    }
}

/// Compressor, expander or gate for any number of channels with one linked
/// detector: every channel receives the same gain.
///
/// No state is kept per channel, so any channel count works, and nothing
/// allocates. A sidechain filter plugs in as a closure, see
/// [`process_filtered`](Self::process_filtered).
/// # Example
///
/// ```
/// use openplugin_dsp::{Dynamics, DynamicsParams};
///
/// let mut comp = Dynamics::new(48_000.0);
/// comp.set_params(DynamicsParams { threshold_db: -20.0, ratio: 4.0, ..DynamicsParams::default() });
/// let mut left = vec![0.5f32; 4_800];
/// let mut right = vec![0.5f32; 4_800];
/// comp.process(&mut [&mut left, &mut right]);
/// assert!(comp.gain_reduction_db() > 0.0);
/// assert_eq!(left[4_799], right[4_799]); // linked: both channels get the same gain
/// ```
#[derive(Debug, Clone)]
pub struct Dynamics {
    params: DynamicsParams,
    follower: EnvelopeFollower,
    gain_smoother: Ballistics,
    computer: GainComputer,
    gain_db: f32,
    curve: CurveParams,
    curve_valid: bool,
    makeup_amp: f32,
    makeup_amp_valid: bool,
    gain_amp_key: u32,
    gain_amp: f32,
}

impl Dynamics {
    /// A compressor with [`DynamicsParams::default`] for `sample_rate` in Hz
    /// (clamped to the SDK's range). Does not allocate.
    pub fn new(sample_rate: f32) -> Self {
        let fs = effective_rate(sample_rate);
        let params = DynamicsParams::default();
        let mut d = Self {
            params,
            follower: EnvelopeFollower::new(fs),
            gain_smoother: Ballistics::new(fs),
            computer: GainComputer::default(),
            gain_db: 0.0,
            curve: CurveParams::from_fields(
                params.mode,
                params.threshold_db,
                params.knee_db,
                params.ratio,
                params.range_db,
                params.hysteresis_db,
            ),
            curve_valid: false,
            makeup_amp: 1.0,
            makeup_amp_valid: false,
            gain_amp_key: 0,
            gain_amp: 1.0,
        };
        d.set_params(params);
        d
    }

    /// Changes the sample rate in Hz, keeping the settings and the state.
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        self.follower.set_sample_rate(sample_rate);
        self.gain_smoother.set_sample_rate(sample_rate);
    }

    /// The settings in use.
    pub fn params(&self) -> &DynamicsParams {
        &self.params
    }


    /// Apply settings. Changing `domain`, `smoothing` or `mode` resets the state.
    pub fn set_params(&mut self, p: DynamicsParams) {
        let old = self.params;
        self.params = p;
        self.curve_valid = false;
        self.makeup_amp_valid = false;
        self.computer.mode = p.mode;
        self.computer.threshold_db = p.threshold_db;
        self.computer.ratio = p.ratio;
        self.computer.knee_db = p.knee_db;
        self.computer.range_db = p.range_db;
        self.computer.hysteresis_db = p.hysteresis_db;
        self.follower.set_detection(p.detection);
        self.follower.set_rms_ms(p.rms_ms);
        self.follower.set_topology(p.topology);
        self.gain_smoother.set_topology(p.topology);
        if p.domain != old.domain {
            self.follower.set_domain(p.domain);
        }
        // With level smoothing the ballistics sit in the follower; with gain
        // smoothing the follower only detects and a second smoother acts on
        // the gain. Both get the same times so either placement is valid.
        self.follower.set_attack_ms(p.attack_ms);
        self.follower.set_release_ms(p.release_ms);
        self.follower.set_hold_ms(p.hold_ms);
        self.gain_smoother.set_attack_ms(p.attack_ms);
        self.gain_smoother.set_release_ms(p.release_ms);
        self.gain_smoother.set_hold_ms(p.hold_ms);
        if p.domain != old.domain || p.smoothing != old.smoothing || p.mode != old.mode {
            self.reset();
        }
    }

    /// Clears the detector, the smoother and the gate state; the gain returns to 0 dB.
    pub fn reset(&mut self) {
        self.follower.reset();
        self.gain_smoother.reset(0.0);
        self.computer.reset();
        self.gain_db = 0.0;
    }

    /// Gain of the last frame in dB (without make-up). Zero or negative.
    pub fn gain_db(&self) -> f32 {
        self.gain_db
    }

    /// Gain reduction of the last frame in dB (positive).
    pub fn gain_reduction_db(&self) -> f32 {
        -self.gain_db
    }

    /// The gain computer, for drawing the static curve.
    pub fn computer(&self) -> &GainComputer {
        &self.computer
    }

    #[inline(always)]
    fn gain<const GAIN: bool>(
        &mut self,
        detector: f32,
        is_comp: bool,
        curve: CurveParams,
        makeup_db: f32,
    ) -> f32 {
        let g = if GAIN {
            let level = self.follower.detect(detector);
            let g = self.computer.gain_db_with(level, curve);
            // Feed "more attenuation" (compressor) or "more open" (gate) upward.
            let s = self.gain_smoother.step(if is_comp { -g } else { g });
            if is_comp {
                -s
            } else {
                s
            }
        } else {
            let level = self.follower.process(detector);
            self.computer.gain_db_with(level, curve)
        };
        let g = if g.is_finite() { g.min(0.0) } else { 0.0 };
        self.gain_db = g;
        self.amp_for(g, makeup_db)
    }

    #[inline(always)]
    fn ensure_curve(&mut self) {
        if !self.curve_valid {
            let p = self.params;
            self.curve = CurveParams::from_fields(
                p.mode,
                p.threshold_db,
                p.knee_db,
                p.ratio,
                p.range_db,
                p.hysteresis_db,
            );
            self.curve_valid = true;
        }
    }

    #[cold]
    #[inline(never)]
    fn makeup_amp_cold(&mut self, makeup_db: f32) -> f32 {
        let a = db_to_amp(makeup_db);
        self.makeup_amp = a;
        self.makeup_amp_valid = true;
        a
    }

    #[inline(always)]
    fn amp_for(&mut self, g: f32, makeup_db: f32) -> f32 {
        // db_to_amp(+-0.0 + makeup_db) equals db_to_amp(makeup_db) bit for bit.
        let g_bits = g.to_bits();
        if g_bits << 1 == 0 {
            if self.makeup_amp_valid {
                return self.makeup_amp;
            }
            return self.makeup_amp_cold(makeup_db);
        }
        let db = g + makeup_db;
        let key = db.to_bits();
        if key != self.gain_amp_key {
            self.gain_amp_key = key;
            self.gain_amp = db_to_amp(db);
        }
        self.gain_amp
    }

    /// Advance one frame given the linked detector sample (a rectified,
    /// already-filtered amplitude, the result of [`Link`] over the channels);
    /// returns the linear gain with make-up included. This is the core of the
    /// `process*` methods, for callers that own the channel loop.
    // shortcut: the per-sample API loses to the cache when parameters change every sample; keep the plain path here, process* uses the cache.
    #[inline]
    pub fn next_gain(&mut self, detector: f32) -> f32 {
        let is_comp = self.params.mode == DynamicsMode::Compressor;
        let g = match self.params.smoothing {
            Smoothing::Level => {
                let level = self.follower.process_plain(detector);
                self.computer.gain_db(level)
            }
            Smoothing::Gain => {
                let level = self.follower.detect_plain(detector);
                let g = self.computer.gain_db(level);
                let s = self.gain_smoother.step(if is_comp { -g } else { g });
                if is_comp {
                    -s
                } else {
                    s
                }
            }
        };
        let g = if g.is_finite() { g.min(0.0) } else { 0.0 };
        self.gain_db = g;
        db_to_amp(g + self.params.makeup_db)
    }

    /// Process channels in place; the detector listens to the channels
    /// themselves. Frames beyond the shortest channel are left untouched.
    pub fn process(&mut self, channels: &mut [&mut [f32]]) {
        let n_ch = channels.len();
        if n_ch == 0 {
            return;
        }
        let frames = channels.iter().map(|c| c.len()).min().unwrap_or(0);
        if frames <= 8 {
            for i in 0..frames {
                let mut max = 0.0f32;
                let mut sum = 0.0f32;
                for ch in channels.iter().take(n_ch) {
                    let f = ch[i];
                    let a = if f.is_finite() { f.abs() } else { 0.0 };
                    max = max.max(a);
                    sum += a;
                }
                let detector = match self.params.link {
                    Link::Max => max,
                    Link::Average => sum / n_ch as f32,
                };
                let gain = self.next_gain(detector);
                for ch in channels.iter_mut() {
                    ch[i] *= gain;
                }
            }
            return;
        }
        self.process_filtered(channels, None, |_, x| x);
    }

    /// Process in place with an external sidechain `key`: channel `c` of the
    /// key stands in for channel `c` in the detector (a key with fewer
    /// channels repeats its last one).
    pub fn process_sidechain(&mut self, channels: &mut [&mut [f32]], key: &[&[f32]]) {
        self.process_filtered(channels, Some(key), |_, x| x);
    }

    /// The general form, with the sidechain filter hook. `filter(channel,
    /// sample)` is called once per detector sample, before rectification and
    /// linking, and returns the filtered sample. Keep one filter state per
    /// channel and index it by `channel`:
    ///
    /// ```
    /// use openplugin_dsp::{Dynamics, OnePoleFilter, OnePoleMode};
    ///
    /// let mut dynamics = Dynamics::new(48_000.0);
    /// let mut high_pass = [OnePoleFilter::new(), OnePoleFilter::new()];
    /// for f in &mut high_pass {
    ///     f.set(OnePoleMode::HighPass, 48_000.0, 150.0); // the detector ignores the bass
    /// }
    /// let (mut left, mut right) = (vec![0.5f32; 480], vec![0.5f32; 480]);
    /// let mut chans = [left.as_mut_slice(), right.as_mut_slice()];
    /// dynamics.process_filtered(&mut chans, None, |ch, x| high_pass[ch].process_sample(x));
    /// assert!(dynamics.gain_reduction_db() < 0.5); // the steady offset is filtered out of the detector
    /// ```
    ///
    /// Any `f32 -> f32` filter fits (a biquad, state-variable filter or
    /// crossover band of this crate, or your own). Only the detector hears the
    /// filtered signal; the audio is untouched. For a de-esser or dynamic EQ,
    /// band-pass the key here. If the filter delays the signal, delay the audio
    /// to match or accept the offset.
    pub fn process_filtered<F: FnMut(usize, f32) -> f32>(
        &mut self,
        channels: &mut [&mut [f32]],
        key: Option<&[&[f32]]>,
        mut filter: F,
    ) {
        let n_ch = channels.len();
        if n_ch == 0 {
            return;
        }
        let mut frames = channels.iter().map(|c| c.len()).min().unwrap_or(0);
        if let Some(k) = key {
            if k.is_empty() {
                return;
            }
            frames = frames.min(k.iter().map(|c| c.len()).min().unwrap_or(0));
        }
        if frames <= 8 {
            self.process_short(channels, key, &mut filter, frames);
            return;
        }
        let is_comp = self.params.mode == DynamicsMode::Compressor;
        match (self.params.smoothing, self.params.link) {
            (Smoothing::Level, Link::Max) => {
                self.process_frames::<F, false, false>(channels, key, &mut filter, frames, is_comp)
            }
            (Smoothing::Level, Link::Average) => {
                self.process_frames::<F, false, true>(channels, key, &mut filter, frames, is_comp)
            }
            (Smoothing::Gain, Link::Max) => {
                self.process_frames::<F, true, false>(channels, key, &mut filter, frames, is_comp)
            }
            (Smoothing::Gain, Link::Average) => {
                self.process_frames::<F, true, true>(channels, key, &mut filter, frames, is_comp)
            }
        }
    }

    #[inline(always)]
    fn process_short<F: FnMut(usize, f32) -> f32>(
        &mut self,
        channels: &mut [&mut [f32]],
        key: Option<&[&[f32]]>,
        filter: &mut F,
        frames: usize,
    ) {
        let n_ch = channels.len();
        for i in 0..frames {
            let mut max = 0.0f32;
            let mut sum = 0.0f32;
            for c in 0..n_ch {
                let raw = match key {
                    Some(k) => k[c.min(k.len() - 1)][i],
                    None => channels[c][i],
                };
                let f = filter(c, raw);
                let a = if f.is_finite() { f.abs() } else { 0.0 };
                max = max.max(a);
                sum += a;
            }
            let detector = match self.params.link {
                Link::Max => max,
                Link::Average => sum / n_ch as f32,
            };
            let gain = self.next_gain(detector);
            for ch in channels.iter_mut() {
                ch[i] *= gain;
            }
        }
    }

    fn process_frames<F: FnMut(usize, f32) -> f32, const GAIN: bool, const AVG: bool>(
        &mut self,
        channels: &mut [&mut [f32]],
        key: Option<&[&[f32]]>,
        filter: &mut F,
        frames: usize,
        is_comp: bool,
    ) {
        let n_ch = channels.len();
        self.ensure_curve();
        let curve = self.curve;
        let makeup_db = self.params.makeup_db;
        for i in 0..frames {
            let mut max = 0.0f32;
            let mut sum = 0.0f32;
            for c in 0..n_ch {
                let raw = match key {
                    Some(k) => k[c.min(k.len() - 1)][i],
                    None => channels[c][i],
                };
                let f = filter(c, raw);
                let bits = f.to_bits() & 0x7fff_ffff;
                let a = if bits < 0x7f80_0000 { f32::from_bits(bits) } else { 0.0 };
                if a > max {
                    max = a;
                }
                sum += a;
            }
            let detector = if AVG { sum / n_ch as f32 } else { max };
            let gain = self.gain::<GAIN>(detector, is_comp, curve, makeup_db);
            for ch in channels.iter_mut() {
                ch[i] *= gain;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn follower_process_plain(f: &mut EnvelopeFollower, sample: f32) -> f32 {
        f.forget_caches();
        f.process(sample)
    }

    fn follower_detect_plain(f: &mut EnvelopeFollower, sample: f32) -> f32 {
        f.forget_caches();
        f.detect(sample)
    }

    fn next_gain_plain(d: &mut Dynamics, detector: f32) -> f32 {
        let is_comp = d.params.mode == DynamicsMode::Compressor;
        let g = match d.params.smoothing {
            Smoothing::Level => {
                let level = follower_process_plain(&mut d.follower, detector);
                d.computer.gain_db(level)
            }
            Smoothing::Gain => {
                let level = follower_detect_plain(&mut d.follower, detector);
                let g = d.computer.gain_db(level);
                let s = d.gain_smoother.step(if is_comp { -g } else { g });
                if is_comp { -s } else { s }
            }
        };
        let g = if g.is_finite() { g.min(0.0) } else { 0.0 };
        d.gain_db = g;
        db_to_amp(g + d.params.makeup_db)
    }

    fn process_plain(d: &mut Dynamics, channels: &mut [&mut [f32]], key: Option<&[&[f32]]>) {
        let n_ch = channels.len();
        if n_ch == 0 {
            return;
        }
        let mut frames = channels.iter().map(|c| c.len()).min().unwrap_or(0);
        if let Some(k) = key {
            if k.is_empty() {
                return;
            }
            frames = frames.min(k.iter().map(|c| c.len()).min().unwrap_or(0));
        }
        for i in 0..frames {
            let mut max = 0.0f32;
            let mut sum = 0.0f32;
            for c in 0..n_ch {
                let raw = match key {
                    Some(k) => k[c.min(k.len() - 1)][i],
                    None => channels[c][i],
                };
                let a = if raw.is_finite() { raw.abs() } else { 0.0 };
                max = max.max(a);
                sum += a;
            }
            let detector = match d.params.link {
                Link::Max => max,
                Link::Average => sum / n_ch as f32,
            };
            let gain = next_gain_plain(d, detector);
            for ch in channels.iter_mut() {
                ch[i] *= gain;
            }
        }
    }

    fn signal(n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| match i % 16 {
                0 => 0.0,
                1 => -0.0,
                2 => 0.5,
                3 => 0.5,
                4 => 1.0e-3,
                5 => 1.0e-3,
                6 => -0.75,
                7 => f32::NAN,
                8 => f32::INFINITY,
                9 => -f32::INFINITY,
                10 => 0.1,
                11 => 0.1,
                12 => 0.1,
                _ => ((i * 37) % 101) as f32 / 100.0 * if i % 2 == 0 { 1.0 } else { -1.0 },
            })
            .collect()
    }

    fn assert_bits(a: &[f32], b: &[f32], what: &str) {
        assert_eq!(a.len(), b.len(), "{what}");
        for (i, (x, y)) in a.iter().zip(b).enumerate() {
            assert_eq!(x.to_bits(), y.to_bits(), "{what} at {i}: {x} vs {y}");
        }
    }

    #[test]
    fn cached_gain_and_makeup_match_plain_bits() {
        let x = signal(257);
        for mode in [DynamicsMode::Compressor, DynamicsMode::Expander, DynamicsMode::Gate] {
            for detection in [Detection::Peak, Detection::Rms] {
                for domain in [Domain::Log, Domain::Linear] {
                    for topology in [Topology::Branching, Topology::Decoupled] {
                        for smoothing in [Smoothing::Level, Smoothing::Gain] {
                            for link in [Link::Max, Link::Average] {
                                let p = DynamicsParams {
                                    mode,
                                    threshold_db: -24.0,
                                    ratio: 4.0,
                                    knee_db: 6.0,
                                    range_db: 40.0,
                                    hysteresis_db: 4.0,
                                    hold_ms: 3.0,
                                    makeup_db: 2.5,
                                    detection,
                                    domain,
                                    topology,
                                    smoothing,
                                    link,
                                    ..DynamicsParams::default()
                                };
                                let mut cached = Dynamics::new(48_000.0);
                                let mut plain = Dynamics::new(48_000.0);
                                cached.set_params(p);
                                plain.set_params(p);
                                let what = format!("{mode:?} {detection:?} {domain:?} {topology:?} {smoothing:?} {link:?}");
                                for round in 0..3 {
                                    let mut cl = x.clone();
                                    let mut cr = x.iter().rev().copied().collect::<Vec<_>>();
                                    let mut pl = cl.clone();
                                    let mut pr = cr.clone();
                                    cached.process(&mut [&mut cl, &mut cr]);
                                    plain.process(&mut [&mut pl, &mut pr]);
                                    assert_bits(&cl, &pl, &format!("{what} L round {round}"));
                                    assert_bits(&cr, &pr, &format!("{what} R round {round}"));
                                    assert_eq!(cached.gain_db().to_bits(), plain.gain_db().to_bits(), "{what}");
                                    assert_eq!(cached.computer().is_open(), plain.computer().is_open(), "{what}");
                                    match round {
                                        0 => {
                                            let q = DynamicsParams {
                                                makeup_db: 0.0,
                                                threshold_db: -6.0,
                                                ratio: 12.0,
                                                knee_db: 0.0,
                                                ..p
                                            };
                                            cached.set_params(q);
                                            plain.set_params(q);
                                        }
                                        1 => {
                                            cached.set_sample_rate(96_000.0);
                                            plain.set_sample_rate(96_000.0);
                                            cached.reset();
                                            plain.reset();
                                        }
                                        _ => {
                                            let q = DynamicsParams { makeup_db: f32::NAN, ..p };
                                            cached.set_params(q);
                                            plain.set_params(q);
                                        }
                                    }
                                }
                                let key = x.clone();
                                let key_slice: &[f32] = &key;
                                let mut cl = x.clone();
                                let mut cr = x.iter().rev().copied().collect::<Vec<_>>();
                                let mut pl = cl.clone();
                                let mut pr = cr.clone();
                                cached.process_sidechain(&mut [&mut cl, &mut cr], &[key_slice]);
                                process_plain(&mut plain, &mut [&mut pl, &mut pr], Some(&[key_slice]));
                                assert_bits(&cl, &pl, &format!("{what} sidechain L"));
                                assert_bits(&cr, &pr, &format!("{what} sidechain R"));
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn cached_gain_matches_plain_after_every_param_change() {
        let x = signal(128);
        let base = DynamicsParams::default();
        let mut cached = Dynamics::new(48_000.0);
        let mut plain = Dynamics::new(48_000.0);
        let variants = [
            DynamicsParams { mode: DynamicsMode::Expander, ..base },
            DynamicsParams { threshold_db: -6.0, ..base },
            DynamicsParams { ratio: 8.0, ..base },
            DynamicsParams { knee_db: 0.0, ..base },
            DynamicsParams { range_db: 30.0, ..base },
            DynamicsParams { hysteresis_db: 6.0, ..base },
            DynamicsParams { attack_ms: 1.0, ..base },
            DynamicsParams { release_ms: 20.0, ..base },
            DynamicsParams { hold_ms: 5.0, ..base },
            DynamicsParams { makeup_db: 4.0, ..base },
            DynamicsParams { detection: Detection::Rms, ..base },
            DynamicsParams { rms_ms: 25.0, ..base },
            DynamicsParams { domain: Domain::Linear, ..base },
            DynamicsParams { topology: Topology::Decoupled, ..base },
            DynamicsParams { smoothing: Smoothing::Gain, ..base },
            DynamicsParams { link: Link::Average, ..base },
            DynamicsParams { mode: DynamicsMode::Gate, ..base },
        ];
        for (n, p) in variants.into_iter().enumerate() {
            cached.set_params(p);
            plain.set_params(p);
            let mut cl = x.clone();
            let mut pl = x.clone();
            cached.process(&mut [&mut cl]);
            plain.process(&mut [&mut pl]);
            assert_bits(&cl, &pl, &format!("variant {n}"));
            assert_eq!(cached.gain_db().to_bits(), plain.gain_db().to_bits(), "variant {n}");
        }
        cached.reset();
        plain.reset();
        let mut cl = x.clone();
        let mut pl = x.clone();
        cached.process(&mut [&mut cl]);
        plain.process(&mut [&mut pl]);
        assert_bits(&cl, &pl, "after reset");
    }

    #[test]
    fn cached_next_gain_matches_plain_bits() {
        let detectors = [0.0f32, -0.0, 0.5, 0.5, 0.001, 0.001, 0.1, 0.1, 0.1, 0.75, -0.5, 0.25, 0.25, f32::NAN, f32::INFINITY, 1.0e-3];
        for mode in [DynamicsMode::Compressor, DynamicsMode::Expander, DynamicsMode::Gate] {
            for smoothing in [Smoothing::Level, Smoothing::Gain] {
                let p = DynamicsParams {
                    mode,
                    threshold_db: -24.0,
                    ratio: 4.0,
                    knee_db: 6.0,
                    range_db: 40.0,
                    hysteresis_db: 4.0,
                    hold_ms: 3.0,
                    makeup_db: 1.5,
                    smoothing,
                    ..DynamicsParams::default()
                };
                let mut cached = Dynamics::new(48_000.0);
                let mut plain = Dynamics::new(48_000.0);
                cached.set_params(p);
                plain.set_params(p);
                for &d in detectors.iter().cycle().take(detectors.len() * 4) {
                    let a = cached.next_gain(d);
                    let b = next_gain_plain(&mut plain, d);
                    assert_eq!(a.to_bits(), b.to_bits(), "{mode:?} {smoothing:?} detector {d}");
                    assert_eq!(cached.gain_db().to_bits(), plain.gain_db().to_bits());
                }
                let q = DynamicsParams { makeup_db: -3.25, ..p };
                cached.set_params(q);
                plain.set_params(q);
                for &d in detectors.iter().cycle().take(detectors.len() * 2) {
                    let a = cached.next_gain(d);
                    let b = next_gain_plain(&mut plain, d);
                    assert_eq!(a.to_bits(), b.to_bits(), "{mode:?} {smoothing:?} detector {d}");
                }
                cached.reset();
                plain.reset();
                let a = cached.next_gain(0.5);
                let b = next_gain_plain(&mut plain, 0.5);
                assert_eq!(a.to_bits(), b.to_bits());
            }
        }
    }
}
