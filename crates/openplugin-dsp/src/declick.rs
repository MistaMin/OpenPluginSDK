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
//! | AR order | 100 | the poles of fifty partials; fills gaps better than 64 did. 128 from 64 kHz |
//! | block the model is fitted on | 2048 (43 ms) | music holds still that long; 1024 filled gaps worse |
//! | step between blocks | 1024 | |
//! | context on each side of a step | 512 | holds the largest gap and the model's memory |
//! | latency (two steps + one context) | 2560 (53 ms) | one step to collect, one to work |
//! | largest gap, Clicks | 96 (2 ms) | vinyl and digital clicks; longer events are left alone |
//! | largest gap, Crackle | 24 (0.5 ms) | |
//!
//! The work on a block is spread, stage by stage, over the calls that collect
//! the next step, so that a small host block never pays for all of it.
//!
//! # Identity
//!
//! Where nothing is found the output is the input, delayed by
//! [`Declick::latency`], bit for bit. With
//! [`DeclickParams::monitor_removed`] the output is the delayed input minus
//! the repaired signal. Nothing allocates after [`Declick::new`]; input that
//! is not finite counts as zero.

use crate::simd::Kernels;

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
        let order = if rate < 64_000.0 { 100 } else { 128 };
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
                staged: vec![0.0; hop],
                raw: vec![0.0; block],
                fixed: vec![0.0; block],
                work: vec![0.0; block],
                ar: vec![0.0; order + 1],
                out: vec![0.0; hop],
                dry: vec![0.0; hop],
                level: vec![0.0; block.div_ceil(segment)],
                bright: vec![0.0; block.div_ceil(segment)],
            })
            .collect();
        let window = (0..block)
            .map(|n| 0.5 - 0.5 * (std::f64::consts::TAU * (n as f64 + 0.5) / block as f64).cos())
            .collect();
        let scratch = Scratch {
            window,
            windowed: vec![0.0; block],
            autocorr: vec![0.0; order + 1],
            previous: vec![0.0; order + 1],
            taps: vec![0.0; order + 1],
            taps_reversed: vec![0.0; order + 1],
            forward: vec![0.0; block],
            backward: vec![0.0; block],
            matched: vec![0.0; block],
            medians: vec![0.0; block / sizes.segment + 1],
            select: vec![0.0; (2 * sizes.watch).max(sizes.segment)],
            score: vec![0.0; block],
            found: vec![false; block],
            flag: vec![false; block],
            index: vec![0; max_flags],
            band: vec![0.0; max_flags * (order + 1)],
            solve: vec![0.0; max_flags],
            coupling: vec![0.0; order + 1],
        };
        Self {
            sizes,
            params: DeclickParams::default(),
            kernels: Kernels::detect(),
            channels,
            position: 0,
            done: 0,
            stages: 0,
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
                    *s = if x.is_finite() { *x } else { 0.0 };
                }
                monitor = self.monitor;
                let out = c.out[from..from + n].iter().zip(&c.dry[from..from + n]);
                for (o, (&fixed, &raw)) in buffer.iter_mut().zip(out) {
                    monitor = glide(monitor, target, self.monitor_step);
                    *o = fixed * (1.0 - monitor) + (raw - fixed) * monitor;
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
        // each round: fit and score every channel, decide, interpolate every channel
        self.stages = self.tuning.rounds * (3 * self.channels.len() + 1);
    }

    fn stage(&mut self, stage: usize) {
        let count = self.channels.len();
        let k = stage % (3 * count + 1);
        if k == 2 * count {
            self.decide();
            return;
        }
        let s = &mut self.scratch;
        let index = if k < 2 * count { k / 2 } else { k - 2 * count - 1 };
        let Some(c) = self.channels.get_mut(index) else { return };
        if k > 2 * count {
            c.work.copy_from_slice(&c.fixed);
            interpolate(&mut c.work, &c.ar, s);
        } else if k % 2 == 0 {
            if k == 0 {
                s.score.fill(0.0);
            }
            fit(&c.work, &mut c.ar, s);
        } else {
            score(c, &self.kernels, self.sizes, s);
        }
    }

    /// Flags the events of all channels together.
    fn decide(&mut self) {
        let range = self.range();
        let s = &mut self.scratch;
        // If a quarter of the block stands out, it is the music: ask for more.
        let mut threshold = self.tuning.threshold;
        for _ in 0..8 {
            mark(range.clone(), threshold, &self.tuning, &self.channels, self.sizes, s);
            let total = s.flag.iter().zip(&s.found).filter(|(a, b)| **a || **b).count();
            if total <= self.sizes.max_flags {
                for (flag, found) in s.flag.iter_mut().zip(&s.found) {
                    *flag |= *found;
                }
                break;
            }
            threshold *= 1.25;
        }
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

/// AR coefficients of `x` by the autocorrelation method: Hann window,
/// Levinson-Durbin. A block it cannot model gets the shorter model reached.
fn fit(x: &[f32], ar: &mut [f64], s: &mut Scratch) {
    for ((out, x), w) in s.windowed.iter_mut().zip(x).zip(&s.window) {
        *out = f64::from(*x) * w;
    }
    let n = s.windowed.len();
    for (lag, r) in s.autocorr.iter_mut().enumerate() {
        *r = dot(&s.windowed[..n - lag], &s.windowed[lag..]);
    }
    ar.fill(0.0);
    ar[0] = 1.0;
    // a little white noise keeps pure tones solvable
    let mut error = s.autocorr[0] * (1.0 + 1e-9);
    for m in 1..ar.len() {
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

/// Raises `s.score` to how far each sample of this channel stands out, in
/// units of the error's scale, and takes the segments' levels for [`onset`].
fn score(c: &mut Channel, kernels: &Kernels, sizes: Sizes, s: &mut Scratch) {
    let Sizes { block, order, segment, .. } = sizes;
    let x = &c.work[..];
    for (j, (level, bright)) in c.level.iter_mut().zip(c.bright.iter_mut()).enumerate() {
        let span = j * segment..((j + 1) * segment).min(block);
        let select = &mut s.select[..span.len()];
        for (out, v) in select.iter_mut().zip(&x[span.clone()]) {
            *out = v.abs();
        }
        *level = median(select);
        for (out, n) in select.iter_mut().zip(span) {
            *out = (x[n] - x[n.saturating_sub(1)]).abs();
        }
        *bright = median(select);
    }
    for (k, a) in c.ar.iter().enumerate() {
        s.taps[k] = *a as f32;
        s.taps_reversed[order - k] = *a as f32;
    }
    // forward error of samples order.., backward error of ..block - order, and
    // the matched filter (the forward error through the backward filter)
    kernels.fir(&mut s.forward[order..], x, &s.taps_reversed);
    kernels.fir(&mut s.backward[..block - order], x, &s.taps);
    kernels.fir(&mut s.matched[order..block - order], &s.forward[order..], &s.taps);
    let norm = s.taps.iter().map(|a| a * a).sum::<f32>().sqrt();

    let segments = (block - order).div_ceil(segment);
    for (j, errors) in s.forward[order..].chunks(segment).enumerate() {
        let select = &mut s.select[..errors.len()];
        for (out, e) in select.iter_mut().zip(errors) {
            *out = e.abs();
        }
        s.medians[j] = median(select);
    }
    let reach = order / 2;
    for n in order..block - order {
        let j = (n - order) / segment;
        let at = |i: usize| s.medians[i.min(segments - 1)];
        // the larger of the two sides, a segment or more away from the sample
        let before = median3(at(j.saturating_sub(3)), at(j.saturating_sub(2)), at(j.saturating_sub(1)));
        let after = median3(at(j + 2), at(j + 3), at(j + 4));
        let sigma = (MAD_TO_SIGMA * before.max(after)).max(SIGMA_MIN);
        let both = s.forward[n].abs().min(s.backward[n].abs()) / sigma;
        let mut value = both;
        // the matched filter counts at its own peak, with some support from both errors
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

/// Turns the scores over `threshold` into events: widened by the guard,
/// neighbours joined, and the long ones and the onsets dropped.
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
    mark_dropouts(range.clone(), tuning.max_gap, channels, sizes, &mut s.found);
    // grow forwards, then backwards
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
            // join the next run when it is close and both make one short event
            let reach = (end + tuning.merge + 1).min(range.end);
            let Some(next) = (end..reach).find(|&i| s.found[i]) else { break };
            let mut next_end = next;
            while next_end < range.end && s.found[next_end] {
                next_end += 1;
            }
            if next_end - start > tuning.max_gap {
                break;
            }
            s.found[end..next].fill(true);
            end = next_end;
        }
        if end - start > tuning.max_gap || onset(channels, start, end, sizes, &mut s.select) {
            s.found[start..end].fill(false);
        }
        n = end;
    }
}

/// Flags stretches of exact zeros with sound on both sides.
fn mark_dropouts(
    range: std::ops::Range<usize>,
    max_gap: usize,
    channels: &[Channel],
    sizes: Sizes,
    found: &mut [bool],
) {
    let shortest = sizes.at(3.0).max(3);
    let loud = |c: &Channel, segment: usize| c.level.get(segment).is_some_and(|l| *l > DROPOUT_LEVEL);
    for c in channels {
        let x = &c.fixed;
        let mut n = range.start;
        while n < range.end {
            let start = n;
            while n < range.end && x[n] == 0.0 {
                n += 1;
            }
            if n - start >= shortest
                && n - start <= max_gap
                && x[start - 1] != 0.0
                && x.get(n).is_some_and(|v| *v != 0.0)
                && loud(c, (start / sizes.segment).saturating_sub(1))
                && loud(c, n / sizes.segment + 1)
            {
                found[start..n].fill(true);
            }
            n = n.max(start + 1);
        }
    }
}

/// Whether the signal is far louder or brighter after `start..end` than before
/// it, taken from the segments' medians: `watch` after, and before it twice
/// that for the level and once for the brightness.
fn onset(channels: &[Channel], start: usize, end: usize, sizes: Sizes, select: &mut [f32]) -> bool {
    let span = (sizes.watch / sizes.segment).max(1);
    let before = start / sizes.segment;
    let after = end.div_ceil(sizes.segment);
    let mut sums = [0.0f32; 4];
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
    }
    let [level_before, level_after, before, after] = sums;
    level_after > ONSET_RATIO * level_before + SIGMA_MIN || after > ONSET_RATIO * before + SIGMA_MIN
}

/// Least-squares AR interpolation of the flagged samples of `x`: with
/// `b[l] = sum_k a[k] a[k + l]`, solves `sum_j b[|i - j|] x[j] = 0` over every
/// flagged `i`, the unflagged `x[j]` being known.
fn interpolate(x: &mut [f32], ar: &[f64], s: &mut Scratch) {
    let order = ar.len() - 1;
    let mut m = 0;
    for n in order..x.len() - order {
        if s.flag[n] && m < s.index.len() {
            s.index[m] = n;
            m += 1;
        }
    }
    if m == 0 {
        return;
    }
    for (lag, b) in s.coupling.iter_mut().enumerate() {
        *b = dot(&ar[..=order - lag], &ar[lag..]);
    }
    let width = order + 1;
    let index = &s.index[..m];
    // right-hand side: what the known neighbours ask of each unknown
    for (r, &i) in index.iter().enumerate() {
        let mut sum = 0.0;
        for j in i - order..=i + order {
            if !s.flag[j] {
                sum -= s.coupling[i.abs_diff(j)] * f64::from(x[j]);
            }
        }
        s.solve[r] = sum;
    }
    // Cholesky of the banded matrix; band[r * width + d] holds L[r][r - d]
    let ridge = 1e-9 * s.coupling[0];
    let mut first = 0;
    for r in 0..m {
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
                return;
            }
        }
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
            x[i] = if v.abs() < 1e-30 { 0.0 } else { v };
        }
    }
}
