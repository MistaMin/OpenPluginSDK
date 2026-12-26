//! The limiter's inter-sample peak detector: three reconstruction filters,
//! read together.
//!
//! # Why three filters
//!
//! The "true peak" of a sampled signal is the peak of the waveform a
//! reconstruction filter makes of it (Recommendation ITU-R BS.1770-4 (2015),
//! Annex 2). For material with nothing near the Nyquist frequency every
//! reasonable filter gives the same answer. For material with energy close to
//! Nyquist (full-band white noise is the extreme) they do not: an interpolator
//! made of a windowed sinc passes a component at `fs/2 - d` and mirrors a part
//! of it to `fs/2 + d`, and how large that part is depends on the width of the
//! filter's transition band, that is, on its length. Between samples the two
//! parts cancel, so a short filter reads such a component low and a long one
//! reads it nearly in full. Measured on white noise (uniform, 20 000 samples),
//! interval by interval, against a Hann-windowed sinc of 48 samples each side
//! evaluated at 16 points per sample:
//!
//! | Filter | Reading against the 48-sample sinc |
//! | --- | --- |
//! | 16 taps per phase, Kaiser beta 6 (`TruePeak::precise`, the limiter's detector until now) | up to 2.6 dB low |
//! | 24 taps per phase, Kaiser beta 9 (`TruePeakMeter`) | between 2.1 dB low and 1.3 dB high |
//! | 400 taps per phase, Hann | between 0.9 dB low and 0.9 dB high |
//!
//! So no single detector bounds every meter. This one evaluates, for each
//! sample interval, three filters and returns the largest reading:
//!
//! 1. **Sharp.** A Hann-windowed sinc of 48 samples each side (96 taps per
//!    phase), seven phases between the samples, the samples themselves as the
//!    eighth. The crest between two of the 8x points is recovered by fitting a
//!    sinusoid through each local maximum and its two neighbours (three
//!    equally spaced samples `a, b, d` of a sinusoid with step angle `w`
//!    satisfy `a + d = 2 b cos w`, and its amplitude is
//!    `sqrt(b^2 + (a - d)^2 / (4 sin^2 w))`), which is exact for a sine. This
//!    stands for a long reconstruction filter (a sample-rate converter, a
//!    sharp DAC filter). Measured in this module's tests: on white noise it is
//!    at most 0.011 dB below the same kernel evaluated at 16x. (With four
//!    points per sample and the same fit it was 0.08 dB below, which is why
//!    there are eight.)
//! 2. **Meter.** The 4x interpolator of [`crate::TruePeakMeter`] (24 taps per
//!    phase, Kaiser beta 9), at its own grid points with no crest fit, so the
//!    limiter never passes what that meter would show as an over.
//! 3. **Short.** The 12 taps per phase of [`crate::TruePeak::new`], the
//!    structure of the Annex's own filter. Its pass band is not flat, so a
//!    plain sine can read up to 0.11 dB high (measured below).
//!
//! # Cost
//!
//! Written out, that is 7 x 96 + 3 x 24 + 4 x 12 = 792 multiply-adds per
//! sample and channel. All three kernels are even, and every interval's points
//! lie symmetrically about its middle, so the phases come in mirrored pairs
//! (`1/8` and `7/8`, the meter's `1/4` and `3/4`, ...) that use the same taps in
//! opposite order. With `s = x[j] + x[95 - j]` and `d = x[j] - x[95 - j]`, a
//! pair is `P + D` and `P - D`, where `P` is a sum over `s` and `D` a sum
//! over `d`, each of half the length (the folding used for any symmetric FIR
//! filter). That leaves 48 x 7 + 12 x 7 = 420 multiply-adds, done in two
//! passes ([`folded_sum`]).
//!
//! Delay: [`DELAY`] = 48 samples (the sharp filter's half length).
//!
//! # Groups and the skip
//!
//! [`InterSample::read`] takes up to [`CHUNK`] frames at a time. Each channel
//! is copied into a line of its last `N` samples followed by the frames, so
//! every window is a slice and the frames of a group of [`GROUP`] are read in
//! turn from it. A group whose windows are all quiet reads as zero: every
//! sample in them is at most `target / bound` in magnitude (see the proof on
//! [`InterSample::bound`]), so every reading is at most the target, and the
//! limiter takes each of those frames at unity gain, as the full reading would
//! also give. A test beside the code compares both paths bit for bit, and one
//! sits at the edge of the proof.

use crate::true_peak;
use crate::true_peak_meter;

/// Samples each side of the sharp interpolator, and the detector's delay: the
/// value returned for input sample `n` is the peak of the waveform between
/// samples `n - DELAY` and `n - DELAY + 1`.
pub(crate) const DELAY: usize = 48;

const N: usize = 2 * DELAY;
/// Frames per call of [`InterSample::read`].
pub(crate) const CHUNK: usize = 64;
/// Frames read together: the unit of the skip.
const GROUP: usize = 4;
const GROUPS: usize = CHUNK / GROUP;
/// Points per sample of the sharp interpolator (the sample itself and seven
/// computed phases).
const SHARP_OVER: usize = 8;
const METER_TAPS: usize = 24;
const SHORT_TAPS: usize = 12;
/// Sums per pass of [`folded_sum`]: four over the pair sums, four over the
/// pair differences.
const LANES: usize = 8;
/// A sinusoid sampled at eight or more points per original sample moves at
/// most pi/8 per point, so its crest is at most 1 / cos(pi/16) = 1.0196 times
/// the largest point. The fit is capped just above that.
const CREST_CAP: f32 = 1.025;

/// Calls of fewer frames than this go frame by frame in the limiter (`push` and
/// `advance`): the group set-up costs more than the skips save on so few frames.
pub(crate) const SMALL: usize = 16;

/// The sharp interpolator's continuous kernel: `sinc(t)` under a Hann window
/// that reaches zero at `DELAY + 1`.
fn sharp_kernel(t: f64) -> f64 {
    use std::f64::consts::PI;
    let sinc = if t == 0.0 { 1.0 } else { (PI * t).sin() / (PI * t) };
    sinc * 0.5 * (1.0 + (PI * t / (DELAY as f64 + 1.0)).cos())
}

/// Amplitude of the sinusoid through a local maximum `b` and its neighbours
/// `a` and `d` (signed, equally spaced). Returns `|b|` when the three points
/// are not one lobe.
///
/// Written without an early exit: the answer is computed for every call and
/// chosen at the end, because a branch here would depend on sums that finish
/// late, and guessing it wrong would throw away the next sample's work.
#[inline]
fn crest(a: f32, b: f32, d: f32) -> f32 {
    let m = b.abs();
    let (pa, pd) = (a.abs(), d.abs());
    let cos = (pa + pd) / (2.0 * m).max(f32::MIN_POSITIVE);
    let sin2 = 1.0 - cos * cos;
    let diff = pa - pd;
    let amp = (m * m + diff * diff / (4.0 * sin2.max(1.0e-6))).sqrt().min(m * CREST_CAP);
    let one_lobe = (a * b > 0.0) & (d * b > 0.0) & (m >= pa) & (m >= pd) & (sin2 > 1.0e-6);
    if one_lobe {
        amp
    } else {
        m
    }
}

/// One pass of the folded filters over the window `w` (even length, a multiple
/// of eight). Row `j` of `table` belongs to the pair `w[j]`, `w[len - 1 - j]`:
/// its first four entries multiply the pair's sum and its last four the pair's
/// difference. Returns the eight totals.
///
/// Four partial sums (by `j mod 4`) keep the additions from waiting on each
/// other; their order is fixed, so the result does not depend on how the
/// compiler vectorises a row.
#[inline]
#[allow(clippy::needless_range_loop)]
fn folded_sum(w: &[f32], table: &[[f32; LANES]]) -> [f32; LANES] {
    debug_assert!(w.len() == 2 * table.len() && table.len() % 4 == 0);
    let (front, back) = w.split_at(w.len() / 2);
    let mut acc = [[0.0f32; LANES]; 4];
    for ((xs, ys), rows) in front.chunks_exact(4).zip(back.rchunks_exact(4)).zip(table.chunks_exact(4)) {
        // Fixed-size views, so the inner loops have constant bounds.
        let (Ok(xs), Ok(ys), Ok(rows)) = (<&[f32; 4]>::try_from(xs), <&[f32; 4]>::try_from(ys), <&[[f32; LANES]; 4]>::try_from(rows)) else {
            continue;
        };
        for m in 0..4 {
            let (a, b) = (xs[m], ys[3 - m]);
            let (sum, diff) = (a + b, a - b);
            let v = [sum, sum, sum, sum, diff, diff, diff, diff];
            for l in 0..LANES {
                acc[m][l] += v[l] * rows[m][l];
            }
        }
    }
    let mut out = [0.0f32; LANES];
    for (l, o) in out.iter_mut().enumerate() {
        *o = (acc[0][l] + acc[2][l]) + (acc[1][l] + acc[3][l]);
    }
    out
}

/// Inter-sample peak detector for `channels` channels. See the module docs.
#[derive(Debug, Clone)]
pub(crate) struct InterSample {
    /// `DELAY` rows, one per pair of the window. For the pair sums: half the
    /// even part of the phases 1/8, 2/8, 3/8 and the phase 4/8 itself. For the
    /// pair differences: half the odd part of the first three, and zero.
    sharp: Vec<[f32; LANES]>,
    /// `METER_TAPS / 2` rows for the middle of the window. Sums: the meter's
    /// phases 1/4 (even part) and 2/4, the short filter's two phase pairs
    /// (even parts). Differences: the meter's 1/4 (odd part), zero, the short
    /// filter's two (odd parts).
    others: Vec<[f32; LANES]>,
    /// The largest reading per unit of input, the filters' L1 norm times the
    /// crest cap, with 0.1 % more.
    ///
    /// Proof that a window whose samples are all at most `t = target / bound`
    /// in magnitude reads at most `target`. A reading is a crest, at most
    /// `CREST_CAP` times the largest sharp point it is read from, or one of the
    /// meter's or the short filter's points. A point is a sum of taps times
    /// samples, so with every sample at most `t` it is at most `t` times the sum
    /// of the absolute taps (its L1 norm, the largest of which `new` takes from
    /// the same tables). The f32 sums differ from the exact ones by at most about
    /// 40 roundings, each at most 2^-24 of the sum of the absolute terms, and
    /// those sum to at most `2 t L1`. So a computed reading is below
    /// `t L1 CREST_CAP (1 + 1e-5)`, and `t L1 CREST_CAP (1 + 1e-5) / 1.001`
    /// is below `target`. `read` skips a group only when all its samples meet
    /// the bound, and `tests::window_at_the_skip_level_reads_at_most_the_target`
    /// checks it at the edge.
    bound: f32,
    /// Per channel a double ring of `2 N`, so the last `N` samples are one slice.
    ring: Vec<f32>,
    /// Per channel: `N` samples of history in ring order, then the frames read.
    line: Vec<f32>,
    /// Per channel, the sharp interpolator's last point of the previous frame
    /// (out of date while `stale` is set).
    last: Vec<f32>,
    /// Per channel: `last` is out of date, and the next group read brings it up
    /// to date from the N samples before `end`.
    stale: Vec<bool>,
    /// Per channel, the ring position after the channel's last write.
    end: Vec<usize>,
    /// Per channel, consecutive samples up to the last one read that are at most
    /// the skip level, from the start of the channel's history (zero if the
    /// channel was absent from the last call).
    quiet: Vec<usize>,
    pos: usize,
}

impl InterSample {
    pub(crate) fn new(channels: usize) -> Self {
        let channels = channels.max(1);
        // The window holds x[i - 47 ..= i + 48] for the interval that starts at
        // sample i; window index j is sample i + j - 47, and its mirror about
        // the middle of the interval is index 95 - j.
        let tap = |s: usize, j: usize| sharp_kernel(s as f64 / SHARP_OVER as f64 - (j as f64 - (DELAY as f64 - 1.0)));
        let mut sharp = vec![[0.0f32; LANES]; DELAY];
        for (j, row) in sharp.iter_mut().enumerate() {
            for s in 1..=3 {
                // Phase 8 - s uses the taps of phase s in opposite order.
                let (near, far) = (tap(s, j), tap(s, N - 1 - j));
                row[s - 1] = (0.5 * (near + far)) as f32;
                row[4 + s - 1] = (0.5 * (near - far)) as f32;
            }
            row[3] = tap(4, j) as f32;
        }
        // The middle METER_TAPS samples of the window are x[i - 11 ..= i + 12];
        // index j of them mirrors to 23 - j. The meter's phase p, tap k
        // multiplies x[i + 12 - k] and gives the point i + p/4; its phase 3
        // is its phase 1 in opposite order. The short detector's phase p, tap
        // k multiplies x[i + 6 - k]; its phases 3 and 2 are its phases 0 and
        // 1 in opposite order.
        let meter = true_peak_meter::interpolator_4x();
        let short = true_peak::standard_taps();
        let meter_tap = |p: usize, j: usize| f64::from(meter[p][METER_TAPS - 1 - j]);
        let pad = (METER_TAPS - SHORT_TAPS) / 2;
        let short_tap = |p: usize, j: usize| f64::from(short[p][SHORT_TAPS - 1 - (j - pad)]);
        let mut others = vec![[0.0f32; LANES]; METER_TAPS / 2];
        for (j, row) in others.iter_mut().enumerate() {
            let far = METER_TAPS - 1 - j;
            row[0] = (0.5 * (meter_tap(1, j) + meter_tap(1, far))) as f32;
            row[4] = (0.5 * (meter_tap(1, j) - meter_tap(1, far))) as f32;
            row[1] = meter_tap(2, j) as f32;
            if j >= pad {
                for p in 0..2 {
                    row[2 + p] = (0.5 * (short_tap(p, j) + short_tap(p, far))) as f32;
                    row[6 + p] = (0.5 * (short_tap(p, j) - short_tap(p, far))) as f32;
                }
            }
        }
        // The largest L1 norm of a point: the sample itself, the sharp phases,
        // and the meter's and the short filter's phases (the tables are wider
        // than the taps they use, which only makes the bound larger).
        let mut l1 = 1.0f64;
        for s in 1..SHARP_OVER {
            l1 = l1.max((0..N).map(|j| tap(s, j).abs()).sum::<f64>());
        }
        for phase in meter.iter().skip(1) {
            l1 = l1.max(phase.iter().map(|t| f64::from(*t).abs()).sum::<f64>());
        }
        for phase in short.iter() {
            l1 = l1.max(phase.iter().map(|t| f64::from(*t).abs()).sum::<f64>());
        }
        let bound = (l1 * f64::from(CREST_CAP) * 1.001) as f32;
        Self {
            sharp,
            others,
            bound,
            ring: vec![0.0; channels * 2 * N],
            line: vec![0.0; channels * (N + CHUNK)],
            last: vec![0.0; channels],
            stale: vec![false; channels],
            end: vec![0; channels],
            quiet: vec![0; channels],
            pos: 0,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.ring.fill(0.0);
        self.last.fill(0.0);
        self.stale.fill(false);
        self.end.fill(0);
        self.quiet.fill(0);
        self.pos = 0;
    }

    /// Reads the peaks of the frames `start..start + peaks.len()` (at most
    /// [`CHUNK`]) of the channels `chans`: `chans[c]` is channel `c`, and the
    /// channels past its length keep their state. `peaks[k]` becomes the larger
    /// of itself and the peak of frame `start + k` over the channels given, or
    /// keeps its value where the frame is skipped (see the module docs), so the
    /// caller starts from zeros. Samples that are not finite count as 0. Call
    /// with consecutive blocks, in order; `chans` must not be longer than the
    /// channel count given to `new`. Does not allocate.
    pub(crate) fn read(&mut self, chans: &[&mut [f32]], start: usize, target: f32, peaks: &mut [f32]) {
        let len = peaks.len();
        debug_assert!(len <= CHUNK && chans.len() <= self.last.len());
        let stride = N + CHUNK;
        let thr = target / self.bound;
        // Fast path: every channel is quiet over the block and has N - 1 quiet
        // samples before it, so every group is skipped and only the rings take the
        // block. The slow path below leaves the same state.
        if chans.iter().enumerate().all(|(c, ch)| self.quiet[c] + 1 >= N && all_quiet(&ch[start..start + len], thr)) {
            for (c, ch) in chans.iter().enumerate() {
                write_ring(&mut self.ring[c * 2 * N..(c + 1) * 2 * N], self.pos, &ch[start..start + len]);
                self.quiet[c] += len;
                self.stale[c] = true;
                self.end[c] = (self.pos + len) % N;
            }
            self.quiet[chans.len()..].fill(0);
            self.pos = (self.pos + len) % N;
            return;
        }
        // A group is skipped when every window it reads is quiet on every channel.
        let mut skip = [true; GROUPS];
        for (c, ch) in chans.iter().enumerate() {
            let line = &mut self.line[c * stride..(c + 1) * stride];
            let ring = &self.ring[c * 2 * N..(c + 1) * 2 * N];
            // The history: the window of the frame before `start`, in ring order.
            line[..N - self.pos].copy_from_slice(&ring[self.pos..N]);
            line[N - self.pos..N].copy_from_slice(&ring[..self.pos]);
            for (l, &x) in line[N..N + len].iter_mut().zip(&ch[start..start + len]) {
                *l = if x.is_finite() && x.abs() > 1.0e-30 { x } else { 0.0 };
            }
            // `run` counts the quiet samples up to the current one, the history included.
            let mut run = self.quiet[c];
            for (k, &x) in line[N..N + len].iter().enumerate() {
                run = if x.abs() <= thr { run + 1 } else { 0 };
                let first = k - k % GROUP;
                // A group's windows cover `N + glen - 1` samples up to its last frame.
                if k + 1 == len || k % GROUP + 1 == GROUP {
                    skip[k / GROUP] &= run >= N + (k - first);
                }
            }
            self.quiet[c] = run;
        }
        self.quiet[chans.len()..].fill(0);
        let (sharp, others) = (&self.sharp, &self.others);
        for c in 0..chans.len() {
            let line = &self.line[c * stride..(c + 1) * stride];
            let ring = &self.ring[c * 2 * N..(c + 1) * 2 * N];
            let end = self.end[c];
            let last = &mut self.last[c];
            let stale = &mut self.stale[c];
            for (g, &skipped) in skip.iter().enumerate().take(len.div_ceil(GROUP)) {
                let (k0, k1) = (g * GROUP, ((g + 1) * GROUP).min(len));
                if skipped {
                    // `last` is out of date from here on: a later group brings it up to date.
                    *stale = true;
                    continue;
                }
                if std::mem::replace(stale, false) {
                    // The window of the frame before `k0`: the ring's own window (ending at
                    // the channel's last write) before this block, else from the line.
                    let f = if k0 == 0 { folded_sum(&ring[end..end + N], sharp) } else { folded_sum(&line[k0..k0 + N], sharp) };
                    *last = f[0] - f[4];
                }
                for k in k0..k1 {
                    // Window of frame k: the N samples ending at it.
                    peaks[k] = peaks[k].max(frame_peak(&line[k + 1..k + 1 + N], last, sharp, others));
                }
            }
        }
        // The ring takes the frames, for the next call's history.
        for c in 0..chans.len() {
            let frames = &self.line[c * stride + N..c * stride + N + len];
            let ring = &mut self.ring[c * 2 * N..(c + 1) * 2 * N];
            let mut s = self.pos;
            for &v in frames {
                ring[s] = v;
                ring[s + N] = v;
                s += 1;
                if s == N {
                    s = 0;
                }
            }
            self.end[c] = s;
        }
        self.pos = (self.pos + len) % N;
    }

    /// Starts a run of frames read one by one with `push` and `advance`: brings `last`
    /// up to date where a skipped group left it stale.
    pub(crate) fn begin_frames(&mut self, channels: usize) {
        for c in 0..channels {
            if std::mem::replace(&mut self.stale[c], false) {
                let end = self.end[c];
                let f = folded_sum(&self.ring[c * 2 * N + end..c * 2 * N + end + N], &self.sharp);
                self.last[c] = f[0] - f[4];
            }
        }
    }

    /// Feeds channel `c` its sample of the current frame, as `read` does, and returns
    /// the peak of the frame. Call once per channel, then `advance`.
    pub(crate) fn push(&mut self, c: usize, x: f32) -> f32 {
        let x = if x.is_finite() && x.abs() > 1.0e-30 { x } else { 0.0 };
        let base = c * 2 * N + self.pos;
        self.ring[base] = x;
        self.ring[base + N] = x;
        frame_peak(&self.ring[base + 1..base + 1 + N], &mut self.last[c], &self.sharp, &self.others)
    }

    /// Steps to the next frame, after every channel was pushed.
    pub(crate) fn advance(&mut self) {
        self.pos = if self.pos + 1 == N { 0 } else { self.pos + 1 };
    }

    /// Ends a run of pushed frames over the first `channels` channels. No quiet run
    /// is counted across it (its count restarts at 0, which is safe), and the ends
    /// follow the ring.
    pub(crate) fn end_frames(&mut self, channels: usize) {
        for c in 0..channels {
            self.quiet[c] = 0;
            self.end[c] = self.pos;
        }
        self.quiet[channels..].fill(0);
    }

}

/// The peak of the frame whose window `w` is the N samples ending at it. `last` is
/// the sharp interpolator's last point before the frame, and this sets it to the frame's.
#[inline(always)]
fn frame_peak(w: &[f32], last: &mut f32, sharp: &[[f32; LANES]], others: &[[f32; LANES]]) -> f32 {
    // Sharp: the previous interval's last point, sample i, the seven
    // points between, sample i + 1. Every centre has both neighbours.
    let f = folded_sum(w, sharp);
    let seq = [*last, w[DELAY - 1], f[0] + f[4], f[1] + f[5], f[2] + f[6], f[3], f[2] - f[6], f[1] - f[5], f[0] - f[4], w[DELAY]];
    *last = seq[SHARP_OVER];
    // The largest point, and the crest of the lobe it sits on. (Two
    // lobes whose tops both fall inside one sample interval would need a
    // component above the sample rate, so fitting the largest is enough.)
    let mut top = 0.0f32;
    let mut at = 1;
    for (q, v) in seq.iter().enumerate().take(SHARP_OVER + 1).skip(1) {
        let m = v.abs();
        at = if m > top { q } else { at };
        top = top.max(m);
    }
    let mut peak = crest(seq[at - 1], seq[at], seq[at + 1]);
    // The meter's three points between the samples and the short filter's
    // four at the odd eighths, at their own grid points with no fit.
    let mid = folded_sum(&w[DELAY - METER_TAPS / 2..DELAY + METER_TAPS / 2], others);
    for v in [mid[0] + mid[4], mid[1], mid[0] - mid[4], mid[2] + mid[6], mid[3] + mid[7], mid[3] - mid[7], mid[2] - mid[6]] {
        peak = peak.max(v.abs());
    }
    peak
}

/// Whether no sample of `block` is loud: above `thr` in magnitude and finite
/// (a non-finite one reads as 0, and so does a tiny one, both at most `thr`).
fn all_quiet(block: &[f32], thr: f32) -> bool {
    block.iter().fold(0.0f32, |m, &x| m.max(if x.is_finite() { x.abs() } else { 0.0 })) <= thr
}

/// Writes `frames` into a channel's double ring of `2 N` at `pos`, mirrored; the
/// caller advances `pos`. Non-finite and tiny samples are written as 0, as `read` does.
fn write_ring(ring: &mut [f32], pos: usize, frames: &[f32]) {
    let (lo, hi) = ring.split_at_mut(N);
    let mut s = pos;
    let mut rest = frames;
    while !rest.is_empty() {
        let m = rest.len().min(N - s);
        let (now, later) = rest.split_at(m);
        for ((a, b), &x) in lo[s..s + m].iter_mut().zip(hi[s..s + m].iter_mut()).zip(now) {
            let v = if x.is_finite() && x.abs() > 1.0e-30 { x } else { 0.0 };
            *a = v;
            *b = v;
        }
        rest = later;
        s = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TruePeak, TruePeakMeter};
    use std::f64::consts::PI;

    /// The plain version, one frame at a time, as the detector was first
    /// written: the reference the chunked `read` must match bit for bit.
    struct Plain {
        tables: InterSample,
        ring: Vec<f32>,
        last: Vec<f32>,
        pos: usize,
    }

    impl Plain {
        fn new(channels: usize) -> Self {
            Self { tables: InterSample::new(channels), ring: vec![0.0; channels * 2 * N], last: vec![0.0; channels], pos: 0 }
        }

        fn reset(&mut self) {
            self.ring.fill(0.0);
            self.last.fill(0.0);
            self.pos = 0;
        }

        fn push(&mut self, c: usize, x: f32) -> f32 {
            let x = if x.is_finite() && x.abs() > 1.0e-30 { x } else { 0.0 };
            let base = c * 2 * N + self.pos;
            self.ring[base] = x;
            self.ring[base + N] = x;
            let w = &self.ring[base + 1..base + 1 + N];
            let f = folded_sum(w, &self.tables.sharp);
            let seq = [self.last[c], w[DELAY - 1], f[0] + f[4], f[1] + f[5], f[2] + f[6], f[3], f[2] - f[6], f[1] - f[5], f[0] - f[4], w[DELAY]];
            self.last[c] = seq[SHARP_OVER];
            let mut top = 0.0f32;
            let mut at = 1;
            for (q, v) in seq.iter().enumerate().take(SHARP_OVER + 1).skip(1) {
                let m = v.abs();
                at = if m > top { q } else { at };
                top = top.max(m);
            }
            let mut peak = crest(seq[at - 1], seq[at], seq[at + 1]);
            let g = folded_sum(&w[DELAY - METER_TAPS / 2..DELAY + METER_TAPS / 2], &self.tables.others);
            for v in [g[0] + g[4], g[1], g[0] - g[4], g[2] + g[6], g[3] + g[7], g[3] - g[7], g[2] - g[6]] {
                peak = peak.max(v.abs());
            }
            peak
        }

        /// One frame, the value of each channel given: the largest peak. Channels
        /// not given keep their rings, as in `read`.
        fn frame(&mut self, frame: &[f32]) -> f32 {
            let mut peak = 0.0f32;
            for (c, &x) in frame.iter().enumerate() {
                peak = peak.max(self.push(c, x));
            }
            self.pos = (self.pos + 1) % N;
            peak
        }
    }

    /// Readings of one channel, from `read` with no skip (a negative target).
    fn raw_readings(x: &[f32]) -> Vec<f64> {
        let mut det = InterSample::new(1);
        let mut out = Vec::with_capacity(x.len());
        for block in x.chunks(CHUNK) {
            let mut buf = block.to_vec();
            let mut peaks = vec![0.0f32; block.len()];
            det.read(&[buf.as_mut_slice()], 0, -1.0, &mut peaks);
            out.extend(peaks.iter().map(|&p| f64::from(p)));
        }
        out
    }

    /// Reading `i` describes the interval that starts at sample `i`.
    fn readings(x: &[f32]) -> Vec<f64> {
        let raw = raw_readings(x);
        (0..x.len()).map(|i| raw.get(i + DELAY).copied().unwrap_or(0.0)).collect()
    }

    fn white(n: usize) -> Vec<f32> {
        let mut s = 0x1234_5678_9abc_def1u64;
        (0..n)
            .map(|_| {
                s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                ((s >> 33) as f32 / (1u64 << 31) as f32) * 2.0 - 1.0
            })
            .collect()
    }

    /// Like `white`, with its level changed in steps: quiet stretches, loud
    /// bursts, silence, non-finite samples and tiny values.
    fn stream(n: usize, seed: u64) -> Vec<f32> {
        let mut s = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(1);
        (0..n)
            .map(|i| {
                s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let u = ((s >> 33) as f32 / (1u64 << 31) as f32) * 2.0 - 1.0;
                let level = match (i / 300) % 6 {
                    0 => 0.0,
                    1 => 0.05,
                    2 => 0.4,
                    3 => 1.0,
                    4 => 1.0e-35,
                    _ => 0.12,
                };
                match i % 997 {
                    3 => f32::NAN,
                    500 => f32::INFINITY,
                    _ => u * level,
                }
            })
            .collect()
    }

    #[test]
    fn crest_fit_is_exact_for_a_sine() {
        for step in [0.05f64, 0.2, 0.3, PI / 8.0] {
            for offset in [-0.45f64, -0.2, 0.0, 0.3, 0.49] {
                let v = |k: f64| (2.5 * ((k + offset) * step).cos()) as f32;
                let got = crest(v(-1.0), v(0.0), v(1.0));
                assert!((got - 2.5).abs() < 2.0e-4, "step {step} offset {offset}: {got}");
                let neg = crest(-v(-1.0), -v(0.0), -v(1.0));
                assert!((neg - 2.5).abs() < 2.0e-4);
            }
        }
        // Not one lobe: the centre's magnitude.
        assert_eq!(crest(-0.5, 0.6, -0.5), 0.6);
        assert_eq!(crest(0.0, 0.0, 0.0), 0.0);
        assert_eq!(crest(0.7, 0.6, 0.1), 0.6);
        // A spike is capped.
        assert!(crest(0.01, 1.0, 0.9) <= CREST_CAP);
    }

    /// On full-band white noise the reading is never more than 0.02 dB below
    /// the sharp kernel evaluated at 16x, interval by interval (an interval's
    /// reading and the next one's, as the limiter takes them).
    #[test]
    fn white_noise_reads_like_the_16x_evaluation() {
        let x = white(6000);
        let direct = |x: &[f32], over: usize| -> Vec<f64> {
            let r = DELAY as i64;
            let mut out = vec![0.0f64; x.len()];
            for i in r..(x.len() as i64 - r - 1) {
                for s in 0..over {
                    let t = s as f64 / over as f64;
                    let mut acc = 0.0;
                    for k in -r + 1..=r {
                        acc += f64::from(x[(i + k) as usize]) * sharp_kernel(t - k as f64);
                    }
                    out[i as usize] = out[i as usize].max(acc.abs());
                }
            }
            out
        };
        let want = direct(&x, 16);
        let got = readings(&x);
        let (mut under, mut over) = (0.0f64, 0.0f64);
        for i in 200..x.len() - 200 {
            if want[i] > 0.3 {
                // A waveform still rising at the end of the interval peaks at
                // the next sample, which the next reading reports.
                under = under.min(20.0 * (got[i].max(got[i + 1]) / want[i]).log10());
                over = over.max(20.0 * (got[i] / want[i].max(want[i - 1]).max(want[i + 1])).log10());
            }
        }
        eprintln!("detector against its sharp kernel at 16x on white noise: {under:+.4} dB to {over:+.4} dB");
        assert!(under > -0.02, "{under}");
        // Reading high is where the meter or the short filter reads above the
        // sharp one; that is the point of evaluating all three.
        assert!(over > 0.5, "{over}");
    }

    /// The largest reading over a signal is at least what `TruePeakMeter` and
    /// `TruePeak::new` report for it (their filters are evaluated here at the
    /// same points; only the order of the f32 additions differs).
    #[test]
    fn never_reads_below_the_crates_meters() {
        let noise = white(4000);
        let tone: Vec<f32> = (0..4000).map(|n| (0.9 * (2.0 * PI * 0.31 * n as f64 + 0.4).sin()) as f32).collect();
        for x in [noise, tone] {
            let ours = raw_readings(&x).iter().cloned().fold(0.0, f64::max);
            let mut meter = TruePeakMeter::new(48_000.0, 1);
            meter.process(0, &x[..x.len() - DELAY]);
            let meter = 10f64.powf(f64::from(meter.max_dbtp(0)) / 20.0);
            let mut tp = TruePeak::new();
            let short = x[..x.len() - DELAY].iter().fold(0.0f32, |m, v| m.max(tp.push(*v)));
            assert!(ours >= meter * (1.0 - 1.0e-5), "{ours} against the meter's {meter}");
            assert!(ours >= f64::from(short) * (1.0 - 1.0e-5), "{ours} against TruePeak::new's {short}");
        }
    }

    /// The folding relies on the meter's and the short detector's phases
    /// being each other's mirror image.
    #[test]
    fn the_borrowed_filters_are_symmetric() {
        let meter = true_peak_meter::interpolator_4x();
        for k in 0..METER_TAPS {
            assert_eq!(meter[1][k], meter[3][METER_TAPS - 1 - k]);
            assert_eq!(meter[2][k], meter[2][METER_TAPS - 1 - k]);
        }
        let short = true_peak::standard_taps();
        for k in 0..SHORT_TAPS {
            assert!((short[0][k] - short[3][SHORT_TAPS - 1 - k]).abs() < 1.0e-7);
            assert!((short[1][k] - short[2][SHORT_TAPS - 1 - k]).abs() < 1.0e-7);
        }
    }

    /// Sines from 0.01 to 0.49 fs at several phases read between 0.01 dB low
    /// and 0.12 dB high (the high side is the short filter's pass-band ripple).
    #[test]
    fn sines_read_their_amplitude() {
        let (mut under, mut over) = (0.0f64, 0.0f64);
        let mut f = 0.01f64;
        while f < 0.495 {
            for ph in 0..6 {
                let x: Vec<f32> = (0..1500).map(|n| (2.0 * PI * f * n as f64 + ph as f64 * 0.55).sin() as f32).collect();
                let best = readings(&x)[200..1200].iter().cloned().fold(0.0, f64::max);
                let d = 20.0 * best.log10();
                under = under.min(d);
                over = over.max(d);
            }
            f += 0.01;
        }
        eprintln!("sines 0.01..0.49 fs: {under:+.4} dB to {over:+.4} dB");
        assert!(under > -0.01 && over < 0.12, "{under} {over}");
    }

    #[test]
    fn an_impulse_is_reported_at_the_delay_and_hostile_input_is_safe() {
        let mut x = vec![0.0f32; 200];
        x[0] = 1.0;
        let r = raw_readings(&x);
        // The sample itself is the first point of the interval that starts at it.
        let at = r.iter().position(|&p| p >= 1.0).unwrap();
        assert_eq!(at, DELAY);
        let mut hostile = vec![f32::NAN, f32::INFINITY, -f32::INFINITY, 1.0e30, -1.0e30, 1.0e-42];
        hostile.extend(std::iter::repeat_n(0.0, 60));
        assert!(raw_readings(&hostile).iter().all(|p| !p.is_nan()));
        let mut det = InterSample::new(2);
        let mut out = [0.0f32; 4];
        let (mut a, mut b) = ([f32::NAN, 1.0, f32::INFINITY, -1.0e30], [0.0f32; 4]);
        det.read(&[&mut a[..], &mut b[..]], 0, 0.5, &mut out);
        assert!(out.iter().all(|p| !p.is_nan()));
        det.reset();
        out = [0.0; 4];
        let (mut z, mut zb) = ([0.0f32; 4], [0.0f32; 4]);
        det.read(&[&mut z[..], &mut zb[..]], 0, 0.5, &mut out);
        assert!(out.iter().all(|&p| p == 0.0));
    }

    /// The skip's edge (the proof on `bound`): samples at exactly the skip
    /// level, in the patterns that load the filters most, read at most the
    /// target, and a group that reads above it is never skipped.
    #[test]
    fn window_at_the_skip_level_reads_at_most_the_target() {
        let target = 0.8846f32;
        let bound = InterSample::new(1).bound;
        let level = target / bound;
        let patterns: [Box<dyn Fn(usize) -> f32>; 4] = [
            // Sign of the sharp kernel at the middle of the interval starting at 200.
            Box::new(move |n: usize| if sharp_kernel(0.5 - (n as f64 - 200.0)) >= 0.0 { level } else { -level }),
            // Nyquist: alternating signs.
            Box::new(move |n: usize| if n % 2 == 0 { level } else { -level }),
            // A sine at 0.49 fs.
            Box::new(move |n: usize| level * (2.0 * PI * 0.49 * n as f64 + 0.3).sin() as f32),
            // Pseudo-random signs.
            Box::new(move |n: usize| if ((n * 2654435761usize) >> 7) & 1 == 0 { level } else { -level }),
        ];
        let mut best = 0.0f64;
        for (p, pattern) in patterns.iter().enumerate() {
            let x: Vec<f32> = (0..600).map(pattern).collect();
            let peak = raw_readings(&x).iter().cloned().fold(0.0f64, f64::max);
            assert!(peak <= f64::from(target), "pattern {p}: {peak} above the target {target}");
            best = best.max(peak);
        }
        // At least one pattern comes close, so the edge was really tested.
        assert!(best > 0.5 * f64::from(target), "the patterns stay far from the target: {best}");
    }

    /// Against the plain version, over streams with quiet stretches, bursts,
    /// silence and non-finite samples, in blocks of every size, with the
    /// target and the channel count changing and a reset in the middle: a read
    /// is the plain reading, or zero where the plain reading is at most the
    /// target (a skipped group), and the skip really happens.
    #[test]
    fn read_matches_the_plain_detector_or_skips_below_the_target() {
        let total = 9000;
        let streams: Vec<Vec<f32>> = (0..2).map(|c| stream(total, 11 + c as u64)).collect();
        let targets = [0.8846f32, 0.05, 0.3, 0.9, 0.0123];
        let mut plain = Plain::new(2);
        let mut fast = InterSample::new(2);
        let (mut at, mut step, mut skipped) = (0usize, 0usize, 0usize);
        let lens = [1usize, 7, 37, CHUNK, 13, 2];
        while at < total {
            step += 1;
            let len = lens[step % lens.len()].min(total - at);
            let nc = if step % 5 == 3 { 1 } else { 2 };
            let target = targets[step % targets.len()];
            if step % 23 == 0 {
                plain.reset();
                fast.reset();
            }
            let mut bufs: Vec<Vec<f32>> = streams.iter().take(nc).map(|s| s[at..at + len].to_vec()).collect();
            let refs: Vec<&mut [f32]> = bufs.iter_mut().map(|b| b.as_mut_slice()).collect();
            let mut peaks = vec![0.0f32; len];
            fast.read(&refs, 0, target, &mut peaks);
            for (k, &p) in peaks.iter().enumerate() {
                let frame: Vec<f32> = (0..nc).map(|c| streams[c][at + k]).collect();
                let want = plain.frame(&frame);
                assert!(p == want || (p == 0.0 && want <= target), "frame {}: read {p}, plain {want}, target {target}", at + k);
                skipped += usize::from(p == 0.0 && want > 0.0);
            }
            at += len;
        }
        assert!(skipped > 50, "the skip never happened: {skipped}");
    }

    /// Quiet samples (zeros, negative zeros, a small noise, non-finite values)
    /// with a click of 1.5 at `700 + shift`, lasting 20 samples.
    fn quiet_then_click(shift: usize) -> Vec<f32> {
        (0..1400)
            .map(|i| {
                if (700 + shift..720 + shift).contains(&i) {
                    if i % 2 == 0 {
                        1.5
                    } else {
                        -1.5
                    }
                } else {
                    match i % 311 {
                        7 => f32::NAN,
                        9 => f32::NEG_INFINITY,
                        11 => -0.0,
                        _ => 0.001 * ((i % 7) as f32 - 3.0),
                    }
                }
            })
            .collect()
    }

    /// A quiet run takes the fast path (its groups are not read, and the rings
    /// take the blocks at once). A click after it, at any offset in a block, and
    /// the quiet run after the click, read exactly like the plain detector.
    #[test]
    fn a_quiet_run_then_a_click_reads_like_the_plain_detector() {
        let target = 0.8846f32;
        for offset in [0usize, 1, 5, 17, 40, 63] {
            let streams: Vec<Vec<f32>> = (0..2).map(|c| quiet_then_click(offset + 3 * c)).collect();
            let mut plain = Plain::new(2);
            let mut fast = InterSample::new(2);
            let (total, mut at, mut zeros) = (streams[0].len(), 0usize, 0usize);
            while at < total {
                let len = CHUNK.min(total - at);
                let mut bufs: Vec<Vec<f32>> = streams.iter().map(|s| s[at..at + len].to_vec()).collect();
                let refs: Vec<&mut [f32]> = bufs.iter_mut().map(|b| b.as_mut_slice()).collect();
                let mut peaks = vec![0.0f32; len];
                fast.read(&refs, 0, target, &mut peaks);
                for (k, &p) in peaks.iter().enumerate() {
                    let want = plain.frame(&[streams[0][at + k], streams[1][at + k]]);
                    assert!(p == want || (p == 0.0 && want <= target), "offset {offset}, frame {}: read {p}, plain {want}", at + k);
                    zeros += usize::from(p == 0.0);
                }
                at += len;
            }
            assert!(zeros > 500, "offset {offset}: the quiet run was not skipped ({zeros} zero readings)");
        }
    }

    /// The quiet run and the click again, read in blocks of fewer than `SMALL` frames
    /// (frame by frame) mixed with blocks of 16, 2, 9 and a whole `CHUNK`: the state
    /// the short reads leave (the run, `last`) carries on exactly.
    #[test]
    fn short_and_long_blocks_after_a_quiet_run_read_like_the_plain_detector() {
        let target = 0.8846f32;
        for offset in [0usize, 1, 5, 17, 40, 63] {
            let streams: Vec<Vec<f32>> = (0..2).map(|c| quiet_then_click(offset + 3 * c)).collect();
            let mut plain = Plain::new(2);
            let mut fast = InterSample::new(2);
            let (total, mut at, mut step, mut zeros) = (streams[0].len(), 0usize, 0usize, 0usize);
            let lens = [1usize, 3, SMALL - 1, SMALL, 2, 9, CHUNK];
            while at < total {
                step += 1;
                let len = lens[step % lens.len()].min(total - at);
                let mut bufs: Vec<Vec<f32>> = streams.iter().map(|s| s[at..at + len].to_vec()).collect();
                let refs: Vec<&mut [f32]> = bufs.iter_mut().map(|b| b.as_mut_slice()).collect();
                let mut peaks = vec![0.0f32; len];
                fast.read(&refs, 0, target, &mut peaks);
                for (k, &p) in peaks.iter().enumerate() {
                    let want = plain.frame(&[streams[0][at + k], streams[1][at + k]]);
                    assert!(p == want || (p == 0.0 && want <= target), "offset {offset}, frame {}: read {p}, plain {want}", at + k);
                    zeros += usize::from(p == 0.0);
                }
                at += len;
            }
            assert!(zeros > 100, "offset {offset}: the long blocks skipped nothing ({zeros} zero readings)");
        }
    }
}
