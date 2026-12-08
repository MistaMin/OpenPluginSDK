//! Declick and decrackle: autoregressive detection and least-squares repair.
//!
//! # Method
//!
//! Over a few tens of milliseconds music is close to an autoregressive (AR)
//! process; a click is not. Block by block and channel by channel an AR model
//! is fitted (autocorrelation of the Hann-windowed block, Levinson-Durbin) and
//! the block is filtered by it forwards and backwards. A sample is a click
//! when **both** prediction errors stand out of their robust scale by the
//! threshold, and a click found grows over the neighbours that stand out by
//! half of it: its faint edges belong to it (S. V.
//! Vaseghi and P. J. W. Rayner, "Detection and suppression of impulsive noise
//! in speech communication systems", IEE Proc. I 137(1), 1990; S. J. Godsill
//! and P. J. W. Rayner, "Digital Audio Restoration", Springer, 1998). Weaker
//! impulses are caught by the matched filter of the same sources: the forward
//! error correlated with the model's own coefficients, which gathers back into
//! one sample the energy an impulse spreads over `order + 1` errors.
//!
//! The flagged samples are replaced by the values that make the model's
//! prediction error smallest: least-squares AR interpolation (A. J. E. M.
//! Janssen, R. N. J. Veldhuis and L. B. Vries, "Adaptive interpolation of
//! discrete-time signals that can be modeled as autoregressive processes",
//! IEEE Trans. ASSP 34(2), 1986), a banded symmetric system solved by
//! Cholesky. The model is then fitted again on the repaired block and the
//! search repeated, so that a click no longer bends the model that has to find
//! its neighbours. [`DeclickMode::Crackle`] is the same engine with a lower
//! threshold, shorter events and one more round.
//!
//! A digital dropout hides from prediction errors in dense music: each
//! direction sees only one edge of the flat stretch. So samples muted to exact
//! zero inside the sound (three or more at 48 kHz, no longer than the largest
//! gap, with a median level over -46 dBFS on both sides) are clicks whatever
//! the model says.
//!
//! Detection is linked: a sample found in any channel is repaired in all.
//!
//! # Attacks
//!
//! Drum hits and plucked notes are what an AR detector mistakes for clicks.
//! Four things hold it back:
//!
//! * the scale is the median forward error a few milliseconds to either side
//!   of the sample, and the larger side counts: after a noisy hit the error
//!   stays up;
//! * a note that begins is badly predicted forwards from its first sample on,
//!   and backwards only up to it, so the two do not stand out together;
//! * a run followed within 5 ms by audio more than 12 dB louder (median
//!   level, against the 10 ms before) or brighter (median first difference,
//!   against the 5 ms before) is an onset. Medians, so that neighbouring
//!   clicks do not count;
//! * a run longer than the largest gap is not a click.
//!
//! # Sizes
//!
//! All follow the sample rate; at 48 kHz:
//!
//! | | samples | why |
//! | --- | --- | --- |
//! | AR order | 100 | scales below 48 kHz (min 16), 192 at 64–110 kHz, 128 from 110 kHz |
//! | block the model is fitted on | 2048 (43 ms) | music holds still that long; 1024 filled gaps worse |
//! | step between blocks | 1024 | |
//! | context on each side of a step | 512 | holds the largest gap and the model's memory |
//! | latency (two steps + one context) | 2560 (53 ms) | one step to collect, one to work |
//! | largest gap, Clicks | 96 (2 ms) | vinyl and digital clicks; longer events are left alone |
//! | largest gap, Crackle | 24 (0.5 ms) | dropouts up to 2 ms (96) are repaired in both modes |
//!
//! The work on a block is spread, stage by stage, over the calls that collect
//! the next step, so that a small host block never pays for all of it.
//!
//! # Identity
//!
//! Where nothing is found the output is the input, delayed by
//! [`Declick::latency`], bit for bit. With
//! [`DeclickParams::monitor_removed`] the output is the delayed input minus
//! the repaired signal. Nothing allocates after [`Declick::new`]; non-finite
//! or subnormal samples count as zero.

use crate::simd::Kernels;

/// Threshold below which subnormal or near-zero values are flushed to zero.
const DENORM_FLOOR: f32 = 1e-30;
/// Near-zero amplitude ceiling for dithered digital dropouts (~16-bit ±1 LSB).
const DITHER_ZERO: f32 = 3.5e-5;
/// Minimum edge step required on both sides of a dithered dropout (-54 dBFS).
const DROPOUT_SHOULDER: f32 = 2e-3;
/// Median absolute value to standard deviation, for Gaussian noise.
const MAD_TO_SIGMA: f32 = 1.482_602_2;
/// A matched-filter peak under this never counts (below every threshold).
const PEAK_MIN: f32 = 2.5;
/// No error scale is taken lower than this (-120 dBFS): it is not audible.
const SIGMA_MIN: f32 = 1e-6;
/// Median level on both sides above which muted samples are a dropout (-46 dBFS).
const DROPOUT_LEVEL: f32 = 0.005;
/// A detection grows over neighbours that pass this much of the threshold.
const GROW: f32 = 0.5;
/// Level or brightness after over before that marks an onset (12 dB).
const ONSET_RATIO: f32 = 4.0;
/// Time for the monitor switch to cross-fade.
const GLIDE_S: f32 = 0.005;
/// Sub-stages per channel fit, score, and interpolation.
const FIT_CHUNKS: usize = 8;
const SCORE_CHUNKS: usize = 10;
const INTERP_CHOL_CHUNKS: usize = 6;
const INTERP_CHUNKS: usize = INTERP_CHOL_CHUNKS + 2;
const CHANNEL_STAGES: usize = FIT_CHUNKS + SCORE_CHUNKS + INTERP_CHUNKS;

/// What the processor looks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeclickMode {
    /// Separate clicks: scratches, ticks, digital errors.
    Clicks,
    /// Dense crackle: a lower threshold, shorter events, one more round.
    Crackle,
}

/// Parameters. [`Declick::set_params`] clamps the sensitivity and ignores one
/// that is not finite.
///
/// # Example
///
/// ```
/// use openplugin_dsp::declick::{DeclickMode, DeclickParams};
///
/// let p = DeclickParams { mode: DeclickMode::Crackle, ..DeclickParams::default() };
/// assert_eq!(p.sensitivity, 0.5);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeclickParams {
    /// `0..=1`: higher finds fainter clicks and risks taking more of the music.
    /// It sets the threshold, in units of the prediction error's scale: 9.5 to
    /// 4.5 for clicks, 5.7 to 3.7 for crackle.
    pub sensitivity: f32,
    /// Clicks or crackle.
    pub mode: DeclickMode,
    /// Output only what was removed.
    pub monitor_removed: bool,
}

impl Default for DeclickParams {
    fn default() -> Self {
        Self { sensitivity: 0.5, mode: DeclickMode::Clicks, monitor_removed: false }
    }
}

/// Settings for [`Declick::new`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeclickConfig {
    /// Sample rate, Hz; one that is not finite and positive counts as 48 kHz.
    pub sample_rate: f32,
    /// Channel count; 0 counts as 1.
    pub channels: usize,
}

impl DeclickConfig {
    /// A configuration for `channels` linked channels at `sample_rate`.
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        Self { sample_rate, channels }
    }
}

/// What the mode and the sensitivity set.
#[derive(Clone, Copy)]
struct Tuning {
    threshold: f32,
    max_gap: usize,
    guard: usize,
    merge: usize,
    rounds: usize,
}

struct Channel {
    /// The input of the step being collected.
    staged: Vec<f32>,
    /// The last `block` samples of input, as they came.
    raw: Vec<f32>,
    /// The same, repaired.
    fixed: Vec<f32>,
    /// The current round's estimate of the block.
    work: Vec<f32>,
    /// AR coefficients `a[0] = 1, a[1..=order]`.
    ar: Vec<f64>,
    /// The finished step, repaired: what is playing.
    out: Vec<f32>,
    /// The same samples as they came, for the monitor.
    dry: Vec<f32>,
    /// Median level and median first difference of each segment of `work`.
    level: Vec<f32>,
    bright: Vec<f32>,
}

/// Buffers of one step, allocated once.
struct Scratch {
    window: Vec<f64>,
    windowed: Vec<f64>,
    autocorr: Vec<f64>,
    previous: Vec<f64>,
    taps: Vec<f32>,
    taps_reversed: Vec<f32>,
    forward: Vec<f32>,
    backward: Vec<f32>,
    matched: Vec<f32>,
    medians: Vec<f32>,
    select: Vec<f32>,
    score: Vec<f32>,
    found: Vec<bool>,
    flag: Vec<bool>,
    index: Vec<usize>,
    band: Vec<f64>,
    solve: Vec<f64>,
    coupling: Vec<f64>,
    taps_norm: f32,
    interp_m: usize,
    interp_first: usize,
}

#[derive(Clone, Copy)]
struct Sizes {
    /// Sample rate over 48 kHz.
    ratio: f32,
    hop: usize,
    context: usize,
    block: usize,
    order: usize,
    segment: usize,
    watch: usize,
    max_flags: usize,
}

impl Sizes {
    fn new(sample_rate: f32) -> Self {
        let rate = if sample_rate.is_finite() && sample_rate > 0.0 {
            sample_rate.clamp(8_000.0, 768_000.0)
        } else {
            48_000.0
        };
        let ratio = rate / 48_000.0;
        let at = |n: f32| (n * ratio).round() as usize;
        let (hop, context) = (at(1024.0), at(512.0));
        let block = hop + 2 * context;
        let order = if rate < 48_000.0 {
            at(100.0).max(16)
        } else if rate < 64_000.0 {
            100
        } else if rate < 110_000.0 {
            192
        } else {
            128
        };
        Self {
            ratio,
            hop,
            context,
            block,
            order: order.min(context / 2),
            segment: at(64.0).max(16),
            watch: at(256.0).max(32),
            max_flags: block / 4,
        }
    }

    fn at(&self, samples_at_48k: f32) -> usize {
        (samples_at_48k * self.ratio).round().max(1.0) as usize
    }

    fn tuning(&self, p: DeclickParams) -> Tuning {
        match p.mode {
            DeclickMode::Clicks => Tuning {
                threshold: 9.5 - 5.0 * p.sensitivity,
                max_gap: self.at(96.0),
                guard: self.at(2.0),
                merge: self.at(8.0),
                rounds: 2,
            },
            DeclickMode::Crackle => Tuning {
                threshold: 5.7 - 2.0 * p.sensitivity,
                max_gap: self.at(24.0),
                guard: self.at(1.0),
                merge: self.at(3.0),
                rounds: 3,
            },
        }
    }
}

/// Click and crackle removal on linked channels. See the [module](self) docs.
///
/// # Example
///
/// ```
/// use openplugin_dsp::declick::{Declick, DeclickConfig};
///
/// let mut declick = Declick::new(DeclickConfig::new(48_000.0, 1));
/// // A tone with one click.
/// let mut x: Vec<f32> = (0..8192).map(|n| 0.2 * (n as f32 * 0.05).sin()).collect();
/// x[4000] += 0.5;
/// let clean = 0.2 * (4000.0f32 * 0.05).sin();
/// declick.process(&mut [&mut x[..]], 8192);
/// assert!((x[4000 + declick.latency()] - clean).abs() < 0.01);
/// ```
pub struct Declick {
    sizes: Sizes,
    params: DeclickParams,
    kernels: Kernels,
    channels: Vec<Channel>,
    /// Samples staged of the current step.
    position: usize,
    /// Stages of the block at hand that are done, their number, and the
    /// settings it was taken with.
    done: usize,
    stages: usize,
    early_stop: bool,
    tuning: Tuning,
    /// Monitor cross-fade: 0 the repaired signal, 1 what was removed.
    monitor: f32,
    monitor_step: f32,
    scratch: Scratch,
}

impl Declick {
    /// Prepare: allocates everything.
    pub fn new(config: DeclickConfig) -> Self {
        let sizes = Sizes::new(config.sample_rate);
        let Sizes { hop, block, order, max_flags, ratio, segment, .. } = sizes;
        let channels = (0..config.channels.max(1))
            .map(|_| Channel {
                staged: prefault_f32(hop),
                raw: prefault_f32(block),
                fixed: prefault_f32(block),
                work: prefault_f32(block),
                ar: prefault_f64(order + 1),
                out: prefault_f32(hop),
                dry: prefault_f32(hop),
                level: prefault_f32(block.div_ceil(segment)),
                bright: prefault_f32(block.div_ceil(segment)),
            })
            .collect();
        let window = (0..block)
            .map(|n| 0.5 - 0.5 * (std::f64::consts::TAU * (n as f64 + 0.5) / block as f64).cos())
            .collect();
        let scratch = Scratch {
            window,
            windowed: prefault_f64(block),
            autocorr: prefault_f64(order + 1),
            previous: prefault_f64(order + 1),
            taps: prefault_f32(order + 1),
            taps_reversed: prefault_f32(order + 1),
            forward: prefault_f32(block),
            backward: prefault_f32(block),
            matched: prefault_f32(block),
            medians: prefault_f32(block / sizes.segment + 1),
            select: prefault_f32((2 * sizes.watch).max(sizes.segment)),
            score: prefault_f32(block),
            found: vec![false; block],
            flag: vec![false; block],
            index: vec![0; max_flags],
            band: prefault_f64(max_flags * (order + 1)),
            solve: prefault_f64(max_flags),
            coupling: prefault_f64(order + 1),
            taps_norm: 1.0,
            interp_m: 0,
            interp_first: 0,
        };
        Self {
            sizes,
            params: DeclickParams::default(),
            kernels: Kernels::detect(),
            channels,
            position: 0,
            done: 0,
            stages: 0,
            early_stop: false,
            tuning: sizes.tuning(DeclickParams::default()),
            monitor: 0.0,
            monitor_step: 1.0 / (GLIDE_S * 48_000.0 * ratio),
            scratch,
        }
    }

    /// The parameters in use (after clamping).
    pub fn params(&self) -> DeclickParams {
        self.params
    }

    /// Applies parameters: mode and sensitivity from the next step on, the
    /// monitor at once, over 5 ms. Realtime-safe.
    pub fn set_params(&mut self, p: DeclickParams) {
        let sensitivity = if p.sensitivity.is_finite() {
            p.sensitivity.clamp(0.0, 1.0)
        } else {
            self.params.sensitivity
        };
        self.params = DeclickParams { sensitivity, ..p };
    }

    /// Latency in samples for `Plugin::latency`; it depends on the rate only.
    pub fn latency(&self) -> usize {
        2 * self.sizes.hop + self.sizes.context
    }

    /// The channel count (at least 1).
    pub fn channels(&self) -> usize {
        self.channels.len()
    }

    /// Clears the signal history.
    pub fn reset(&mut self) {
        for c in &mut self.channels {
            c.staged.fill(0.0);
            c.raw.fill(0.0);
            c.fixed.fill(0.0);
            c.out.fill(0.0);
            c.dry.fill(0.0);
        }
        self.scratch.flag.fill(false);
        self.position = 0;
        self.done = 0;
        self.stages = 0;
        self.early_stop = false;
        self.monitor = if self.params.monitor_removed { 1.0 } else { 0.0 };
    }

    /// Processes the first `frames` of every channel in place. Channels beyond
    /// [`Self::channels`] are left alone; missing ones count as silent.
    pub fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        let used = self.channels.len().min(io.len());
        let frames = io.iter().take(used).fold(frames, |n, buffer| n.min(buffer.len()));
        let target = if self.params.monitor_removed { 1.0 } else { 0.0 };
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(self.sizes.hop - self.position);
            let from = self.position;
            let mut monitor = self.monitor;
            for (i, c) in self.channels.iter_mut().enumerate() {
                let staged = &mut c.staged[self.position..self.position + n];
                let Some(buffer) = io.get_mut(i) else {
                    staged.fill(0.0);
                    continue;
                };
                let buffer = &mut buffer[done..done + n];
                for (s, x) in staged.iter_mut().zip(buffer.iter()) {
                    *s = flush_f32(*x);
                }
                monitor = self.monitor;
                let out = c.out[from..from + n].iter().zip(&c.dry[from..from + n]);
                for (o, (&fixed, &raw)) in buffer.iter_mut().zip(out) {
                    monitor = glide(monitor, target, self.monitor_step);
                    let mixed = if monitor <= 0.0 {
                        fixed
                    } else if monitor >= 1.0 {
                        let diff = f64::from(raw) - f64::from(fixed);
                        if diff.abs() <= f64::from(f32::MAX) {
                            raw - fixed
                        } else {
                            diff.clamp(f64::from(-f32::MAX), f64::from(f32::MAX)) as f32
                        }
                    } else {
                        let val = f64::from(fixed) * f64::from(1.0 - monitor)
                            + (f64::from(raw) - f64::from(fixed)) * f64::from(monitor);
                        val.clamp(f64::from(-f32::MAX), f64::from(f32::MAX)) as f32
                    };
                    *o = flush_f32(mixed);
                }
            }
            self.monitor = monitor;
            self.position += n;
            done += n;
            // keep the work level with the input: all of it by the end of the step
            let due = (self.stages * self.position).div_ceil(self.sizes.hop);
            while self.done < due {
                self.stage(self.done);
                self.done += 1;
            }
            if self.position == self.sizes.hop {
                self.turn();
                self.position = 0;
            }
        }
    }

    /// The samples searched. Those before `context` have left already; they are
    /// searched so that an event across the edge is interpolated whole.
    fn range(&self) -> std::ops::Range<usize> {
        let Sizes { context, block, order, .. } = self.sizes;
        context - self.tuning.max_gap..block - order
    }

    /// The finished block's step starts to play, and the collected one is
    /// taken in as the next block.
    fn turn(&mut self) {
        let Sizes { hop, context, block, .. } = self.sizes;
        self.commit();
        for c in &mut self.channels {
            c.out.copy_from_slice(&c.fixed[context..context + hop]);
            c.dry.copy_from_slice(&c.raw[context..context + hop]);
            c.raw.copy_within(hop.., 0);
            c.fixed.copy_within(hop.., 0);
            c.raw[block - hop..].copy_from_slice(&c.staged);
            c.fixed[block - hop..].copy_from_slice(&c.staged);
            c.work.copy_from_slice(&c.fixed);
        }
        self.scratch.flag.fill(false);
        self.tuning = self.sizes.tuning(self.params);
        self.done = 0;
        self.early_stop = false;
        self.stages = self.tuning.rounds * (CHANNEL_STAGES * self.channels.len() + 1);
    }

    fn stage(&mut self, stage: usize) {
        let count = self.channels.len();
        let per_round = CHANNEL_STAGES * count + 1;
        let round = stage / per_round;
        let k = stage % per_round;
        let prep_stages = (FIT_CHUNKS + SCORE_CHUNKS) * count;
        if k == prep_stages {
            let (any, stop) = self.decide();
            self.early_stop = stop;
            if !any && round == 0 {
                self.done = self.stages.saturating_sub(1);
            }
            return;
        }
        let s = &mut self.scratch;
        if k < prep_stages {
            let stride = FIT_CHUNKS + SCORE_CHUNKS;
            let index = k / stride;
            let sub = k % stride;
            let Some(c) = self.channels.get_mut(index) else { return };
            if sub < FIT_CHUNKS {
                if k == 0 {
                    s.score.fill(0.0);
                }
                fit_chunk(&c.work, &mut c.ar, sub, round, self.sizes, s);
            } else {
                score_chunk(c, &self.kernels, self.sizes, sub - FIT_CHUNKS, s);
            }
        } else {
            let rem = k - prep_stages - 1;
            let index = rem / INTERP_CHUNKS;
            let sub = rem % INTERP_CHUNKS;
            let Some(c) = self.channels.get_mut(index) else { return };
            if sub == 0 {
                c.work.copy_from_slice(&c.fixed);
            }
            interpolate_chunk(&mut c.work, &c.ar, sub, s);
            if k == per_round - 1 && self.early_stop {
                self.done = self.stages.saturating_sub(1);
            }
        }
    }

    /// Flags the events of all channels together. Returns `(any_flags, no_new_flags)`.
    fn decide(&mut self) -> (bool, bool) {
        let range = self.range();
        let s = &mut self.scratch;
        let mut threshold = self.tuning.threshold;
        let mut added = false;
        for _ in 0..8 {
            let raw_above = s.score[range.clone()].iter().filter(|&&v| v > threshold).count();
            if raw_above > self.sizes.max_flags {
                threshold *= 1.25;
                continue;
            }
            mark(range.clone(), threshold, &self.tuning, &self.channels, self.sizes, s);
            let total = s.flag.iter().zip(&s.found).filter(|(a, b)| **a || **b).count();
            if total <= self.sizes.max_flags {
                for (flag, found) in s.flag.iter_mut().zip(&s.found) {
                    if *found && !*flag {
                        *flag = true;
                        added = true;
                    }
                }
                break;
            }
            threshold *= 1.25;
        }
        (s.flag.iter().any(|&f| f), !added)
    }

    /// Keeps the repairs of the runs that start inside this step, to their
    /// ends; the others are seen again, with more context, in the next block.
    fn commit(&mut self) {
        let Sizes { hop, context, .. } = self.sizes;
        let flag = &self.scratch.flag;
        let mut end = context + hop;
        while end < self.range().end && flag[end - 1] && flag[end] {
            end += 1;
        }
        for c in &mut self.channels {
            let pairs = c.fixed[context..end].iter_mut().zip(&c.work[context..end]);
            for ((fixed, work), flag) in pairs.zip(&flag[context..end]) {
                if *flag {
                    *fixed = *work;
                }
            }
        }
    }
}

fn prefault_f32(n: usize) -> Vec<f32> {
    let mut v = vec![1.0_f32; n];
    v.fill(0.0);
    v
}

fn prefault_f64(n: usize) -> Vec<f64> {
    let mut v = vec![1.0_f64; n];
    v.fill(0.0);
    v
}

#[inline]
fn flush_f32(x: f32) -> f32 {
    if x.is_finite() && x.abs() >= DENORM_FLOOR { x } else { 0.0 }
}

fn glide(value: f32, target: f32, step: f32) -> f32 {
    if value < target {
        (value + step).min(target)
    } else {
        (value - step).max(target)
    }
}

fn median(values: &mut [f32]) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    let middle = values.len() / 2;
    *values.select_nth_unstable_by(middle, f32::total_cmp).1
}

fn median3(a: f32, b: f32, c: f32) -> f32 {
    a.max(b).min(a.min(b).max(c))
}

/// Autocorrelation lag batch and Levinson-Durbin AR fit on `x`.
fn fit_chunk(x: &[f32], ar: &mut [f64], chunk: usize, round: usize, sizes: Sizes, s: &mut Scratch) {
    if chunk == 0 {
        for ((out, v), w) in s.windowed.iter_mut().zip(x).zip(&s.window) {
            *out = f64::from(*v) * w;
        }
        // Up to 96 kHz Round 0, linearly bridge sharp 2nd-difference bursts inside
        // s.windowed so autocorrelation fits the underlying music instead of clicks.
        let step = sizes.at(1.0);
        if round == 0 && sizes.ratio <= 2.1 && x.len() > 2 * step + 2 {
            let n = x.len();
            s.backward[..n].fill(0.0);
            let mut count = 0;
            for i in 2 * step..n {
                let d = (x[i] - 2.0 * x[i - step] + x[i - 2 * step]).abs();
                s.backward[i] = d;
                if (i - 2 * step) % step == 0 {
                    s.forward[count] = d;
                    count += 1;
                }
            }
            let p80 = *s.forward[..count].select_nth_unstable_by(count * 4 / 5, f32::total_cmp).1;
            let mult = if sizes.ratio < 0.95 { 12.0 } else { 24.0 };
            let min_hits = if sizes.ratio < 0.95 { sizes.at(12.0) } else { sizes.at(32.0) };
            let thresh = (mult * p80).max(1e-4);
            let merge = sizes.at(8.0);
            let limit = sizes.at(96.0) + 12 * step;
            let mut i = 0;
            while i < n {
                if s.backward[i] <= thresh {
                    i += 1;
                    continue;
                }
                let s0 = i.saturating_sub(2 * step).max(1);
                let mut hits = 0usize;
                loop {
                    while i < n && s.backward[i] > thresh {
                        hits += 1;
                        i += 1;
                    }
                    let reach = (i + merge + 1).min(n);
                    let Some(nxt) = (i..reach).find(|&u| s.backward[u] > thresh) else { break };
                    i = nxt;
                }
                let e0 = (i + step).min(n - 1);
                if e0 - s0 <= limit && hits >= min_hits {
                    let left = f64::from(x[s0 - 1]);
                    let right = f64::from(x[e0]);
                    let span = (e0 - s0 + 1) as f64;
                    for (k, slot) in s.windowed[s0..e0].iter_mut().zip(&s.window[s0..e0]).enumerate() {
                        let t = (k + 1) as f64 / span;
                        let val = left * (1.0 - t) + right * t;
                        *slot.0 = val * *slot.1;
                    }
                }
                i = e0 + 1;
            }
        }
    }
    let n = s.windowed.len();
    let lags = ar.len();
    let lo = chunk * lags / FIT_CHUNKS;
    let hi = (chunk + 1) * lags / FIT_CHUNKS;
    for (i, r) in s.autocorr[lo..hi].iter_mut().enumerate() {
        let lag = lo + i;
        *r = dot(&s.windowed[..n - lag], &s.windowed[lag..]);
    }
    if chunk + 1 < FIT_CHUNKS {
        return;
    }
    ar.fill(0.0);
    ar[0] = 1.0;
    // a little white noise keeps pure tones solvable
    let mut error = s.autocorr[0] * (1.0 + 1e-9);
    for m in 1..lags {
        if !(error.is_finite() && error > 1e-20) {
            return;
        }
        let mut acc = s.autocorr[m];
        for j in 1..m {
            acc += ar[j] * s.autocorr[m - j];
        }
        let k = -acc / error;
        if k.is_nan() || k.abs() >= 1.0 {
            return;
        }
        s.previous[..m].copy_from_slice(&ar[..m]);
        for j in 1..m {
            ar[j] = s.previous[j] + k * s.previous[m - j];
        }
        ar[m] = k;
        error *= 1.0 - k * k;
    }
}

/// Dot product in four lanes, which the compiler turns into vector code.
fn dot(a: &[f64], b: &[f64]) -> f64 {
    let (a4, b4) = (a.chunks_exact(4), b.chunks_exact(4));
    let tail: f64 = a4.remainder().iter().zip(b4.remainder()).map(|(x, y)| x * y).sum();
    let mut lanes = [0.0f64; 4];
    for (x, y) in a4.zip(b4) {
        for ((lane, x), y) in lanes.iter_mut().zip(x).zip(y) {
            *lane += x * y;
        }
    }
    lanes.iter().sum::<f64>() + tail
}

/// Sub-stage `0..10` of scoring channel `c` into `s.score` and updating segment stats.
fn score_chunk(c: &mut Channel, kernels: &Kernels, sizes: Sizes, sub: usize, s: &mut Scratch) {
    let Sizes { block, order, segment, .. } = sizes;
    let x = &c.work[..];
    let n_fir = block - order;
    let mid_fir = n_fir / 2;
    let n_match = block - 2 * order;
    let mid_match = n_match / 2;
    match sub {
        0 => {
            for (j, level) in c.level.iter_mut().enumerate() {
                let span = j * segment..((j + 1) * segment).min(block);
                let select = &mut s.select[..span.len()];
                for (out, v) in select.iter_mut().zip(&x[span]) {
                    *out = v.abs();
                }
                *level = median(select);
            }
            for (k, a) in c.ar.iter().enumerate() {
                s.taps[k] = *a as f32;
                s.taps_reversed[order - k] = *a as f32;
            }
            s.taps_norm = s.taps.iter().map(|a| a * a).sum::<f32>().sqrt();
        }
        1 => {
            for (j, bright) in c.bright.iter_mut().enumerate() {
                let span = j * segment..((j + 1) * segment).min(block);
                let select = &mut s.select[..span.len()];
                for (out, n) in select.iter_mut().zip(span) {
                    *out = (x[n] - x[n.saturating_sub(1)]).abs();
                }
                *bright = median(select);
            }
        }
        2 => kernels.fir(&mut s.forward[order..order + mid_fir], &x[..mid_fir + order], &s.taps_reversed),
        3 => kernels.fir(&mut s.forward[order + mid_fir..], &x[mid_fir..], &s.taps_reversed),
        4 => kernels.fir(&mut s.backward[..mid_fir], &x[..mid_fir + order], &s.taps),
        5 => kernels.fir(&mut s.backward[mid_fir..n_fir], &x[mid_fir..], &s.taps),
        6 => kernels.fir(
            &mut s.matched[order..order + mid_match],
            &s.forward[order..order + mid_match + order],
            &s.taps,
        ),
        7 => kernels.fir(
            &mut s.matched[order + mid_match..block - order],
            &s.forward[order + mid_match..],
            &s.taps,
        ),
        8 => {
            for (j, errors) in s.forward[order..].chunks(segment).enumerate() {
                let select = &mut s.select[..errors.len()];
                for (out, e) in select.iter_mut().zip(errors) {
                    *out = e.abs();
                }
                s.medians[j] = median(select);
            }
            score_range(&c.level, sizes, order..order + mid_match, s);
        }
        _ => score_range(&c.level, sizes, order + mid_match..block - order, s),
    }
}

fn score_range(level: &[f32], sizes: Sizes, span: std::ops::Range<usize>, s: &mut Scratch) {
    let Sizes { block, order, segment, .. } = sizes;
    let segments = (block - order).div_ceil(segment);
    let reach = order / 2;
    let norm = s.taps_norm;
    let lev = |i: usize| level[i.min(level.len() - 1)];
    for n in span {
        let j = (n - order) / segment;
        let js = n / segment;
        let at = |i: usize| s.medians[i.min(segments - 1)];
        let before = median3(at(j.saturating_sub(3)), at(j.saturating_sub(2)), at(j.saturating_sub(1)));
        let after = median3(at(j + 2), at(j + 3), at(j + 4));
        let lb = median3(lev(js.saturating_sub(2)), lev(js.saturating_sub(1)), lev(js));
        let la = lev(js + 2).max(lev(js + 3));
        let side_after = if after > 1.5 * before && la > 8.0 * lb + SIGMA_MIN && lev(js + 1) < 0.38 * la {
            before
        } else {
            after
        };
        let sigma = (MAD_TO_SIGMA * before.max(side_after)).max(SIGMA_MIN);
        let both = s.forward[n].abs().min(s.backward[n].abs()) / sigma;
        let mut value = both;
        let peak = (s.matched[n].abs() / (sigma * norm)).min(2.0 * both);
        if peak > value && peak > PEAK_MIN {
            let near = n.saturating_sub(reach).max(order)..(n + reach + 1).min(block - order);
            if s.matched[near].iter().all(|v| v.abs() <= s.matched[n].abs()) {
                value = peak;
            }
        }
        if value > s.score[n] {
            s.score[n] = value;
        }
    }
}

/// Turns the scores over `threshold` into events: widens by guard and faint
/// edges, joins nearby runs, and rejects events whose core exceeds `max_gap`
/// or marks an onset.
fn mark(
    range: std::ops::Range<usize>,
    threshold: f32,
    tuning: &Tuning,
    channels: &[Channel],
    sizes: Sizes,
    s: &mut Scratch,
) {
    s.found.fill(false);
    for n in range.clone() {
        if s.score[n] > threshold {
            let from = n.saturating_sub(tuning.guard).max(range.start);
            s.found[from..(n + tuning.guard + 1).min(range.end)].fill(true);
        }
    }
    let low = GROW * threshold;
    let mut inside = false;
    for (found, score) in s.found[range.clone()].iter_mut().zip(&s.score[range.clone()]) {
        inside = *found || (inside && *score > low);
        *found = inside;
    }
    let mut inside = false;
    for (found, score) in s.found[range.clone()].iter_mut().zip(&s.score[range.clone()]).rev() {
        inside = *found || (inside && *score > low);
        *found = inside;
    }
    let core_span = |a: usize, b: usize, score: &[f32]| -> usize {
        let first = (a..b).find(|&i| score[i] > threshold);
        let last = (a..b).rfind(|&i| score[i] > threshold);
        match (first, last) {
            (Some(lo), Some(hi)) => hi - lo + 1,
            _ => b - a,
        }
    };
    let max_core = tuning.max_gap + (tuning.max_gap / 32).max(1);
    let mut n = range.start;
    while n < range.end {
        if !s.found[n] {
            n += 1;
            continue;
        }
        let start = n;
        let mut end = n;
        loop {
            while end < range.end && s.found[end] {
                end += 1;
            }
            let reach = (end + tuning.merge + 1).min(range.end);
            let Some(next) = (end..reach).find(|&i| s.found[i]) else { break };
            let mut next_end = next;
            while next_end < range.end && s.found[next_end] {
                next_end += 1;
            }
            if core_span(start, next_end, &s.score) > max_core {
                break;
            }
            s.found[end..next].fill(true);
            end = next_end;
        }
        if core_span(start, end, &s.score) > max_core || onset(channels, start, end, sizes, &mut s.select) {
            s.found[start..end].fill(false);
        }
        n = end;
    }
    mark_dropouts(range, sizes.at(96.0), channels, sizes, &mut s.found);
}

/// Flags exact-zero and 16-bit-dithered muted dropouts with audio on both sides.
fn mark_dropouts(
    range: std::ops::Range<usize>,
    max_gap: usize,
    channels: &[Channel],
    sizes: Sizes,
    found: &mut [bool],
) {
    let shortest_zero = sizes.at(3.0).max(3);
    let shortest_dither = sizes.at(4.0).max(4);
    let loud = |c: &Channel, segment: usize| c.level.get(segment).is_some_and(|l| *l > DROPOUT_LEVEL);
    for c in channels {
        let x = &c.fixed;
        let mut n = range.start;
        while n < range.end {
            let start = n;
            let mut all_zero = true;
            while n < range.end && x[n].abs() <= DITHER_ZERO {
                if x[n] != 0.0 {
                    all_zero = false;
                }
                n += 1;
            }
            let len = n - start;
            let shoulder_ok = if all_zero {
                len >= shortest_zero && x[start - 1] != 0.0 && x.get(n).is_some_and(|v| *v != 0.0)
            } else {
                let left = x[start.saturating_sub(2)..start].iter().fold(0.0_f32, |m, v| m.max(v.abs()));
                let right = x.get(n..(n + 2).min(x.len())).map_or(0.0, |sl| sl.iter().fold(0.0_f32, |m, v| m.max(v.abs())));
                len >= shortest_dither && left > DROPOUT_SHOULDER && right > DROPOUT_SHOULDER
            };
            if len <= max_gap
                && shoulder_ok
                && loud(c, (start / sizes.segment).saturating_sub(1))
                && loud(c, n / sizes.segment + 1)
            {
                found[start..n].fill(true);
            }
            n = n.max(start + 1);
        }
    }
}

/// Whether `start..end` marks the start of an onset rather than an isolated
/// click before a loud hit.
fn onset(channels: &[Channel], start: usize, end: usize, sizes: Sizes, select: &mut [f32]) -> bool {
    let span = (sizes.watch / sizes.segment).max(1);
    let imm_len = sizes.at(24.0);
    let before = start / sizes.segment;
    let after = end.div_ceil(sizes.segment);
    let mut sums = [0.0f32; 4];
    let mut imm_sums = [0.0f32; 2];
    for c in channels {
        if after >= c.level.len() {
            return false;
        }
        let to = (after + span).min(c.level.len());
        let parts = [
            &c.level[before.saturating_sub(2 * span)..before],
            &c.level[after..to],
            &c.bright[before.saturating_sub(span)..before],
            &c.bright[after..to],
        ];
        for (sum, part) in sums.iter_mut().zip(parts) {
            let select = &mut select[..part.len()];
            select.copy_from_slice(part);
            *sum += median(select);
        }
        let imm_end = (end + imm_len).min(c.work.len());
        if imm_end > end {
            let sel = &mut select[..imm_end - end];
            for (o, &v) in sel.iter_mut().zip(&c.work[end..imm_end]) {
                *o = v.abs();
            }
            imm_sums[0] += median(sel);
            for (o, i) in sel.iter_mut().zip(end..imm_end) {
                *o = (c.work[i] - c.work[i.saturating_sub(1)]).abs();
            }
            imm_sums[1] += median(sel);
        }
    }
    let [level_before, level_after, bright_before, bright_after] = sums;
    if !(level_after > ONSET_RATIO * level_before + SIGMA_MIN || bright_after > ONSET_RATIO * bright_before + SIGMA_MIN) {
        return false;
    }
    if imm_sums[0] < 0.10 * level_after && imm_sums[1] < 0.10 * bright_after {
        return false;
    }
    true
}

/// Chunked least-squares AR interpolation of flagged samples of `x`.
fn interpolate_chunk(x: &mut [f32], ar: &[f64], sub: usize, s: &mut Scratch) {
    let order = ar.len() - 1;
    let width = order + 1;
    if sub == 0 {
        let mut m = 0;
        for n in order..x.len() - order {
            if s.flag[n] && m < s.index.len() {
                s.index[m] = n;
                m += 1;
            }
        }
        s.interp_m = m;
        s.interp_first = 0;
        if m == 0 {
            return;
        }
        for (lag, b) in s.coupling.iter_mut().enumerate() {
            *b = dot(&ar[..=order - lag], &ar[lag..]);
        }
        let index = &s.index[..m];
        for (r, &i) in index.iter().enumerate() {
            let mut sum = 0.0;
            for (j, &val) in x[i - order..=i + order].iter().enumerate() {
                let idx = i - order + j;
                if !s.flag[idx] {
                    sum -= s.coupling[i.abs_diff(idx)] * f64::from(val);
                }
            }
            s.solve[r] = sum;
        }
        return;
    }
    let m = s.interp_m;
    if m == 0 {
        return;
    }
    let index = &s.index[..m];
    if sub <= INTERP_CHOL_CHUNKS {
        let chunk = sub - 1;
        let lo = chunk * m / INTERP_CHOL_CHUNKS;
        let hi = (chunk + 1) * m / INTERP_CHOL_CHUNKS;
        let ridge = 1e-9 * s.coupling[0];
        let mut first = s.interp_first;
        for r in lo..hi {
            while index[r] - index[first] > order {
                first += 1;
            }
            for q in first..=r {
                let lag = index[r] - index[q];
                let mut sum = s.coupling[lag] + if q == r { ridge } else { 0.0 };
                for k in first..q {
                    sum -= s.band[r * width + (r - k)] * s.band[q * width + (q - k)];
                }
                if q < r {
                    s.band[r * width + (r - q)] = sum / s.band[q * width];
                } else if sum > 0.0 {
                    s.band[r * width] = sum.sqrt();
                } else {
                    s.interp_m = 0;
                    return;
                }
            }
        }
        s.interp_first = first;
        return;
    }
    for r in 0..m {
        let mut sum = s.solve[r];
        let mut k = r;
        while k > 0 && index[r] - index[k - 1] <= order {
            k -= 1;
            sum -= s.band[r * width + (r - k)] * s.solve[k];
        }
        s.solve[r] = sum / s.band[r * width];
    }
    for r in (0..m).rev() {
        let mut sum = s.solve[r];
        let mut k = r + 1;
        while k < m && index[k] - index[r] <= order {
            sum -= s.band[k * width + (k - r)] * s.solve[k];
            k += 1;
        }
        s.solve[r] = sum / s.band[r * width];
    }
    for (&i, v) in index.iter().zip(&s.solve) {
        let v = *v as f32;
        if v.is_finite() {
            x[i] = flush_f32(v);
        }
    }
}
