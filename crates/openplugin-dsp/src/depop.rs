//! Pop removal: the low thump a scratch leaves on a disc, and the low burst of
//! a "p" or "b" on a voice.
//!
//! One detector serves both modes. It watches the level below 150 Hz and opens
//! an event when that level jumps against its running level and carries much of
//! the signal's whole level. Inside an event the output is the input less an
//! estimate of the pop; everywhere else it is the input, delayed.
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
//! the latency. Detection is shared by all channels. Construction allocates;
//! processing, parameter changes and reset do not. Non-finite input is silence.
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
/// A level below this is never a pop (mean square, -40 dB).
const FLOOR: f64 = 1e-4;
/// Time constant of the running level.
const RUNNING: f64 = 1000.0;
/// The detector only listens for this long after a reset.
const WARM_UP: i64 = 200;
/// An event ends after the level has been down this long.
const RELEASE_HOLD: u32 = 40;
/// The onset of a thump is looked for this far around the detection.
const ONSET_BACK: i64 = 20;
const ONSET_AHEAD: i64 = 30;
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

/// What happens to one low-rate sample.
#[derive(Clone, Copy)]
struct Slot {
    gain: f32,
    onset: i64,
    mode: DepopMode,
}

const IDLE: Slot = Slot {
    gain: 0.0,
    onset: 0,
    mode: DepopMode::Plosive,
};

#[derive(Clone, Copy)]
struct Event {
    onset: i64,
    release: Option<i64>,
    mode: DepopMode,
    quiet: u32,
    /// Release and fade length of an event this one cut into.
    before: Option<(i64, i64)>,
}

/// What is left of a fade out that began at `end`.
fn falling(end: i64, length: i64, index: i64) -> f64 {
    raised(1.0 - (index - end) as f64 / length as f64)
}

impl Event {
    fn gain(&self, index: i64) -> f32 {
        let (fade_in, fade_out, _) = self.mode.shape();
        let rise = raised((index - self.onset + fade_in) as f64 / fade_in as f64);
        let fall = self
            .release
            .map_or(1.0, |end| falling(end, fade_out, index));
        let before = self
            .before
            .map_or(0.0, |(end, length)| falling(end, length, index));
        (rise * fall).max(before) as f32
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

struct Channel {
    input: Vec<f32>,
    energy: f64,
    low: [f64; RING],
    band: [f64; RING],
    level: [f64; RING],
    estimate: [f64; RING],
}

impl Channel {
    fn new(length: usize) -> Self {
        Self {
            input: vec![0.0; length],
            energy: 0.0,
            low: [0.0; RING],
            band: [0.0; RING],
            level: [0.0; RING],
            estimate: [0.0; RING],
        }
    }

    fn reset(&mut self) {
        self.input.fill(0.0);
        self.energy = 0.0;
        self.low = [0.0; RING];
        self.band = [0.0; RING];
        self.level = [0.0; RING];
        self.estimate = [0.0; RING];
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
        for row in 0..pivot {
            let factor = m[row][pivot] / m[pivot][pivot];
            for col in 0..pivot {
                m[row][col] -= factor * m[pivot][col];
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
    slots: [Slot; RING],
    event: Option<Event>,
    running: f64,
    events: u64,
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
            slots: [IDLE; RING],
            event: None,
            running: 0.0,
            events: 0,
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
        self.slots = [IDLE; RING];
        self.event = None;
        self.running = 0.0;
        self.events = 0;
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

    /// Events found since the last reset.
    pub fn events(&self) -> u64 {
        self.events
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
            let gain = f64::from(self.slots[at(index)].gain) * (1.0 - part)
                + f64::from(self.slots[at(index + 1)].gain) * part;
            for (channel, buffer) in self.channels.iter().zip(io.iter_mut()) {
                let x = channel.input[out as usize & mask];
                let removed = if gain > 0.0 {
                    let e = &channel.estimate;
                    (gain
                        * cubic(
                            [
                                e[at(index - 1)],
                                e[at(index)],
                                e[at(index + 1)],
                                e[at(index + 2)],
                            ],
                            part,
                        )) as f32
                } else {
                    0.0
                };
                let kept = x - removed;
                buffer[frame] = if self.monitor > 0.0 {
                    kept + self.monitor as f32 * (removed - kept)
                } else {
                    kept
                };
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
        }
        self.detect(newest - DETECT_LAG);
        self.estimate(newest - ESTIMATE_LAG);
    }

    /// Levels around `index`: below 150 Hz, and of the whole signal; the
    /// loudest channel counts.
    fn levels(&self, index: i64) -> (f64, f64) {
        let count = (2 * LEVEL_HALF + 1) as f64;
        self.channels.iter().fold((0.0, 0.0), |(band, whole), c| {
            let range = index - LEVEL_HALF..=index + LEVEL_HALF;
            let b = range.clone().map(|i| c.band[at(i)].powi(2)).sum::<f64>() / count;
            let w = range.map(|i| c.level[at(i)]).sum::<f64>() / count;
            (f64::max(band, b), f64::max(whole, w))
        })
    }

    /// Where a thump starts: the first step between neighbours near `index`
    /// that comes close to the largest one there.
    fn onset(&self, index: i64) -> i64 {
        let step = |i: i64| {
            self.channels.iter().fold(0.0, |m, c| {
                f64::max(m, (c.low[at(i)] - c.low[at(i - 1)]).abs())
            })
        };
        let range = index - ONSET_BACK..=index + ONSET_AHEAD;
        let largest = range.clone().map(step).fold(0.0, f64::max);
        range
            .clone()
            .find(|&i| step(i) >= 0.4 * largest)
            .unwrap_or(index)
    }

    fn detect(&mut self, index: i64) {
        let (band, whole) = self.levels(index);
        let sensitivity = f64::from(self.params.sensitivity);
        let jump = 10.0_f64.powf((21.0 - 18.0 * sensitivity) / 10.0);
        let share = 0.7 - 0.4 * sensitivity;
        let open = self.event.is_some_and(|e| e.release.is_none());
        if index < WARM_UP {
            self.running += (band - self.running) / f64::from(LEVEL_HALF as i32);
        } else if !open && band > FLOOR.max(jump * self.running) && band > share * whole {
            let mode = self.params.mode;
            let onset = match mode {
                DepopMode::Thump => self.onset(index),
                DepopMode::Plosive => index - LEVEL_HALF,
            };
            let event = Event {
                onset,
                release: None,
                mode,
                quiet: 0,
                before: self
                    .event
                    .and_then(|old| old.release.map(|end| (end, old.mode.shape().1))),
            };
            self.events += 1;
            for i in onset - mode.shape().0..index {
                self.mark(i, &event);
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
                event.quiet = if band < FLOOR.max(0.25 * jump * self.running) {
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
            let heard = band.min(4.0 * self.running + FLOOR);
            self.running += (heard - self.running) / RUNNING;
        }
        if self.running < 1e-30 {
            self.running = 0.0;
        }
        self.slots[at(index)] = self.event.map_or(IDLE, |event| Slot {
            gain: event.gain(index),
            onset: event.onset,
            mode: event.mode,
        });
    }

    /// Gives a past sample its share of a new event.
    fn mark(&mut self, index: i64, event: &Event) {
        let gain = event.gain(index);
        let slot = &mut self.slots[at(index)];
        if gain >= slot.gain {
            *slot = Slot {
                gain,
                onset: event.onset,
                mode: event.mode,
            };
        }
    }

    /// Makes the estimate of low-rate sample `index`, where the output needs it.
    fn estimate(&mut self, index: i64) {
        // The interpolation reads two samples to each side.
        let near = [0, -1, 1, -2, 2]
            .iter()
            .map(|d| self.slots[at(index + d)])
            .find(|slot| slot.gain > 0.0);
        for channel in &mut self.channels {
            channel.estimate[at(index)] = match near {
                Some(slot) if slot.mode == DepopMode::Thump => channel.pulse(index, slot.onset),
                Some(_) => channel.filtered(&self.plosive_taps, index),
                None => 0.0,
            };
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
            let mut powers = [0.0; 7];
            let mut moments = [0.0; 4];
            for i in lo..=hi {
                let u = f64::from(i) / 8.0;
                for (p, sum) in powers.iter_mut().enumerate() {
                    *sum += u.powi(p as i32);
                }
                for (p, moment) in moments.iter_mut().enumerate() {
                    *moment += u.powi(p as i32) * curve(u);
                }
            }
            assert!((fit_at_zero(&powers, moments) - 0.3).abs() < 1e-9);
        }
    }

    #[test]
    fn an_event_that_cuts_into_a_fade_out_carries_it_on() {
        let (_, length, _) = DepopMode::Thump.shape();
        let event = Event {
            onset: 100,
            release: None,
            mode: DepopMode::Thump,
            quiet: 0,
            before: Some((50, length)),
        };
        assert_eq!(event.gain(51), falling(50, length, 51) as f32);
        assert_eq!(event.gain(100), 1.0);
        assert!((60..110).all(|i| (event.gain(i + 1) - event.gain(i)).abs() < 0.6));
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
