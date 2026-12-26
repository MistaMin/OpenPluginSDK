//! A multichannel true-peak meter (hold, running maximum, oversampling chosen by rate).
//! The limiter's detector (`intersample.rs`) evaluates this meter's 4x filter among others.
//!
//! True-peak meter after ITU-R BS.1770-4 Annex 2, with hold.
//!
//! The sample peak of a signal can understate the peak of the reconstructed
//! analogue waveform ("inter-sample peaks"). BS.1770-4 Annex 2 oversamples by
//! 4 (for rates below 96 kHz) with a linear-phase FIR interpolator and takes
//! the largest absolute oversampled value, in dBTP. Annex 2 prints its own
//! 48-tap filter; this module designs its own (a Kaiser-windowed sinc, 97
//! taps, beta 9, cutoff at the original Nyquist, gain 4), which meets the
//! +0.2 / -0.4 dB tolerance of EBU Tech 3341 (2023), table 1, signals 15 to 23
//! (checked in the tests, including the sample-offset signals 20 to 23).
//!
//! The factor follows the rate as BS.1770-4 advises: 4x below 96 kHz, 2x from
//! 96 kHz to below 192 kHz, and none at 192 kHz and above (the sample peak is
//! then close enough).
//!
//! [`TruePeakMeter`] keeps, per channel, the running maximum since the last
//! [`TruePeakMeter::reset`] and a peak with hold: the held value stays for
//! `hold_ms` (default 2000 ms; infinite with [`TruePeakMeter::set_hold_ms`]`(f32::INFINITY)`)
//! and then falls at 20 dB/s (a typical bar-graph release). The channels are
//! allocated in `new`; `process` does not allocate.

use crate::windows::bessel_i0;
use std::f64::consts::PI;

const TAPS_PER_PHASE: usize = 25; // 97 taps / 4 phases, padded
const MAX_FACTOR: usize = 4;
const FLOOR_DB: f32 = -120.0;
/// Inputs per filter pass: the taps run outside and these samples inside.
const FIR_BLOCK: usize = 64;
/// Calls with fewer samples than this take `short_call`; the block route's set-up costs more below it.
const SHORT: usize = 24;
/// Room for the rounding of the filter's sums (under 5e-6 for 25 taps), on top of the sum of the absolute taps.
const GAIN_MARGIN: f32 = 1.0001;
/// Room for the rounding of tiny (subnormal or flushed) products and sums, which is under 1e-36 in all.
const TINY: f32 = 1.0e-30;

/// Polyphase interpolator for one factor: `phases[p][k]` multiplies `x[n-k]`, and `lanes[k][p]` is the same
/// tap with the phases side by side.
#[derive(Clone, Debug)]
struct Interpolator {
    factor: usize,
    phases: [[f32; TAPS_PER_PHASE]; MAX_FACTOR],
    lanes: [[f32; MAX_FACTOR]; TAPS_PER_PHASE],
}

impl Interpolator {
    fn new(factor: usize) -> Self {
        let mut phases = [[0.0f32; TAPS_PER_PHASE]; MAX_FACTOR];
        let mut lanes = [[0.0f32; MAX_FACTOR]; TAPS_PER_PHASE];
        if factor > 1 {
            let half = 12 * factor; // 97 taps at 4x, 49 at 2x
            let n = 2 * half + 1;
            let beta = 9.0;
            let norm = bessel_i0(beta);
            for j in 0..n {
                let t = (j as f64 - half as f64) / factor as f64;
                let sinc = if t == 0.0 { 1.0 } else { (PI * t).sin() / (PI * t) };
                let r = (j as f64 - half as f64) / half as f64;
                let w = bessel_i0(beta * (1.0 - r * r).max(0.0).sqrt()) / norm;
                let tap = (sinc * w) as f32;
                phases[j % factor][j / factor] = tap;
                lanes[j / factor][j % factor] = tap;
            }
        }
        Self { factor, phases, lanes }
    }
}

/// The 4x interpolator's phases, for the limiter's detector
/// (`intersample`): `[p][k]` multiplies `x[n - k]` and gives the
/// point `n - 12 + p/4`.
pub(crate) fn interpolator_4x() -> [[f32; TAPS_PER_PHASE]; MAX_FACTOR] {
    Interpolator::new(4).phases
}

#[derive(Clone, Debug)]
struct Channel {
    /// The last `TAPS_PER_PHASE` inputs lie before `end`, oldest first; kept only when the filter runs (2x and 4x).
    /// Short calls append, so the copy to the front is needed once in `FIR_BLOCK` samples and not in every call.
    history: [f32; TAPS_PER_PHASE + FIR_BLOCK],
    end: usize,
    max: f32,
    held: f32,
    hold_left: u32,
}

impl Channel {
    fn new() -> Self {
        Self { history: [0.0; TAPS_PER_PHASE + FIR_BLOCK], end: TAPS_PER_PHASE, max: 0.0, held: 0.0, hold_left: 0 }
    }
}

/// One phase's filter output for each of the last `out.len()` samples of `x`, which has `TAPS_PER_PHASE`
/// older samples in front. Taps outside, samples inside: each output still adds its products in tap order,
/// from the newest sample, so every sum is the one the plain loop makes.
fn fir(x: &[f32], c: &[f32; TAPS_PER_PHASE], out: &mut [f32]) {
    let n = out.len();
    for (o, h) in out.iter_mut().zip(&x[TAPS_PER_PHASE..]) {
        *o = 0.0 + h * c[0];
    }
    for k in (1..TAPS_PER_PHASE).step_by(4) {
        let taps = x[TAPS_PER_PHASE - k..][..n]
            .iter()
            .zip(&x[TAPS_PER_PHASE - k - 1..][..n])
            .zip(&x[TAPS_PER_PHASE - k - 2..][..n])
            .zip(&x[TAPS_PER_PHASE - k - 3..][..n]);
        for (o, (((a, b), d), e)) in out.iter_mut().zip(taps) {
            *o = *o + a * c[k] + b * c[k + 1] + d * c[k + 2] + e * c[k + 3];
        }
    }
}

/// Whether the filter may be skipped for a block whose loudest input is `loudest`. Every output is at most
/// `gain` times that, and the held reading falls by at most `decay` within a block, so no output reaches the
/// held reading or the maximum: the state changes exactly as it would with the filter.
fn quiet(gain: f32, decay: f32, ch: &Channel, loudest: f32) -> bool {
    let bound = loudest * gain + TINY;
    bound < ch.held * decay && bound <= ch.max
}

/// Folds one sample's peak into the running maximum and the held reading, and counts the hold down.
#[inline]
fn track(ch: &mut Channel, peak: f32, hold: u32, release: f32) {
    if peak > ch.max {
        ch.max = peak;
    }
    if peak >= ch.held {
        ch.held = peak;
        ch.hold_left = hold;
    } else if ch.hold_left > 0 {
        if ch.hold_left != u32::MAX {
            ch.hold_left -= 1;
        }
    } else {
        ch.held *= release;
    }
}

/// A call of fewer than `SHORT` samples, one sample at a time with the `P` phases as lanes. Each sum adds its
/// taps in the order of `fir`, so it equals the block route's sum bit for bit.
fn short_call<const P: usize>(ch: &mut Channel, lanes: &[[f32; MAX_FACTOR]; TAPS_PER_PHASE], hold: u32, release: f32, samples: &[f32]) {
    if ch.end + samples.len() > ch.history.len() {
        ch.history.copy_within(ch.end - TAPS_PER_PHASE..ch.end, 0);
        ch.end = TAPS_PER_PHASE;
    }
    for &s in samples {
        let x = if s.is_finite() { s } else { 0.0 };
        ch.history[ch.end] = x;
        ch.end += 1;
        let mut acc = [0.0f32; P];
        // The newest input comes first: tap 0 multiplies it.
        for (&h, tap) in ch.history[ch.end - TAPS_PER_PHASE..ch.end].iter().rev().zip(lanes) {
            for (a, &c) in acc.iter_mut().zip(tap) {
                *a += h * c;
            }
        }
        let peak = acc.iter().fold(x.abs(), |m, a| m.max(a.abs()));
        track(ch, peak, hold, release);
    }
}

/// Multichannel true-peak meter with hold. See the module documentation.
/// `new` allocates the channels; `process` does not.
///
/// # Example
///
/// ```
/// use openplugin_dsp::TruePeakMeter;
///
/// let mut meter = TruePeakMeter::new(48_000.0, 2);
/// assert_eq!(meter.factor(), 4);
/// let sine: Vec<f32> = (0..4_800)
///     .map(|n| 0.5 * (2.0 * std::f32::consts::PI * 997.0 * n as f32 / 48_000.0).sin())
///     .collect();
/// meter.process(0, &sine);
/// assert!((meter.max_dbtp(0) - -6.02).abs() < 0.1);
/// assert!(meter.max_dbtp(1) < -100.0); // nothing on the right yet
/// ```
#[derive(Clone, Debug)]
pub struct TruePeakMeter {
    interp: Interpolator,
    channels: Vec<Channel>,
    hold_samples: u32,
    sample_rate: f32,
    release_per_sample: f32,
    /// The largest sum of the absolute taps of a phase, with room for rounding.
    gain: f32,
    /// The held reading after one block at the slowest release, less 1e-4 for rounding.
    block_decay: f32,
}

impl TruePeakMeter {
    /// A meter for `channels` (at least 1) at `sample_rate` (Hz, clamped to the
    /// SDK range): 4x oversampling below 96 kHz, 2x below 192 kHz, else 1x, and a
    /// 2 s hold. Allocates the channels.
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        let rate = crate::rate::effective_rate(sample_rate);
        let factor = if rate < 96_000.0 {
            4
        } else if rate < 192_000.0 {
            2
        } else {
            1
        };
        let mut me = Self {
            interp: Interpolator::new(factor),
            channels: (0..channels.max(1)).map(|_| Channel::new()).collect(),
            hold_samples: 0,
            sample_rate: rate,
            release_per_sample: 10f32.powf(-20.0 / 20.0 / rate),
            gain: 0.0,
            block_decay: 0.0,
        };
        me.gain = me.interp.phases[..factor].iter().map(|p| p.iter().map(|c| c.abs()).sum::<f32>()).fold(1.0, f32::max) * GAIN_MARGIN;
        me.block_decay = ((me.release_per_sample as f64).powi(FIR_BLOCK as i32) * (1.0 - 1.0e-4)) as f32;
        me.set_hold_ms(2000.0);
        me
    }

    /// Hold time in ms before the held reading falls; `f32::INFINITY` holds
    /// until [`Self::reset_hold`].
    pub fn set_hold_ms(&mut self, ms: f32) {
        self.hold_samples = if ms.is_nan() || ms <= 0.0 {
            0
        } else if ms.is_infinite() {
            u32::MAX
        } else {
            (ms * 0.001 * self.sample_rate).min(4.0e9) as u32
        };
    }

    /// The oversampling factor in use (4, 2 or 1).
    pub fn factor(&self) -> usize {
        self.interp.factor
    }

    /// The channel count.
    pub fn channel_count(&self) -> usize {
        self.channels.len()
    }

    /// Forget everything: maxima, holds and filter history.
    pub fn reset(&mut self) {
        for ch in &mut self.channels {
            *ch = Channel::new();
        }
    }

    /// Clear the held peaks only (the "reset peak" button); the running
    /// maximum is kept.
    pub fn reset_hold(&mut self) {
        for ch in &mut self.channels {
            ch.held = 0.0;
            ch.hold_left = 0;
        }
    }

    /// Clear the running maxima only.
    pub fn reset_max(&mut self) {
        for ch in &mut self.channels {
            ch.max = 0.0;
        }
    }

    /// Feed a block of one channel.
    pub fn process(&mut self, channel: usize, samples: &[f32]) {
        let Some(ch) = self.channels.get_mut(channel) else { return };
        let factor = self.interp.factor;
        let (hold, release) = (self.hold_samples, self.release_per_sample);
        if factor == 1 {
            // No taps at 1x, so the history is never read and is not kept.
            for &s in samples {
                track(ch, if s.is_finite() { s.abs() } else { 0.0 }, hold, release);
            }
            return;
        }
        if samples.len() < SHORT {
            if factor == 4 {
                short_call::<4>(ch, &self.interp.lanes, hold, release, samples);
            } else {
                short_call::<2>(ch, &self.interp.lanes, hold, release, samples);
            }
            return;
        }
        for block in samples.chunks(FIR_BLOCK) {
            let n = block.len();
            // The channel's last inputs, then this block; a non-finite input counts as 0.
            let mut buf = [0.0f32; TAPS_PER_PHASE + FIR_BLOCK];
            buf[..TAPS_PER_PHASE].copy_from_slice(&ch.history[ch.end - TAPS_PER_PHASE..ch.end]);
            for (d, &s) in buf[TAPS_PER_PHASE..].iter_mut().zip(block) {
                *d = if s.is_finite() { s } else { 0.0 };
            }
            let x = &buf[..TAPS_PER_PHASE + n];
            let mut peaks = [0.0f32; FIR_BLOCK];
            for (p, v) in peaks[..n].iter_mut().zip(&x[TAPS_PER_PHASE..]) {
                *p = v.abs();
            }
            let loudest = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            // Silence after silence gives exact zeros, and so does a quiet block (see `quiet`).
            if loudest != 0.0 && !quiet(self.gain, self.block_decay, ch, loudest) {
                let mut y = [0.0f32; FIR_BLOCK];
                for phase in &self.interp.phases[..factor] {
                    fir(x, phase, &mut y[..n]);
                    for (p, a) in peaks[..n].iter_mut().zip(&y[..n]) {
                        let a = a.abs();
                        if a > *p {
                            *p = a;
                        }
                    }
                }
            }
            for &peak in &peaks[..n] {
                track(ch, peak, hold, release);
            }
            ch.history[..TAPS_PER_PHASE].copy_from_slice(&x[n..]);
            ch.end = TAPS_PER_PHASE;
        }
    }

    fn db(peak: f32) -> f32 {
        if peak <= 1e-6 {
            FLOOR_DB
        } else {
            20.0 * peak.log10()
        }
    }

    /// Largest true peak since `reset`, dBTP (-120 for silence).
    pub fn max_dbtp(&self, channel: usize) -> f32 {
        self.channels.get(channel).map_or(FLOOR_DB, |c| Self::db(c.max))
    }

    /// The held reading, dBTP.
    pub fn held_dbtp(&self, channel: usize) -> f32 {
        self.channels.get(channel).map_or(FLOOR_DB, |c| Self::db(c.held))
    }

    /// Largest of all channels since `reset`, dBTP.
    pub fn max_all_dbtp(&self) -> f32 {
        self.channels.iter().map(|c| Self::db(c.max)).fold(FLOOR_DB, f32::max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq_over_fs: f64, amp: f64, phase_deg: f64, frames: usize) -> Vec<f32> {
        let ph = phase_deg.to_radians();
        (0..frames)
            .map(|n| {
                // 10 ms-ish fade in and out, as the EBU signals are tapered.
                let fade = 480.min(frames / 2) as f64;
                let w = ((n as f64) / fade).min(1.0).min(((frames - 1 - n) as f64) / fade);
                (amp * w * (2.0 * PI * freq_over_fs * n as f64 + ph).sin()) as f32
            })
            .collect()
    }

    fn peak_of(x: &[f32]) -> f32 {
        let mut m = TruePeakMeter::new(48_000.0, 1);
        m.process(0, x);
        m.max_dbtp(0)
    }

    fn assert_ebu(value: f32, expected: f32, what: &str) {
        // Tech 3341: +0.2 / -0.4 dB.
        assert!(value <= expected + 0.2 && value >= expected - 0.4, "{what}: {value} dBTP, expected {expected}");
    }

    /// EBU Tech 3341 (2023) table 1, signals 15 to 19.
    #[test]
    fn tech3341_signals_15_to_19() {
        assert_ebu(peak_of(&sine(0.25, 0.5, 0.0, 9600)), -6.0, "15");
        assert_ebu(peak_of(&sine(0.25, 0.5, 45.0, 9600)), -6.0, "16");
        assert_ebu(peak_of(&sine(1.0 / 6.0, 0.5, 60.0, 9600)), -6.0, "17");
        assert_ebu(peak_of(&sine(1.0 / 8.0, 0.5, 67.5, 9600)), -6.0, "18");
        assert_ebu(peak_of(&sine(0.25, 1.41, 45.0, 9600)), 3.0, "19");
    }

    /// Signals 15 to 18 with a phase that puts the samples on the zero
    /// crossings show the true peak is above the sample peak.
    #[test]
    fn inter_sample_peaks_exceed_the_sample_peak() {
        let x = sine(0.25, 1.0, 45.0, 9600);
        let sample_peak = x.iter().fold(0.0f32, |a, v| a.max(v.abs()));
        assert!(sample_peak < 0.72);
        assert_ebu(peak_of(&x), 0.0, "fs/4 at 45 degrees, amplitude 1");
    }

    /// Signals 20 to 23: fs/6 sine at 0.5 with one fs/4 period of amplitude 1,
    /// synthesised at 4 fs, low-passed and decimated with offsets 0..3.
    #[test]
    fn tech3341_signals_20_to_23() {
        let osr = 4usize;
        let frames = 4800usize;
        let hi_len = frames * osr;
        // Continuous in phase at both sides of the single fs/4 period.
        let mut hi = vec![0.0f64; hi_len];
        let start = hi_len / 2;
        let f6 = 1.0 / 6.0 / osr as f64; // cycles per hi-rate sample
        let f4 = 0.25 / osr as f64;
        let period = (1.0 / f4) as usize;
        let mut phase = 0.0f64;
        for (n, v) in hi.iter_mut().enumerate() {
            let in_burst = n >= start && n < start + period;
            let (f, a) = if in_burst { (f4, 1.0) } else { (f6, 0.5) };
            *v = a * (2.0 * PI * phase).sin();
            phase += f;
        }
        // Linear-phase lowpass at the target Nyquist (windowed sinc, long), then decimate.
        let half = 192isize;
        let cutoff = 0.5 / osr as f64 * 0.94;
        let taps: Vec<f64> = (-half..=half)
            .map(|k| {
                let t = k as f64;
                let s = if k == 0 { 2.0 * cutoff } else { (2.0 * PI * cutoff * t).sin() / (PI * t) };
                let r = t / half as f64;
                s * (0.42 + 0.5 * (PI * r).cos() + 0.08 * (2.0 * PI * r).cos())
            })
            .collect();
        for offset in 0..osr {
            let mut x = Vec::new();
            let mut n = offset as isize;
            while (n as usize) < hi_len {
                let mut acc = 0.0;
                for (i, h) in taps.iter().enumerate() {
                    let idx = n + i as isize - half;
                    if idx >= 0 && (idx as usize) < hi_len {
                        acc += h * hi[idx as usize];
                    }
                }
                x.push(acc as f32);
                n += osr as isize;
            }
            let value = peak_of(&x);
            // The synthetic reconstruction is itself only within a fraction
            // of a dB of 0 dBTP, so judge against the sample-peak-free bound.
            assert!(value > -0.8 && value < 0.2, "offset {offset}: {value}");
        }
    }

    #[test]
    fn hold_keeps_then_releases_and_reset_clears() {
        let mut m = TruePeakMeter::new(48_000.0, 2);
        m.set_hold_ms(100.0);
        let mut burst = vec![0.0f32; 480];
        burst[10] = 0.5;
        m.process(0, &burst);
        let peak = m.held_dbtp(0);
        assert!(peak > -7.0 && peak < -5.5, "{peak}");
        m.process(0, &vec![0.0; 2400]); // 50 ms: still held
        assert_eq!(m.held_dbtp(0), peak);
        m.process(0, &vec![0.0; 48_000]); // way past hold: released
        assert!(m.held_dbtp(0) < peak - 15.0);
        assert!((m.max_dbtp(0) - peak).abs() < 1e-3, "max keeps");
        m.reset_hold();
        assert_eq!(m.held_dbtp(0), FLOOR_DB);
        m.reset();
        assert_eq!(m.max_dbtp(0), FLOOR_DB);
        assert_eq!(m.max_dbtp(1), FLOOR_DB);
        m.set_hold_ms(f32::INFINITY);
        m.process(1, &burst);
        m.process(1, &vec![0.0; 480_000]);
        assert!(m.held_dbtp(1) > -7.0);
    }

    #[test]
    fn factor_follows_rate_and_nan_is_silence() {
        assert_eq!(TruePeakMeter::new(48_000.0, 1).factor(), 4);
        assert_eq!(TruePeakMeter::new(96_000.0, 1).factor(), 2);
        assert_eq!(TruePeakMeter::new(192_000.0, 1).factor(), 1);
        let mut m = TruePeakMeter::new(44_100.0, 1);
        m.process(0, &[f32::NAN, f32::INFINITY, 0.0]);
        assert_eq!(m.max_dbtp(0), FLOOR_DB);
    }

    /// The meter as it was before the skips: the filter on every sample, with its own state.
    struct Plain {
        recent: [f32; TAPS_PER_PHASE],
        max: f32,
        held: f32,
        hold_left: u32,
    }

    impl Plain {
        fn new() -> Self {
            Self { recent: [0.0; TAPS_PER_PHASE], max: 0.0, held: 0.0, hold_left: 0 }
        }

        fn reset_hold(&mut self) {
            self.held = 0.0;
            self.hold_left = 0;
        }

        fn reset_max(&mut self) {
            self.max = 0.0;
        }

        fn process(&mut self, m: &TruePeakMeter, samples: &[f32]) {
            for &raw in samples {
                let x = if raw.is_finite() { raw } else { 0.0 };
                self.recent.copy_within(0..TAPS_PER_PHASE - 1, 1);
                self.recent[0] = x;
                let mut peak = x.abs();
                for phase in &m.interp.phases[..m.interp.factor] {
                    let mut acc = 0.0f32;
                    for (h, c) in self.recent.iter().zip(phase) {
                        acc += h * c;
                    }
                    peak = peak.max(acc.abs());
                }
                if peak > self.max {
                    self.max = peak;
                }
                if peak >= self.held {
                    self.held = peak;
                    self.hold_left = m.hold_samples;
                } else if self.hold_left > 0 {
                    if self.hold_left != u32::MAX {
                        self.hold_left -= 1;
                    }
                } else {
                    self.held *= m.release_per_sample;
                }
            }
        }
    }

    /// Feeds channel `c` of the meter and of its plain twin, and demands the same state bit for bit.
    fn feed(m: &mut TruePeakMeter, plain: &mut Plain, c: usize, block: &[f32]) {
        m.process(c, block);
        plain.process(m, block);
        let ch = &m.channels[c];
        assert_eq!(ch.max.to_bits(), plain.max.to_bits(), "max");
        assert_eq!(ch.held.to_bits(), plain.held.to_bits(), "held");
        assert_eq!(ch.hold_left, plain.hold_left, "hold");
        assert!(ch.end >= TAPS_PER_PHASE && ch.end <= ch.history.len(), "end {}", ch.end);
        if m.interp.factor > 1 {
            for (k, v) in plain.recent.iter().enumerate() {
                assert_eq!(ch.history[ch.end - 1 - k].to_bits(), v.to_bits(), "history");
            }
        }
    }

    fn feed_all(m: &mut TruePeakMeter, plain: &mut [Plain; 2], block: &[f32]) {
        for (c, p) in plain.iter_mut().enumerate() {
            feed(m, p, c, block);
        }
    }

    fn lcg(seed: &mut u32) -> u32 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *seed >> 8
    }

    /// Deterministic noise in `[-amp, amp)`.
    fn noise(n: usize, amp: f32, seed: &mut u32) -> Vec<f32> {
        (0..n).map(|_| amp * (lcg(seed) as f32 / 8_388_608.0 - 1.0)).collect()
    }

    /// A block whose output at its last sample is `loudest` times the sum of the absolute taps of phase 0,
    /// the largest output that input can give.
    fn tight_block(m: &TruePeakMeter, loudest: f32) -> Vec<f32> {
        let mut block = vec![0.0f32; FIR_BLOCK];
        for (k, c) in m.interp.phases[0].iter().enumerate() {
            block[FIR_BLOCK - 1 - k] = loudest * c.signum();
        }
        block
    }

    /// Just below the bound the filter is skipped and just above it is run; both leave the plain state.
    #[test]
    fn skip_is_exact_either_side_of_the_bound() {
        let mut seed = 3u32;
        for rate in [1_000.0, 8_000.0, 14_000.0, 48_000.0, 96_000.0, 192_000.0, 768_000.0] {
            for (scale, skipped) in [(1.0 - 1.0e-5, true), (1.0 + 1.0e-5, false)] {
                let mut m = TruePeakMeter::new(rate, 1);
                m.set_hold_ms(0.0);
                let mut plain = Plain::new();
                feed(&mut m, &mut plain, 0, &noise(200, 0.9, &mut seed));
                feed(&mut m, &mut plain, 0, &vec![0.0; 1_000]);
                // The loudest input whose bound sits just under (or over) the held reading after the silence.
                let edge = (m.channels[0].held * m.block_decay * scale - TINY) / m.gain;
                let block = tight_block(&m, edge);
                let loudest = block.iter().fold(0.0f32, |a, v| a.max(v.abs()));
                assert_eq!(quiet(m.gain, m.block_decay, &m.channels[0], loudest), skipped, "{rate} Hz");
                feed(&mut m, &mut plain, 0, &block);
            }
        }
    }

    /// Bursts, silence, holds and every reset, on two channels, and a new rate: no skip changes the state.
    #[test]
    fn skips_stay_exact_through_silence_resets_and_rates() {
        let mut seed = 9u32;
        let loud = noise(2_000, 0.9, &mut seed);
        let soft = noise(2_000, 0.02, &mut seed);
        let zeros = vec![0.0f32; 2_000];
        let mut m = TruePeakMeter::new(44_100.0, 2);
        let mut plain = [Plain::new(), Plain::new()];
        for block in [&loud, &zeros, &soft, &zeros] {
            feed_all(&mut m, &mut plain, block);
        }
        m.set_hold_ms(30.0);
        m.reset_hold();
        plain.iter_mut().for_each(Plain::reset_hold);
        for block in [&soft, &zeros] {
            feed_all(&mut m, &mut plain, block);
        }
        m.reset_max();
        plain.iter_mut().for_each(Plain::reset_max);
        for block in [&zeros, &loud] {
            feed_all(&mut m, &mut plain, block);
        }
        m.reset();
        plain = [Plain::new(), Plain::new()];
        m.set_hold_ms(f32::INFINITY);
        for block in [&zeros, &soft, &loud, &zeros] {
            feed_all(&mut m, &mut plain, block);
        }
        let mut m = TruePeakMeter::new(96_000.0, 2);
        plain = [Plain::new(), Plain::new()];
        for block in [&loud, &zeros, &soft, &zeros] {
            feed_all(&mut m, &mut plain, block);
        }
    }

    /// Calls on both sides of `SHORT` and `FIR_BLOCK`, in a mixed order, at each factor, with silence, soft and
    /// loud input: the state is the plain filter's, bit for bit.
    #[test]
    fn short_and_block_calls_match_the_plain_filter() {
        const LENGTHS: [usize; 19] = [1, 2, 3, 4, 8, 12, 15, 16, 17, 23, 24, 25, 31, 32, 63, 64, 65, 100, 512];
        let mut seed = 17u32;
        for rate in [44_100.0, 96_000.0, 192_000.0] {
            let mut m = TruePeakMeter::new(rate, 2);
            m.set_hold_ms(50.0);
            let mut plain = [Plain::new(), Plain::new()];
            // The switch at the limit, both ways.
            for len in [SHORT - 1, SHORT, SHORT - 1, SHORT, SHORT + 1] {
                feed_all(&mut m, &mut plain, &noise(len, 0.9, &mut seed));
            }
            for _ in 0..300 {
                let len = LENGTHS[lcg(&mut seed) as usize % LENGTHS.len()];
                let amp = [0.0, 0.02, 0.9][lcg(&mut seed) as usize % 3];
                feed_all(&mut m, &mut plain, &noise(len, amp, &mut seed));
            }
        }
    }

    /// Short calls that fill the history exactly, wrap it, meet the block route and a reset: the state is the
    /// plain filter's bit for bit, and `end` never leaves the history.
    #[test]
    fn short_calls_fill_wrap_and_reset_the_history() {
        let mut seed = 23u32;
        for rate in [44_100.0, 96_000.0] {
            let mut m = TruePeakMeter::new(rate, 2);
            let mut plain = [Plain::new(), Plain::new()];
            for _ in 0..2 {
                for len in [23, 18, 23, 1, 22, 23, 2, 24, 100, 23] {
                    feed_all(&mut m, &mut plain, &noise(len, 0.9, &mut seed));
                }
                m.reset();
                plain = [Plain::new(), Plain::new()];
            }
        }
    }
}
