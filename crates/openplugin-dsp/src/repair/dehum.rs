//! Mains hum and buzz removal: a tracked fundamental and a bank of narrow
//! notch filters at its harmonics.
//!
//! The notch bank is one of the structures compared by M. Brandt and J. Bitzer,
//! "Hum removal filters: overview and analysis", AES 132nd Convention, paper
//! 8638, 2012. Each notch has its zeros on the unit circle and its poles just
//! inside at the same angle, the constrained form of A. Nehorai, "A minimal
//! parameter adaptive notch filter with constrained poles and zeros", Proc.
//! IEEE ICASSP, 1985, with `alpha = tan(pi * width / sample_rate)` so the
//! `-3 dB` width stays exact up near Nyquist. Every notch has the same width in
//! hertz, and its depth is the share of the notch in the section's output, so
//! away from the notches the signal is left as it was. Notches move, appear
//! and go with a 30 ms glide; settled sections skip coefficient smoothing and
//! only active harmonics run.
//!
//! The tracker shifts harmonics 1 to 4 of 50 or 60 Hz down to baseband, applies
//! a multi-harmonic coherent spectral bank to separate mains hum from bass and
//! kick-drum modulation, and switches to a fast 1-harmonic FLL when the
//! fundamental is clean so steps settle without overshoot and 1 Hz/s drift stays
//! tight. All channels share one tracker decision so the stereo image cannot
//! skew. Automatic mode locks without requiring an exposed hum lead-in and
//! releases when a steady tone stops.
//!
//! Processing is f32 at the interface and f64 inside. There is no look-ahead,
//! so latency is zero. Construction allocates; processing, parameter changes
//! and reset do not. Non-finite input is treated as silence and output
//! subnormals are flushed to zero.
//!
//! # The block path
//!
//! The block calls and [`Dehum::tick`] give the same output, bit for bit;
//! `tick` is the definition. A block is cut into runs that end where a notch
//! target moves (at most every 32 samples, and seldom). In a run the tracker
//! goes first, because no notch reads it between two targets: the detector
//! tones in a loop of their own up to the end of their measurement block, in
//! automatic mode the 50 Hz and the 60 Hz tone side by side in the two lanes
//! of one vector (`dehum/pair.rs`). Then the notches take the whole run,
//! sixteen sections together:
//! each section is one sample behind the one before it, so it still sees its
//! inputs in order and does the arithmetic of the sample path, value by value,
//! while the processor works on sixteen independent chains instead of one
//! chain through every section. The sections sit in pairs of plain `f64`
//! lanes, which the compiler turns into two-lane vector instructions; those
//! round each lane exactly as the scalar ones do. There is no fused
//! multiply-add, no reordered sum and no instruction-set requirement. With
//! fewer than four notches active a block stays on the sample path, which is
//! as fast for so short a chain.
//!
//! The lanes leave out the rare branches of the sample path: a glide that
//! arrives, a notch that has faded out, an output that overflows. Each run is
//! checked for them afterwards, and a run that met one is taken back and done
//! again by the sample path's own code, so those cases are exact as well.
//! After an overflow the channel goes by the sample path itself, until
//! eight control segments in a row have passed without another, so hostile
//! input costs what it costs there.
//!
//! The detector leaves out three things that reach no bit. The sines and
//! cosines a measurement block ends with depend on its time alone, so one row
//! of them serves every tone that ends a block at that time within one call:
//! the two tones of a channel, and every channel of a `process_all` call no
//! longer than a measurement block. A harmonic whose demodulator output is
//! zero takes no angle, because its products are zeros whatever the angle
//! is. And digital silence into a tone whose filters hold zeros moves nothing
//! but its oscillator, so after one whole sample only the oscillator turns.
//!
//! The scratch of a run (4 KiB of dry samples, 5.4 KiB of sections as they
//! were before it) is allocated with the processor; a block call keeps under
//! 2 KiB of lanes on its stack.
//!
//! # Float modes
//!
//! The block calls equal `tick` in the modes a host leaves on its audio
//! thread: rounding to nearest or toward zero, each with or without flush to
//! zero (on x86_64 also denormals-are-zero, alone or with it). Rounding toward
//! plus or minus infinity is outside this promise: on aarch64 a detector
//! value can then differ from `tick` in its last bit, because compiled code
//! may take the sign of a product from either factor, which gives the same
//! number only where rounding is symmetric.

use std::f64::consts::TAU;

#[cfg(test)]
#[path = "dehum/exact.rs"]
mod exact;
#[path = "dehum/pair.rs"]
mod pair;
#[cfg(test)]
#[path = "dehum/reference.rs"]
mod reference;

/// Greatest number of notch sections per channel, including the fundamental.
pub const MAX_HUM_HARMONICS: usize = 48;
/// Smallest notch width, in hertz.
pub const MIN_HUM_WIDTH_HZ: f32 = 0.25;
/// Largest notch width, in hertz.
pub const MAX_HUM_WIDTH_HZ: f32 = 20.0;
/// Greatest depth of the notches, in decibels.
pub const MAX_HUM_DEPTH_DB: f32 = 60.0;

/// A notch asked to move further than this from its fundamental (a change of
/// mains, not tracking) fades out and starts again instead of sweeping.
const MAX_GLIDE_HZ: f64 = 5.0;
/// Control period of the notch targets, in samples.
const CONTROL_INTERVAL: usize = 32;
/// Longest run the block path takes through the notches in one go.
const MAX_RUN: usize = 512;
/// Shortest run worth the lane schedule; a shorter one goes sample by sample.
const MIN_WAVE: usize = 8;
/// Sections that advance together in the lane schedule.
const GROUP: usize = 16;
/// Two-lane pairs of one group.
const PAIRS: usize = GROUP / 2;
/// Fewest active sections for the lanes. A shorter chain gains nothing from
/// them (their state lives in memory), so it stays on the sample path.
const MIN_LANES: usize = 4;
/// Control segments that go by the sample path after an output overflowed,
/// counted again from every further overflow.
const CAUTION: u8 = 8;
/// Time constant of the coefficient and depth glide.
const GLIDE_SECONDS: f64 = 0.03;
/// Frequency measurement period of the tracker.
const BLOCK_SECONDS: f64 = 0.02;
/// Corner of the two-pole bank demodulator low-passes.
const BANK_LP_HZ: f64 = 4.5;
/// Corner of the four-pole fast fundamental demodulator low-pass.
const FAST_LP_HZ: f64 = 9.0;
/// Time constant of the coherent bank filters.
const BANK_TAU_SECONDS: f64 = 0.30;
/// Time constant of the fast FLL amplitude ripple monitor.
const RIPPLE_TAU_SECONDS: f64 = 0.10;
/// Time constant of the fast FLL frequency smoother.
const FAST_EMA_SECONDS: f64 = 0.022;
/// Time constant of the drift-rate estimator for ramp lag compensation.
const VEL_TAU_SECONDS: f64 = 0.30;
/// Quietest fundamental taken for clean 1-harmonic hum (-80 dB).
const FLOOR: f64 = 1e-4;
/// Floor on background sideband level in the multi-harmonic bank (-86 dB).
const BG_FLOOR: f64 = 5e-5;
/// Fundamental-leakage floor ratio for harmonics 2..4 so strong out-of-band
/// notes (e.g. 49 Hz) do not trigger false aliases at 100..200 Hz.
const HARMONIC_LEAK_FLOOR: f64 = 0.015;
/// Fixed-mode tracking range around nominal (excludes G1 = 49.00 Hz while
/// keeping 49.5..50.5 Hz and 0.6 Hz steps inside).
const TRACK_RANGE_HZ: f64 = 0.75;
/// Auto-mode detection range around 50 or 60 Hz.
const DETECT_RANGE_HZ: f64 = 0.54;
/// Consecutive blocks required for automatic mode to engage (0.90 s).
const DETECT_ON_BLOCKS: usize = 45;
/// Consecutive blocks without hum before automatic mode releases (1.80 s).
const DETECT_OFF_BLOCKS: usize = 90;
/// Period over which `bank_time` wraps with exact integer cycles at 0.01 Hz.
const BANK_WRAP_SECONDS: f64 = 100.0;

/// Tracked frequency offsets (all exact multiples of 0.01 Hz):
/// indices 0..2 are low out-of-band guards (-1.25, -0.96),
/// indices 2..27 are the 25 fine tracking bins (-0.72..+0.72 step 0.06 Hz),
/// indices 27..29 are high out-of-band guards (+0.96, +1.25).
const FINE_START: usize = 2;
const FINE_LEN: usize = 25;
const FINE_END: usize = FINE_START + FINE_LEN;
/// Interior Auto bins: indices 5..22 cover -0.54..+0.54 Hz.
const AUTO_START: usize = 5;
const AUTO_END: usize = 22;
const FINE_STEP_HZ: f64 = 0.06;

const DFS_ALL: [f64; 29] = [
    -1.25, -0.96, -0.72, -0.66, -0.60, -0.54, -0.48, -0.42, -0.36, -0.30, -0.24, -0.18, -0.12,
    -0.06, 0.00, 0.06, 0.12, 0.18, 0.24, 0.30, 0.36, 0.42, 0.48, 0.54, 0.60, 0.66, 0.72, 0.96,
    1.25,
];

/// Sideband offsets around each harmonic so 2 Hz periodic kick/beat lines
/// raise the background floor instead of triggering false detections.
const BG_DFS: [f64; 8] = [-3.0, -2.5, -2.0, -1.5, 1.5, 2.0, 2.5, 3.0];

/// Offsets a measurement block takes an angle for, per harmonic: the tracked
/// ones, then the sidebands.
const ANGLES: usize = DFS_ALL.len() + BG_DFS.len();

/// Mains fundamental setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Mains {
    /// Wait for a hum at 50 or 60 Hz, follow it, and release if a tone stops.
    Auto,
    /// 50 Hz nominal, tracking 49.25 to 50.75 Hz.
    Hz50,
    /// 60 Hz nominal, tracking 59.25 to 60.75 Hz.
    Hz60,
}

/// Settings for [`Dehum`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DehumParams {
    /// 50 Hz, 60 Hz, or automatic detection.
    pub mains: Mains,
    /// Number of notches including the fundamental, `1..=48`.
    pub harmonics: usize,
    /// -3 dB width of every notch in hertz, `0.25..=20`, at full depth.
    pub width_hz: f32,
    /// Reduction at each notch centre in decibels, `0..=60`.
    pub depth_db: f32,
}

impl Default for DehumParams {
    fn default() -> Self {
        Self {
            mains: Mains::Auto,
            harmonics: 16,
            width_hz: 1.0,
            depth_db: 48.0,
        }
    }
}

/// A notch with zeros on the unit circle: `b0 (1 + z^-2) + c z^-1` over
/// `1 + c z^-1 + r z^-2`.
#[derive(Clone, Copy, PartialEq)]
struct Coeff {
    b0: f64,
    c: f64,
    r: f64,
}

impl Coeff {
    fn notch(freq: f64, width: f64, sample_rate: f64) -> Self {
        let w = TAU * freq / sample_rate;
        let alpha = (0.5 * TAU * width / sample_rate).tan();
        let inv = 1.0 / (1.0 + alpha);
        Self {
            b0: inv,
            c: -2.0 * w.cos() * inv,
            r: (1.0 - alpha) * inv,
        }
    }
}

/// One notch and its share of the signal: `x + mix (notch(x) - x)`, which is
/// a cut of `1 - mix` at the centre and nothing at all at `mix == 0`.
#[derive(Clone, Copy)]
struct Section {
    coeff: Coeff,
    target: Coeff,
    mix: f64,
    mix_target: f64,
    /// Fundamental the notch is placed for.
    fundamental: f64,
    ramping: bool,
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

impl Section {
    const IDLE: Self = {
        let zero = Coeff {
            b0: 0.0,
            c: 0.0,
            r: 0.0,
        };
        Self {
            coeff: zero,
            target: zero,
            mix: 0.0,
            mix_target: 0.0,
            fundamental: 0.0,
            ramping: false,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    };

    /// Moves the notch, or switches it off with `None`. A notch that was off
    /// starts at its place with empty state and fades in. `false`: it has to
    /// fade out before it can go there, so ask again.
    fn aim(&mut self, fundamental: f64, notch: Option<Coeff>, mix: f64) -> bool {
        let Some(target) = notch else {
            self.mix_target = 0.0;
            self.ramping = self.mix != 0.0;
            return true;
        };
        if self.mix == 0.0 {
            *self = Self {
                coeff: target,
                target,
                mix: 0.0,
                mix_target: mix,
                fundamental,
                ramping: mix != 0.0,
                ..Self::IDLE
            };
            return true;
        }
        if (fundamental - self.fundamental).abs() > MAX_GLIDE_HZ {
            self.mix_target = 0.0;
            self.ramping = true;
            return false;
        }
        self.fundamental = fundamental;
        if self.target != target || self.mix_target != mix {
            self.target = target;
            self.mix_target = mix;
            self.ramping = true;
        }
        true
    }

    #[inline]
    fn tick(&mut self, x: f64, glide: f64) -> f64 {
        if self.mix == 0.0 && !self.ramping {
            return x;
        }
        if self.ramping {
            let c = &mut self.coeff;
            c.b0 += glide * (self.target.b0 - c.b0);
            c.c += glide * (self.target.c - c.c);
            c.r += glide * (self.target.r - c.r);
            self.mix += glide * (self.mix_target - self.mix);
            if (self.mix - self.mix_target).abs() < 1e-5 {
                self.mix = self.mix_target;
            }
            if self.mix == self.mix_target
                && (c.b0 - self.target.b0).abs() < 1e-11
                && (c.c - self.target.c).abs() < 1e-11
                && (c.r - self.target.r).abs() < 1e-11
            {
                *c = self.target;
                self.ramping = false;
            }
        }
        let c = self.coeff;
        let y = c.b0 * (x + self.x2) + c.c * (self.x1 - self.y1) - c.r * self.y2;
        if !y.is_finite() {
            *self = Self::IDLE;
            return x;
        }
        self.x2 = self.x1;
        self.x1 = flush(x);
        self.y2 = self.y1;
        self.y1 = flush(y);
        x + self.mix * (y - x)
    }
}

#[inline]
fn flush(x: f64) -> f64 {
    if x.abs() < 1e-30 { 0.0 } else { x }
}

/// Non-finite input counts as silence.
#[inline]
fn dry(x: f32) -> f64 {
    if x.is_finite() { f64::from(x) } else { 0.0 }
}

/// Two sections side by side, one per lane.
type Pair = [f64; 2];

/// What the lanes of a group move toward their targets: nothing,
const GLIDE_NONE: u8 = 0;
/// the coefficient that follows the notch frequency,
const GLIDE_PITCH: u8 = 1;
/// or all coefficients and the mix.
const GLIDE_ALL: u8 = 2;

#[inline(always)]
fn add2(a: Pair, b: Pair) -> Pair {
    [a[0] + b[0], a[1] + b[1]]
}

#[inline(always)]
fn sub2(a: Pair, b: Pair) -> Pair {
    [a[0] - b[0], a[1] - b[1]]
}

#[inline(always)]
fn mul2(a: Pair, b: Pair) -> Pair {
    [a[0] * b[0], a[1] * b[1]]
}

#[inline(always)]
fn flush2(a: Pair) -> Pair {
    [flush(a[0]), flush(a[1])]
}

/// One group of sections laid out for [`Lanes::run`]: pair `j` holds section
/// `j` of the group in lane 0 and section `j + pairs` in lane 1.
struct Lanes {
    b0: [Pair; PAIRS],
    c: [Pair; PAIRS],
    r: [Pair; PAIRS],
    mix: [Pair; PAIRS],
    target_b0: [Pair; PAIRS],
    target_c: [Pair; PAIRS],
    target_r: [Pair; PAIRS],
    target_mix: [Pair; PAIRS],
    /// Input history. The two slots change roles (`x1`, `x2`) every step.
    xs: [[Pair; PAIRS]; 2],
    /// Output history, likewise.
    ys: [[Pair; PAIRS]; 2],
    /// `wave[j]` is the input of pair `j` and `wave[j + 1]` its output.
    wave: [Pair; PAIRS + 1],
    /// Fault switches of the exact-bit tests' negative controls.
    #[cfg(test)]
    fault: u16,
}

impl Lanes {
    const ZERO: Self = Self {
        b0: [[0.0; 2]; PAIRS],
        c: [[0.0; 2]; PAIRS],
        r: [[0.0; 2]; PAIRS],
        mix: [[0.0; 2]; PAIRS],
        target_b0: [[0.0; 2]; PAIRS],
        target_c: [[0.0; 2]; PAIRS],
        target_r: [[0.0; 2]; PAIRS],
        target_mix: [[0.0; 2]; PAIRS],
        xs: [[[0.0; 2]; PAIRS]; 2],
        ys: [[[0.0; 2]; PAIRS]; 2],
        wave: [[0.0; 2]; PAIRS + 1],
        #[cfg(test)]
        fault: 0,
    };

    /// Takes `io` through `sections` (one group, none of them idle) in place.
    /// Step `n` gives sample `n - s` to section `s`, so every section gets its
    /// inputs in order, from the section before it, one step later. A section
    /// is read from its struct at its first step and written back after its
    /// last; what its lane computes before and after is never used.
    ///
    /// The arithmetic is that of [`Section::tick`], operation for operation,
    /// without its branches. `GLIDE` says what every lane moves toward its
    /// targets: with `GLIDE_ALL` the three coefficients and the mix, with
    /// `GLIDE_PITCH` only `c`, the one coefficient that depends on the notch
    /// frequency (for groups whose other values sit on their targets, where
    /// the glide of `tick` adds zero to them), with `GLIDE_NONE` nothing. No
    /// lane tests for arrival. `false` says a branch would have been taken (or a lane
    /// that should stand still moved): the result must then be thrown away. A
    /// value that is not finite is not looked for here: it runs on through
    /// every later section into the output, where the caller finds it.
    #[inline(never)]
    fn run<const GLIDE: u8>(
        &mut self,
        sections: &mut [Section],
        io: &mut [f64],
        glide: f64,
    ) -> bool {
        let m = sections.len().min(GROUP);
        let len = io.len();
        if m == 0 || len == 0 {
            return true;
        }
        let pairs = m.div_ceil(2).min(PAIRS);
        let lane = |s: usize| if s < pairs { (s, 0) } else { (s - pairs, 1) };
        let (tap_j, tap_k) = lane(m - 1);
        let g = [glide, glide];
        let mut regular = true;
        self.wave[0] = [io[0], 0.0];
        for n in 0..len + m - 1 {
            let newest = n & 1;
            if let Some(section) = sections.get(n) {
                self.load(section, lane(n), newest);
            }
            // The pairs from last to first: pair `j` reads the output its
            // neighbour `j - 1` left in the step before. Written out, not
            // looped: a loop gets vectorised across the pairs as well, with
            // lane shuffles that cost more than the arithmetic.
            if pairs > 7 {
                self.pair::<GLIDE>(7, newest, g);
            }
            if pairs > 6 {
                self.pair::<GLIDE>(6, newest, g);
            }
            if pairs > 5 {
                self.pair::<GLIDE>(5, newest, g);
            }
            if pairs > 4 {
                self.pair::<GLIDE>(4, newest, g);
            }
            if pairs > 3 {
                self.pair::<GLIDE>(3, newest, g);
            }
            if pairs > 2 {
                self.pair::<GLIDE>(2, newest, g);
            }
            if pairs > 1 {
                self.pair::<GLIDE>(1, newest, g);
            }
            self.pair::<GLIDE>(0, newest, g);
            // The last section has finished sample `n + 1 - m`.
            if n + 1 >= m {
                io[n + 1 - m] = self.wave[tap_j + 1][tap_k];
            }
            // Section `n + 1 - len` has finished the run.
            let finished = (n + 1).checked_sub(len);
            if let Some((s, section)) = finished.and_then(|s| Some((s, sections.get_mut(s)?))) {
                regular &= self.store::<GLIDE>(section, lane(s), 1 - newest);
            }
            let next = if n + 1 < len { io[n + 1] } else { 0.0 };
            self.wave[0] = [next, self.wave[pairs][0]];
        }
        regular
    }

    /// One step of pair `j`: both lanes at once, every load before the first
    /// store. `newest` is the history slot that holds `x1` and `y1`; the
    /// other one holds `x2` and `y2` and takes the new values.
    #[inline(always)]
    fn pair<const GLIDE: u8>(&mut self, j: usize, newest: usize, g: Pair) {
        let (mut b0, mut c, mut r, mut mix) = (self.b0[j], self.c[j], self.r[j], self.mix[j]);
        if GLIDE >= GLIDE_PITCH {
            c = add2(c, mul2(g, sub2(self.target_c[j], c)));
        }
        if GLIDE >= GLIDE_ALL {
            b0 = add2(b0, mul2(g, sub2(self.target_b0[j], b0)));
            r = add2(r, mul2(g, sub2(self.target_r[j], r)));
            mix = add2(mix, mul2(g, sub2(self.target_mix[j], mix)));
        }
        let (newest, older) = (newest & 1, 1 - (newest & 1));
        let x = self.wave[j];
        let (x1, x2) = (self.xs[newest][j], self.xs[older][j]);
        let (y1, y2) = (self.ys[newest][j], self.ys[older][j]);
        let y = sub2(
            add2(mul2(b0, add2(x, x2)), mul2(c, sub2(x1, y1))),
            mul2(r, y2),
        );
        let out = add2(x, mul2(mix, sub2(y, x)));
        if GLIDE >= GLIDE_PITCH {
            self.c[j] = c;
        }
        if GLIDE >= GLIDE_ALL {
            self.b0[j] = b0;
            self.r[j] = r;
            self.mix[j] = mix;
        }
        self.xs[older][j] = flush2(x);
        self.ys[older][j] = flush2(y);
        self.wave[j + 1] = out;
    }

    #[inline]
    fn load(&mut self, s: &Section, (j, k): (usize, usize), newest: usize) {
        self.b0[j][k] = s.coeff.b0;
        self.c[j][k] = s.coeff.c;
        self.r[j][k] = s.coeff.r;
        self.mix[j][k] = s.mix;
        self.target_b0[j][k] = s.target.b0;
        self.target_c[j][k] = s.target.c;
        self.target_r[j][k] = s.target.r;
        self.target_mix[j][k] = s.mix_target;
        self.xs[newest][j][k] = s.x1;
        self.xs[1 - newest][j][k] = s.x2;
        self.ys[newest][j][k] = s.y1;
        self.ys[1 - newest][j][k] = s.y2;
    }

    /// Writes a lane back to its section. `false`: the lane did something
    /// [`Section::tick`] would not have done.
    ///
    /// A gliding lane is tested once, here, for the arrivals `tick` tests for
    /// in every sample. That is enough: with `0 <= glide < 0.5` every step
    /// `v + glide * (t - v)` lands between `v` and `t` (rounding keeps order),
    /// so the distances `|v - t|` never grow and a test that fails after the
    /// last sample failed after every sample before it.
    #[inline]
    fn store<const GLIDE: u8>(
        &self,
        s: &mut Section,
        (j, k): (usize, usize),
        newest: usize,
    ) -> bool {
        let mut regular = true;
        if GLIDE >= GLIDE_PITCH {
            let now = Coeff {
                b0: self.b0[j][k],
                c: self.c[j][k],
                r: self.r[j][k],
            };
            let mix = self.mix[j][k];
            let t = s.target;
            let same = |a: f64, b: f64| a.to_bits() == b.to_bits();
            regular = if !s.ramping {
                // A settled lane glides from its target to its target.
                same(now.b0, s.coeff.b0)
                    && same(now.c, s.coeff.c)
                    && same(now.r, s.coeff.r)
                    && same(mix, s.mix)
            } else if same(s.mix, s.mix_target) {
                // The mix has arrived; `tick` waits for the coefficients.
                let waiting = (now.b0 - t.b0).abs() >= 1e-11
                    || (now.c - t.c).abs() >= 1e-11
                    || (now.r - t.r).abs() >= 1e-11;
                #[cfg(test)]
                let waiting = waiting || self.fault & exact::FAULT_ARRIVAL != 0;
                same(mix, s.mix) && waiting
            } else {
                // `tick` waits for the mix to come within its snap distance.
                (mix - s.mix_target).abs() >= 1e-5
            };
            s.coeff = now;
            s.mix = mix;
        }
        s.x1 = self.xs[newest][j][k];
        s.x2 = self.xs[1 - newest][j][k];
        s.y1 = self.ys[newest][j][k];
        s.y2 = self.ys[1 - newest][j][k];
        regular
    }
}

/// Takes `io` through `sections` in place with [`Section::tick`] itself, every
/// section one sample behind the one before it: the schedule of the lanes
/// with every branch of the sample path, except the reset of all sections
/// after an output that is not finite.
fn wave_ticks(sections: &mut [Section], io: &mut [f64], glide: f64) {
    let (m, len) = (sections.len().min(MAX_HUM_HARMONICS), io.len());
    if m == 0 || len == 0 {
        return;
    }
    let mut carry = [0.0_f64; MAX_HUM_HARMONICS];
    for n in 0..len + m - 1 {
        for s in ((n + 1).saturating_sub(len)..=n.min(m - 1)).rev() {
            let x = if s == 0 { io[n] } else { carry[s - 1] };
            let y = sections[s].tick(x, glide);
            if s == m - 1 {
                io[n - s] = y;
            } else {
                carry[s] = y;
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Cpx {
    re: f64,
    im: f64,
}

impl Cpx {
    const ZERO: Self = Self { re: 0.0, im: 0.0 };
}

#[derive(Clone, Copy)]
struct ToneReading {
    freq_hz: f64,
    notch_hz: f64,
    snr: f64,
    auto_on: bool,
    auto_keep: bool,
}

#[derive(Clone, Copy)]
struct Harm {
    p1: Cpx,
    p2: Cpx,
    c1: [Cpx; 29],
    c2: [Cpx; 29],
    bg1: [Cpx; 8],
    bg2: [Cpx; 8],
}

impl Harm {
    const ZERO: Self = Self {
        p1: Cpx::ZERO,
        p2: Cpx::ZERO,
        c1: [Cpx::ZERO; 29],
        c2: [Cpx::ZERO; 29],
        bg1: [Cpx::ZERO; 8],
        bg2: [Cpx::ZERO; 8],
    };
}

/// Quadrature demodulator for harmonics 1..=4 of a nominal mains frequency (50 or
/// 60 Hz), combining a multi-harmonic coherent bank and a fast 1-harmonic FLL.
struct Tone {
    nominal_hz: f64,
    lp_bank: f64,
    lp_fast: f64,
    g_bank: f64,
    g_ripple: f64,
    g_ema: f64,
    g_vel: f64,
    lead_out: f64,
    lead_notch: f64,
    block_len: usize,
    block_left: usize,
    dt: f64,
    bank_time: f64,
    phase: f64,
    osc_cos: f64,
    osc_sin: f64,
    step_cos: f64,
    step_sin: f64,
    // 4-pole fast LPF states for k=1
    fast: [Cpx; 4],
    prev_fast: Cpx,
    mean1: f64,
    dev1: f64,
    df_fast: f64,
    vel_hz_s: f64,
    held_df: f64,
    held_vel: f64,
    harm: [Harm; 4],
}

impl Tone {
    fn new(nominal_hz: f64, sample_rate: f64) -> Self {
        let block_len = (BLOCK_SECONDS * sample_rate).round().max(1.0) as usize;
        let dt = block_len as f64 / sample_rate;
        let (step_sin, step_cos) = (TAU * nominal_hz / sample_rate).sin_cos();
        let lead_out = 4.0 / (TAU * FAST_LP_HZ) + FAST_EMA_SECONDS + 0.5 * dt;
        Self {
            nominal_hz,
            lp_bank: 1.0 - (-TAU * BANK_LP_HZ / sample_rate).exp(),
            lp_fast: 1.0 - (-TAU * FAST_LP_HZ / sample_rate).exp(),
            g_bank: 1.0 - (-dt / BANK_TAU_SECONDS).exp(),
            g_ripple: 1.0 - (-dt / RIPPLE_TAU_SECONDS).exp(),
            g_ema: 1.0 - (-dt / FAST_EMA_SECONDS).exp(),
            g_vel: 1.0 - (-dt / VEL_TAU_SECONDS).exp(),
            lead_out,
            lead_notch: lead_out + GLIDE_SECONDS,
            block_len,
            block_left: block_len,
            dt,
            bank_time: 0.0,
            phase: 0.0,
            osc_cos: 1.0,
            osc_sin: 0.0,
            step_cos,
            step_sin,
            fast: [Cpx::ZERO; 4],
            prev_fast: Cpx::ZERO,
            mean1: 0.0,
            dev1: 0.0,
            df_fast: 0.0,
            vel_hz_s: 0.0,
            held_df: 0.0,
            held_vel: 0.0,
            harm: [Harm::ZERO; 4],
        }
    }

    /// The arithmetic of one sample: everything but the block count.
    #[inline(always)]
    fn demodulate(&mut self, x: f64) {
        let c1 = self.osc_cos;
        let s1 = self.osc_sin;

        // 4-pole fast demodulator on fundamental k=1
        let mut in_re = x * c1;
        let mut in_im = -x * s1;
        for stage in &mut self.fast {
            stage.re += self.lp_fast * (in_re - stage.re);
            stage.im += self.lp_fast * (in_im - stage.im);
            in_re = stage.re;
            in_im = stage.im;
        }

        // 2-pole bank demodulators on harmonics k=1..=4 via angle recurrence
        let mut ck = c1;
        let mut sk = s1;
        for h in &mut self.harm {
            h.p1.re += self.lp_bank * (x * ck - h.p1.re);
            h.p1.im += self.lp_bank * (-x * sk - h.p1.im);
            h.p2.re += self.lp_bank * (h.p1.re - h.p2.re);
            h.p2.im += self.lp_bank * (h.p1.im - h.p2.im);
            let next_c = ck * c1 - sk * s1;
            let next_s = sk * c1 + ck * s1;
            ck = next_c;
            sk = next_s;
        }

        // Advance oscillator by recurrence; resync from phase once per block
        let next_cos = c1 * self.step_cos - s1 * self.step_sin;
        let next_sin = s1 * self.step_cos + c1 * self.step_sin;
        self.osc_cos = next_cos;
        self.osc_sin = next_sin;
    }

    /// [`Tone::demodulate`] over samples that end no measurement block: fewer
    /// than `block_left` of them. One loop, with the state in registers.
    fn demodulate_run(&mut self, dry: &[f64]) {
        for x in dry {
            self.demodulate(*x);
        }
        self.block_left -= dry.len();
    }

    /// The oscillator step of [`Tone::demodulate`], alone.
    #[inline(always)]
    fn turn(&mut self) {
        let c1 = self.osc_cos;
        let s1 = self.osc_sin;
        let next_cos = c1 * self.step_cos - s1 * self.step_sin;
        let next_sin = s1 * self.step_cos + c1 * self.step_sin;
        self.osc_cos = next_cos;
        self.osc_sin = next_sin;
    }

    /// Every filter state a sample moves is a zero, of either sign: the four
    /// fast stages and both poles of the four harmonics. Sound leaves at the
    /// first comparison.
    fn settled(&self) -> bool {
        let zero = |c: &Cpx| c.re == 0.0 && c.im == 0.0;
        self.fast.iter().all(zero) && self.harm.iter().all(|h| zero(&h.p1) && zero(&h.p2))
    }

    #[inline]
    fn tick(&mut self, x: f64, angles: &mut Angles) -> Option<ToneReading> {
        self.demodulate(x);

        self.block_left -= 1;
        if self.block_left > 0 {
            return None;
        }
        self.block_left = self.block_len;
        self.phase = (self.phase + TAU * self.nominal_hz * self.dt).rem_euclid(TAU);
        (self.osc_sin, self.osc_cos) = self.phase.sin_cos();

        self.bank_time += self.dt;
        if self.bank_time >= BANK_WRAP_SECONDS {
            self.bank_time -= BANK_WRAP_SECONDS;
        }
        Some(self.finish_block(angles))
    }

    fn finish_block(&mut self, angles: &mut Angles) -> ToneReading {
        for stage in &mut self.fast {
            stage.re = flush(stage.re);
            stage.im = flush(stage.im);
        }

        let fi = 2.0 * self.fast[3].re;
        let fq = 2.0 * self.fast[3].im;
        let amp1 = fi.hypot(fq);
        self.mean1 = flush(self.mean1 + self.g_ripple * (amp1 - self.mean1));
        self.dev1 = flush(self.dev1 + self.g_ripple * ((amp1 - self.mean1).abs() - self.dev1));
        let rip1 = if amp1 > FLOOR && self.mean1 > 0.0 {
            self.dev1 / self.mean1
        } else {
            f64::INFINITY
        };

        let dot = self.prev_fast.re * fi + self.prev_fast.im * fq;
        let cross = self.prev_fast.re * fq - self.prev_fast.im * fi;
        self.prev_fast = Cpx { re: fi, im: fq };
        let inst1 = if dot * dot + cross * cross > 1e-20 {
            cross.atan2(dot) / (TAU * self.dt)
        } else {
            99.0
        };

        let mut raw_scores = [0.0_f64; 29];
        let mut cap_scores = [0.0_f64; 29];
        let mut h_snrs = [[0.0_f64; 29]; 4];
        let mut bg1 = BG_FLOOR;

        for (idx, (harm, row)) in self.harm.iter_mut().zip(&mut h_snrs).enumerate() {
            harm.p1.re = flush(harm.p1.re);
            harm.p1.im = flush(harm.p1.im);
            harm.p2.re = flush(harm.p2.re);
            harm.p2.im = flush(harm.p2.im);

            let zr = 2.0 * harm.p2.re;
            let zi = 2.0 * harm.p2.im;
            let (tracked, sidebands) = angles
                .row(self.bank_time, idx, zr, zi)
                .split_at(DFS_ALL.len());

            for ((&(sa, ca), e1), e2) in tracked.iter().zip(&mut harm.c1).zip(&mut harm.c2) {
                let r = zr * ca + zi * sa;
                let im = zi * ca - zr * sa;
                e1.re = flush(e1.re + self.g_bank * (r - e1.re));
                e1.im = flush(e1.im + self.g_bank * (im - e1.im));
                e2.re = flush(e2.re + self.g_bank * (e1.re - e2.re));
                e2.im = flush(e2.im + self.g_bank * (e1.im - e2.im));
            }

            let mut bg_sq = 0.0_f64;
            for ((&(sa, ca), e1), e2) in sidebands.iter().zip(&mut harm.bg1).zip(&mut harm.bg2) {
                let r = zr * ca + zi * sa;
                let im = zi * ca - zr * sa;
                e1.re = flush(e1.re + self.g_bank * (r - e1.re));
                e1.im = flush(e1.im + self.g_bank * (im - e1.im));
                e2.re = flush(e2.re + self.g_bank * (e1.re - e2.re));
                e2.im = flush(e2.im + self.g_bank * (e1.im - e2.im));
                bg_sq += e2.re * e2.re + e2.im * e2.im;
            }
            let base_bg = (bg_sq / BG_DFS.len() as f64).sqrt().max(BG_FLOOR);
            let bg = if idx > 0 {
                base_bg.max(HARMONIC_LEAK_FLOOR * amp1)
            } else {
                bg1 = base_bg;
                base_bg
            };

            for ((c, sv_slot), (raw, cap)) in harm
                .c2
                .iter()
                .zip(row.iter_mut())
                .zip(raw_scores.iter_mut().zip(&mut cap_scores))
            {
                let sv = c.re.hypot(c.im) / bg;
                *sv_slot = sv;
                *raw += sv * sv;
                let capped = sv.min(25.0);
                *cap += capped * capped;
            }
        }

        // Locate spectral peaks from uncapped SNR^2 so strong tones never flatten.
        let best_all = argmax(&raw_scores);
        let best_fine = FINE_START + argmax(&raw_scores[FINE_START..FINE_END]);
        let best_auto = AUTO_START + argmax(&raw_scores[AUTO_START..AUTO_END]);

        // Only consider fine tracking if peak across the wider band stays in range.
        let out_of_range = !(FINE_START..FINE_END).contains(&best_all);
        let m1_best = self.harm[0].c2[best_fine]
            .re
            .hypot(self.harm[0].c2[best_fine].im);
        let fast_clean = !out_of_range
            && rip1 < 0.02
            && inst1.abs() <= TRACK_RANGE_HZ + 0.03
            && amp1 > FLOOR
            && m1_best > 3.5 * bg1;

        if inst1.abs() <= TRACK_RANGE_HZ + 0.05 && rip1 < 0.15 && amp1 > FLOOR {
            let prev_df = self.df_fast;
            self.df_fast += self.g_ema * (inst1 - self.df_fast);
            let diff = (inst1 - self.df_fast).abs();
            if diff > 0.12 {
                self.vel_hz_s = 0.0;
            } else if diff < 0.035 {
                let iv = ((self.df_fast - prev_df) / self.dt).clamp(-1.5, 1.5);
                self.vel_hz_s += self.g_vel * (iv - self.vel_hz_s);
            }
        }

        let mut f_bank = DFS_ALL[best_fine];
        if best_fine > FINE_START && best_fine + 1 < FINE_END {
            let ym = raw_scores[best_fine - 1].sqrt();
            let y0 = raw_scores[best_fine].sqrt();
            let yp = raw_scores[best_fine + 1].sqrt();
            let den = ym - 2.0 * y0 + yp;
            if den.abs() > 1e-12 {
                f_bank += 0.5 * (ym - yp) / den * FINE_STEP_HZ;
            }
        }
        f_bank = f_bank.clamp(-TRACK_RANGE_HZ, TRACK_RANGE_HZ);

        if fast_clean {
            self.held_df = self.df_fast.clamp(-TRACK_RANGE_HZ, TRACK_RANGE_HZ);
            self.held_vel = self.vel_hz_s;
        } else if !out_of_range && cap_scores[best_fine].sqrt() >= 10.0 {
            self.held_df = f_bank;
            self.held_vel = 0.0;
        }

        let auto_in_band = (AUTO_START..AUTO_END).contains(&best_all)
            && f_bank.abs() <= DETECT_RANGE_HZ + 0.02;
        let mut comb_cnt = 0_usize;
        for row in &h_snrs {
            if row[best_auto] >= 2.2 {
                comb_cnt += 1;
            }
        }
        let tot_snr = cap_scores[best_auto].sqrt();
        let snr1 = h_snrs[0][best_auto];
        let pure_1h = snr1 >= 8.0 && rip1 < 0.12 && amp1 > FLOOR;
        let auto_on = auto_in_band && ((comb_cnt >= 2 && tot_snr >= 9.5) || pure_1h);
        let auto_keep =
            auto_in_band && (tot_snr >= 7.0 || (snr1 >= 5.0 && rip1 < 0.15 && amp1 > FLOOR));

        let out_df = (self.held_df + self.lead_out * self.held_vel).clamp(-TRACK_RANGE_HZ, TRACK_RANGE_HZ);
        let notch_df = (self.held_df + self.lead_notch * self.held_vel).clamp(-TRACK_RANGE_HZ, TRACK_RANGE_HZ);

        ToneReading {
            freq_hz: self.nominal_hz + out_df,
            notch_hz: self.nominal_hz + notch_df,
            snr: tot_snr,
            auto_on,
            auto_keep,
        }
    }
}

/// The `(sin, cos)` of `TAU * k * df * bank_time` for the harmonics `k` of 1
/// to 4 and every offset `df`, at one bank time: what a measurement block
/// ends with. They depend on the bank time alone, and every tone of a
/// processor counts its bank time alike. So the first tone that ends a block
/// at a bank time computes a harmonic's row, and every other tone that ends
/// one there in the same call reads it: the other tone of the channel always,
/// the other channels when a `process_all` call is no longer than a
/// measurement block.
///
/// Equal operands give equal `sin_cos` bits only within one float mode, and a
/// host may come back in another. So every processing call starts with
/// [`Angles::clear`]: no row outlives the call it was computed in.
// shortcut: one bank time is kept, so the channels of a call longer than a
// measurement block share no rows; keep a row per block end if that matters.
struct Angles {
    /// Bits of the bank time the rows are for.
    time: u64,
    /// The harmonics whose row is computed.
    full: [bool; 4],
    rows: [[(f64, f64); ANGLES]; 4],
    /// Switches of the exact-bit tests.
    #[cfg(test)]
    test: u16,
}

/// The angle zero, for a harmonic that needs none.
const NO_ANGLES: [(f64, f64); ANGLES] = [(0.0, 1.0); ANGLES];

impl Angles {
    const EMPTY: Self = Self {
        time: 0,
        full: [false; 4],
        rows: [[(0.0, 0.0); ANGLES]; 4],
        #[cfg(test)]
        test: 0,
    };

    /// Drops every row: the start of a processing call.
    #[inline]
    fn clear(&mut self) {
        #[cfg(test)]
        if self.test & exact::FAULT_KEPT != 0 {
            return;
        }
        self.full = [false; 4];
    }

    /// The row of harmonic `idx + 1` at `bank_time`, for a bank output of
    /// `zr + i zi`.
    ///
    /// An output of zero (either sign, both parts) needs no angle. The
    /// products `r` and `im` that a block end forms from it are zeros
    /// whatever the angle is, and the states they move are `flush` outputs:
    /// `+0.0`, or at least 1e-30 in size. For a state `e` that is not zero,
    /// `±0 - e` is `-e` exactly. For a zero one the sum is a zero, which
    /// `flush` returns as `+0.0`. No bit depends on the angle, so none is
    /// computed.
    fn row(&mut self, bank_time: f64, idx: usize, zr: f64, zi: f64) -> &[(f64, f64); ANGLES] {
        let quiet = zr == 0.0 && zi == 0.0;
        #[cfg(test)]
        let quiet = exact::quiet(self.test, quiet, zr);
        if quiet {
            return &NO_ANGLES;
        }
        let bits = bank_time.to_bits();
        let moved = self.time != bits;
        #[cfg(test)]
        let moved = exact::moved(self.test, moved);
        if moved {
            self.time = bits;
            self.full = [false; 4];
        }
        let k = (idx + 1) as f64;
        let (full, row) = (&mut self.full[idx & 3], &mut self.rows[idx & 3]);
        if !*full {
            for (slot, &df) in row.iter_mut().zip(DFS_ALL.iter().chain(&BG_DFS)) {
                *slot = (TAU * k * df * bank_time).sin_cos();
            }
            *full = true;
        }
        row
    }
}

fn argmax(xs: &[f64]) -> usize {
    let mut best_i = 0;
    let mut best_v = f64::NEG_INFINITY;
    for (i, &v) in xs.iter().enumerate() {
        if v > best_v {
            best_v = v;
            best_i = i;
        }
    }
    best_i
}

#[derive(Clone, Copy)]
struct ChannelVote {
    seen: bool,
    r50: ToneReading,
    r60: ToneReading,
}

impl Default for ChannelVote {
    fn default() -> Self {
        Self {
            seen: false,
            r50: ToneReading {
                freq_hz: 50.0,
                notch_hz: 50.0,
                snr: 0.0,
                auto_on: false,
                auto_keep: false,
            },
            r60: ToneReading {
                freq_hz: 60.0,
                notch_hz: 60.0,
                snr: 0.0,
                auto_on: false,
                auto_keep: false,
            },
        }
    }
}

/// Shared mains selection across all channels so stereo images stay locked together.
struct SharedTracker {
    mode: Mains,
    selected: Option<usize>,
    on_cnt: [usize; 2],
    off_cnt: usize,
    block_idx: u64,
    freq_hz: [f64; 2],
    notch_hz: [f64; 2],
}

impl SharedTracker {
    fn new(mode: Mains) -> Self {
        let mut s = Self {
            mode,
            selected: None,
            on_cnt: [0; 2],
            off_cnt: 0,
            block_idx: 0,
            freq_hz: [50.0, 60.0],
            notch_hz: [50.0, 60.0],
        };
        s.configure(mode);
        s
    }

    fn configure(&mut self, mode: Mains) {
        self.mode = mode;
        self.on_cnt = [0; 2];
        self.off_cnt = 0;
        self.block_idx = 0;
        self.freq_hz = [50.0, 60.0];
        self.notch_hz = [50.0, 60.0];
        self.selected = match mode {
            Mains::Hz50 => Some(0),
            Mains::Hz60 => Some(1),
            Mains::Auto => None,
        };
    }

    fn update(&mut self, votes: &[ChannelVote], ch_block_idx: u64) {
        // Combine per-channel tracker evidence across all active channels
        let mut snr = [0.0_f64; 2];
        let mut on = [false; 2];
        let mut keep = [false; 2];
        let mut best_snr = [-1.0_f64; 2];

        for v in votes.iter().filter(|v| v.seen) {
            for (m, r) in [v.r50, v.r60].into_iter().enumerate() {
                if r.snr > snr[m] {
                    snr[m] = r.snr;
                }
                if r.auto_on {
                    on[m] = true;
                }
                if r.auto_keep {
                    keep[m] = true;
                }
                if r.snr > best_snr[m] {
                    best_snr[m] = r.snr;
                    self.freq_hz[m] = r.freq_hz;
                    self.notch_hz[m] = r.notch_hz;
                }
            }
        }

        if self.mode != Mains::Auto || ch_block_idx <= self.block_idx {
            return;
        }
        self.block_idx = ch_block_idx;

        if let Some(i) = self.selected {
            if keep[i] {
                self.off_cnt = 0;
            } else {
                self.off_cnt += 1;
                if self.off_cnt >= DETECT_OFF_BLOCKS {
                    self.selected = None;
                    self.on_cnt = [0; 2];
                    self.off_cnt = 0;
                }
            }
        } else {
            let p0 = on[0] && snr[0] > 1.3 * snr[1];
            let p1 = on[1] && snr[1] > 1.3 * snr[0];
            self.on_cnt[0] = if p0 { self.on_cnt[0] + 1 } else { 0 };
            self.on_cnt[1] = if p1 { self.on_cnt[1] + 1 } else { 0 };
            if self.on_cnt[0] >= DETECT_ON_BLOCKS {
                self.selected = Some(0);
                self.off_cnt = 0;
            } else if self.on_cnt[1] >= DETECT_ON_BLOCKS {
                self.selected = Some(1);
                self.off_cnt = 0;
            }
        }
    }

    fn output_hz(&self) -> Option<f64> {
        self.selected.map(|i| self.freq_hz[i])
    }

    fn notch_hz(&self) -> f64 {
        self.selected.map_or(0.0, |i| self.notch_hz[i])
    }

    fn detected(&self) -> Option<Mains> {
        self.selected
            .map(|i| if i == 0 { Mains::Hz50 } else { Mains::Hz60 })
    }
}

struct Channel {
    tones: [Tone; 2],
    vote: ChannelVote,
    block_idx: u64,
    sections: Vec<Section>,
    sample_rate: f64,
    glide: f64,
    control_left: usize,
    active_until: usize,
    /// Fundamental the notch targets were computed for; NaN forces them anew.
    aimed_hz: f64,
    /// Control segments still to go by the sample path after an overflow.
    caution: u8,
    /// Fault switches of the exact-bit tests' negative controls.
    #[cfg(test)]
    fault: u16,
}

impl Channel {
    fn new(sample_rate: f64) -> Self {
        Self {
            tones: [Tone::new(50.0, sample_rate), Tone::new(60.0, sample_rate)],
            vote: ChannelVote::default(),
            block_idx: 0,
            sections: vec![Section::IDLE; MAX_HUM_HARMONICS],
            sample_rate,
            glide: 1.0 - (-1.0 / (GLIDE_SECONDS * sample_rate)).exp(),
            control_left: 0,
            active_until: 0,
            aimed_hz: f64::NAN,
            caution: 0,
            #[cfg(test)]
            fault: 0,
        }
    }

    fn reset_tones(&mut self) {
        self.tones = [
            Tone::new(50.0, self.sample_rate),
            Tone::new(60.0, self.sample_rate),
        ];
        self.vote = ChannelVote::default();
        self.block_idx = 0;
    }

    fn retune(&mut self) {
        self.control_left = 0;
        self.aimed_hz = f64::NAN;
    }

    fn aim(&mut self, fundamental: f64, params: DehumParams) {
        let mut any_fading = false;
        let mut active_end = 0_usize;
        if fundamental != self.aimed_hz {
            self.aimed_hz = fundamental;
            let mix = 1.0 - 10.0_f64.powf(-f64::from(params.depth_db) / 20.0);
            let width = f64::from(params.width_hz);
            for (k, section) in self.sections.iter_mut().enumerate() {
                let freq = fundamental * (k + 1) as f64;
                let on = k < params.harmonics && freq > 0.0 && freq < 0.45 * self.sample_rate;
                let notch = on.then(|| Coeff::notch(freq, width, self.sample_rate));
                if !section.aim(fundamental, notch, mix) {
                    self.aimed_hz = f64::NAN;
                }
                if section.mix != 0.0 || section.ramping {
                    active_end = k + 1;
                    if section.mix_target == 0.0 && section.ramping {
                        any_fading = true;
                    }
                }
            }
            if any_fading {
                self.aimed_hz = f64::NAN;
            }
            self.active_until = active_end;
        }
    }

    fn reset(&mut self) {
        self.reset_tones();
        self.sections.fill(Section::IDLE);
        self.active_until = 0;
        self.caution = 0;
        self.retune();
    }

    /// One sample through the cascade, section after section: the schedule
    /// that defines the output.
    #[inline]
    fn tick_sections(&mut self, dry: f64) -> f32 {
        let mut y = dry;
        let active = self.active_until.min(self.sections.len());
        let glide = self.glide;
        for section in &mut self.sections[..active] {
            y = section.tick(y, glide);
        }
        let out = flush(y) as f32;
        if out.is_finite() {
            out
        } else {
            self.sections.fill(Section::IDLE);
            self.active_until = 0;
            self.aimed_hz = f64::NAN;
            0.0
        }
    }

    /// The sample path over one run: `dry` through the cascade, sample by
    /// sample. A control point inside the run (the first after `lead`
    /// samples) had nothing to move when the tracker passed it, so it matters
    /// only after a reset, which takes the notches back to `fundamental`.
    fn replay(
        &mut self,
        dry: &[f64],
        out: &mut [f32],
        lead: usize,
        fundamental: f64,
        params: DehumParams,
    ) {
        let mut left = lead;
        for (o, d) in out.iter_mut().zip(dry) {
            if left == 0 {
                self.aim(fundamental, params);
                left = CONTROL_INTERVAL;
            }
            left -= 1;
            *o = self.tick_sections(*d);
        }
    }

    /// The tones in use (`on`: 50 Hz, 60 Hz) over samples that end no
    /// measurement block of theirs.
    ///
    /// Digital silence into settled tones takes a path of its own. Every
    /// filter stage moves by `s + lp * (input - s)`, and with a zero for the
    /// sample every input is a zero. One whole sample takes a state that is a
    /// zero, of either sign, to the zero this update keeps for either sign of
    /// the sample (`-0.0` when rounding toward minus infinity, `+0.0`
    /// otherwise; the flush modes leave zeros alone). From the second sample
    /// on a stretch of zeros therefore changes nothing but the oscillator,
    /// which turns by its own two expressions.
    fn tones_run(&mut self, on: [bool; 2], dry: &[f64]) {
        let Some(first) = dry.first() else {
            return;
        };
        #[cfg(test)]
        let fault = self.fault;
        #[cfg(test)]
        let settled = |tone: &Tone| exact::settled(fault, tone);
        #[cfg(not(test))]
        let settled = Tone::settled;
        let [a, b] = &mut self.tones;
        if (!on[0] || settled(a)) && (!on[1] || settled(b)) && dry.iter().all(|x| *x == 0.0) {
            if on[0] {
                a.demodulate(*first);
            }
            if on[1] {
                b.demodulate(*first);
            }
            // Both in one loop: one oscillator turns while the other waits
            // for its products.
            for _ in 1..dry.len() {
                if on[0] {
                    a.turn();
                }
                if on[1] {
                    b.turn();
                }
            }
            if on[0] {
                a.block_left -= dry.len();
            }
            if on[1] {
                b.block_left -= dry.len();
            }
            return;
        }
        match on {
            [true, true] => {
                #[cfg(test)]
                if fault & exact::FAULT_LANES != 0 {
                    exact::cross(&mut self.tones);
                }
                pair::demodulate(&mut self.tones, dry);
                #[cfg(test)]
                if fault & exact::FAULT_LANES != 0 {
                    exact::cross(&mut self.tones);
                }
            }
            [true, false] => a.demodulate_run(dry),
            [false, true] => b.demodulate_run(dry),
            [false, false] => {}
        }
    }

    /// The lane schedule over one run, group after group. `false`: some lane
    /// met a case the lanes leave out, and the sections and `io` are spoilt.
    fn run_lanes(&mut self, io: &mut [f64]) -> bool {
        let active = self.active_until.min(self.sections.len());
        let glide = self.glide;
        #[cfg(test)]
        let fault = self.fault;
        let sections = &mut self.sections[..active];
        if !(0.0..0.5).contains(&glide) || sections.iter().any(|s| s.mix == 0.0 && !s.ramping) {
            return false;
        }
        let mut lanes = Lanes::ZERO;
        #[cfg(test)]
        {
            lanes.fault = fault;
        }
        for group in sections.chunks_mut(GROUP) {
            // Where a value sits on its target, bit for bit, and is not zero,
            // the glide of `tick` computes `v + glide * 0.0`, which is `v`.
            let rests = |v: f64, target: f64| v.to_bits() == target.to_bits() && v != 0.0;
            let still = !group.iter().any(|s| s.ramping);
            #[cfg(test)]
            let still = still || exact::still(fault, group.iter().all(|s| s.ramping));
            let regular = if still {
                lanes.run::<GLIDE_NONE>(group, io, glide)
            } else if group.iter().all(|s| {
                rests(s.coeff.b0, s.target.b0)
                    && rests(s.coeff.r, s.target.r)
                    && rests(s.mix, s.mix_target)
            }) {
                lanes.run::<GLIDE_PITCH>(group, io, glide)
            } else {
                lanes.run::<GLIDE_ALL>(group, io, glide)
            };
            if !regular {
                return false;
            }
        }
        true
    }

    /// Takes one run through the cascade: `out` holds the input and gets the
    /// output, `io` holds the dry samples and is scratch, and so is `saved`,
    /// which has room for every section. The lanes go first; a run that met
    /// one of the cases they leave out is done again with [`Section::tick`],
    /// and a run whose output overflows (which resets every section in the
    /// middle of the run) by the sample path.
    fn run(
        &mut self,
        io: &mut [f64],
        saved: &mut [Section],
        out: &mut [f32],
        lead: usize,
        fundamental: f64,
        params: DehumParams,
    ) {
        let active = self.active_until.min(self.sections.len());
        if active == 0 {
            // No notch: the sample path only rounds the dry sample, and a dry
            // sample came from a finite `f32`, so nothing can overflow.
            for (o, d) in out.iter_mut().zip(io.iter()) {
                *o = flush(*d) as f32;
            }
            return;
        }
        if io.len() < MIN_WAVE {
            return self.replay(io, out, lead, fundamental, params);
        }
        saved[..active].copy_from_slice(&self.sections[..active]);
        let again = |io: &mut [f64], out: &[f32]| {
            for (d, x) in io.iter_mut().zip(out) {
                *d = dry(*x);
            }
        };

        let regular = self.run_lanes(io);
        #[cfg(test)]
        let regular = regular || self.fault & exact::FAULT_NO_EVENT != 0;
        if !regular {
            self.sections[..active].copy_from_slice(&saved[..active]);
            again(io, out);
            wave_ticks(&mut self.sections[..active], io, self.glide);
        }

        let finite = io.iter().all(|v| (flush(*v) as f32).is_finite());
        #[cfg(test)]
        let finite = finite || self.fault & exact::FAULT_NO_REPLAY != 0;
        if finite {
            for (o, v) in out.iter_mut().zip(io.iter()) {
                *o = flush(*v) as f32;
            }
        } else {
            self.sections[..active].copy_from_slice(&saved[..active]);
            again(io, out);
            self.replay(io, out, lead, fundamental, params);
            self.caution = CAUTION;
        }
    }
}

/// A zero-latency mains hum and buzz remover.
///
/// One instance handles any number of channels, with per-channel notch state
/// and a shared 50/60 Hz fundamental tracker decision. Use [`Dehum::process_all`]
/// for a multi-channel block, [`Dehum::process_in_place`] for one channel, or
/// [`Dehum::tick`] sample by sample.
///
/// # Example
///
/// ```
/// use openplugin_dsp::{Dehum, DehumParams, Mains};
///
/// let mut dehum = Dehum::new(48_000.0, 1);
/// dehum.set_params(DehumParams { mains: Mains::Hz60, harmonics: 12, ..DehumParams::default() });
/// let mut block = vec![0.0_f32; 96_000];
/// for (n, s) in block.iter_mut().enumerate() {
///     *s = (2.0 * std::f32::consts::PI * 60.0 * n as f32 / 48_000.0).sin();
/// }
/// dehum.process_in_place(0, &mut block);
/// let rms = (block[72_000..].iter().map(|x| x * x).sum::<f32>() / 24_000.0).sqrt();
/// assert!(rms < 0.01);
/// assert_eq!(dehum.latency(), 0);
/// ```
pub struct Dehum {
    params: DehumParams,
    tracker: SharedTracker,
    channels: Vec<Channel>,
    votes: Vec<ChannelVote>,
    /// The block-end angles of this processing call.
    angles: Angles,
    /// Scratch of the block calls, allocated here so that no call builds it
    /// on its stack: the dry samples of a run,
    io: Vec<f64>,
    /// and the sections as they were before it, for a run that is done again.
    saved: Vec<Section>,
}

impl Dehum {
    /// Allocates a processor at `sample_rate` for `channels` (at least one).
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        let sample_rate = if sample_rate.is_finite() && sample_rate >= 1000.0 {
            f64::from(sample_rate)
        } else {
            48_000.0
        };
        let n_ch = channels.max(1);
        let params = DehumParams::default();
        Self {
            params,
            tracker: SharedTracker::new(params.mains),
            channels: (0..n_ch).map(|_| Channel::new(sample_rate)).collect(),
            votes: vec![ChannelVote::default(); n_ch],
            angles: Angles::EMPTY,
            io: vec![0.0; MAX_RUN],
            saved: vec![Section::IDLE; MAX_HUM_HARMONICS],
        }
    }

    /// The settings in use, after clamping.
    pub fn params(&self) -> DehumParams {
        self.params
    }

    /// Changes settings. Non-finite width or depth is ignored; the others are
    /// clamped to their documented ranges. A change of `mains` restarts the
    /// tracker. Realtime-safe.
    pub fn set_params(&mut self, params: DehumParams) {
        let old = self.params;
        let finite = |value: f32, fallback: f32| if value.is_finite() { value } else { fallback };
        let params = DehumParams {
            mains: params.mains,
            harmonics: params.harmonics.clamp(1, MAX_HUM_HARMONICS),
            width_hz: finite(params.width_hz, old.width_hz)
                .clamp(MIN_HUM_WIDTH_HZ, MAX_HUM_WIDTH_HZ),
            depth_db: finite(params.depth_db, old.depth_db).clamp(0.0, MAX_HUM_DEPTH_DB),
        };
        if params == old {
            return;
        }
        self.params = params;
        if params.mains != old.mains {
            self.tracker.configure(params.mains);
            for ch in &mut self.channels {
                ch.reset_tones();
            }
            self.votes.fill(ChannelVote::default());
        }
        for channel in &mut self.channels {
            channel.retune();
        }
    }

    /// Clears filter and tracker state, keeps the settings. Realtime-safe.
    pub fn reset(&mut self) {
        self.tracker.configure(self.params.mains);
        for channel in &mut self.channels {
            channel.reset();
        }
        self.votes.fill(ChannelVote::default());
    }

    /// Latency in samples: zero, because there is no look-ahead.
    pub fn latency(&self) -> usize {
        0
    }

    /// Channel count.
    pub fn channels(&self) -> usize {
        self.channels.len()
    }

    /// The tracked fundamental in hertz, or zero while automatic mode is still
    /// searching. Returns zero for a channel that does not exist.
    pub fn tracked_hz(&self, channel: usize) -> f32 {
        if channel < self.channels.len() {
            self.tracker.output_hz().unwrap_or(0.0) as f32
        } else {
            0.0
        }
    }

    /// The mains setting in force on `channel`: `Some(Hz50)` or `Some(Hz60)`.
    /// In fixed mode this is the setting; in automatic mode it is `None` until
    /// a hum is found.
    pub fn detected_mains(&self, channel: usize) -> Option<Mains> {
        if channel < self.channels.len() {
            self.tracker.detected()
        } else {
            None
        }
    }

    /// Gives one sample of `channel` to its detector tones and a finished
    /// measurement block to the shared tracker. Reads no notch state, and no
    /// notch reads the tracker between two control points.
    #[inline]
    fn track(
        tracker: &mut SharedTracker,
        votes: &mut [ChannelVote],
        angles: &mut Angles,
        c: &mut Channel,
        channel: usize,
        dry: f64,
    ) {
        let (r50, r60) = match tracker.mode {
            Mains::Hz50 => (c.tones[0].tick(dry, angles), None),
            Mains::Hz60 => (None, c.tones[1].tick(dry, angles)),
            Mains::Auto => (c.tones[0].tick(dry, angles), c.tones[1].tick(dry, angles)),
        };
        if r50.is_some() || r60.is_some() {
            c.vote.seen = true;
            c.block_idx += 1;
            if let Some(v50) = r50 {
                c.vote.r50 = v50;
            }
            if let Some(v60) = r60 {
                c.vote.r60 = v60;
            }
            if let Some(slot) = votes.get_mut(channel) {
                *slot = c.vote;
            }
            tracker.update(votes, c.block_idx);
        }
    }

    /// [`Dehum::track`] over a stretch of one channel. A tone reads nothing
    /// but its own state and the sample, so the samples that end no
    /// measurement block go through the tones in a loop of their own
    /// ([`Channel::tones_run`]); a sample that ends one goes through `track`,
    /// where the votes and the tracker see it as they always do.
    fn track_run(
        tracker: &mut SharedTracker,
        votes: &mut [ChannelVote],
        angles: &mut Angles,
        c: &mut Channel,
        channel: usize,
        dry: &[f64],
    ) {
        let (use50, use60) = match tracker.mode {
            Mains::Hz50 => (true, false),
            Mains::Hz60 => (false, true),
            Mains::Auto => (true, true),
        };
        let mut rest = dry;
        while !rest.is_empty() {
            let mut quiet = rest.len();
            if use50 {
                quiet = quiet.min(c.tones[0].block_left.saturating_sub(1));
            }
            if use60 {
                quiet = quiet.min(c.tones[1].block_left.saturating_sub(1));
            }
            let (head, tail) = rest.split_at(quiet);
            c.tones_run([use50, use60], head);
            rest = tail;
            if let Some((x, tail)) = rest.split_first() {
                Self::track(tracker, votes, angles, c, channel, *x);
                rest = tail;
            }
        }
    }

    /// The sample path, as it was first written: the definition of the output.
    #[inline]
    fn tick_channel(&mut self, channel: usize, x: f32) -> f32 {
        let Some(c) = self.channels.get_mut(channel) else {
            return x;
        };
        if c.control_left == 0 {
            let fund = self.tracker.notch_hz();
            c.aim(fund, self.params);
            c.control_left = CONTROL_INTERVAL;
        }
        c.control_left -= 1;

        let dry = if x.is_finite() { f64::from(x) } else { 0.0 };
        let angles = &mut self.angles;
        let (r50, r60) = match self.tracker.mode {
            Mains::Hz50 => (c.tones[0].tick(dry, angles), None),
            Mains::Hz60 => (None, c.tones[1].tick(dry, angles)),
            Mains::Auto => (c.tones[0].tick(dry, angles), c.tones[1].tick(dry, angles)),
        };
        let mut block_done = false;
        let mut ch_block_idx = 0_u64;
        if r50.is_some() || r60.is_some() {
            c.vote.seen = true;
            c.block_idx += 1;
            if let Some(v50) = r50 {
                c.vote.r50 = v50;
            }
            if let Some(v60) = r60 {
                c.vote.r60 = v60;
            }
            ch_block_idx = c.block_idx;
            if let Some(slot) = self.votes.get_mut(channel) {
                *slot = c.vote;
            }
            block_done = true;
        }

        let mut y = dry;
        let active = c.active_until.min(c.sections.len());
        let glide = c.glide;
        for section in &mut c.sections[..active] {
            y = section.tick(y, glide);
        }

        if block_done {
            self.tracker.update(&self.votes, ch_block_idx);
        }

        let out = flush(y) as f32;
        if out.is_finite() {
            out
        } else {
            if let Some(ch) = self.channels.get_mut(channel) {
                ch.sections.fill(Section::IDLE);
                ch.active_until = 0;
                ch.aimed_hz = f64::NAN;
            }
            0.0
        }
    }

    /// The sample path over a stretch. A function of its own, so that it
    /// compiles as it did when it was the whole block path.
    #[inline(never)]
    fn sample_path(&mut self, channel: usize, buffer: &mut [f32]) {
        for sample in buffer {
            *sample = self.tick_channel(channel, *sample);
        }
    }

    /// Processes one channel block in place. Out-of-range channels pass through
    /// untouched. No allocation.
    pub fn process_in_place(&mut self, channel: usize, buffer: &mut [f32]) {
        self.angles.clear();
        self.block(channel, buffer);
    }

    /// One channel block in place, inside a processing call.
    fn block(&mut self, channel: usize, buffer: &mut [f32]) {
        let mut done = 0;
        while done < buffer.len() {
            let Some(c) = self.channels.get_mut(channel) else {
                return;
            };
            if c.control_left == 0 {
                c.aim(self.tracker.notch_hz(), self.params);
                c.control_left = CONTROL_INTERVAL;
            }
            // A few sections, or caution after an overflow: the rest of the
            // control segment by the sample path itself.
            if c.caution > 0 || (1..MIN_LANES).contains(&c.active_until) {
                c.caution = c.caution.saturating_sub(1);
                let notches = c.active_until;
                let end = done + c.control_left.min(buffer.len() - done);
                self.sample_path(channel, &mut buffer[done..end]);
                // An overflow there (it leaves no notch) keeps the caution up.
                if let Some(c) = self.channels.get_mut(channel) {
                    if notches > 0 && c.active_until == 0 {
                        c.caution = CAUTION;
                    }
                }
                done = end;
                continue;
            }
            let lead = c.control_left;
            let fundamental = c.aimed_hz;
            let most = MAX_RUN.min(buffer.len() - done);
            let mut len = 0;
            loop {
                let stretch = c.control_left.min(most - len);
                let part = &mut self.io[len..len + stretch];
                for (d, x) in part.iter_mut().zip(&buffer[done + len..]) {
                    *d = dry(*x);
                }
                Self::track_run(&mut self.tracker, &mut self.votes, &mut self.angles, c, channel, part);
                c.control_left -= stretch;
                len += stretch;
                // A control point that has nothing to move does not end the run.
                if len == most || self.tracker.notch_hz() != c.aimed_hz {
                    break;
                }
                c.control_left = CONTROL_INTERVAL;
            }
            c.run(
                &mut self.io[..len],
                &mut self.saved,
                &mut buffer[done..done + len],
                lead,
                fundamental,
                self.params,
            );
            #[cfg(test)]
            if c.fault & exact::FAULT_BIT != 0 {
                buffer[done] = f32::from_bits(buffer[done].to_bits() ^ 1);
            }
            done += len;
        }
    }

    /// Copies `input` to `output` and processes it in place. The shorter length
    /// is used; out-of-range channels copy input unchanged. No allocation.
    pub fn process(&mut self, channel: usize, input: &[f32], output: &mut [f32]) {
        let n = input.len().min(output.len());
        output[..n].copy_from_slice(&input[..n]);
        self.process_in_place(channel, &mut output[..n]);
    }

    /// Processes every channel of a planar block in place. All channels share one
    /// tracker decision while keeping independent notch state. No allocation.
    pub fn process_all(&mut self, io: &mut [&mut [f32]]) {
        self.angles.clear();
        for (channel, buffer) in io.iter_mut().enumerate().take(self.channels.len()) {
            self.block(channel, buffer);
        }
    }

    /// One sample in, one sample out. Out-of-range channels pass `x` through
    /// untouched. No allocation.
    pub fn tick(&mut self, channel: usize, x: f32) -> f32 {
        self.angles.clear();
        self.tick_channel(channel, x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameters_are_clamped_and_non_finite_values_keep_the_old_ones() {
        let mut d = Dehum::new(48_000.0, 1);
        d.set_params(DehumParams {
            mains: Mains::Hz50,
            harmonics: 999,
            width_hz: f32::NAN,
            depth_db: f32::INFINITY,
        });
        let p = d.params();
        assert_eq!(p.harmonics, MAX_HUM_HARMONICS);
        assert_eq!(p.width_hz, 1.0);
        assert_eq!(p.depth_db, 48.0);
        d.set_params(DehumParams {
            width_hz: 0.0,
            depth_db: -1.0,
            ..p
        });
        assert_eq!(d.params().width_hz, MIN_HUM_WIDTH_HZ);
        assert_eq!(d.params().depth_db, 0.0);
    }

    #[test]
    fn fixed_mode_finds_the_nominal_frequency() {
        let mut d = Dehum::new(48_000.0, 1);
        d.set_params(DehumParams {
            mains: Mains::Hz60,
            ..DehumParams::default()
        });
        assert_eq!(d.detected_mains(0), Some(Mains::Hz60));
        assert!((d.tracked_hz(0) - 60.0).abs() < 1e-6);
    }

    #[test]
    fn non_finite_input_does_not_poison_the_filter() {
        let mut d = Dehum::new(48_000.0, 1);
        d.set_params(DehumParams {
            mains: Mains::Hz50,
            ..DehumParams::default()
        });
        let mut block = [0.0_f32; 512];
        for (n, sample) in block.iter_mut().enumerate() {
            *sample = (2.0 * std::f32::consts::PI * 50.0 * n as f32 / 48_000.0).sin();
        }
        d.process_in_place(0, &mut block);
        block[10] = f32::NAN;
        block[11] = f32::INFINITY;
        d.process_in_place(0, &mut block);
        // A 1 Hz notch rings down by 27 dB a second.
        let mut tail = vec![0.0_f32; 240_000];
        d.process_in_place(0, &mut tail);
        assert!(tail.iter().all(|x| x.is_finite()));
        assert!(tail[239_999].abs() < 1e-6);
    }
}
