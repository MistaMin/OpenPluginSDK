//! Pop removal: the low thump a scratch leaves on a disc, and the low burst of
//! a "p" or "b" on a voice.
//!
//! One detector per channel. It watches the level below 150 Hz and opens an event
//! when that level jumps against its running level and carries much of the
//! signal's whole level. Inside an event the output is the input less an estimate
//! of the pop; everywhere else it is the input, delayed. A pop only dies away, so
//! a level that rises again inside an event is a second pop: it starts an event of
//! its own, with its own onset.
//!
//! - **Thump.** The pulse is estimated by two-pass split-window filtering and
//!   polynomial fitting, after P. A. A. Esquef, L. W. P. Biscainho and V.
//!   Välimäki, "An efficient algorithm for the restoration of audio signals
//!   corrupted with low-frequency pulses", J. Audio Eng. Soc. 51(6), 2003.
//!   First pass: a mean over a window with a gap in its middle; a sample far
//!   from it (the click) is replaced by it. Second pass: a cubic fitted by
//!   least squares around each point, over a window that grows along the tail
//!   as the pulse slows, and that never reaches across the onset.
//! - **Plosive.** A linear-phase low-pass at the high-pass frequency: taking it
//!   away is a high-pass with no phase shift, faded in before the burst and out
//!   after it.
//!
//! The estimates are made on a copy of the signal decimated to about 2 kHz, and
//! interpolated back. The look-ahead is 100 samples of that copy, 50 ms, and is
//! the latency. A reset makes the detector listen for one look-ahead (50 ms)
//! before it can open an event. Construction allocates; processing, parameter
//! changes and reset do not. Non-finite input is silence; a value smaller than
//! 1e-30 is flushed, so no subnormal sample leaves `process`.
//!
//! This is a tool for a voice, a stem or a marked stretch of a disc transfer: on
//! a full mix a kick drum looks like a pop.

use std::f64::consts::PI;

/// Lowest high-pass frequency of the plosive mode, hertz.
pub const MIN_DEPOP_HIGHPASS_HZ: f32 = 40.0;
/// Highest high-pass frequency of the plosive mode, hertz.
pub const MAX_DEPOP_HIGHPASS_HZ: f32 = 300.0;

/// Rate of the decimated copy the work is done on, about.
const LOW_RATE_HZ: f64 = 2000.0;
// From here on, lengths and times are in samples of that copy (about 0.5 ms).
/// Length of the low-rate rings; a power of two.
const RING: usize = 256;
/// Look-ahead, and the latency.
const LOOK_AHEAD: i64 = 100;
/// Half length of the low-pass in front of the detector.
const DETECT_HALF: i64 = 40;
/// Half length of the window the detector averages levels over.
const LEVEL_HALF: i64 = 10;
/// The detector decides about the sample this far behind the newest.
const DETECT_LAG: i64 = DETECT_HALF + LEVEL_HALF;
/// The estimate is made this far behind the newest sample: past what the
/// detector may still change, ahead of what the output reads.
const ESTIMATE_LAG: i64 = LOOK_AHEAD - 4;
/// Half length of the plosive low-pass.
const PLOSIVE_HALF: i64 = 80;
/// The detector's band.
const DETECT_HZ: f64 = 150.0;
/// A low level under this fraction of the loudest whole level the detector's
/// filter reaches is its ringing, not a pop. Relative to the material, so a quiet
/// recording's pops are found.
const FLOOR_FRACTION: f64 = 1e-3;
/// A second event inside an open one is only looked for this long after the
/// first onset; before that it is the first event's own rise.
const REJUMP_HOLD: i64 = 100;
/// A second pop rises this far (6 dB, less at a high sensitivity) over the
/// loudest low level between `REJUMP_FAR` and `REJUMP_NEAR` samples before it.
/// That span holds half a period of 25 Hz, so a tail's own ripple is no rise.
const REJUMP: f64 = 4.0;
const REJUMP_NEAR: i64 = 30;
const REJUMP_FAR: i64 = 80;
/// Time constant of the running level.
const RUNNING: f64 = 1000.0;
/// The detector listens for one look-ahead after a reset: a pop in the first
/// look-ahead cannot be told from the start of the programme yet.
const WARM_UP: i64 = LOOK_AHEAD;
/// An event ends after the level has been down this long.
const RELEASE_HOLD: u32 = 40;
/// The onset of a thump is looked for this far around the detection.
const ONSET_BACK: i64 = 20;
const ONSET_AHEAD: i64 = DETECT_LAG;
/// First pass of the split window: half length and half gap.
const SPLIT_HALF: i64 = 6;
const SPLIT_GAP: i64 = 2;
/// A sample is replaced when it lies this many times further from its
/// split-window mean than samples of the window do on average.
const SPLIT_CLIP: f64 = 3.0;
/// Half length of the polynomial window at the onset, and late in the tail.
const FIT_FIRST: i64 = 5;
const FIT_LAST: i64 = 24;
/// The window reaches its full length this long after the onset.
const FIT_GROWTH: f64 = 300.0;
/// Part of the way to a new high-pass corner taken in each low-rate sample.
const CORNER_GLIDE: f64 = 0.05;
/// Glide of the monitor switch.
const MONITOR_SECONDS: f64 = 0.02;
/// A value smaller than this is flushed to zero.
const FLUSH: f64 = 1e-30;

/// What kind of pop to remove.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DepopMode {
    /// The long low pulse of a scratch or a big click on a disc.
    Thump,
    /// The low burst of a "p" or "b" on a voice.
    Plosive,
}

impl DepopMode {
    /// Fade in before the onset, fade out after the end, longest event.
    fn shape(self) -> (i64, i64, i64) {
        match self {
            Self::Thump => (2, 80, 1200),
            Self::Plosive => (20, 60, 600),
        }
    }
}

/// Settings for [`Depop`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DepopParams {
    /// Thump or plosive.
    pub mode: DepopMode,
    /// `0..=1`. The jump the detector asks for falls from 21 to 3 dB, and the
    /// share of the whole level that must lie below 150 Hz from 0.7 to 0.3.
    pub sensitivity: f32,
    /// Corner of the plosive mode's high-pass (-6 dB), `40..=300` Hz.
    pub highpass_hz: f32,
    /// Put out only what is removed.
    pub monitor: bool,
}

impl Default for DepopParams {
    fn default() -> Self {
        Self {
            mode: DepopMode::Plosive,
            sensitivity: 0.5,
            highpass_hz: 120.0,
            monitor: false,
        }
    }
}

/// A fade of an earlier event that a later event cuts into: how it is removed
/// still belongs to the earlier event (its mode and onset).
#[derive(Clone, Copy)]
struct Before {
    end: i64,
    length: i64,
    mode: DepopMode,
    onset: i64,
}

impl Before {
    fn gain(&self, index: i64) -> f64 {
        falling(self.end, self.length, index)
    }
}

/// What happens to one low-rate sample.
#[derive(Clone, Copy)]
struct Slot {
    /// The gain of the current event, 0 outside an event.
    gain: f32,
    onset: i64,
    mode: DepopMode,
    /// The fade of an earlier event this slot is still finishing.
    before: Option<Before>,
}

const IDLE: Slot = Slot {
    gain: 0.0,
    onset: 0,
    mode: DepopMode::Plosive,
    before: None,
};

#[derive(Clone, Copy)]
struct Event {
    onset: i64,
    release: Option<i64>,
    mode: DepopMode,
    quiet: u32,
    /// Release and fade of an event this one cut into.
    before: Option<Before>,
}

/// What is left of a fade out that began at `end`.
fn falling(end: i64, length: i64, index: i64) -> f64 {
    raised(1.0 - (index - end) as f64 / length as f64)
}

impl Event {
    /// The event's own gain: its fade in and, after the release, its fade out.
    fn own_gain(&self, index: i64) -> f32 {
        let (fade_in, fade_out, _) = self.mode.shape();
        let rise = raised((index - self.onset + fade_in) as f64 / fade_in as f64);
        let fall = self
            .release
            .map_or(1.0, |end| falling(end, fade_out, index));
        (rise * fall) as f32
    }
}

/// A raised-cosine step from 0 at `x <= 0` to 1 at `x >= 1`.
fn raised(x: f64) -> f64 {
    0.5 - 0.5 * (PI * x.clamp(0.0, 1.0)).cos()
}

#[inline]
fn at(index: i64) -> usize {
    index as usize & (RING - 1)
}

/// Flushes a tiny output value to zero, below the smallest normal `f32`.
#[inline]
fn flush(value: f32) -> f32 {
    if f64::from(value).abs() < FLUSH {
        0.0
    } else {
        value
    }
}

struct Channel {
    input: Vec<f32>,
    energy: f64,
    low: [f64; RING],
    band: [f64; RING],
    level: [f64; RING],
    /// The detector's low level at each sample it has decided about.
    heard: [f64; RING],
    estimate: [f64; RING],
    slots: [Slot; RING],
    event: Option<Event>,
    running: f64,
    events: u64,
}

impl Channel {
    fn new(length: usize) -> Self {
        Self {
            input: vec![0.0; length],
            energy: 0.0,
            low: [0.0; RING],
            band: [0.0; RING],
            level: [0.0; RING],
            heard: [0.0; RING],
            estimate: [0.0; RING],
            slots: [IDLE; RING],
            event: None,
            running: 0.0,
            events: 0,
        }
    }

    fn reset(&mut self) {
        self.input.fill(0.0);
        self.energy = 0.0;
        self.low = [0.0; RING];
        self.band = [0.0; RING];
        self.level = [0.0; RING];
        self.heard = [0.0; RING];
        self.estimate = [0.0; RING];
        self.slots = [IDLE; RING];
        self.event = None;
        self.running = 0.0;
        self.events = 0;
    }

    /// The low-rate signal through a symmetric filter centred on `index`.
    fn filtered(&self, taps: &[f64], index: i64) -> f64 {
        let half = (taps.len() / 2) as i64;
        taps.iter()
            .zip(index - half..)
            .map(|(tap, i)| tap * self.low[at(i)])
            .sum()
    }

    /// Mean of the low-rate samples around `index`, without the middle ones and
    /// without any outside `first..=last`.
    fn split_mean(&self, index: i64, first: i64, last: i64) -> f64 {
        let (mut sum, mut count) = (0.0, 0.0);
        for step in SPLIT_GAP + 1..=SPLIT_HALF {
            for i in [index - step, index + step] {
                if (first..=last).contains(&i) {
                    sum += self.low[at(i)];
                    count += 1.0;
                }
            }
        }
        if count > 0.0 {
            sum / count
        } else {
            self.low[at(index)]
        }
    }

    /// The thump at `index`, for a pulse that starts at `onset`.
    fn pulse(&self, index: i64, onset: i64) -> f64 {
        let grown = ((index - onset) as f64 / FIT_GROWTH).clamp(0.0, 1.0);
        let half = FIT_FIRST + (grown * (FIT_LAST - FIT_FIRST) as f64) as i64;
        // Stay on this side of the onset: the pulse starts with a step.
        let (first, last) = if index >= onset {
            (onset, i64::MAX)
        } else {
            (i64::MIN, onset - 1)
        };
        let (lo, hi) = ((index - half).max(first), (index + half).min(last));
        // First pass: each sample against the mean around it, without it.
        let mut pairs = [(0.0, 0.0); 2 * FIT_LAST as usize + 1];
        let mut typical = 0.0;
        for (pair, i) in pairs.iter_mut().zip(lo..=hi) {
            *pair = (self.low[at(i)], self.split_mean(i, first, last));
            typical += (pair.0 - pair.1).abs();
        }
        let limit = SPLIT_CLIP * typical / (hi - lo + 1) as f64;
        // Second pass: fit what is left once the outliers are replaced.
        let mut powers = [0.0; 7];
        let mut moments = [0.0; 4];
        for (&(value, mean), i) in pairs.iter().zip(lo..=hi) {
            let value = if (value - mean).abs() > limit {
                mean
            } else {
                value
            };
            let u = (i - index) as f64 / half as f64;
            let mut power = 1.0;
            for (p, sum) in powers.iter_mut().enumerate() {
                *sum += power;
                if let Some(moment) = moments.get_mut(p) {
                    *moment += power * value;
                }
                power *= u;
            }
        }
        fit_at_zero(&powers, moments)
    }

    /// Levels around `index` of this channel: below 150 Hz, and of the whole
    /// signal.
    fn levels(&self, index: i64) -> (f64, f64) {
        let count = (2 * LEVEL_HALF + 1) as f64;
        let range = index - LEVEL_HALF..=index + LEVEL_HALF;
        let band = range.clone().map(|i| self.band[at(i)].powi(2)).sum::<f64>() / count;
        let whole = range.map(|i| self.level[at(i)]).sum::<f64>() / count;
        (band, whole)
    }

    /// Where a thump starts: the first step between neighbours near `index`
    /// that comes close to the largest one there.
    fn onset(&self, index: i64) -> i64 {
        let step = |i: i64| (self.low[at(i)] - self.low[at(i - 1)]).abs();
        let range = index - ONSET_BACK..=index + ONSET_AHEAD;
        let largest = range.clone().map(step).fold(0.0, f64::max);
        range
            .clone()
            .find(|&i| step(i) >= 0.4 * largest)
            .unwrap_or(index)
    }

    fn detect(&mut self, index: i64, params: DepopParams) {
        let (band, whole) = self.levels(index);
        let sensitivity = f64::from(params.sensitivity);
        let jump = 10.0_f64.powf((21.0 - 18.0 * sensitivity) / 10.0);
        let share = 0.7 - 0.4 * sensitivity;
        // The band at `index` is made of input up to `DETECT_LAG` away on both sides.
        let reached = (index - DETECT_LAG..=index + DETECT_LAG)
            .map(|i| self.level[at(i)])
            .fold(0.0, f64::max);
        let floor = reached * FLOOR_FRACTION + FLUSH;
        self.heard[at(index)] = band;
        let recent = (index - REJUMP_FAR..=index - REJUMP_NEAR)
            .map(|i| self.heard[at(i)])
            .fold(0.0, f64::max);
        let open = self.event.is_some_and(|e| e.release.is_none());
        let jump_band = band > floor.max(jump * self.running) && band > share * whole;
        let rejump = open
            && index - self.event.map_or(0, |e| e.onset) >= REJUMP_HOLD
            && band > floor.max(jump.min(REJUMP) * recent)
            && band > share * whole;
        if index < WARM_UP {
            // The loudest, not the last: a dip in a beating bass is not its level.
            self.running = self.running.max(band);
        } else if (!open && jump_band) || rejump {
            let mode = params.mode;
            let onset = match mode {
                DepopMode::Thump => self.onset(index),
                DepopMode::Plosive => index - LEVEL_HALF,
            };
            let (new_fade_in, _, _) = mode.shape();
            let before = self.event.map(|old| {
                let (_, old_fade_out, _) = old.mode.shape();
                // An event that was still open is faded out over the new
                // event's fade-in, so the two gains add up to one across the
                // cut; an event already fading keeps its own fade.
                let (end, length) = match old.release {
                    Some(end) => (end, old_fade_out),
                    None => (onset - new_fade_in, new_fade_in),
                };
                Before {
                    end,
                    length,
                    mode: old.mode,
                    onset: old.onset,
                }
            });
            let event = Event {
                onset,
                release: None,
                mode,
                quiet: 0,
                before,
            };
            self.events += 1;
            for i in onset - mode.shape().0..index {
                self.slots[at(i)] = Slot {
                    gain: event.own_gain(i),
                    onset,
                    mode,
                    before,
                };
            }
            self.event = Some(event);
        } else if let Some(mut event) = self.event {
            let (_, fade_out, longest) = event.mode.shape();
            if let Some(end) = event.release {
                if index - end >= fade_out {
                    self.event = None;
                }
            } else {
                // 6 dB under the level that opened it.
                event.quiet = if band < floor.max(0.25 * jump * self.running) {
                    event.quiet + 1
                } else {
                    0
                };
                if event.quiet >= RELEASE_HOLD {
                    event.release = Some(index);
                } else if index - event.onset >= longest {
                    // Too long for a pop: this is how loud the programme is now.
                    event.release = Some(index);
                    self.running = band;
                }
                self.event = Some(event);
            }
        } else {
            // A jump that is not a pop may raise the running level only slowly.
            let heard = band.min(4.0 * self.running + floor);
            self.running += (heard - self.running) / RUNNING;
        }
        if self.running < FLUSH {
            self.running = 0.0;
        }
        self.slots[at(index)] = self.event.map_or(IDLE, |event| Slot {
            gain: event.own_gain(index),
            onset: event.onset,
            mode: event.mode,
            before: event.before,
        });
    }

    /// Makes the estimate of low-rate sample `index`, where the output needs it.
    fn estimate(&mut self, index: i64, plosive_taps: &[f64; 2 * PLOSIVE_HALF as usize + 1]) {
        let slot = self.slots[at(index)];
        let mut removed = 0.0;
        if slot.gain > 0.0 {
            removed += f64::from(slot.gain)
                * match slot.mode {
                    DepopMode::Thump => self.pulse(index, slot.onset),
                    DepopMode::Plosive => self.filtered(plosive_taps, index),
                };
        }
        if let Some(before) = slot.before {
            let gain = before.gain(index);
            if gain > 0.0 {
                removed += gain
                    * match before.mode {
                        DepopMode::Thump => self.pulse(index, before.onset),
                        DepopMode::Plosive => self.filtered(plosive_taps, index),
                    };
            }
        }
        self.estimate[at(index)] = removed;
    }
}

/// Value at zero of the least-squares cubic: solves the normal equations, whose
/// matrix is symmetric and positive definite for four points or more.
fn fit_at_zero(powers: &[f64; 7], mut right: [f64; 4]) -> f64 {
    let mut m: [[f64; 4]; 4] = std::array::from_fn(|r| std::array::from_fn(|c| powers[r + c]));
    // Eliminate from the highest term down, which leaves the constant term.
    for pivot in (1..4).rev() {
        if m[pivot][pivot] <= 1e-12 {
            continue;
        }
        let pivot_row = m[pivot];
        for row in 0..pivot {
            let factor = m[row][pivot] / pivot_row[pivot];
            for (value, p) in m[row].iter_mut().zip(pivot_row).take(pivot) {
                *value -= factor * p;
            }
            right[row] -= factor * right[pivot];
        }
    }
    if m[0][0] > 1e-12 {
        right[0] / m[0][0]
    } else {
        0.0
    }
}

/// Windowed-sinc low-pass of `taps.len()` (odd) points with unit gain at zero.
fn low_pass(taps: &mut [f64], cutoff: f64) {
    let half = (taps.len() / 2) as f64;
    let mut sum = 0.0;
    for (i, tap) in taps.iter_mut().enumerate() {
        let k = i as f64 - half;
        let sinc = if k == 0.0 {
            2.0 * cutoff
        } else {
            (2.0 * PI * cutoff * k).sin() / (PI * k)
        };
        *tap = sinc * (0.54 + 0.46 * (PI * k / half).cos());
        sum += *tap;
    }
    for tap in taps.iter_mut() {
        *tap /= sum;
    }
}

/// Removes disc thumps or vocal plosives, with 50 ms of look-ahead.
///
/// # Example
///
/// ```
/// use openplugin_dsp::{Depop, DepopMode, DepopParams};
///
/// let mut depop = Depop::new(48_000.0, 2);
/// depop.set_params(DepopParams { mode: DepopMode::Thump, ..DepopParams::default() });
/// assert_eq!(depop.latency(), 2400);
/// let mut left = vec![0.0_f32; 512];
/// let mut right = vec![0.0_f32; 512];
/// depop.process(&mut [&mut left, &mut right]);
/// assert_eq!(depop.events(), 0);
/// ```
pub struct Depop {
    params: DepopParams,
    sample_rate: f64,
    /// Input samples to one low-rate sample.
    factor: usize,
    decimator: Vec<f64>,
    detect_taps: [f64; 2 * DETECT_HALF as usize + 1],
    plosive_taps: [f64; 2 * PLOSIVE_HALF as usize + 1],
    /// Corner the plosive taps are designed for, on its way to the setting.
    corner: f64,
    channels: Vec<Channel>,
    /// Input samples taken since the last reset.
    time: i64,
    monitor: f64,
    monitor_step: f64,
}

impl Depop {
    /// Allocates a processor at `sample_rate` for `channels` (at least one).
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        let sample_rate = if sample_rate.is_finite() && sample_rate >= 4000.0 {
            f64::from(sample_rate)
        } else {
            48_000.0
        };
        let factor = (sample_rate / LOW_RATE_HZ).round().max(1.0) as usize;
        // Three box filters of the decimation factor: little aliases into the low band.
        let mut decimator = vec![0.0; 3 * factor - 2];
        for a in 0..factor {
            for b in 0..factor {
                for c in 0..factor {
                    decimator[a + b + c] += 1.0;
                }
            }
        }
        let scale = (factor as f64).powi(3);
        for tap in &mut decimator {
            *tap /= scale;
        }
        let length = (LOOK_AHEAD as usize * factor + 4 * factor).next_power_of_two();
        let low_rate = sample_rate / factor as f64;
        let mut detect_taps = [0.0; 2 * DETECT_HALF as usize + 1];
        low_pass(&mut detect_taps, DETECT_HZ / low_rate);
        let mut depop = Self {
            params: DepopParams::default(),
            sample_rate,
            factor,
            decimator,
            detect_taps,
            plosive_taps: [0.0; 2 * PLOSIVE_HALF as usize + 1],
            corner: f64::from(DepopParams::default().highpass_hz),
            channels: (0..channels.max(1)).map(|_| Channel::new(length)).collect(),
            time: 0,
            monitor: 0.0,
            monitor_step: 1.0 / (MONITOR_SECONDS * sample_rate),
        };
        depop.design();
        depop
    }

    fn design(&mut self) {
        let cutoff = self.corner * self.factor as f64 / self.sample_rate;
        low_pass(&mut self.plosive_taps, cutoff);
    }

    /// The settings in use, after clamping.
    pub fn params(&self) -> DepopParams {
        self.params
    }

    /// Changes settings. A non-finite number is ignored; others are clamped. A
    /// change of mode applies to events that start after it. Realtime-safe.
    pub fn set_params(&mut self, params: DepopParams) {
        let old = self.params;
        let pick = |new: f32, old: f32, lo: f32, hi: f32| {
            if new.is_finite() {
                new.clamp(lo, hi)
            } else {
                old
            }
        };
        self.params = DepopParams {
            sensitivity: pick(params.sensitivity, old.sensitivity, 0.0, 1.0),
            highpass_hz: pick(
                params.highpass_hz,
                old.highpass_hz,
                MIN_DEPOP_HIGHPASS_HZ,
                MAX_DEPOP_HIGHPASS_HZ,
            ),
            ..params
        };
    }

    /// Clears all state, keeps the settings. Realtime-safe.
    pub fn reset(&mut self) {
        for channel in &mut self.channels {
            channel.reset();
        }
        self.time = 0;
        self.monitor = if self.params.monitor { 1.0 } else { 0.0 };
        self.corner = f64::from(self.params.highpass_hz);
        self.design();
    }

    /// Latency in samples: the look-ahead, 50 ms.
    pub fn latency(&self) -> usize {
        LOOK_AHEAD as usize * self.factor
    }

    /// Channel count.
    pub fn channels(&self) -> usize {
        self.channels.len()
    }

    /// Events found since the last reset, summed over the channels.
    pub fn events(&self) -> u64 {
        self.channels.iter().map(|c| c.events).sum()
    }

    /// Processes a planar block in place. Channels beyond the count given to
    /// [`Depop::new`] are left alone; missing ones count as silence. The block
    /// is as long as its shortest channel. No allocation.
    pub fn process(&mut self, io: &mut [&mut [f32]]) {
        let used = io.len().min(self.channels.len());
        let frames = io.iter().take(used).map(|c| c.len()).min().unwrap_or(0);
        for frame in 0..frames {
            let mask = self.channels.first().map_or(0, |c| c.input.len() - 1);
            let write = self.time as usize & mask;
            for (n, channel) in self.channels.iter_mut().enumerate() {
                let x = io.get(n).map_or(0.0, |c| c[frame]);
                let x = if x.is_finite() {
                    x.clamp(-1e6, 1e6)
                } else {
                    0.0
                };
                channel.input[write] = x;
                channel.energy += f64::from(x) * f64::from(x);
            }
            if (self.time + 1) % self.factor as i64 == 0 {
                self.low_step(self.time / self.factor as i64);
            }

            let target = if self.params.monitor { 1.0 } else { 0.0 };
            self.monitor += (target - self.monitor).clamp(-self.monitor_step, self.monitor_step);

            // The sample that goes out, and its place in the low-rate copy.
            let out = self.time - self.latency() as i64;
            let place = (out as f64 + 0.5 * (self.factor - 1) as f64) / self.factor as f64;
            let index = place.floor() as i64;
            let part = place - index as f64;
            for (channel, buffer) in self.channels.iter().zip(io.iter_mut()) {
                let x = channel.input[out as usize & mask];
                let e = &channel.estimate;
                let removed = cubic(
                    [
                        e[at(index - 1)],
                        e[at(index)],
                        e[at(index + 1)],
                        e[at(index + 2)],
                    ],
                    part,
                ) as f32;
                let kept = x - removed;
                let value = if self.monitor > 0.0 {
                    kept + self.monitor as f32 * (removed - kept)
                } else {
                    kept
                };
                buffer[frame] = flush(value);
            }
            self.time += 1;
        }
    }

    /// The work of low-rate sample `newest`.
    fn low_step(&mut self, newest: i64) {
        let mask = self.channels.first().map_or(0, |c| c.input.len() - 1);
        let factor = self.factor as f64;
        let target = f64::from(self.params.highpass_hz);
        if self.corner != target {
            self.corner += CORNER_GLIDE * (target - self.corner);
            if (self.corner - target).abs() < 0.1 {
                self.corner = target;
            }
            self.design();
        }
        let params = self.params;
        let taps = self.plosive_taps;
        for channel in &mut self.channels {
            let sum: f64 = self
                .decimator
                .iter()
                .enumerate()
                .map(|(back, tap)| {
                    tap * f64::from(channel.input[(self.time as usize).wrapping_sub(back) & mask])
                })
                .sum();
            channel.low[at(newest)] = sum;
            channel.level[at(newest)] = channel.energy / factor;
            channel.energy = 0.0;
            let centre = newest - DETECT_HALF;
            channel.band[at(centre)] = channel.filtered(&self.detect_taps, centre);
            channel.detect(newest - DETECT_LAG, params);
            channel.estimate(newest - ESTIMATE_LAG, &taps);
        }
    }
}

/// Catmull-Rom interpolation between `p[1]` and `p[2]`.
fn cubic(p: [f64; 4], t: f64) -> f64 {
    let a = -0.5 * p[0] + 1.5 * p[1] - 1.5 * p[2] + 0.5 * p[3];
    let b = p[0] - 2.5 * p[1] + 2.0 * p[2] - 0.5 * p[3];
    let c = 0.5 * (p[2] - p[0]);
    ((a * t + b) * t + c) * t + p[1]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fit_returns_a_cubic_at_zero_also_from_one_side() {
        let curve = |u: f64| 0.3 - 0.5 * u + 0.7 * u * u - 0.2 * u * u * u;
        for (lo, hi) in [(-8, 8), (0, 8), (-8, 0)] {
            let (mut powers, mut moments) = ([0.0; 7], [0.0; 4]);
            for i in lo..=hi {
                let u = i as f64 / 4.0;
                let value = curve(u);
                let mut power = 1.0;
                for (p, sum) in powers.iter_mut().enumerate() {
                    *sum += power;
                    if let Some(moment) = moments.get_mut(p) {
                        *moment += power * value;
                    }
                    power *= u;
                }
            }
            assert!((fit_at_zero(&powers, moments) - 0.3).abs() < 1e-9);
        }
    }

    #[test]
    fn an_event_that_cuts_into_a_fade_out_carries_it_on() {
        let (_, length, _) = DepopMode::Plosive.shape();
        let event = Event {
            onset: 100,
            release: None,
            mode: DepopMode::Plosive,
            quiet: 0,
            before: Some(Before {
                end: 50,
                length,
                mode: DepopMode::Thump,
                onset: 0,
            }),
        };
        // The old fade's tail is still removed as the old event after the new
        // onset: its estimate comes from the old mode and onset.
        let slot = Slot {
            gain: event.own_gain(101),
            onset: 100,
            mode: DepopMode::Plosive,
            before: event.before,
        };
        assert_eq!(slot.gain, 1.0);
        assert_eq!(slot.before.unwrap().gain(51), falling(50, length, 51));
        assert_eq!(slot.before.unwrap().mode, DepopMode::Thump);
    }

    #[test]
    fn parameters_are_clamped_and_non_finite_values_keep_the_old_ones() {
        let mut d = Depop::new(48_000.0, 1);
        d.set_params(DepopParams {
            sensitivity: 7.0,
            highpass_hz: f32::NAN,
            ..DepopParams::default()
        });
        assert_eq!(d.params().sensitivity, 1.0);
        assert_eq!(d.params().highpass_hz, 120.0);
    }
}
