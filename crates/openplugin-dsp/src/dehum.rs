//! Mains hum and buzz removal: a tracked fundamental and a bank of narrow
//! notch filters at its harmonics.
//!
//! The notch bank is one of the structures compared by M. Brandt and J. Bitzer,
//! "Hum removal filters: overview and analysis", AES 132nd Convention, paper
//! 8638, 2012. Each notch has its zeros on the unit circle and its poles just
//! inside at nearly the same angle, the constrained form of A. Nehorai, "A
//! minimal parameter adaptive notch filter with constrained poles and zeros",
//! Proc. IEEE ICASSP, 1985, with the coefficients of the RBJ audio EQ cookbook.
//! Every notch has the same width in hertz, and its depth is the share of the
//! notch in the section's output, so away from the notches the signal is left
//! as it was. Notches move, appear and go with a 30 ms glide.
//!
//! The tracker shifts the signal down by 50 or 60 Hz and low-passes it, which
//! leaves a slowly turning complex amplitude. Every 20 ms its phase joins a
//! fading-memory fit of phase, frequency and drift (N. Morrison, "Introduction
//! to Sequential Smoothing and Prediction", McGraw-Hill, 1969). The fit takes
//! only a steady amplitude, as hum has and a played note seldom does, and holds
//! the frequency otherwise. Automatic mode waits for a steady tone within
//! 0.5 Hz of 50 or 60 Hz and changes nothing until then.
//!
//! Processing is f32 at the interface and f64 inside. There is no look-ahead,
//! so latency is zero. Construction allocates; processing, parameter changes
//! and reset do not. Non-finite input is treated as silence.

use std::f64::consts::TAU;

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
/// Time constant of the coefficient and depth glide.
const GLIDE_SECONDS: f64 = 0.03;
/// Frequency measurement period of the tracker.
const BLOCK_SECONDS: f64 = 0.02;
/// Corner of the two one-pole low-passes behind the demodulator.
const LOW_PASS_HZ: f64 = 2.0;
/// Window over which the amplitude of a tone is judged steady.
const STEADY_SECONDS: f64 = 0.25;
/// Largest mean deviation of a tone's amplitude, as a part of its mean, for the
/// fit to take it.
const TRACK_RIPPLE: f64 = 0.03;
/// The same for automatic mode to consider it; wider, so that it answers soon.
const DETECT_RIPPLE: f64 = 0.1;
/// Quietest tone taken for hum (-80 dB).
const FLOOR: f64 = 1e-4;
/// The tracker follows a fundamental this far from nominal.
const TRACK_RANGE_HZ: f64 = 1.2;
/// Automatic mode accepts a tone this far from nominal; the nearest bass notes
/// of equal temperament are 1 Hz away.
const DETECT_RANGE_HZ: f64 = 0.5;
/// A tone must pass for this long, without a break, before automatic mode takes it.
const DETECT_HOLD_SECONDS: f64 = 0.5;
/// Memory of the frequency fit.
const FIT_SECONDS: f64 = 1.0;
/// Readings a fit needs before it is believed: a short steady moment in music
/// must not move the notches.
const SETTLE_BLOCKS: u32 = 25;
/// Fastest drift the fit will believe.
const MAX_DRIFT_HZ_PER_S: f64 = 2.0;

/// Mains fundamental setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Mains {
    /// Wait for a steady tone at 50 or 60 Hz, then follow it.
    Auto,
    /// 50 Hz nominal, tracking 48.8 to 51.2 Hz.
    Hz50,
    /// 60 Hz nominal, tracking 58.8 to 61.2 Hz.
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
#[derive(Clone, Copy)]
struct Coeff {
    b0: f64,
    c: f64,
    r: f64,
}

impl Coeff {
    fn notch(freq: f64, width: f64, sample_rate: f64) -> Self {
        let w = TAU * freq / sample_rate;
        let alpha = w.sin() * width / (2.0 * freq);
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
            return true;
        };
        if self.mix == 0.0 {
            *self = Self {
                coeff: target,
                fundamental,
                ..Self::IDLE
            };
        } else if (fundamental - self.fundamental).abs() > MAX_GLIDE_HZ {
            self.mix_target = 0.0;
            return false;
        }
        self.fundamental = fundamental;
        self.target = target;
        self.mix_target = mix;
        true
    }

    #[inline]
    fn tick(&mut self, x: f64, glide: f64) -> f64 {
        if self.mix == 0.0 && self.mix_target == 0.0 {
            return x;
        }
        let c = &mut self.coeff;
        c.b0 += glide * (self.target.b0 - c.b0);
        c.c += glide * (self.target.c - c.c);
        c.r += glide * (self.target.r - c.r);
        self.mix += glide * (self.mix_target - self.mix);
        if (self.mix - self.mix_target).abs() < 1e-5 {
            self.mix = self.mix_target;
        }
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

/// What a [`Tone`] learnt from its last block.
#[derive(Clone, Copy)]
struct Reading {
    /// Phase of the demodulated tone, radians.
    angle: f64,
    /// Frequency of the tone against nominal, from this block alone.
    offset_hz: f64,
    /// Mean deviation of the amplitude as a part of its mean; infinite for
    /// anything below the floor. A steady tone reads near zero.
    ripple: f64,
}

/// A quadrature demodulator at a nominal frequency, and a fading-memory fit of
/// phase, frequency and drift to the phase of what comes out (N. Morrison,
/// "Introduction to Sequential Smoothing and Prediction", 1969). Two are used
/// while automatic mode searches; then only the selected one.
struct Tone {
    nominal_hz: f64,
    sample_rate: f64,
    low_pass: f64,
    smooth: f64,
    block_len: usize,
    block_left: usize,
    phase: f64,
    i1: f64,
    q1: f64,
    i2: f64,
    q2: f64,
    previous_i: f64,
    previous_q: f64,
    mean: f64,
    deviation: f64,
    /// Fitted phase (radians), offset from nominal (rad/s) and drift (rad/s²).
    angle: f64,
    speed: f64,
    accel: f64,
    /// Readings in the current fit.
    fitted: u32,
    /// Offset and drift of the last fit that was old enough to believe.
    held_speed: f64,
    held_accel: f64,
}

impl Tone {
    fn new(nominal_hz: f64, sample_rate: f64) -> Self {
        let block_len = (BLOCK_SECONDS * sample_rate).round() as usize;
        Self {
            nominal_hz,
            sample_rate,
            low_pass: 1.0 - (-TAU * LOW_PASS_HZ / sample_rate).exp(),
            smooth: 1.0 - (-BLOCK_SECONDS / STEADY_SECONDS).exp(),
            block_len,
            block_left: block_len,
            phase: 0.0,
            i1: 0.0,
            q1: 0.0,
            i2: 0.0,
            q2: 0.0,
            previous_i: 0.0,
            previous_q: 0.0,
            mean: 0.0,
            deviation: 0.0,
            angle: 0.0,
            speed: 0.0,
            accel: 0.0,
            fitted: 0,
            held_speed: 0.0,
            held_accel: 0.0,
        }
    }

    /// Takes one sample; returns a reading at the end of each block.
    #[inline]
    fn tick(&mut self, x: f64) -> Option<Reading> {
        let (sin, cos) = self.phase.sin_cos();
        self.i1 += self.low_pass * (x * cos - self.i1);
        self.q1 += self.low_pass * (-x * sin - self.q1);
        self.i2 += self.low_pass * (self.i1 - self.i2);
        self.q2 += self.low_pass * (self.q1 - self.q2);
        self.phase += TAU * self.nominal_hz / self.sample_rate;
        if self.phase >= TAU {
            self.phase -= TAU;
        }
        self.block_left -= 1;
        if self.block_left > 0 {
            return None;
        }
        self.block_left = self.block_len;
        // Silence must not leave the filters in denormals.
        self.i1 = flush(self.i1);
        self.q1 = flush(self.q1);
        self.i2 = flush(self.i2);
        self.q2 = flush(self.q2);
        let amplitude = self.amplitude();
        self.mean = flush(self.mean + self.smooth * (amplitude - self.mean));
        let spread = (amplitude - self.mean).abs();
        self.deviation = flush(self.deviation + self.smooth * (spread - self.deviation));
        let dot = self.previous_i * self.i2 + self.previous_q * self.q2;
        let cross = self.previous_i * self.q2 - self.previous_q * self.i2;
        self.previous_i = self.i2;
        self.previous_q = self.q2;
        let seconds = self.block_len as f64 / self.sample_rate;
        Some(Reading {
            angle: self.q2.atan2(self.i2),
            offset_hz: cross.atan2(dot) / (TAU * seconds),
            ripple: if amplitude > FLOOR {
                self.deviation / self.mean
            } else {
                f64::INFINITY
            },
        })
    }

    /// Adds a reading to the fit. Anything but a steady tone in range ends the
    /// fit and holds the frequency where it is.
    fn follow(&mut self, reading: Reading) {
        if !(reading.ripple < TRACK_RIPPLE && reading.offset_hz.abs() <= TRACK_RANGE_HZ) {
            self.fitted = 0;
            self.held_accel = 0.0;
            return;
        }
        if self.fitted == 0 {
            self.angle = reading.angle;
            self.speed = self.held_speed;
            self.accel = 0.0;
            self.fitted = 1;
            return;
        }
        let seconds = self.block_len as f64 / self.sample_rate;
        let keep = (-seconds / FIT_SECONDS).exp();
        let drop = 1.0 - keep;
        // Least squares over all readings so far while the fit is young, then
        // the fading memory.
        let n = f64::from(self.fitted);
        let d = (n + 1.0) * (n + 2.0) * (n + 3.0);
        let gain_angle = (3.0 * (3.0 * n * n + 3.0 * n + 2.0) / d).max(1.0 - keep * keep * keep);
        let gain_speed = (18.0 * (2.0 * n + 1.0) / d).max(1.5 * drop * drop * (1.0 + keep));
        let gain_accel = (60.0 / d).max(drop * drop * drop);
        self.fitted = self.fitted.saturating_add(1);
        let predicted = self.angle + seconds * (self.speed + 0.5 * seconds * self.accel);
        let error = (reading.angle - predicted + std::f64::consts::PI).rem_euclid(TAU)
            - std::f64::consts::PI;
        let range = TAU * TRACK_RANGE_HZ;
        let drift = TAU * MAX_DRIFT_HZ_PER_S;
        self.angle = predicted + gain_angle * error;
        self.speed =
            (self.speed + seconds * self.accel + gain_speed * error / seconds).clamp(-range, range);
        self.accel = (self.accel + gain_accel * error / (seconds * seconds)).clamp(-drift, drift);
        if self.fitted >= SETTLE_BLOCKS {
            self.held_speed = self.speed;
            self.held_accel = self.accel;
        }
    }

    /// The fitted fundamental, `lead` seconds past the demodulator's delay.
    fn frequency_hz(&self, lead: f64) -> f64 {
        self.nominal_hz + (self.held_speed + lead * self.held_accel) / TAU
    }

    fn amplitude(&self) -> f64 {
        2.0 * self.i2.hypot(self.q2)
    }
}

struct Tracker {
    mode: Mains,
    tones: [Tone; 2],
    selected: Option<usize>,
    /// Blocks in a row that each tone has passed for, while searching.
    held: [usize; 2],
    hold_blocks: usize,
}

impl Tracker {
    fn new(sample_rate: f64, mode: Mains) -> Self {
        let mut tracker = Self {
            mode,
            tones: [Tone::new(50.0, sample_rate), Tone::new(60.0, sample_rate)],
            selected: None,
            held: [0; 2],
            hold_blocks: (DETECT_HOLD_SECONDS / BLOCK_SECONDS).round() as usize,
        };
        tracker.configure(mode);
        tracker
    }

    fn configure(&mut self, mode: Mains) {
        self.mode = mode;
        for tone in &mut self.tones {
            *tone = Tone::new(tone.nominal_hz, tone.sample_rate);
        }
        self.held = [0; 2];
        self.selected = match mode {
            Mains::Hz50 => Some(0),
            Mains::Hz60 => Some(1),
            Mains::Auto => None,
        };
    }

    #[inline]
    fn tick(&mut self, x: f64) {
        if let Some(i) = self.selected {
            let tone = &mut self.tones[i];
            if let Some(reading) = tone.tick(x) {
                tone.follow(reading);
            }
            return;
        }
        let [a, b] = &mut self.tones;
        let (Some(r50), Some(r60)) = (a.tick(x), b.tick(x)) else {
            return;
        };
        a.follow(r50);
        b.follow(r60);
        let amplitudes = [a.amplitude(), b.amplitude()];
        for (i, reading) in [r50, r60].into_iter().enumerate() {
            let passes = reading.ripple < DETECT_RIPPLE
                && reading.offset_hz.abs() <= DETECT_RANGE_HZ
                && amplitudes[i] > 1.5 * amplitudes[1 - i];
            self.held[i] = if passes { self.held[i] + 1 } else { 0 };
            if self.held[i] >= self.hold_blocks {
                // shortcut: automatic mode keeps its first answer; reset or
                // change mode to search again.
                self.selected = Some(i);
            }
        }
    }

    /// The fundamental now.
    fn output_hz(&self) -> Option<f64> {
        let delay = 2.0 / (TAU * LOW_PASS_HZ);
        self.selected.map(|i| self.tones[i].frequency_hz(delay))
    }

    /// Where the notches should head: ahead by what their glide will lag.
    fn notch_hz(&self) -> f64 {
        let lead = 2.0 / (TAU * LOW_PASS_HZ) + GLIDE_SECONDS;
        self.selected
            .map_or(0.0, |i| self.tones[i].frequency_hz(lead))
    }

    fn detected(&self) -> Option<Mains> {
        self.selected
            .map(|i| if i == 0 { Mains::Hz50 } else { Mains::Hz60 })
    }
}

struct Channel {
    tracker: Tracker,
    sections: Vec<Section>,
    sample_rate: f64,
    glide: f64,
    control_left: usize,
    /// Fundamental the notch targets were computed for; NaN forces them anew.
    aimed_hz: f64,
}

impl Channel {
    fn new(sample_rate: f64, mode: Mains) -> Self {
        Self {
            tracker: Tracker::new(sample_rate, mode),
            sections: vec![Section::IDLE; MAX_HUM_HARMONICS],
            sample_rate,
            glide: 1.0 - (-1.0 / (GLIDE_SECONDS * sample_rate)).exp(),
            control_left: 0,
            aimed_hz: f64::NAN,
        }
    }

    fn retune(&mut self) {
        self.control_left = 0;
        self.aimed_hz = f64::NAN;
    }

    fn aim(&mut self, params: DehumParams) {
        // Zero while automatic mode is searching: every notch goes off.
        let fundamental = self.tracker.notch_hz();
        if fundamental == self.aimed_hz {
            return;
        }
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
        }
    }

    fn reset(&mut self) {
        self.tracker.configure(self.tracker.mode);
        self.sections.fill(Section::IDLE);
        self.retune();
    }

    #[inline]
    fn tick(&mut self, x: f32, params: DehumParams) -> f32 {
        if self.control_left == 0 {
            self.aim(params);
            self.control_left = CONTROL_INTERVAL;
        }
        self.control_left -= 1;
        let dry = if x.is_finite() { f64::from(x) } else { 0.0 };
        self.tracker.tick(dry);
        let mut y = dry;
        for section in &mut self.sections {
            y = section.tick(y, self.glide);
        }
        let out = y as f32;
        if out.is_finite() {
            out
        } else {
            self.sections.fill(Section::IDLE);
            self.aimed_hz = f64::NAN;
            0.0
        }
    }
}

/// A zero-latency mains hum and buzz remover.
///
/// One instance handles any number of channels, with independent filter state
/// and fundamental tracking per channel. Use [`Dehum::process_all`] for a
/// multi-channel block, [`Dehum::process_in_place`] for one channel, or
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
    channels: Vec<Channel>,
}

impl Dehum {
    /// Allocates a processor at `sample_rate` for `channels` (at least one).
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        let sample_rate = if sample_rate.is_finite() && sample_rate >= 1000.0 {
            f64::from(sample_rate)
        } else {
            48_000.0
        };
        let params = DehumParams::default();
        Self {
            params,
            channels: (0..channels.max(1))
                .map(|_| Channel::new(sample_rate, params.mains))
                .collect(),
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
        for channel in &mut self.channels {
            if params.mains != old.mains {
                channel.tracker.configure(params.mains);
            }
            channel.retune();
        }
    }

    /// Clears filter and tracker state, keeps the settings. Realtime-safe.
    pub fn reset(&mut self) {
        for channel in &mut self.channels {
            channel.reset();
        }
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
        self.channels
            .get(channel)
            .and_then(|c| c.tracker.output_hz())
            .unwrap_or(0.0) as f32
    }

    /// The mains setting in force on `channel`: `Some(Hz50)` or `Some(Hz60)`.
    /// In fixed mode this is the setting; in automatic mode it is `None` until
    /// a hum is found.
    pub fn detected_mains(&self, channel: usize) -> Option<Mains> {
        self.channels
            .get(channel)
            .and_then(|c| c.tracker.detected())
    }

    /// Processes one channel block in place. No allocation.
    pub fn process_in_place(&mut self, channel: usize, buffer: &mut [f32]) {
        let Some(c) = self.channels.get_mut(channel) else {
            return;
        };
        let params = self.params;
        for sample in buffer {
            *sample = c.tick(*sample, params);
        }
    }

    /// Copies `input` to `output` and processes it in place. The shorter length
    /// is used. No allocation.
    pub fn process(&mut self, channel: usize, input: &[f32], output: &mut [f32]) {
        let n = input.len().min(output.len());
        output[..n].copy_from_slice(&input[..n]);
        self.process_in_place(channel, &mut output[..n]);
    }

    /// Processes every channel of a planar block in place. Each channel keeps
    /// its own tracker and filter state. No allocation.
    pub fn process_all(&mut self, io: &mut [&mut [f32]]) {
        for (channel, buffer) in io.iter_mut().enumerate().take(self.channels.len()) {
            self.process_in_place(channel, buffer);
        }
    }

    /// One sample in, one sample out. No allocation.
    pub fn tick(&mut self, channel: usize, x: f32) -> f32 {
        let params = self.params;
        self.channels
            .get_mut(channel)
            .map_or(0.0, |c| c.tick(x, params))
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
