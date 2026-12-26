//! Lookahead brickwall limiter with a true-peak ceiling.
//!
//! Design (written for this crate from the general lookahead-limiter
//! construction and the standards below, not derived from any other code):
//!
//! 1. Each frame, every channel is measured by the inter-sample peak detector
//!    of `intersample.rs` (after ITU-R BS.1770-4 Annex 2): three
//!    reconstruction filters, the largest reading of the three. The largest
//!    value across channels is the frame's peak, so all channels share one
//!    gain (linked, the image does not shift).
//! 2. The gain each frame requires is `u = min(1, target / peak)`, where the
//!    target is the ceiling less a small margin (see "Margin").
//! 3. A sliding minimum of `u` over `L + 2` frames makes the requirement
//!    arrive `L` frames before the peak does.
//! 4. A moving average of `L` frames of that minimum turns the corners into
//!    linear ramps, so the gain moves smoothly (no clicks). Because every term
//!    of the average is at most the requirement of the sample being output, the
//!    smoothed gain is also at most that requirement. With a hold the window of
//!    step 3 is longer by the hold (see "Hold").
//! 5. A release stage lets the gain recover toward unity with time constant
//!    `release_ms`, and never above the smoothed value. Recovery is
//!    exponential, so the gain stays continuous.
//! 6. The audio is delayed by `L + 48` frames (the lookahead plus the
//!    detector's delay, so the gain is in place when the peak comes out) and
//!    multiplied by the gain. [`Limiter::latency_samples`] reports that delay;
//!    return it from `Plugin::latency`.
//!
//! # What the ceiling means
//!
//! The true peak of a signal with energy near the Nyquist frequency depends on
//! the filter that reconstructs it: on full-band white noise two meters that
//! differ only in filter length disagree by more than 2 dB (measured, see
//! `intersample.rs`). Until now the limiter read one short filter (16 taps
//! per phase), which read such material up to 2.6 dB lower than a long one,
//! and that was the whole of its known excess on white noise. It now holds the
//! ceiling for three filters at once: a Hann-windowed sinc of 48 samples each
//! side, the filter of [`crate::TruePeakMeter`], and the BS.1770 structure of
//! [`crate::TruePeak::new`]. `tests/true_peak_ceiling.rs` checks it with an
//! independent 16x evaluation and with `TruePeakMeter`, for white and pink
//! noise, square waves, a sweep, impulses, clipped drum hits and the fs/4
//! tone, at 44.1 to 192 kHz: the largest reading is at or below the ceiling
//! (the worst measured is 0.01 dB under it). A reconstruction filter that is
//! none of the three can still read full-band noise higher (measured there:
//! 0.14 dB over for a sinc of 24 samples each side, 0.42 dB over for one of
//! 200); material that is band-limited below about 0.45 fs reads the same on
//! all of them.
//!
//! # Margin
//!
//! A gain applied sample by sample is not the same as a gain applied to the
//! reconstructed waveform. The output samples are `g[n] x[n]`, and their
//! reconstruction between two samples weighs neighbours that carry slightly
//! different gains, so it differs from `g(t) x(t)` by an amount proportional
//! to how fast the gain moves and to how much of the signal lies near Nyquist.
//! With the detector reading the input exactly, the output of this limiter
//! measured up to 4.3 dB / L over the ceiling on full-band white noise (`L` the
//! lookahead in frames: 0.06 dB at 72 frames, 0.10 dB at 44, 0.5 dB at 8), and
//! less on everything else. So in true-peak mode the limiter aims
//! `4.5 dB / L` below the ceiling (at most 1 dB): 0.06 dB at 1.5 ms and
//! 48 kHz, 0.10 dB at 1 ms and 44.1 kHz, 0.016 dB at 1.5 ms and 192 kHz.
//! [`Limiter::margin_db`] returns the figure. A signal whose true peak lies
//! within the margin of the ceiling is turned down by up to that much.
//!
//! # Hold
//!
//! Without a hold the release starts right after each peak. On a loud bass
//! note the gain then rises and falls in every half cycle, which is
//! distortion: 2.2 % on a 50 Hz sine 6 dB over the ceiling with 100 ms of
//! release, and 0.3 % are left with a release of 1 s. A hold keeps the deepest
//! reduction until the next peak has come. It must cover half a cycle of the
//! lowest note: 10 ms down to 50 Hz, 25 ms down to 20 Hz.
//!
//! It costs level, and how much depends on the signal: measured with 100 ms of
//! release on noise, bursts and a mix of bass and drums, 0.2 to 0.8 dB more
//! reduction on average with 10 ms, 0.3 to 1.0 dB with 20 ms, and more than
//! 2 dB with 50 ms on bursts. So [`Limiter::prepare`] has none;
//! [`Limiter::prepare_with_hold`] turns it on. It changes neither the latency
//! nor the ceiling.
//!
//! All buffers are sized when the limiter is built; `process` neither allocates
//! nor panics, treats non-finite input as silence, and never leaves a
//! subnormal number in its state.

use crate::envelope::db_to_amp;
use crate::rate::effective_rate;
use crate::intersample::{self, InterSample};

const MAX_LOOKAHEAD_MS: f32 = 50.0;
const MAX_HOLD_MS: f32 = 50.0;
/// Margin under the ceiling, in dB times lookahead frames (see "Margin").
const MARGIN_DB_FRAMES: f32 = 4.5;
const MAX_MARGIN_DB: f32 = 1.0;

/// `i mod cap` for `i < 2 * cap`, without a division (the ring indices of `process`).
#[inline]
fn wrap(i: usize, cap: usize) -> usize {
    if i >= cap {
        i - cap
    } else {
        i
    }
}

/// Lookahead brickwall limiter. See the module docs.
/// `prepare` and `prepare_with_hold` allocate; `process` and the setters do not.
///
/// # Example
///
/// ```
/// use openplugin_dsp::Limiter;
///
/// let mut limiter = Limiter::prepare(48_000.0, 2, 1.5, 100.0);
/// limiter.set_ceiling_db(-1.0);
/// let mut left = vec![2.0f32; 4_800]; // +6 dBFS
/// let mut right = vec![2.0f32; 4_800];
/// limiter.process(&mut [&mut left, &mut right]);
/// let ceiling = 10f32.powf(-1.0 / 20.0);
/// assert!(left.iter().all(|s| s.abs() <= ceiling + 1e-4));
/// assert!(limiter.gain_reduction_db() > 6.0);
/// // Report limiter.latency_samples() to the host and delay the dry path by it.
/// ```
#[derive(Debug, Clone)]
pub struct Limiter {
    fs: f64,
    channels: usize,
    lookahead: usize,
    delay: usize,
    ceiling: f32,
    release_coef: f64,
    release_ms: f32,
    true_peak: bool,
    detector: InterSample,
    margin: f32,
    // Audio delay lines, channel-major, each `delay` long.
    audio: Vec<f32>,
    audio_pos: usize,
    // Sliding minimum over `window` frames (monotonic deque in a ring with room
    // for the longest window and one more).
    min_idx: Vec<u64>,
    min_val: Vec<f32>,
    min_head: usize,
    min_len: usize,
    window: usize,
    // Moving average of the minimum.
    avg_ring: Vec<f32>,
    avg_pos: usize,
    avg_sum: f64,
    avg_count: usize,
    // Frames in a row whose smoothed gain was 1 (see `at_unity`).
    ones: usize,
    // Per channel: how many of the newest inputs in its delay line are +0.0, at most
    // `delay`. The line is all +0.0 once that reaches `delay` (see `zero_block`).
    zeros: Vec<usize>,
    release_state: f64,
    n: u64,
    gain: f32,
}

impl Limiter {
    /// Build a limiter for `channels` channels (at least 1) at `sample_rate`,
    /// with `lookahead_ms` of lookahead (clamped to 0.1..=50 ms, at least one
    /// frame) and `release_ms` recovery time. Allocates; call from `prepare`.
    /// It has no hold and no room for one: see
    /// [`prepare_with_hold`](Self::prepare_with_hold).
    pub fn prepare(sample_rate: f32, channels: usize, lookahead_ms: f32, release_ms: f32) -> Self {
        Self::prepare_with_hold(sample_rate, channels, lookahead_ms, release_ms, 0.0)
    }

    /// Like [`prepare`](Self::prepare), and the deepest reduction is kept for
    /// `hold_ms` (0 to 50; a negative one or NaN counts as 0) before the
    /// release starts. That keeps bass clean: see the module docs, "Hold".
    /// `hold_ms` is also the longest hold that
    /// [`set_hold_ms`](Self::set_hold_ms) can set. Allocates; call from
    /// `prepare`.
    ///
    /// ```
    /// use openplugin_dsp::Limiter;
    ///
    /// let mut limiter = Limiter::prepare_with_hold(48_000.0, 2, 1.5, 100.0, 25.0);
    /// limiter.set_hold_ms(10.0);
    /// assert_eq!(limiter.hold_samples(), 480);
    /// limiter.set_hold_ms(40.0); // over the 25 ms it was built for
    /// assert_eq!(limiter.hold_samples(), 1_200);
    /// assert_eq!(limiter.latency_samples(), Limiter::prepare(48_000.0, 2, 1.5, 100.0).latency_samples());
    /// ```
    pub fn prepare_with_hold(sample_rate: f32, channels: usize, lookahead_ms: f32, release_ms: f32, hold_ms: f32) -> Self {
        let fs = effective_rate(sample_rate) as f64;
        let ms = if lookahead_ms.is_finite() { lookahead_ms.clamp(0.1, MAX_LOOKAHEAD_MS) } else { 1.0 };
        let lookahead = ((ms as f64 * 0.001 * fs).round() as usize).max(1);
        let delay = lookahead + intersample::DELAY;
        let channels = channels.max(1);
        let window = lookahead + 2 + Self::hold_frames(hold_ms, fs);
        let mut l = Self {
            fs,
            channels,
            lookahead,
            delay,
            ceiling: db_to_amp(-1.0),
            release_coef: 0.0,
            release_ms,
            true_peak: true,
            detector: InterSample::new(channels),
            margin: db_to_amp(-Self::margin_db_for(lookahead)),
            audio: vec![0.0; channels * delay],
            audio_pos: 0,
            min_idx: vec![0; window + 1],
            min_val: vec![1.0; window + 1],
            min_head: 0,
            min_len: 0,
            window,
            avg_ring: vec![1.0; lookahead],
            avg_pos: 0,
            avg_sum: lookahead as f64,
            avg_count: 0,
            ones: 0,
            zeros: vec![delay; channels],
            release_state: 1.0,
            n: 0,
            gain: 1.0,
        };
        l.set_release_ms(release_ms);
        l
    }

    /// A hold in frames, limited to 0..=50 ms.
    fn hold_frames(ms: f32, fs: f64) -> usize {
        let ms = if ms.is_nan() { 0.0 } else { ms.clamp(0.0, MAX_HOLD_MS) };
        (f64::from(ms) * 0.001 * fs).round() as usize
    }

    /// Decibels by which the true-peak target sits under the ceiling for a
    /// lookahead of `lookahead` frames. See the module docs ("Margin").
    fn margin_db_for(lookahead: usize) -> f32 {
        (MARGIN_DB_FRAMES / lookahead.max(1) as f32).min(MAX_MARGIN_DB)
    }

    /// The margin in dB that true-peak mode keeps under the ceiling: 4.5 dB
    /// divided by the lookahead in frames, at most 1 dB (0.06 dB at 1.5 ms and
    /// 48 kHz). See the module docs, "Margin".
    pub fn margin_db(&self) -> f32 {
        Self::margin_db_for(self.lookahead)
    }

    /// Frames of delay: the lookahead plus the 48 frames of the true-peak
    /// detector. Report this from `Plugin::latency`.
    pub fn latency_samples(&self) -> usize {
        self.delay
    }

    /// Lookahead alone, in frames.
    pub fn lookahead_samples(&self) -> usize {
        self.lookahead
    }

    /// The channel count given to `new`.
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Ceiling in dBTP (default -1.0). Takes effect with the lookahead.
    /// True-peak mode aims [`margin_db`](Self::margin_db) below it.
    pub fn set_ceiling_db(&mut self, db: f32) {
        let db = if db.is_nan() { 0.0 } else { db.clamp(-60.0, 12.0) };
        self.ceiling = db_to_amp(db);
    }

    /// Recovery time constant in milliseconds (clamped to 1 ms..=5 s).
    pub fn set_release_ms(&mut self, ms: f32) {
        let ms = if ms.is_finite() { ms.clamp(1.0, 5000.0) } else { 100.0 };
        self.release_ms = ms;
        self.release_coef = (-1.0 / (ms as f64 * 0.001 * self.fs)).exp();
    }

    /// Changes the hold while audio runs, up to the one given to
    /// [`prepare_with_hold`](Self::prepare_with_hold). A limiter built with
    /// [`prepare`](Self::prepare) has no room for a hold, so there it stays 0.
    /// The ceiling holds through the change. Does not allocate.
    pub fn set_hold_ms(&mut self, ms: f32) {
        self.window = (self.lookahead + 2 + Self::hold_frames(ms, self.fs)).min(self.min_val.len() - 1);
    }

    /// The hold in use, in frames.
    pub fn hold_samples(&self) -> usize {
        self.window - self.lookahead - 2
    }

    /// `true` (default): limit the true peak. `false`: limit the sample peak
    /// only (about a tenth of the CPU; intersample peaks may exceed the
    /// ceiling, and there is no margin). The delay is the same in both modes.
    /// The detector does not run in sample-peak mode, so after switching it
    /// on its history is empty: the true-peak ceiling holds again once 96
    /// frames have passed. Choose the mode before audio runs.
    pub fn set_true_peak(&mut self, on: bool) {
        if on && !self.true_peak {
            self.detector.reset();
        }
        self.true_peak = on;
    }

    /// Gain reduction of the last frame in dB (positive).
    pub fn gain_reduction_db(&self) -> f32 {
        -20.0 * self.gain.max(1.0e-6).log10()
    }

    /// Clears the lookahead, the detector and the gain.
    pub fn reset(&mut self) {
        self.detector.reset();
        self.audio.fill(0.0);
        self.audio_pos = 0;
        self.min_head = 0;
        self.min_len = 0;
        self.avg_ring.fill(1.0);
        self.avg_pos = 0;
        self.avg_sum = self.lookahead as f64;
        self.avg_count = 0;
        self.ones = 0;
        self.zeros.fill(self.delay);
        self.release_state = 1.0;
        self.n = 0;
        self.gain = 1.0;
    }

    /// Limit `channels` in place. Only the first `self.channels()` are
    /// processed (further ones are left untouched); a missing channel counts
    /// as silence. Frames are limited to the shortest processed channel.
    pub fn process(&mut self, channels: &mut [&mut [f32]]) {
        let nc = channels.len().min(self.channels);
        if nc == 0 {
            return;
        }
        let frames = channels[..nc].iter().map(|c| c.len()).min().unwrap_or(0);
        if frames < intersample::SMALL {
            self.process_frames(channels, nc, frames);
            return;
        }
        let mut peaks = [0.0f32; intersample::CHUNK];
        let mut gains = [0.0f32; intersample::CHUNK];
        let mut inputs = [0.0f32; intersample::CHUNK];
        let mut start = 0;
        while start < frames {
            let len = (frames - start).min(intersample::CHUNK);
            if !self.true_peak && self.zero_block(&channels[..nc], start, len) {
                for ch in channels[..nc].iter_mut() {
                    ch[start..start + len].fill(0.0);
                }
                self.unity_run(len);
                self.audio_pos = (self.audio_pos + len) % self.delay;
                start += len;
                continue;
            }
            let (peaks, gains, inputs) = (&mut peaks[..len], &mut gains[..len], &mut inputs[..len]);
            // 1. The peak of each frame: the detector's true peak, or the sample peak.
            //    `below`: no frame of the block is over the target. (Peaks are never NaN,
            //    so the largest one decides it.)
            let (target, below) = if self.true_peak {
                let target = self.ceiling * self.margin;
                peaks.fill(0.0);
                self.detector.read(&channels[..nc], start, target, peaks);
                (target, peaks.iter().fold(0.0f32, |m, &p| m.max(p)) <= target)
            } else {
                let below = self.sample_max(&channels[..nc], start, len) <= self.ceiling;
                // A block that is below the target from a unity state needs no peaks: `block_gains` takes it whole.
                if !(below && self.at_unity()) {
                    self.sample_peaks(&channels[..nc], start, peaks);
                }
                (self.ceiling, below)
            };
            // 2. to 5. The gain of each frame.
            self.block_gains(peaks, target, below, gains);
            // 6. The audio: delayed by `delay` frames and multiplied by the gains.
            self.block_audio(channels, nc, start, gains, inputs);
            start += len;
        }
    }

    /// `process` for a call of fewer than `intersample::SMALL` frames: the baseline's
    /// per-frame loop, step for step (the detector is read frame by frame, the gain
    /// steps are `gain_of`, and the audio is delayed as before), with the zero count kept.
    fn process_frames(&mut self, channels: &mut [&mut [f32]], nc: usize, frames: usize) {
        if self.true_peak {
            self.detector.begin_frames(nc);
        }
        for i in 0..frames {
            // 1-2. Measure the frame.
            let mut peak = 0.0f32;
            let target = if self.true_peak {
                for (c, ch) in channels[..nc].iter().enumerate() {
                    peak = peak.max(self.detector.push(c, ch[i]));
                }
                self.detector.advance();
                self.ceiling * self.margin
            } else {
                // The sample the true-peak detector would be reporting on: `DELAY` frames back.
                let mut at = self.audio_pos + self.lookahead;
                if at >= self.delay {
                    at -= self.delay;
                }
                for c in 0..nc {
                    peak = peak.max(self.audio[c * self.delay + at].abs());
                }
                self.ceiling
            };
            // 3. to 5. The gain of the frame.
            let g = self.gain_of(peak, target);
            // 6. Delay the audio and apply the gain.
            for (c, ch) in channels[..nc].iter_mut().enumerate() {
                let x = if ch[i].is_finite() { ch[i] } else { 0.0 };
                let slot = c * self.delay + self.audio_pos;
                let delayed = self.audio[slot];
                self.audio[slot] = x;
                ch[i] = delayed * g;
                self.zeros[c] = if x.to_bits() == 0 { (self.zeros[c] + 1).min(self.delay) } else { 0 };
            }
            self.audio_pos += 1;
            if self.audio_pos == self.delay {
                self.audio_pos = 0;
            }
        }
        if self.true_peak {
            self.detector.end_frames(nc);
        }
    }

    /// The sample peaks of the frames `start..start + peaks.len()` (at most
    /// `CHUNK`). Frame `i` reads the sample that comes out `lookahead` frames
    /// after it, which is the input of frame `i - DELAY` (a non-finite one as
    /// 0). The first `DELAY` frames of a block find those in the delay line, the
    /// others in the block's own inputs, which are not overwritten yet.
    fn sample_peaks(&self, channels: &[&mut [f32]], start: usize, peaks: &mut [f32]) {
        let len = peaks.len();
        let head = len.min(intersample::DELAY);
        let delay = self.delay;
        let mut at = self.audio_pos + self.lookahead;
        if at >= delay {
            at -= delay;
        }
        peaks.fill(0.0);
        for (c, ch) in channels.iter().enumerate() {
            let line = &self.audio[c * delay..(c + 1) * delay];
            let s1 = head.min(delay - at);
            fold_abs(&mut peaks[..s1], &line[at..at + s1]);
            fold_abs(&mut peaks[s1..head], &line[..head - s1]);
            if len > intersample::DELAY {
                fold_abs_finite(&mut peaks[intersample::DELAY..], &ch[start..start + len - intersample::DELAY]);
            }
        }
    }

    /// Whether a block of the first `nc` channels is +0.0 bit for bit, with every
    /// delay line all +0.0 (see `zeros`), from a unity state. Then the block's
    /// output is +0.0 and the unity state moves on, and nothing else changes.
    fn zero_block(&self, channels: &[&mut [f32]], start: usize, len: usize) -> bool {
        self.at_unity()
            && self.zeros[..channels.len()].iter().all(|&z| z >= self.delay)
            && channels.iter().all(|ch| ch[start..start + len].iter().fold(0u32, |a, &x| a | x.to_bits()) == 0)
    }

    /// The largest of the block's sample peaks, which `sample_peaks` gives frame by frame.
    fn sample_max(&self, channels: &[&mut [f32]], start: usize, len: usize) -> f32 {
        let head = len.min(intersample::DELAY);
        let delay = self.delay;
        let mut at = self.audio_pos + self.lookahead;
        if at >= delay {
            at -= delay;
        }
        let mut top = 0.0f32;
        for (c, ch) in channels.iter().enumerate() {
            let line = &self.audio[c * delay..(c + 1) * delay];
            let s1 = head.min(delay - at);
            top = line[at..at + s1].iter().fold(top, |m, &x| m.max(x.abs()));
            top = line[..head - s1].iter().fold(top, |m, &x| m.max(x.abs()));
            if len > intersample::DELAY {
                top = ch[start..start + len - intersample::DELAY].iter().fold(top, |m, &x| m.max(if x.is_finite() { x.abs() } else { 0.0 }));
            }
        }
        top
    }

    /// The gains of a block's frames (steps 2 to 5 of the module docs). A run of
    /// frames at unity gain in a unity state (see `at_unity`) is taken in bulk.
    /// `below`: no peak of the block is over `target`, so the whole block is one run.
    fn block_gains(&mut self, peaks: &[f32], target: f32, below: bool, gains: &mut [f32]) {
        let len = peaks.len();
        let mut k = 0;
        while k < len {
            if self.at_unity() {
                let run = if below { len - k } else { peaks[k..].iter().position(|&p| over(p, target)).unwrap_or(len - k) };
                if run > 0 {
                    gains[k..k + run].fill(1.0);
                    self.unity_run(run);
                    k += run;
                    continue;
                }
            }
            gains[k] = self.gain_of(peaks[k], target);
            k += 1;
        }
    }

    /// The gain of one frame from its peak (steps 2 to 5 of the module docs).
    /// The frame's index is `self.n`, which advances.
    #[inline(always)]
    fn gain_of(&mut self, peak: f32, target: f32) -> f32 {
        // 2. The gain the frame requires. A reading that overflowed to infinity gives gain 0.
        let u = if peak <= target {
            1.0
        } else if peak.is_finite() {
            target / peak
        } else {
            0.0
        };

        // 3. Sliding minimum over `window` frames.
        let cap = self.min_val.len();
        while self.min_len > 0 {
            let back = wrap(self.min_head + self.min_len - 1, cap);
            if self.min_val[back] >= u {
                self.min_len -= 1;
            } else {
                break;
            }
        }
        let tail = wrap(self.min_head + self.min_len, cap);
        self.min_idx[tail] = self.n;
        self.min_val[tail] = u;
        self.min_len += 1;
        while self.min_len > 0 && self.min_idx[self.min_head] + self.window as u64 <= self.n {
            self.min_head = wrap(self.min_head + 1, cap);
            self.min_len -= 1;
        }
        let m = self.min_val[self.min_head];
        self.ones = if m == 1.0 { self.ones + 1 } else { 0 };

        // 4. Moving average of the minimum, exact running sum with a
        //    periodic full recomputation so rounding cannot accumulate.
        let old = self.avg_ring[self.avg_pos];
        self.avg_ring[self.avg_pos] = m;
        self.avg_pos += 1;
        if self.avg_pos == self.lookahead {
            self.avg_pos = 0;
        }
        self.avg_sum += m as f64 - old as f64;
        self.avg_count += 1;
        if self.avg_count >= self.lookahead {
            self.avg_count = 0;
            self.avg_sum = self.avg_ring.iter().map(|&v| v as f64).sum();
        }
        let smooth = (self.avg_sum / self.lookahead as f64).min(1.0);

        // 5. Release: recover toward unity, never above the smoothed gain.
        let recovered = self.release_state + (1.0 - self.release_state) * (1.0 - self.release_coef);
        self.release_state = recovered.min(smooth);
        if self.release_state > 1.0 - 1.0e-12 {
            self.release_state = 1.0;
        }
        let g = self.release_state as f32;
        self.gain = g;
        self.n += 1;
        g
    }

    /// Whether the frames from here on stay at unity gain while their peaks are
    /// under the target: the last `lookahead` gains were 1, so the average is all
    /// ones with an exact sum; the release has finished; and the sliding minimum
    /// holds only its last entry, at 1. Then `unity_run` may take them in bulk.
    fn at_unity(&self) -> bool {
        self.ones >= self.lookahead && self.release_state == 1.0 && self.avg_sum == self.lookahead as f64
    }

    /// The state after `run` frames at unity gain from a unity state (see
    /// `at_unity`): what `gain_of` leaves behind after each of them.
    fn unity_run(&mut self, run: usize) {
        self.n += run as u64;
        // The minimum's one entry is the last of these frames, at 1; the average stays all ones.
        self.min_idx[self.min_head] = self.n - 1;
        self.min_val[self.min_head] = 1.0;
        self.min_len = 1;
        self.avg_pos = (self.avg_pos + run) % self.lookahead;
        self.avg_count = (self.avg_count + run) % self.lookahead;
        self.ones += run;
        self.gain = 1.0;
    }

    /// The audio of the block's frames (as many as `gains`) of the first `nc`
    /// channels: each output is the frame `delay` before it, times its gain, and
    /// the inputs (a non-finite one as 0) take their place in the delay line. The
    /// same as doing it one frame at a time. `inputs` is scratch of the block's length.
    fn block_audio(&mut self, channels: &mut [&mut [f32]], nc: usize, start: usize, gains: &[f32], inputs: &mut [f32]) {
        let len = gains.len();
        let delay = self.delay;
        let pos = self.audio_pos;
        // The first `m` frames take the delay line from `pos` on (wrapping once);
        // the later ones take the inputs of this block, `delay` frames before them.
        let m = len.min(delay);
        let s1 = m.min(delay - pos);
        // The line keeps the last `m` inputs, at their frames' positions.
        let base = len - m;
        let p0 = (pos + base) % delay;
        let t1 = m.min(delay - p0);
        for (c, ch) in channels[..nc].iter_mut().enumerate() {
            let frames = &mut ch[start..start + len];
            for (d, &x) in inputs.iter_mut().zip(frames.iter()) {
                *d = if x.is_finite() { x } else { 0.0 };
            }
            let line = &mut self.audio[c * delay..(c + 1) * delay];
            for ((o, &g), &d) in frames[..s1].iter_mut().zip(&gains[..s1]).zip(&line[pos..pos + s1]) {
                *o = d * g;
            }
            for ((o, &g), &d) in frames[s1..m].iter_mut().zip(&gains[s1..m]).zip(&line[..m - s1]) {
                *o = d * g;
            }
            for ((o, &g), &x) in frames[m..].iter_mut().zip(&gains[m..]).zip(&inputs[..len - m]) {
                *o = x * g;
            }
            line[p0..p0 + t1].copy_from_slice(&inputs[base..base + t1]);
            line[..m - t1].copy_from_slice(&inputs[base + t1..len]);
            // The newest +0.0 inputs of the line (see `zeros`).
            self.zeros[c] = if inputs[..len].iter().fold(0u32, |a, &x| a | x.to_bits()) == 0 {
                (self.zeros[c] + len).min(delay)
            } else {
                inputs[..len].iter().rev().take_while(|x| x.to_bits() == 0).count().min(delay)
            };
        }
        self.audio_pos = (pos + len) % delay;
    }
}

/// Whether a peak is not at most `target` (a NaN counts as not at most).
fn over(p: f32, target: f32) -> bool {
    (p > target) | p.is_nan()
}

/// `peaks[k]` becomes the larger of itself and `|src[k]|`.
fn fold_abs(peaks: &mut [f32], src: &[f32]) {
    for (p, &x) in peaks.iter_mut().zip(src) {
        *p = (*p).max(x.abs());
    }
}

/// As `fold_abs`, for raw input: a non-finite sample counts as 0.
fn fold_abs_finite(peaks: &mut [f32], src: &[f32]) {
    for (p, &x) in peaks.iter_mut().zip(src) {
        *p = (*p).max(if x.is_finite() { x.abs() } else { 0.0 });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two channels of `len` frames from frame `start`: quiet noise, loud
    /// bursts, silence (negative zeros too), tiny values and non-finite samples,
    /// the level changing every 250 frames.
    fn frames(seed: u64, start: usize, len: usize) -> Vec<Vec<f32>> {
        (0..2)
            .map(|c| {
                (start..start + len)
                    .map(|i| {
                        let s = (i as u64 * 2654435761 + seed * 40503 + c as u64 * 977).wrapping_mul(6364136223846793005);
                        let u = ((s >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0;
                        let seg = (i / 250) % 6;
                        let level = [0.0f32, 0.03, 0.3, 1.2, 1.0e-35, 0.0][seg];
                        match i % 401 {
                            7 => f32::NAN,
                            200 => f32::NEG_INFINITY,
                            _ => match seg {
                                0 => 0.0,
                                5 => {
                                    if u < 0.0 {
                                        -0.0
                                    } else {
                                        0.0
                                    }
                                }
                                _ => u * level,
                            },
                        }
                    })
                    .collect()
            })
            .collect()
    }

    impl Limiter {
        /// The plain version, one frame at a time: the peak of each frame, its
        /// gain, then its audio. `process` must match it bit for bit.
        fn process_reference(&mut self, channels: &mut [&mut [f32]]) {
            let nc = channels.len().min(self.channels);
            if nc == 0 {
                return;
            }
            let frames = channels[..nc].iter().map(|c| c.len()).min().unwrap_or(0);
            let delay = self.delay;
            let true_target = self.ceiling * self.margin;
            let mut peaks = [0.0f32; intersample::CHUNK];
            let mut start = 0;
            while start < frames {
                let len = (frames - start).min(intersample::CHUNK);
                let block = &mut peaks[..len];
                block.fill(0.0);
                if self.true_peak {
                    self.detector.read(&channels[..nc], start, true_target, block);
                }
                for (k, &detected) in block.iter().enumerate() {
                    let i = start + k;
                    let (peak, target) = if self.true_peak {
                        (detected, true_target)
                    } else {
                        let mut at = self.audio_pos + self.lookahead;
                        if at >= delay {
                            at -= delay;
                        }
                        let mut peak = 0.0f32;
                        for c in 0..nc {
                            peak = peak.max(self.audio[c * delay + at].abs());
                        }
                        (peak, self.ceiling)
                    };
                    let g = self.gain_of(peak, target);
                    for (c, ch) in channels[..nc].iter_mut().enumerate() {
                        let x = if ch[i].is_finite() { ch[i] } else { 0.0 };
                        let slot = c * delay + self.audio_pos;
                        let delayed = self.audio[slot];
                        self.audio[slot] = x;
                        ch[i] = delayed * g;
                    }
                    self.audio_pos += 1;
                    if self.audio_pos == delay {
                        self.audio_pos = 0;
                    }
                }
                start += len;
            }
        }
    }

    /// `process` matches `process_reference` bit for bit: both modes, several
    /// lookaheads and holds, blocks of every size (around the detector's block
    /// and the delay), resets, changing ceilings and releases.
    #[test]
    fn process_matches_the_plain_frames_bit_for_bit() {
        for true_peak in [false, true] {
            for (lookahead, hold) in [(1.0f32, 0.0f32), (1.5, 10.0), (5.0, 3.0), (0.1, 0.0), (50.0, 50.0)] {
                let mut fast = Limiter::prepare_with_hold(48_000.0, 2, lookahead, 40.0, hold);
                fast.set_true_peak(true_peak);
                let mut plain = fast.clone();
                let (mut at, lens) = (0usize, [1usize, 2, 15, 16, 63, 64, 65, 1000, 4096, 37, 300, 7]);
                for round in 0..60 {
                    let len = lens[round % lens.len()];
                    if round % 9 == 4 {
                        fast.reset();
                        plain.reset();
                    }
                    let ceiling = [-1.0f32, -12.0, 0.0, -24.0][round % 4];
                    let release = [40.0f32, 5.0, 300.0][round % 3];
                    for l in [&mut fast, &mut plain] {
                        l.set_ceiling_db(ceiling);
                        l.set_release_ms(release);
                    }
                    let mut a = frames(round as u64, at, len);
                    let mut b = a.clone();
                    let mut fa: Vec<&mut [f32]> = a.iter_mut().map(|v| v.as_mut_slice()).collect();
                    let mut pb: Vec<&mut [f32]> = b.iter_mut().map(|v| v.as_mut_slice()).collect();
                    fast.process(&mut fa);
                    plain.process_reference(&mut pb);
                    for (x, y) in a.iter().flatten().zip(b.iter().flatten()) {
                        assert_eq!(x.to_bits(), y.to_bits(), "true peak {true_peak}, lookahead {lookahead}, block {round} at frame {at}");
                    }
                    at += len;
                }
            }
        }
    }

    /// Runs of exact +0.0 (the zero path of `process`), of -0.0 and NaN, and
    /// bursts between them, match the plain frames bit for bit.
    #[test]
    fn zero_runs_match_the_plain_frames_bit_for_bit() {
        for (lookahead, true_peak) in [(0.1f32, false), (1.0, false), (5.0, false), (50.0, false), (1.0, true)] {
            // A 1 ms release gets back to unity between the bursts, so the zero path runs again after them.
            let mut fast = Limiter::prepare(48_000.0, 2, lookahead, 1.0);
            fast.set_true_peak(true_peak);
            let mut plain = fast.clone();
            let (mut at, lens) = (0usize, [4000usize, 333, 64, 2500]);
            for round in 0..12 {
                let len = lens[round % lens.len()];
                let mut a: Vec<Vec<f32>> = (0..2)
                    .map(|c| {
                        (at..at + len)
                            .map(|t| match (t / 700) % 4 {
                                0 => 0.0,
                                1 => 1.5 * (0.05 * t as f32 + c as f32).sin(),
                                2 => match t % 500 {
                                    3 => f32::NAN,
                                    _ if t % 211 == 5 => -0.0,
                                    _ => 0.0,
                                },
                                _ => 1.0e-38,
                            })
                            .collect()
                    })
                    .collect();
                let mut b = a.clone();
                let mut fa: Vec<&mut [f32]> = a.iter_mut().map(|v| v.as_mut_slice()).collect();
                let mut pb: Vec<&mut [f32]> = b.iter_mut().map(|v| v.as_mut_slice()).collect();
                fast.process(&mut fa);
                plain.process_reference(&mut pb);
                for (x, y) in a.iter().flatten().zip(b.iter().flatten()) {
                    assert_eq!(x.to_bits(), y.to_bits(), "lookahead {lookahead}, true peak {true_peak}, block {round} at frame {at}");
                }
                at += len;
            }
        }
    }
}
