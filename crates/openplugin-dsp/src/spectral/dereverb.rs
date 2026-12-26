//! Dereverberation by late-reverberation suppression, on the
//! [`Stft`](crate::stft::Stft) frame of this crate. It shortens reverb tails;
//! early reflections (about the first 50 ms) pass.
//!
//! # Method
//!
//! The room is J.-D. Polack's statistical model: an impulse response of noise
//! under an exponential decay that falls 60 dB in the reverb time `T60`. The
//! power of the reverberation arriving more than `T` after a sound is then the
//! signal's power `T` earlier, decayed:
//!
//! `L(t, k) = 10^(-6 T / T60) P(t - T, k)`
//!
//! K. Lebart, J.-M. Boucher and P. N. Denbigh, "A new method based on spectral
//! subtraction for speech dereverberation", Acta Acustica 87(3), 2001.
//!
//! That takes all of `P` as reverberating, which is too much when the direct
//! sound is strong. E. A. P. Habets, S. Gannot and I. Cohen, "Late reverberant
//! spectral variance estimation based on a statistical model", IEEE Signal
//! Process. Lett. 16(9), 2009, run the reverberant power `Q` as a recursion of
//! its own, with `R` the hop and `kappa` the ratio of the reverberant to the
//! direct power of the response:
//!
//! `Q(t) = 10^(-6 R / T60) [(1 - kappa) Q(t - 1) + kappa P(t - 1)]`
//!
//! `L(t) = 10^(-6 (T - R) / T60) Q(t - T / R + 1)`
//!
//! `kappa = 1` is the first formula. Here `kappa` is fixed at 0.25: it is not
//! known for a finished recording, and `amount` scales the result.
//!
//! `P` in the estimate is the frame power smoothed over 20 ms. `amount * L`
//! then takes the place of the noise power in [`SpectralRepair`]'s spectral
//! subtraction, `g = sqrt(max(P - amount L, 0) / P)` with the present frame's
//! `P`. The gains are averaged over 9 bins, fall with a 20 ms time constant
//! (both against warble) and are kept above the floor. Phase is untouched. The
//! decision-directed SNR estimate is left off on purpose: when the "noise"
//! follows the signal, it feeds its own attenuation back and pulls held notes
//! down much further.
//!
//! # Limits
//!
//! * A held note looks like its own reverberation. A steady tone is lowered by
//!   0.6, 1.8 and 3.7 dB at `T60` of 0.5, 1 and 2 s (`amount` 1, 48 kHz).
//! * Each channel is processed on its own; the gains are not linked.
//! * One reverb time for all frequencies, set by hand or from [`suggest_t60`].
//!
//! Offline, for a render, there are also [`wpe`] (a better dereverb where it
//! can be used) and [`dereverb_strong`] (that, then this suppressor).
//!
//! Nothing allocates after `new`. Non-finite input is zeroed by the STFT;
//! non-finite parameters are ignored.

// Per-bin loops index several parallel arrays.
#![allow(clippy::needless_range_loop)]

use crate::reverb_time::{estimate_reverb_time, ReverbTimeConfig};
use crate::spectral_repair::{Core, GainRule, RepairConfig, RepairMode, RepairParams, SpectralRepair};
use crate::stft::{Complex, SpectralProcessor, StftError};
use crate::wpe::{wpe, WpeConfig, WpeError};

/// Shortest reverb time accepted, seconds.
pub const MIN_T60_S: f32 = 0.2;
/// Longest reverb time accepted, seconds.
pub const MAX_T60_S: f32 = 5.0;
/// Largest `amount`: twice the model's late power.
pub const MAX_DEREVERB_AMOUNT: f32 = 2.0;
/// Lowest gain floor, dB.
pub const MIN_FLOOR_DB: f32 = -60.0;

/// The suppressor's `amount` after WPE in [`dereverb_strong`].
pub const STRONG_AMOUNT: f32 = 0.5;

/// The band the suggested reverb time listens to, Hz.
const T60_BAND_HZ: [f32; 2] = [88.0, 11_314.0];
/// Where reverberation starts to count as late, seconds.
const LATE_DELAY_S: f32 = 0.05;
/// STFT frame length aimed at, seconds (2048 samples at 48 kHz).
const FRAME_S: f32 = 2048.0 / 48_000.0;
/// Smoothing time of the power the estimate is made from, seconds.
const SMOOTH_S: f32 = 0.02;
/// Reverberant to direct power of the response (Habets et al.).
const KAPPA: f32 = 0.25;
/// Radius in bins of the gain average.
const SMOOTH_BINS: usize = 4;
/// Time for a bin's gain to fall, ms. Rising is immediate, so onsets pass.
const RELEASE_MS: f32 = 20.0;
const TINY: f32 = 1e-20;
/// Bound on a bin's power, far above full scale, so that one wild frame cannot fill the state.
const MAX_POWER: f32 = 1e16;

/// Parameters. Out-of-range values are clamped and non-finite ones ignored by
/// [`Dereverb::set_params`].
///
/// # Example
///
/// ```
/// use openplugin_dsp::dereverb::DereverbParams;
///
/// let p = DereverbParams { t60_s: 1.6, ..DereverbParams::default() };
/// assert_eq!(p.amount, 1.0);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DereverbParams {
    /// Reverb time (60 dB decay) of the room to be shortened, `0.2..=5` seconds.
    pub t60_s: f32,
    /// How much of the estimated late reverberation is subtracted, `0..=2`;
    /// 1 is the model's estimate, 0 is identity.
    pub amount: f32,
    /// Lowest gain of any bin, `-60..=0` dB; 0 is identity.
    pub floor_db: f32,
}

impl Default for DereverbParams {
    fn default() -> Self {
        Self { t60_s: 1.0, amount: 1.0, floor_db: -18.0 }
    }
}

struct LateChannel {
    /// Smoothed power of the input, `P`.
    power: Vec<f32>,
    /// Ring of the reverberant power `Q`: `delay` frames of `bins`.
    reverb: Vec<f32>,
    /// The ring slot of the present frame.
    at: usize,
}

struct Late {
    ch: Vec<LateChannel>,
    /// `T` in frames.
    delay: usize,
    beta: f32,
    /// Decay over one hop.
    hop_decay: f32,
    /// Decay over the other `delay - 1` hops.
    rest_decay: f32,
    amount: f32,
}

impl Late {
    /// Takes in one frame and writes `amount * L` of it to `late`.
    fn estimate(&mut self, channel: usize, bins: &[Complex<f32>], late: &mut [f32]) {
        let (nb, delay) = (late.len(), self.delay);
        let Some(s) = self.ch.get_mut(channel) else { return };
        if bins.len() != nb {
            return;
        }
        let prev = (s.at + delay - 1) % delay;
        let oldest = (s.at + 1) % delay;
        if delay > 1 {
            // `at` and `prev` are never the oldest row, so the two loops write
            // and read disjoint rows and each vectorises.
            let (a, b) = (s.at * nb, prev * nb);
            let (hop_decay, rest, beta) = (self.hop_decay, self.amount * self.rest_decay, self.beta);
            let power = &mut s.power[..nb];
            let (now, before) = if a < b {
                let (x, y) = s.reverb.split_at_mut(b);
                (&mut x[a..a + nb], &y[..nb])
            } else {
                let (x, y) = s.reverb.split_at_mut(a);
                (&mut y[..nb], &x[b..b + nb])
            };
            for k in 0..nb {
                let q = hop_decay * ((1.0 - KAPPA) * before[k] + KAPPA * power[k]);
                now[k] = if q > TINY { q } else { 0.0 };
            }
            let old = &s.reverb[oldest * nb..(oldest + 1) * nb];
            let (bins, late) = (&bins[..nb], &mut late[..nb]);
            for k in 0..nb {
                late[k] = rest * old[k];
                let x = bins[k];
                let p = x.re * x.re + x.im * x.im;
                let p = if p.is_finite() { p.min(MAX_POWER) } else { 0.0 };
                let p = beta * power[k] + (1.0 - beta) * p;
                power[k] = if p > TINY { p } else { 0.0 };
            }
            s.at = (s.at + 1) % delay;
            return;
        }
        for k in 0..nb {
            let q = self.hop_decay * ((1.0 - KAPPA) * s.reverb[prev * nb + k] + KAPPA * s.power[k]);
            s.reverb[s.at * nb + k] = if q > TINY { q } else { 0.0 };
            late[k] = self.amount * self.rest_decay * s.reverb[oldest * nb + k];
            let x = bins[k];
            let p = x.re * x.re + x.im * x.im;
            let p = if p.is_finite() { p.min(MAX_POWER) } else { 0.0 };
            let p = self.beta * s.power[k] + (1.0 - self.beta) * p;
            s.power[k] = if p > TINY { p } else { 0.0 };
        }
        s.at = (s.at + 1) % delay;
    }
}

/// One frame: the estimate goes where [`SpectralRepair`] keeps its noise
/// profile, and its gain rule does the rest.
struct Frame<'a> {
    late: &'a mut Late,
    core: &'a mut Core,
}

impl SpectralProcessor for Frame<'_> {
    fn process_frame(&mut self, channel: usize, bins: &mut [Complex<f32>]) {
        if let Some(c) = self.core.ch.get_mut(channel) {
            self.late.estimate(channel, bins, &mut c.profile);
        }
        self.core.process_frame(channel, bins);
    }
}

/// Late-reverberation suppression. `new` allocates everything; processing,
/// `set_params` and `reset` do not.
///
/// # Example
///
/// ```
/// use openplugin_dsp::{Dereverb, DereverbParams};
///
/// let mut dereverb = Dereverb::new(48_000.0, 2).unwrap(); // prepare
/// dereverb.set_params(DereverbParams { t60_s: 1.2, amount: 1.0, floor_db: -18.0 });
/// let mut left = [0.0f32; 256];
/// dereverb.process_in_place(0, &mut left);
/// assert_eq!(dereverb.latency(), 2048);
/// ```
pub struct Dereverb {
    repair: SpectralRepair,
    late: Late,
    params: DereverbParams,
    hop_s: f32,
}

impl Dereverb {
    /// Prepare: allocates everything. The STFT frame is the power of two
    /// nearest 43 ms, the hop a quarter of it. The rate is kept within 8 to
    /// 768 kHz and one that is not finite and positive counts as 48 kHz; 0
    /// channels count as 1.
    pub fn new(sample_rate: f32, channels: usize) -> Result<Self, StftError> {
        let sr = if sample_rate.is_finite() && sample_rate > 0.0 {
            sample_rate.clamp(8_000.0, 768_000.0)
        } else {
            48_000.0
        };
        let frame = 1usize << (sr * FRAME_S).log2().round() as u32;
        let mut repair = SpectralRepair::new(RepairConfig::new(sr, channels, frame))?;
        let bins = repair.bins();
        let zeros = vec![0.0; bins];
        for ch in 0..repair.channels() {
            // Marks the profile as present; every frame overwrites it.
            repair.set_profile(ch, &zeros);
        }
        let hop_s = repair.hop() as f32 / sr;
        // At least a whole frame, so the delayed frame does not overlap the present one.
        let delay = ((LATE_DELAY_S / hop_s).round() as usize).max(frame / repair.hop());
        let late = Late {
            ch: (0..repair.channels())
                .map(|_| LateChannel { power: vec![0.0; bins], reverb: vec![0.0; delay * bins], at: 0 })
                .collect(),
            delay,
            beta: (-hop_s / SMOOTH_S).exp(),
            hop_decay: 0.0,
            rest_decay: 0.0,
            amount: 0.0,
        };
        let mut d = Self { repair, late, params: DereverbParams::default(), hop_s };
        d.set_params(DereverbParams::default());
        Ok(d)
    }

    /// The parameters in use (after clamping).
    pub fn params(&self) -> DereverbParams {
        self.params
    }

    /// Applies parameters: out-of-range values are clamped and non-finite ones
    /// ignored. Realtime-safe.
    pub fn set_params(&mut self, p: DereverbParams) {
        let old = self.params;
        let f = |v: f32, lo: f32, hi: f32, old: f32| if v.is_finite() { v.clamp(lo, hi) } else { old };
        let p = DereverbParams {
            t60_s: f(p.t60_s, MIN_T60_S, MAX_T60_S, old.t60_s),
            amount: f(p.amount, 0.0, MAX_DEREVERB_AMOUNT, old.amount),
            floor_db: f(p.floor_db, MIN_FLOOR_DB, 0.0, old.floor_db),
        };
        self.params = p;
        self.repair.set_params(RepairParams {
            enabled: p.amount > 0.0,
            mode: RepairMode::Reduce,
            amount_db: -p.floor_db,
            rule: GainRule::SpectralSubtraction,
            over_subtraction: 1.0,
            spectral_floor: 0.0,
            decision_directed: false,
            attack_ms: 0.0,
            release_ms: RELEASE_MS,
            freq_smooth_bins: SMOOTH_BINS,
            ..RepairParams::default()
        });
        // 60 dB of power in one reverb time.
        let decay = |seconds: f32| 10f32.powf(-6.0 * seconds / p.t60_s);
        self.late.hop_decay = decay(self.hop_s);
        self.late.rest_decay = decay((self.late.delay - 1) as f32 * self.hop_s);
        self.late.amount = p.amount;
    }

    /// Latency in samples for `Plugin::latency`: one STFT frame.
    pub fn latency(&self) -> usize {
        self.repair.latency()
    }

    /// The channel count (at least 1).
    pub fn channels(&self) -> usize {
        self.repair.channels()
    }

    /// Clear signal history, the reverberation estimate included.
    pub fn reset(&mut self) {
        self.repair.reset();
        for c in &mut self.late.ch {
            c.power.fill(0.0);
            c.reverb.fill(0.0);
            c.at = 0;
        }
    }

    /// Process `input` into `output` (same length) for one channel.
    pub fn process(&mut self, channel: usize, input: &[f32], output: &mut [f32]) {
        let channel = channel.min(self.channels() - 1);
        let mut frame = Frame { late: &mut self.late, core: &mut self.repair.core };
        self.repair.stft.process(channel, input, output, &mut frame);
    }

    /// Process a buffer in place for one channel.
    pub fn process_in_place(&mut self, channel: usize, buffer: &mut [f32]) {
        let channel = channel.min(self.channels() - 1);
        let mut frame = Frame { late: &mut self.late, core: &mut self.repair.core };
        self.repair.stft.process_in_place(channel, buffer, &mut frame);
    }
}

/// A starting value for [`DereverbParams::t60_s`], read from the free decays in
/// a stretch of the material: [`estimate_reverb_time`] over one broad band,
/// its 10th percentile, kept within the suppressor's range. `None` when the
/// stretch holds no free decay, or the rate is not within 8 to 768 kHz.
///
/// Offline: it allocates. A host runs it like learning a noise profile: take
/// 10 to 30 s in which notes stop now and then (read them from the timeline, or
/// copy them in `process` into a buffer made in `prepare`), call this on a
/// worker thread, show the value and set the parameter from it. Do not keep
/// re-estimating during playback.
///
/// It is a starting value, not a measurement, and the user must be able to
/// change it. Where notes never stop it reads the instruments' own decays and
/// comes out long; on a finished mix it reads the reverb the mix already has;
/// a long room with short pauses reads low.
pub fn suggest_t60(channels: &[&[f32]], sample_rate: f32) -> Option<f32> {
    if !(8_000.0..=768_000.0).contains(&sample_rate) {
        return None;
    }
    estimate_reverb_time(channels, sample_rate, &T60_BAND_HZ, &ReverbTimeConfig::default())
        .first()?
        .t60
        .map(|t| t.clamp(MIN_T60_S, MAX_T60_S))
}

/// The strong mode, offline: [`wpe`] with [`WpeConfig::music`] at `floor`, then
/// [`Dereverb`] with `t60_s` at [`STRONG_AMOUNT`]. Same length as the input and
/// aligned with it. For when the reverb must go: it removes more than WPE alone
/// and keeps much less of the quiet detail under it. For a render or a worker
/// thread, never `process`.
///
/// ```
/// use openplugin_dsp::{dereverb_strong, suggest_t60};
///
/// let (left, right) = (vec![0.0f32; 48_000], vec![0.0f32; 48_000]);
/// let t60 = suggest_t60(&[&left, &right], 48_000.0).unwrap_or(1.0);
/// let out = dereverb_strong(&[&left, &right], 48_000.0, 0.5, t60).unwrap();
/// assert_eq!(out[0].len(), left.len());
/// ```
pub fn dereverb_strong(
    channels: &[&[f32]],
    sample_rate: f32,
    floor: f32,
    t60_s: f32,
) -> Result<Vec<Vec<f32>>, WpeError> {
    let mut out = wpe(channels, &WpeConfig::music(sample_rate, floor))?;
    let mut tail = Dereverb::new(sample_rate, out.len()).map_err(|_| WpeError::Config)?;
    tail.set_params(DereverbParams { t60_s, amount: STRONG_AMOUNT, ..DereverbParams::default() });
    for (ch, x) in out.iter_mut().enumerate() {
        x.resize(x.len() + tail.latency(), 0.0);
        tail.process_in_place(ch, x);
        x.drain(..tail.latency());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The scalar loop the split estimate replaces, for the bit comparison.
    fn plain_estimate(late: &mut Late, channel: usize, bins: &[Complex<f32>], out: &mut [f32]) {
        let (nb, delay) = (out.len(), late.delay);
        let (hop_decay, rest_decay, beta, amount) =
            (late.hop_decay, late.rest_decay, late.beta, late.amount);
        let Some(s) = late.ch.get_mut(channel) else { return };
        if bins.len() != nb {
            return;
        }
        let prev = (s.at + delay - 1) % delay;
        let oldest = (s.at + 1) % delay;
        for k in 0..nb {
            let q = hop_decay * ((1.0 - KAPPA) * s.reverb[prev * nb + k] + KAPPA * s.power[k]);
            s.reverb[s.at * nb + k] = if q > TINY { q } else { 0.0 };
            out[k] = amount * rest_decay * s.reverb[oldest * nb + k];
            let x = bins[k];
            let p = x.re * x.re + x.im * x.im;
            let p = if p.is_finite() { p.min(MAX_POWER) } else { 0.0 };
            let p = beta * s.power[k] + (1.0 - beta) * p;
            s.power[k] = if p > TINY { p } else { 0.0 };
        }
        s.at = (s.at + 1) % delay;
    }

    fn make_late(
        nb: usize,
        delay: usize,
        hop_decay: f32,
        rest_decay: f32,
        beta: f32,
        amount: f32,
    ) -> Late {
        Late {
            ch: (0..2)
                .map(|_| LateChannel { power: vec![0.0; nb], reverb: vec![0.0; delay * nb], at: 0 })
                .collect(),
            delay,
            beta,
            hop_decay,
            rest_decay,
            amount,
        }
    }

    fn same(x: &[f32], y: &[f32]) {
        assert_eq!(x.len(), y.len());
        if let Some(i) = x.iter().zip(y).position(|(a, b)| a.to_bits() != b.to_bits()) {
            panic!("word {i}: {:#x} vs {:#x}", x[i].to_bits(), y[i].to_bits());
        }
    }

    #[test]
    fn split_estimate_matches_the_plain_loop_bits() {
        for &(nb, delay) in &[(3usize, 2usize), (5, 4), (33, 4), (1025, 12), (7, 3), (4, 1)] {
            for &(hop_decay, rest_decay, beta, amount) in &[
                (0.9f32, 0.3f32, 0.5f32, 1.0f32),
                (0.0, 0.0, 1.0, 0.0),
                (1.0, 1.0, 0.0, 2.0),
                (f32::MIN_POSITIVE, 1e-30, 0.999, 0.5),
            ] {
                let mut a = make_late(nb, delay, hop_decay, rest_decay, beta, amount);
                let mut b = make_late(nb, delay, hop_decay, rest_decay, beta, amount);
                let mut seed = 7u32;
                for frame in 0..2 * delay + 5 {
                    let mut bins = vec![Complex::new(0.0, 0.0); nb];
                    for (k, bin) in bins.iter_mut().enumerate() {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        let u = (seed >> 8) as f32 / 16_777_216.0;
                        *bin = match (frame + k) % 17 {
                            0 => Complex::new(f32::NAN, 0.0),
                            1 => Complex::new(f32::INFINITY, -f32::INFINITY),
                            2 => Complex::new(1e10, 1e10),
                            3 => Complex::new(0.0, -0.0),
                            _ => Complex::new((u - 0.5) * 2.0, (u * 0.7 - 0.3) * 2.0),
                        };
                    }
                    let mut la = vec![0.0f32; nb];
                    let mut lb = vec![0.0f32; nb];
                    a.estimate(frame % 2, &bins, &mut la);
                    plain_estimate(&mut b, frame % 2, &bins, &mut lb);
                    same(&la, &lb);
                    for ch in 0..2 {
                        same(&a.ch[ch].power, &b.ch[ch].power);
                        same(&a.ch[ch].reverb, &b.ch[ch].reverb);
                        assert_eq!(a.ch[ch].at, b.ch[ch].at);
                    }
                    if frame == delay {
                        // Reset, as Dereverb::reset clears the late state.
                        for ch in 0..2 {
                            a.ch[ch].power.fill(0.0);
                            a.ch[ch].reverb.fill(0.0);
                            a.ch[ch].at = 0;
                            b.ch[ch].power.fill(0.0);
                            b.ch[ch].reverb.fill(0.0);
                            b.ch[ch].at = 0;
                        }
                    }
                }
            }
        }
    }
}
