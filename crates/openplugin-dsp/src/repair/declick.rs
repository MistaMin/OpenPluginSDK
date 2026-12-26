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
//! | AR order | 100 | scales below 48 kHz (min 16), 192 at 64–110 kHz, 128 from 110 kHz (long gaps repaired at 44.1–67.5 kHz) |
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
/// Half-width in low-rate samples of the high-rate anti-aliasing/upsampling sinc filter.
const LOW_KH: usize = 8;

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
    use_low: bool,
    low_kernel: Vec<f64>,
    low_window: Vec<f64>,
    low_buf: Vec<f64>,
    low_sig: Vec<f64>,
    low_win: Vec<f64>,
    low_ar: Vec<f64>,
    low_flag: Vec<bool>,
}

#[derive(Clone, Copy)]
struct Sizes {
    /// Sample rate over 48 kHz.
    ratio: f32,
    hop: usize,
    context: usize,
    block: usize,
    order: usize,
    decim: usize,
    low_block: usize,
    low_order: usize,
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
        }
        .min(context / 2);
        // Decimate long-gap repairs at >= 110 kHz down to 44.1-67.5 kHz so AR order spans >= 2 ms.
        let decim = if rate < 110_000.0 {
            1
        } else if rate < 135_000.0 {
            2
        } else if rate < 250_000.0 {
            4
        } else if rate < 500_000.0 {
            8
        } else {
            16
        };
        let low_block = block / decim;
        let low_order = if decim == 1 {
            0
        } else {
            let low_rate = rate / decim as f32;
            ((100.0 * low_rate / 48_000.0).round() as usize).clamp(16, order)
        };
        Self {
            ratio,
            hop,
            context,
            block,
            order,
            decim,
            low_block,
            low_order,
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
        let Sizes { hop, block, order, decim, low_block, low_order, max_flags, ratio, segment, .. } = sizes;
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
        let window = hann_window(block);
        let (low_kernel, low_window, low_buf, low_sig, low_win, low_ar, low_flag) = if decim > 1 {
            (
                make_low_kernel(decim),
                hann_window(low_block),
                prefault_f64(block),
                prefault_f64(low_block),
                prefault_f64(low_block),
                prefault_f64(low_order + 1),
                vec![false; low_block],
            )
        } else {
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new())
        };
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
            use_low: false,
            low_kernel,
            low_window,
            low_buf,
            low_sig,
            low_win,
            low_ar,
            low_flag,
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
        self.scratch.use_low = false;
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
        self.scratch.use_low = false;
        self.tuning = self.sizes.tuning(self.params);
        self.done = 0;
        self.early_stop = false;
        self.stages = self.tuning.rounds * (CHANNEL_STAGES * self.channels.len() + 1);
        // Nothing can be flagged in a silent block: its stages have nothing to do.
        if self.channels.iter().all(|c| c.fixed.iter().all(|v| *v == 0.0)) {
            self.done = self.stages;
        }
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
                let edge_thr = if round > 0 && self.tuning.max_gap > self.sizes.at(24.0) {
                    self.tuning.threshold
                } else {
                    0.0
                };
                score_chunk(c, &self.kernels, self.sizes, sub - FIT_CHUNKS, edge_thr, s);
            }
        } else {
            let rem = k - prep_stages - 1;
            let index = rem / INTERP_CHUNKS;
            let sub = rem % INTERP_CHUNKS;
            let Some(c) = self.channels.get_mut(index) else { return };
            if sub == 0 {
                c.work.copy_from_slice(&c.fixed);
            }
            if s.use_low {
                interpolate_low_chunk(&mut c.work, self.sizes, sub, s);
            } else {
                interpolate_chunk(&mut c.work, &c.ar, sub, s);
            }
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
        s.use_low = should_use_low(&s.flag, self.sizes);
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

fn hann_window(n: usize) -> Vec<f64> {
    (0..n).map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * (i as f64 + 0.5) / n as f64).cos()).collect()
}

/// Zero-phase Kaiser-windowed low-pass FIR kernel for `decim`-factor downsampling and upsampling.
fn make_low_kernel(decim: usize) -> Vec<f64> {
    let taps = LOW_KH * decim;
    let beta = 7.5_f64;
    let fc = 0.42 / decim as f64;
    let bessel0 = |x: f64| -> f64 {
        let (mut sum, mut term, y) = (1.0, 1.0, 0.25 * x * x);
        for k in 1..25 {
            term *= y / (k * k) as f64;
            sum += term;
        }
        sum
    };
    let denom = bessel0(beta);
    let mut h: Vec<f64> = (0..2 * taps + 1)
        .map(|idx| {
            let d = idx as f64 - taps as f64;
            let sinc = if d == 0.0 {
                2.0 * fc
            } else {
                (2.0 * std::f64::consts::PI * fc * d).sin() / (std::f64::consts::PI * d)
            };
            let u = d / taps as f64;
            sinc * bessel0(beta * (1.0 - u * u).max(0.0).sqrt()) / denom
        })
        .collect();
    let sum: f64 = h.iter().sum();
    for v in &mut h {
        *v /= sum;
    }
    h
}

/// Decimates long-gap repairs down to <= 67.5 kHz only when a flagged run exceeds `order / 2`.
fn should_use_low(flag: &[bool], sizes: Sizes) -> bool {
    if sizes.decim <= 1 {
        return false;
    }
    let mut max_run = 0usize;
    let mut run = 0usize;
    for &on in flag {
        if on {
            run += 1;
            if run > max_run {
                max_run = run;
            }
        } else {
            run = 0;
        }
    }
    max_run > sizes.order / 2
}

/// Solves Levinson-Durbin AR coefficients into `ar[..lags]` from `autocorr[..lags]`.
fn levinson_durbin(autocorr: &[f64], ar: &mut [f64], previous: &mut [f64]) {
    let lags = ar.len();
    ar.fill(0.0);
    ar[0] = 1.0;
    // a little white noise keeps pure tones solvable
    let mut error = autocorr[0] * (1.0 + 1e-9);
    for m in 1..lags {
        if !(error.is_finite() && error > 1e-20) {
            return;
        }
        let mut acc = autocorr[m];
        for j in 1..m {
            acc += ar[j] * autocorr[m - j];
        }
        let k = -acc / error;
        if k.is_nan() || k.abs() >= 1.0 {
            return;
        }
        previous[..m].copy_from_slice(&ar[..m]);
        for j in 1..m {
            ar[j] = previous[j] + k * previous[m - j];
        }
        ar[m] = k;
        error *= 1.0 - k * k;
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
    // Every caller passes magnitudes: for a clear sign bit the bits sort as the numbers do.
    *values.select_nth_unstable_by_key(middle, |v| v.to_bits()).1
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
    let mut lag = lo;
    while lag + 4 <= hi {
        let r = dot4(&s.windowed, lag);
        s.autocorr[lag..lag + 4].copy_from_slice(&r);
        lag += 4;
    }
    for lag in lag..hi {
        s.autocorr[lag] = dot(&s.windowed[..n - lag], &s.windowed[lag..]);
    }
    if chunk + 1 < FIT_CHUNKS {
        return;
    }
    levinson_durbin(&s.autocorr[..lags], ar, &mut s.previous[..lags]);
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

/// [`dot`] of `x` with itself at `lag..lag + 4`: the same four sums per lag.
fn dot4(x: &[f64], lag: usize) -> [f64; 4] {
    let n = x.len();
    let mut lanes = [[0.0f64; 4]; 4];
    let common = (n - lag - 3) / 4 * 4;
    let far = &x[lag..];
    let mut i = 0;
    while i < common {
        let a: &[f64; 4] = x[i..i + 4].try_into().unwrap();
        let b: &[f64; 7] = far[i..i + 7].try_into().unwrap();
        for (l, lanes) in lanes.iter_mut().enumerate() {
            for k in 0..4 {
                lanes[k] += a[k] * b[l + k];
            }
        }
        i += 4;
    }
    std::array::from_fn(|l| {
        let (a, b) = (&x[common..n - lag - l], &x[lag + l + common..]);
        let (a4, b4) = (a.chunks_exact(4), b.chunks_exact(4));
        let tail: f64 = a4.remainder().iter().zip(b4.remainder()).map(|(x, y)| x * y).sum();
        let mut lanes = lanes[l];
        for (x, y) in a4.zip(b4) {
            for k in 0..4 {
                lanes[k] += x[k] * y[k];
            }
        }
        lanes.iter().sum::<f64>() + tail
    })
}

/// Sub-stage `0..10` of scoring channel `c` into `s.score` and updating segment stats.
fn score_chunk(c: &mut Channel, kernels: &Kernels, sizes: Sizes, sub: usize, edge_thr: f32, s: &mut Scratch) {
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
            score_range::<true>(&c.level, sizes, order..order + mid_match, s);
        }
        _ => {
            score_range::<true>(&c.level, sizes, order + mid_match..block - order, s);
            if edge_thr > 0.0 {
                score_edges(&c.level, sizes, edge_thr, s);
            }
        }
    }
}

fn sigma_at(level: &[f32], sizes: Sizes, n: usize, s: &Scratch) -> f32 {
    let Sizes { block, order, segment, .. } = sizes;
    let segments = (block - order).div_ceil(segment);
    let j = (n - order) / segment;
    let js = n / segment;
    let at = |i: usize| s.medians[i.min(segments - 1)];
    let lev = |i: usize| level[i.min(level.len() - 1)];
    let before = median3(at(j.saturating_sub(3)), at(j.saturating_sub(2)), at(j.saturating_sub(1)));
    let after = median3(at(j + 2), at(j + 3), at(j + 4));
    let lb = median3(lev(js.saturating_sub(2)), lev(js.saturating_sub(1)), lev(js));
    let la = lev(js + 2).max(lev(js + 3));
    let side_after = if after > 1.5 * before && la > 8.0 * lb + SIGMA_MIN && lev(js + 1) < 0.38 * la {
        before
    } else {
        after
    };
    (MAD_TO_SIGMA * before.max(side_after)).max(SIGMA_MIN)
}

#[inline]
fn sigma_run_end(order: usize, segment: usize, n: usize) -> usize {
    (order + ((n - order) / segment + 1) * segment).min((n / segment + 1) * segment)
}

fn score_range<const CACHE: bool>(level: &[f32], sizes: Sizes, span: std::ops::Range<usize>, s: &mut Scratch) {
    let Sizes { block, order, .. } = sizes;
    let reach = order / 2;
    let norm = s.taps_norm;
    let bracket_max = sizes.at(24.0);
    let mut best_a = 0usize;
    let mut best_fwd_z = 0.0_f32;
    // The noise level is one number per pair of segments.
    let segment = sizes.segment;
    let (mut sigma, mut until) = (0.0f32, 0usize);
    for n in span {
        if !CACHE || n >= until {
            sigma = sigma_at(level, sizes, n, s);
            until = sigma_run_end(order, segment, n);
        }
        let fwd_z = s.forward[n].abs() / sigma;
        let bwd_z = s.backward[n].abs() / sigma;
        let both = fwd_z.min(bwd_z);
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
        // Short alternating bursts can hide from pointwise min(|fwd|, |bwd|) while
        // hitting high causal entry and anti-causal exit errors within 0.5 ms.
        if both > 14.0 {
            best_fwd_z = 0.0;
        } else {
            if n > best_a && n - best_a <= bracket_max && best_fwd_z > 14.0 && bwd_z > 14.0 {
                let bscore = best_fwd_z.min(bwd_z) / 4.0;
                if bscore > 6.5 && !s.score[best_a..=n].iter().any(|&v| v > 14.0) {
                    for slot in &mut s.score[best_a..=n] {
                        if bscore > *slot {
                            *slot = bscore;
                        }
                    }
                }
            }
            if fwd_z > 14.0 && (n.saturating_sub(best_a) > bracket_max || fwd_z > best_fwd_z) {
                best_a = n;
                best_fwd_z = fwd_z;
            }
        }
    }
}

/// On Round >= 1, extends `s.score` across unflagged boundary samples just outside
/// already-repaired runs in `s.flag`, where the other filter direction reads the Round-0 patch.
fn score_edges(level: &[f32], sizes: Sizes, threshold: f32, s: &mut Scratch) {
    let Sizes { block, order, .. } = sizes;
    let reach = sizes.at(6.0).max(4);
    let max_miss = sizes.at(1.0);
    let end_lim = block - order;
    let mut n = order;
    while n < end_lim {
        if !s.flag[n] {
            n += 1;
            continue;
        }
        let a = n;
        while n < end_lim && s.flag[n] {
            n += 1;
        }
        let b = n;
        let left_lo = a.saturating_sub(reach).max(order);
        let mut miss = 0usize;
        for u in (left_lo..a).rev() {
            let z = s.forward[u].abs() / sigma_at(level, sizes, u, s);
            if z > threshold {
                if z > s.score[u] {
                    s.score[u] = z;
                }
                miss = 0;
            } else {
                miss += 1;
                if miss > max_miss {
                    break;
                }
            }
        }
        let right_hi = (b + reach).min(end_lim);
        miss = 0;
        for u in b..right_hi {
            let z = s.backward[u].abs() / sigma_at(level, sizes, u, s);
            if z > threshold {
                if z > s.score[u] {
                    s.score[u] = z;
                }
                miss = 0;
            } else {
                miss += 1;
                if miss > max_miss {
                    break;
                }
            }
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

fn chol_factor_chunk(m: usize, order: usize, chunk: usize, chunks: usize, s: &mut Scratch) {
    let width = order + 1;
    let index = &s.index[..m];
    let lo = chunk * m / chunks;
    let hi = (chunk + 1) * m / chunks;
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
}

fn chol_back_solve(m: usize, order: usize, s: &mut Scratch) {
    let width = order + 1;
    let index = &s.index[..m];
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
}

/// Chunked least-squares AR interpolation of flagged samples of `x`.
fn interpolate_chunk(x: &mut [f32], ar: &[f64], sub: usize, s: &mut Scratch) {
    let order = ar.len() - 1;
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
    if sub <= INTERP_CHOL_CHUNKS {
        chol_factor_chunk(m, order, sub - 1, INTERP_CHOL_CHUNKS, s);
        return;
    }
    chol_back_solve(m, order, s);
    for (&i, v) in s.index[..m].iter().zip(&s.solve) {
        let v = *v as f32;
        if v.is_finite() {
            x[i] = flush_f32(v);
        }
    }
}

/// Decimates `s.low_buf` into `s.low_sig[lo..hi]` and windows it into `s.low_win`.
fn decimate_range(block: usize, decim: usize, lo: usize, hi: usize, s: &mut Scratch) {
    let taps = LOW_KH * decim;
    let klen = s.low_kernel.len();
    for m in lo..hi {
        let center = m * decim;
        let acc = if center >= taps && center - taps + klen <= block {
            dot(&s.low_buf[center - taps..center - taps + klen], &s.low_kernel)
        } else {
            let mut sum = 0.0_f64;
            for (j, &hk) in s.low_kernel.iter().enumerate() {
                let idx = (center as isize - taps as isize + j as isize).clamp(0, block as isize - 1) as usize;
                sum += s.low_buf[idx] * hk;
            }
            sum
        };
        s.low_sig[m] = acc;
        s.low_win[m] = acc * s.low_window[m];
    }
}

/// Chunked low-rate AR interpolation for long gaps at >= 110 kHz, changing only `s.flag` samples.
fn interpolate_low_chunk(x: &mut [f32], sizes: Sizes, sub: usize, s: &mut Scratch) {
    let Sizes { block, decim, low_block, low_order, .. } = sizes;
    let lags = low_order + 1;
    let half_low = low_block / 2;
    match sub {
        0 => {
            s.low_flag.fill(false);
            for (i, &on) in s.flag.iter().enumerate() {
                if on && i / decim < low_block {
                    s.low_flag[i / decim] = true;
                }
            }
            let mut m = 0;
            for (idx, &on) in s.low_flag.iter().enumerate() {
                if on && m < s.index.len() {
                    s.index[m] = idx;
                    m += 1;
                }
            }
            s.interp_m = m;
            s.interp_first = 0;
            if m == 0 {
                return;
            }
            for (out, &v) in s.low_buf[..block].iter_mut().zip(x.iter()) {
                *out = f64::from(v);
            }
            let mut i = 0;
            while i < block {
                if !s.flag[i] {
                    i += 1;
                    continue;
                }
                let start = i;
                while i < block && s.flag[i] {
                    i += 1;
                }
                if start > 0 && i < block {
                    let lv = f64::from(x[start - 1]);
                    let rv = f64::from(x[i]);
                    let span = (i - start + 1) as f64;
                    for (k, slot) in s.low_buf[start..i].iter_mut().enumerate() {
                        let t = (k + 1) as f64 / span;
                        *slot = lv * (1.0 - t) + rv * t;
                    }
                }
            }
            decimate_range(block, decim, 0, half_low, s);
        }
        1..=3 => {
            let m = s.interp_m;
            if m == 0 {
                return;
            }
            if sub == 1 {
                decimate_range(block, decim, half_low, low_block, s);
            }
            let lo = (sub - 1) * lags / 3;
            let hi = sub * lags / 3;
            for (i, r) in s.autocorr[lo..hi].iter_mut().enumerate() {
                let lag = lo + i;
                *r = dot(&s.low_win[..low_block - lag], &s.low_win[lag..low_block]);
            }
            if sub < 3 {
                return;
            }
            levinson_durbin(&s.autocorr[..lags], &mut s.low_ar[..lags], &mut s.previous[..lags]);
            for (lag, b) in s.coupling[..lags].iter_mut().enumerate() {
                *b = dot(&s.low_ar[..=low_order - lag], &s.low_ar[lag..lags]);
            }
            let index = &s.index[..m];
            for (r, &i) in index.iter().enumerate() {
                let mut sum = 0.0;
                let lo_j = i.saturating_sub(low_order);
                let hi_j = (i + low_order).min(low_block - 1);
                for (j, &val) in s.low_sig[lo_j..=hi_j].iter().enumerate() {
                    let idx = lo_j + j;
                    if !s.low_flag[idx] {
                        sum -= s.coupling[i.abs_diff(idx)] * val;
                    }
                }
                s.solve[r] = sum;
            }
        }
        4..=6 => {
            let m = s.interp_m;
            if m == 0 {
                return;
            }
            chol_factor_chunk(m, low_order, sub - 4, 3, s);
        }
        _ => {
            let m = s.interp_m;
            if m == 0 {
                return;
            }
            chol_back_solve(m, low_order, s);
            for (&i, &v) in s.index[..m].iter().zip(&s.solve) {
                if v.is_finite() {
                    s.low_sig[i] = v;
                }
            }
            let kh = LOW_KH as isize;
            let taps = kh * decim as isize;
            let klen = s.low_kernel.len();
            let dec_f = decim as f64;
            for (n, &on) in s.flag.iter().enumerate() {
                if !on {
                    continue;
                }
                let m0 = (n / decim) as isize;
                let mut acc = 0.0_f64;
                for dm in -kh..=kh {
                    let mj = m0 + dm;
                    let kidx = taps + (n as isize - mj * decim as isize);
                    if mj >= 0 && (mj as usize) < low_block && kidx >= 0 && (kidx as usize) < klen {
                        acc += s.low_sig[mj as usize] * s.low_kernel[kidx as usize] * dec_f;
                    }
                }
                let v = acc as f32;
                if v.is_finite() {
                    x[n] = flush_f32(v);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn median_total_cmp(values: &mut [f32]) -> f32 {
        if values.is_empty() {
            return 0.0;
        }
        let middle = values.len() / 2;
        *values.select_nth_unstable_by(middle, f32::total_cmp).1
    }

    fn next_u64(state: &mut u64) -> u64 {
        *state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        *state
    }

    #[test]
    fn sigma_once_per_run_matches_per_sample() {
        let rates = [8_000.0f32, 44_100.0, 48_000.0, 96_000.0, 120_000.0, 192_000.0, 384_000.0, 705_600.0];
        for (case, &rate) in rates.iter().enumerate() {
            let mut cached = Declick::new(DeclickConfig::new(rate, 1));
            let mut plain = Declick::new(DeclickConfig::new(rate, 1));
            let sizes = cached.sizes;
            let Sizes { block, order, .. } = sizes;
            let mid_match = (block - 2 * order) / 2;
            let spans = [order..order + mid_match, order + mid_match..block - order];
            let mut state = 0x9e37_79b9_7f4a_7c15_u64 ^ case as u64;
            for round in 0..3 {
                let mut level = vec![0.0f32; cached.channels[0].level.len()];
                for (i, v) in level.iter_mut().enumerate() {
                    let u = (next_u64(&mut state) >> 40) as f32 / (1u64 << 24) as f32;
                    *v = if i % 5 == round % 5 { 0.5 * u } else { 0.02 * u };
                }
                let mut medians = vec![0.0f32; cached.scratch.medians.len()];
                for (i, v) in medians.iter_mut().enumerate() {
                    let u = (next_u64(&mut state) >> 40) as f32 / (1u64 << 24) as f32;
                    *v = if i % 3 == round % 3 { 0.2 * u } else { 0.001 * u };
                }
                let mut forward = vec![0.0f32; block];
                let mut backward = vec![0.0f32; block];
                let mut matched = vec![0.0f32; block];
                for i in 0..block {
                    let u = (next_u64(&mut state) >> 40) as f32 / (1u64 << 24) as f32;
                    forward[i] = if i % 7 == 0 { -u } else { u };
                    backward[i] = if i % 11 == 0 { -u } else { u * 0.7 };
                    matched[i] = if i % 13 == 0 { u * 0.3 } else { -u * 0.2 };
                }
                let taps_norm = 0.75 + 0.1 * round as f32;
                for d in [&mut cached, &mut plain] {
                    d.channels[0].level.copy_from_slice(&level);
                    d.scratch.medians.copy_from_slice(&medians);
                    d.scratch.forward.copy_from_slice(&forward);
                    d.scratch.backward.copy_from_slice(&backward);
                    d.scratch.matched.copy_from_slice(&matched);
                    d.scratch.taps_norm = taps_norm;
                }
                for span in &spans {
                    for d in [&mut cached, &mut plain] {
                        d.scratch.score.fill(0.0);
                    }
                    score_range::<true>(&cached.channels[0].level, sizes, span.clone(), &mut cached.scratch);
                    score_range::<false>(&plain.channels[0].level, sizes, span.clone(), &mut plain.scratch);
                    for (n, (a, b)) in cached.scratch.score.iter().zip(&plain.scratch.score).enumerate() {
                        assert_eq!(a.to_bits(), b.to_bits(), "rate {rate} round {round} sample {n}");
                    }
                }
            }
        }
    }

    #[test]
    fn four_lags_at_once_keep_each_lags_sum_order() {
        let mut state = 0x0123_4567_89ab_cdef_u64;
        for &rate in &[8_000.0f32, 44_100.0, 48_000.0, 96_000.0, 120_000.0, 192_000.0, 705_600.0] {
            let sizes = Sizes::new(rate);
            let n = sizes.block;
            let x: Vec<f64> = (0..n)
                .map(|_| (next_u64(&mut state) >> 11) as f64 / (1u64 << 53) as f64 - 0.5)
                .collect();
            let lags = sizes.order + 1;
            let mut lag = 0;
            while lag + 4 <= lags {
                let r = dot4(&x, lag);
                for l in 0..4 {
                    let want = dot(&x[..n - lag - l], &x[lag + l..]);
                    assert_eq!(r[l].to_bits(), want.to_bits(), "rate {rate} lag {} l {l}", lag + l);
                }
                lag += 4;
            }
        }
        for n in 8..40usize {
            let x: Vec<f64> = (0..n).map(|i| ((i * 7) % 13) as f64 * 0.125 - 0.5).collect();
            for lag in 0..=3.min(n - 4) {
                let r = dot4(&x, lag);
                for l in 0..4 {
                    let want = dot(&x[..n - lag - l], &x[lag + l..]);
                    assert_eq!(r[l].to_bits(), want.to_bits(), "n {n} lag {lag} l {l}");
                }
            }
        }
    }

    fn noisy_block(frames: usize, channels: usize, seed: u64, click: bool) -> Vec<Vec<f32>> {
        let mut state = seed;
        (0..channels)
            .map(|ch| {
                (0..frames)
                    .map(|i| {
                        let noise = (next_u64(&mut state) >> 40) as f32 / (1u64 << 24) as f32 - 0.5;
                        let mut v = 0.15 * (i as f32 * 0.07 + ch as f32).sin() + 0.01 * noise;
                        if click && i == frames / 3 && ch == 0 {
                            v += 0.8;
                        }
                        v
                    })
                    .collect()
            })
            .collect()
    }

    fn compare_skip_with_plain(
        config: DeclickConfig,
        initial: DeclickParams,
        blocks: &[Vec<Vec<f32>>],
        resets: &[usize],
        changes: &[(usize, DeclickParams)],
    ) {
        let mut fast = Declick::new(config);
        let mut plain = Declick::new(config);
        fast.set_params(initial);
        plain.set_params(initial);
        for (bi, block) in blocks.iter().enumerate() {
            if resets.contains(&bi) {
                fast.reset();
                plain.reset();
            }
            if let Some((_, p)) = changes.iter().find(|(at, _)| *at == bi) {
                fast.set_params(*p);
                plain.set_params(*p);
            }
            let frames = block[0].len();
            let mut a = block.clone();
            let mut b = block.clone();
            let mut ia: Vec<&mut [f32]> = a.iter_mut().map(|c| &mut c[..]).collect();
            let mut ib: Vec<&mut [f32]> = b.iter_mut().map(|c| &mut c[..]).collect();
            fast.process(&mut ia, frames);
            plain.process(&mut ib, frames);
            // Whole steps: the next block is taken in and not begun. Take back the skip.
            plain.done = 0;
            for (ci, (ca, cb)) in a.iter().zip(&b).enumerate() {
                for (k, (x, y)) in ca.iter().zip(cb).enumerate() {
                    assert_eq!(x.to_bits(), y.to_bits(), "block {bi} channel {ci} sample {k}");
                }
            }
        }
    }

    #[test]
    fn silent_block_skip_matches_plain() {
        let clicks = DeclickParams { sensitivity: 0.5, mode: DeclickMode::Clicks, monitor_removed: false };
        let crackle = DeclickParams { sensitivity: 0.9, mode: DeclickMode::Crackle, monitor_removed: true };
        for &(rate, channels) in &[(48_000.0f32, 2usize), (96_000.0, 1), (8_000.0, 3), (120_000.0, 2)] {
            let n = Sizes::new(rate).hop;
            let silence = vec![vec![0.0f32; n]; channels];
            let hostile: Vec<Vec<f32>> = (0..channels)
                .map(|c| {
                    (0..n)
                        .map(|i| match (i + c) % 5 {
                            0 => f32::NAN,
                            1 => f32::INFINITY,
                            2 => -0.0,
                            3 => 1e-40,
                            _ => f32::NEG_INFINITY,
                        })
                        .collect()
                })
                .collect();
            let music = noisy_block(n, channels, 1, true);
            // Far below any audible level, and still not silence.
            let quiet: Vec<Vec<f32>> = music.iter().map(|c| c.iter().map(|v| v * 1.0e-3).collect()).collect();
            let mut one_side = vec![vec![0.0f32; n]; channels];
            one_side[channels - 1] = noisy_block(n, 1, 2, true).remove(0);
            let blocks = vec![
                silence.clone(),
                music.clone(),
                silence.clone(),
                quiet.clone(),
                quiet,
                silence.clone(),
                hostile,
                music.clone(),
                silence.clone(),
                one_side,
                silence.clone(),
                music,
            ];
            compare_skip_with_plain(
                DeclickConfig::new(rate, channels),
                clicks,
                &blocks,
                &[2, 8],
                &[(6, crackle), (9, clicks)],
            );
        }
    }

    #[test]
    fn integer_key_median_matches_total_cmp_on_magnitudes() {
        let mut state = 0x1234_5678_9abc_def0_u64;
        for len in 0..64 {
            let mut a: Vec<f32> = (0..len)
                .map(|_| {
                    state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                    f32::from_bits((state >> 32) as u32).abs()
                })
                .collect();
            let mut b = a.clone();
            assert_eq!(median(&mut a).to_bits(), median_total_cmp(&mut b).to_bits(), "len {len}");
        }
        let mut special = [
            0.0f32,
            (-0.0f32).abs(),
            f32::MIN_POSITIVE,
            f32::from_bits(1),
            f32::INFINITY,
            f32::from_bits(0x7fc0_0001),
            f32::from_bits(0x7fff_ffff),
            0.25,
            0.25,
            1.5,
        ];
        let mut plain = special;
        assert_eq!(median(&mut special).to_bits(), median_total_cmp(&mut plain).to_bits());
    }
}

