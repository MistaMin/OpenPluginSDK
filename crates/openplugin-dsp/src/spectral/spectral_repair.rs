//! Spectral repair: a spectral gate and noise reduction from a learned noise
//! profile, on the [`Stft`] frame of this crate.
//!
//! # Method
//!
//! Every hop the STFT hands this module one spectrum per channel. For each bin
//! `k` the module has the frame power `P = |X_k|^2` and, once learned, the
//! noise power `N_k` (the mean of `|X_k|^2` over the frames of a learn period).
//! A real gain `g_k` in `[floor, 1]` is computed, smoothed, and applied to the
//! bin. Phase is untouched.
//!
//! * **Gate** ([`RepairMode::Gate`]): `g = 1` where `P >= N * threshold`, else
//!   the floor. The threshold is set in dB above the learned noise.
//! * **Spectral subtraction** ([`GainRule::SpectralSubtraction`]): S. F. Boll,
//!   "Suppression of acoustic noise in speech using spectral subtraction",
//!   IEEE Trans. ASSP 27(2), 1979, with the over-subtraction factor `alpha`
//!   and spectral floor `beta` of M. Berouti, R. Schwartz and J. Makhoul,
//!   "Enhancement of speech corrupted by acoustic noise", ICASSP 1979:
//!   `|S|^2 = max(P - alpha N, beta N)`, so `g = sqrt(|S|^2 / P)`.
//! * **Wiener** ([`GainRule::Wiener`]): `g = xi / (1 + xi)` with the a-priori
//!   SNR `xi`.
//! * **MMSE short-time spectral amplitude** ([`GainRule::MmseStsa`]): Y.
//!   Ephraim and D. Malah, "Speech enhancement using a minimum mean-square
//!   error short-time spectral amplitude estimator", IEEE Trans. ASSP 32(6),
//!   1984, eq. 7: with `v = xi / (1 + xi) * gamma` and `gamma = P / N`,
//!   `g = (sqrt(pi) / 2) (sqrt(v) / gamma) exp(-v/2) [(1+v) I0(v/2) + v I1(v/2)]`.
//!   The exponential is folded into exponentially scaled Bessel functions
//!   (Abramowitz and Stegun 9.8.1 to 9.8.4) so large `v` does not overflow.
//! * **Log-spectral amplitude** ([`GainRule::LogSpectralAmplitude`]): Y.
//!   Ephraim and D. Malah, "Speech enhancement using a minimum mean-square
//!   error log-spectral amplitude estimator", IEEE Trans. ASSP 33(2), 1985,
//!   eq. 11: with `v = xi / (1 + xi) * gamma`,
//!   `g = xi / (1 + xi) * exp(E1(v) / 2)`, where `E1` is the exponential
//!   integral. The exponential is computed in f64 from its series below one
//!   and a continued fraction above it.
//! * **OM-LSA** ([`GainRule::OmLsa`]): I. Cohen and B. Berdugo, "Speech
//!   enhancement for non-stationary noise environments", Signal Processing
//!   81(11), 2001, eq. 18: the same LSA gain weighted by the speech presence
//!   probability `p`, `g = g_lsa^p * G_min^(1 - p)`, with `G_min` the gain
//!   floor. `p` is the presence probability of the tracker section below.
//!
//! The a-priori SNR is either the maximum-likelihood `xi = max(gamma - 1, 0)`
//! or the decision-directed estimate of Ephraim and Malah (1984, eq. 51):
//! `xi_t = a * A_{t-1}^2 / N + (1 - a) * max(gamma_t - 1, 0)`, where
//! `A_{t-1}^2 = g_{t-1}^2 P_{t-1}` is the previous frame's clean-power estimate
//! (the rule's own gain, before time smoothing) and `a` is about 0.98. The
//! over-subtraction factor scales the noise power seen by Wiener and MMSE too
//! (`N' = alpha N`). `xi` is floored at -25 dB as in the paper.
//!
//! With one of the music features on (`soft_knee`, `masking_strength`,
//! `two_step_snr` or `transient_preserve`) two things differ, as the music
//! preset was measured: `g_{t-1}` is the gain after the reduction floor, the
//! soft knee and the masking floor, and the tracker below weighs its own
//! decision-directed estimate with 0.98 whatever `dd_alpha` says. With all
//! four off, both are as written above, and every setting that existed before
//! these features gives the output it gave then
//! (`tests/spectral_repair_compat.rs`).
//!
//! Gains are then smoothed to limit musical noise (isolated spectral peaks
//! that come and go): a box average across `2r + 1` bins, then a one-pole
//! smoother over frames per bin with separate attack (gain rising, the gate
//! opening) and release (gain falling) times. The result is clamped to
//! `[floor, 1]` where `floor = 10^(-amount_db / 20)`: the reduction never
//! exceeds `amount_db`, so noise is lowered rather than muted.
//!
//! # Noise source
//!
//! [`NoiseSource::Learned`] (the default) uses the profile from a learn
//! period as `N`. [`NoiseSource::Tracked`] has no profile: every frame it
//! follows `N` per bin with the speech-presence-probability (SPP) MMSE
//! estimator of T. Gerkmann and R. C. Hendriks, "Unbiased MMSE-based noise
//! power estimation with low complexity and low tracking delay", IEEE Trans.
//! ASLP 20(4), 2012. With `gamma = P / N`, the decision-directed a-priori SNR
//! `xi`, and the presence probability
//! `p = 1 / (1 + (1 + xi) exp(-gamma xi / (1 + xi)))`, the update is
//! `N = p N + (1 - p) P`: it follows the observed power where speech is absent
//! and holds where it is present, and needs no bias correction.
//!
//! A music signal holds notes and pads, which a plain tracker would learn as
//! noise. Two guards bound that:
//!
//! * `track_window_ms`: the gain uses the minimum of the tracked `N` over the
//!   last window. `N` is first smoothed (200 ms), then averaged over
//!   `TRACK_SLOTS` sub-blocks; the minimum of those sub-block means is
//!   multiplied by the bias of that minimum (1.8 at the default 3 s window),
//!   so stationary noise is not under-estimated. A held note is not taken for
//!   noise until it has lasted the whole window; a rising noise floor is
//!   followed when the window has passed it. A falling floor is followed at
//!   once. The default window is long (3 s).
//! * `track_limit_db`: the tracked mode reduces by at most this much, whatever
//!   `amount_db` says (`floor = max(10^(-amount_db/20), 10^(-track_limit_db/20))`).
//!
//! The tracker state is not part of the saved profile: it is adaptive, starts
//! from the profile when one is loaded (otherwise from the first frame), and
//! restarts when the source changes, after a reset or a new learn period.
//! Learn periods still work in tracked mode; a new profile becomes the
//! tracker's starting point.
//!
//! # Profile
//!
//! [`SpectralRepair::start_learning`] zeroes an accumulator;
//! every frame while learning adds `|X_k|^2` per channel (frames still
//! containing the zeros from start-up are skipped), and
//! [`SpectralRepair::stop_learning`] replaces the profile with the mean. Power
//! is averaged rather than magnitude: it is the expectation the rules need,
//! and the square of a mean magnitude of Gaussian noise is `pi/4` of the mean
//! power. The error of the mean falls as `1 / sqrt(frames)` (frames at 75 %
//! overlap are correlated, so by a little less). While learning the audio
//! passes through. The profile is in the units of this STFT (sqrt-Hann both
//! sides), so it is only valid for the same frame size and hop;
//! [`SpectralRepair::save_profile`] and [`SpectralRepair::load_profile`] carry
//! it as versioned bytes and refuse anything else.
//!
//! [`StereoLink::MidSide`] needs the noise power of mid `(L + R) / 2` and side
//! `(L - R) / 2`, which the left and right powers do not determine: it depends
//! on how far the noise of the two channels is correlated. A learn period fed
//! through [`SpectralRepair::process_stereo`] measures both, and version 2 of
//! the profile bytes carries them. A left/right profile that arrives without
//! them (learned through the per-channel calls, installed with
//! [`SpectralRepair::set_profile`], or loaded from version 1 bytes) gets
//! `(P_L + P_R) / 4` for mid and for side, which is exact for uncorrelated
//! noise of any two levels; for noise common to both channels it puts half of
//! the mid noise into the side. Relearn in stereo to replace it.
//!
//! # Identity
//!
//! When disabled, when `amount_db` is zero, while learning, or in
//! [`NoiseSource::Learned`] mode with no profile, the spectra are not touched
//! at all, so the output equals the plain [`Stft`]
//! identity path (the input delayed by [`SpectralRepair::latency`]) bit for
//! bit. "Listen to removed" has no effect then. One exception:
//! [`SpectralRepair::process_stereo`] under [`StereoLink::MidSide`] encodes
//! and decodes the spectra it leaves alone (not while learning), and that
//! rounds in the last bits of the louder channel.
//!
//! Nothing allocates after `new` except `save_profile`. Non-finite input is
//! zeroed by the STFT; non-finite parameters are ignored.

// Per-bin loops index several parallel arrays; the Bessel coefficients are the
// published A&S digits.
#![allow(clippy::needless_range_loop, clippy::excessive_precision)]

use crate::stft::{Complex, SpectralProcessor, StereoSpectralProcessor, Stft, StftConfig, StftError};
use crate::windows::WindowKind;

#[cfg(test)]
#[path = "spectral_repair/exact_tests.rs"]
mod exact_tests;
#[cfg(test)]
#[path = "spectral_repair/reference.rs"]
mod reference;
#[cfg(test)]
#[path = "spectral_repair/reference_stft.rs"]
mod reference_stft;

const MAGIC: [u8; 4] = *b"OPNP";
/// Profile bytes without mid/side powers: what a one-channel instance writes.
const VERSION: u32 = 1;
/// Profile bytes with the mid and side powers after the channels: what an
/// instance of two or more channels writes.
const VERSION_MS: u32 = 2;
/// A-priori SNR floor, -25 dB (Ephraim and Malah 1984).
const XI_MIN: f32 = 0.003_162_277_7;
/// Cap on the a-priori SNR: above this the gain is one for every rule, and it
/// keeps `xi / (1 + xi)` finite for extreme inputs.
const XI_MAX: f32 = 1.0e9;
const TINY: f32 = 1e-30;
/// Largest reduction depth in dB.
pub const MAX_AMOUNT_DB: f32 = 96.0;
/// Largest frequency-smoothing radius in bins.
pub const MAX_SMOOTH_BINS: usize = 32;
/// Sub-blocks in the tracked noise estimate's long minimum window.
const TRACK_SLOTS: usize = 16;
/// Time constant of the smoothing that precedes the minimum window, ms.
const TRACK_SMOOTH_MS: f32 = 200.0;
/// Bias of the minimum of 16 sub-block means of the smoothed tracker, measured
/// on white noise at the default 3 s window: the minimum sits about this far
/// below the mean, so the gain's estimate stays unbiased on stationary noise.
const TRACK_BIAS: f32 = 1.8;
/// Shortest and longest tracked minimum window, ms.
const TRACK_WINDOW_MIN_MS: f32 = 100.0;
const TRACK_WINDOW_MAX_MS: f32 = 10_000.0;
/// Decision-directed weight of the SPP-MMSE noise tracker while a music
/// feature is on; without one it is `dd_alpha`, as before those features.
const TRACK_DD_ALPHA: f32 = 0.98;
/// Number of Bark critical bands for the perceptual masking floor (Virag 1999).
const NUM_BARK: usize = 25;

/// What the module does with the learned profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RepairMode {
    /// Per-bin gate: open where the frame exceeds the profile by the threshold.
    Gate,
    /// Noise reduction with a [`GainRule`].
    Reduce,
}

/// Gain rule for [`RepairMode::Reduce`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum GainRule {
    /// Boll 1979 with Berouti et al. 1979 over-subtraction and floor.
    SpectralSubtraction,
    /// `xi / (1 + xi)`.
    Wiener,
    /// Ephraim and Malah 1984 MMSE short-time spectral amplitude.
    MmseStsa,
    /// Ephraim and Malah 1985 log-spectral amplitude.
    LogSpectralAmplitude,
    /// Cohen and Berdugo 2001 OM-LSA, the LSA gain weighted by the speech
    /// presence probability.
    OmLsa,
}

/// Where the noise power `N` comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum NoiseSource {
    /// The profile learned from a noise-only passage (the default).
    Learned,
    /// Follow the noise per bin with the SPP-MMSE tracker.
    Tracked,
}

/// How stereo channels share gain decisions in [`SpectralRepair::process_stereo`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum StereoLink {
    /// Channels processed independently (default).
    Independent,
    /// Shared per-bin gain equals `max(g_L, g_R)`, keeping stereo image and panned audio intact.
    LinkedMax,
    /// Encode spectra to mid/side (`(L+R)/2`, `(L-R)/2`), denoise each, and decode.
    MidSide,
}

/// Parameters. Out-of-range values are clamped and non-finite ones ignored by
/// [`SpectralRepair::set_params`].
/// # Example
///
/// ```
/// use openplugin_dsp::spectral_repair::{GainRule, RepairMode, RepairParams};
///
/// let p = RepairParams {
///     mode: RepairMode::Reduce,
///     rule: GainRule::Wiener,
///     amount_db: 12.0,
///     ..RepairParams::default()
/// };
/// assert!(p.enabled);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RepairParams {
    /// Master switch; off is the STFT identity path.
    pub enabled: bool,
    /// Gate or noise reduction.
    pub mode: RepairMode,
    /// Greatest reduction in dB, `0..=96`. Zero is identity.
    pub amount_db: f32,
    /// Output what was removed (`X (1 - g)`) instead of what remains.
    pub listen_removed: bool,
    /// Gate: threshold above the learned noise, dB (`-20..=60`).
    pub threshold_db: f32,
    /// Gain rule used by [`RepairMode::Reduce`].
    pub rule: GainRule,
    /// Over-subtraction factor `alpha` (`0.1..=10`); scales the noise power.
    pub over_subtraction: f32,
    /// Spectral floor `beta`, a fraction of the noise power kept (`0..=1`).
    pub spectral_floor: f32,
    /// Decision-directed a-priori SNR (Wiener and MMSE rules).
    pub decision_directed: bool,
    /// Decision-directed smoothing `a` (`0..=0.999`).
    pub dd_alpha: f32,
    /// Time for the gain to rise (gate opens), ms (`0..=2000`).
    pub attack_ms: f32,
    /// Time for the gain to fall (gate closes), ms (`0..=2000`).
    pub release_ms: f32,
    /// Frequency smoothing radius in bins (`0..=32`).
    pub freq_smooth_bins: usize,
    /// Noise source: a learned profile (the default) or the tracker.
    pub noise_source: NoiseSource,
    /// Tracked: length of the minimum window over the tracked noise estimate,
    /// ms (`100..=10000`).
    pub track_window_ms: f32,
    /// Tracked: greatest reduction the tracker may apply, dB (`0..=96`);
    /// independent of `amount_db`, the tighter of the two wins.
    pub track_limit_db: f32,
    /// Stereo gain linking or mid/side mode for [`SpectralRepair::process_stereo`].
    pub stereo_link: StereoLink,
    /// Bin-selective onset transient preservation (bypasses DD lag and holds
    /// rising bins during detected transients).
    pub transient_preserve: bool,
    /// Transient hold time in ms (`0..=250`, default `25`). Zero holds
    /// nothing after the onset frame; that frame's attack stays instant.
    pub transient_hold_ms: f32,
    /// Onset flux threshold multiplier (`1.1..=10`, default `2.5`).
    pub transient_sensitivity: f32,
    /// Virag perceptual masking floor strength (`0..=4`, default `0` = off).
    pub masking_strength: f32,
    /// Smooth quadratic soft-knee floor `sqrt(g^2 + g_floor^2)` instead of a hard clamp.
    pub soft_knee: bool,
    /// Two-step a-priori SNR refinement (Plapous, Marro, Scalart 2006).
    pub two_step_snr: bool,
    /// A-priori SNR floor in dB for gain rules (`-50..=-5`, default `-25`).
    pub xi_min_db: f32,
}

impl Default for RepairParams {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: RepairMode::Reduce,
            amount_db: 18.0,
            listen_removed: false,
            threshold_db: 6.0,
            rule: GainRule::SpectralSubtraction,
            over_subtraction: 2.0,
            spectral_floor: 0.02,
            decision_directed: false,
            dd_alpha: 0.98,
            attack_ms: 5.0,
            release_ms: 60.0,
            freq_smooth_bins: 1,
            noise_source: NoiseSource::Learned,
            track_window_ms: 3_000.0,
            track_limit_db: 12.0,
            stereo_link: StereoLink::Independent,
            transient_preserve: false,
            transient_hold_ms: 25.0,
            transient_sensitivity: 2.5,
            masking_strength: 0.0,
            soft_knee: false,
            two_step_snr: false,
            xi_min_db: -25.0,
        }
    }
}

impl RepairParams {
    /// Preset tuned for broadband noise reduction on music signals: Mid/Side
    /// processing, MMSE-STSA with two-step a-priori SNR, Virag perceptual masking
    /// floor, soft-knee floor, and bin-selective transient preservation.
    pub fn music() -> Self {
        Self {
            rule: GainRule::MmseStsa,
            over_subtraction: 1.3,
            spectral_floor: 0.03,
            decision_directed: true,
            dd_alpha: 0.92,
            freq_smooth_bins: 1,
            stereo_link: StereoLink::MidSide,
            transient_preserve: true,
            transient_hold_ms: 25.0,
            transient_sensitivity: 2.5,
            masking_strength: 1.0,
            soft_knee: true,
            two_step_snr: true,
            xi_min_db: -18.0,
            ..Self::default()
        }
    }
}

/// Why profile bytes were refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProfileError {
    /// Shorter than the header or than its own counts say.
    Truncated,
    /// Not a profile (wrong magic).
    BadMagic,
    /// A version this build does not read.
    UnsupportedVersion(u32),
    /// Frame size, hop or channel count differ from this instance.
    Mismatch,
    /// Checksum differs, or extra bytes follow.
    Corrupt,
    /// A power is NaN, infinite or negative, or a zero count has non-zero powers.
    BadValue,
}

pub(crate) struct ChannelState {
    pub(crate) profile: Vec<f32>,
    profile_ms: Vec<f32>,
    profile_frames: u32,
    sum: Vec<f64>,
    sum_ms: Vec<f64>,
    sum_frames: u32,
    sum_ms_frames: u32,
    gain: Vec<f32>,
    prev_clean: Vec<f32>,
    prev_pw: Vec<f32>,
    bin_hold: Vec<u16>,
    flux_avg: f32,
    warm: u32,
    /// Tracked noise power per bin (the SPP-MMSE estimate).
    track: Vec<f32>,
    /// The SPP estimate after a one-pole smoother, what the window averages.
    track_smooth: Vec<f32>,
    /// `TRACK_SLOTS` completed sub-block means per bin, a ring; `INFINITY`
    /// until a slot is filled.
    min_hist: Vec<f32>,
    /// The minimum of each bin's slots, folded when a slot is written; in use
    /// only while every slot is filled.
    min_cache: Vec<f32>,
    /// Sum of `track_smooth` over the current sub-block, per bin.
    sub_sum: Vec<f32>,
    sub_count: u32,
    /// Filled slots of `min_hist`, 0..=TRACK_SLOTS.
    finalized: u8,
    track_ready: bool,
    min_phase: u32,
    min_slot: usize,
}

/// An LSA bin whose continued fraction is evaluated after the bin loop.
#[derive(Clone, Copy, Default)]
struct Parked {
    v: f64,
    k: u32,
    ratio: f32,
    /// The LSA gain, filled in by [`fractions`].
    lsa: f32,
}

/// Scratch of one frame of the LSA rules: per bin, what the rule needs before
/// its exponential integral.
struct LsaScratch {
    pw: Vec<f32>,
    n: Vec<f32>,
    gamma: Vec<f32>,
    xi: Vec<f32>,
    floor: Vec<f32>,
    ratio: Vec<f32>,
    /// `ratio * gamma`, the argument of the exponential integral.
    v: Vec<f64>,
    /// 1 where the bin needs the rule's gain, 0 where the floor decides.
    keep: Vec<u8>,
    /// The rule's gain before the floor; zero where the floor decides.
    gain: Vec<f32>,
    /// The bins that need a gain and have `v` below one.
    series: Vec<u32>,
}

impl LsaScratch {
    fn new(bins: usize) -> Self {
        let v = || vec![0.0; bins];
        Self {
            pw: v(),
            n: v(),
            gamma: v(),
            xi: v(),
            floor: v(),
            ratio: v(),
            v: vec![0.0; bins],
            keep: vec![0; bins],
            gain: v(),
            series: vec![0; bins],
        }
    }
}

pub(crate) struct Core {
    bins: usize,
    warm_frames: u32,
    pub(crate) ch: Vec<ChannelState>,
    raw: Vec<f32>,
    sm: Vec<f32>,
    /// Scratch of one frame: the bins waiting for their continued fraction.
    parked: Vec<Parked>,
    lsa: LsaScratch,
    out_gain: Vec<f32>,
    link_gain: Vec<f32>,
    pw_buf: Vec<f32>,
    n_buf: Vec<f32>,
    bin_band: Vec<usize>,
    band_counts: [usize; NUM_BARK],
    spread: [f32; NUM_BARK * NUM_BARK],
    params: RepairParams,
    att: f32,
    rel: f32,
    g_min: f32,
    g_floor: f32,
    xi_min: f32,
    track_smoothing: f32,
    thr: f32,
    hold_frames: u16,
    learning: bool,
    sample_rate: f32,
    hop: usize,
}

/// The gain of every bin from its power, its noise and its last clean power,
/// into `raw`; what it lets through goes to `prev_clean`.
fn rule_gains(
    pw: &[f32],
    n: &[f32],
    prev_clean: &mut [f32],
    raw: &mut [f32],
    g_floor: f32,
    gain: impl Fn(f32, f32, f32) -> f32,
) {
    for (((pw, n), prev), raw) in pw.iter().zip(n).zip(prev_clean).zip(raw) {
        let g = gain(*pw, *n, *prev);
        *prev = g * g * pw;
        *raw = if g.is_finite() { g.clamp(g_floor, 1.0) } else { 1.0 };
    }
}

/// The a-posteriori SNR of every bin into `gamma` and `xi / (1 + xi) * gamma` into `v`.
#[inline(never)]
fn mmse_snr(
    p: &RepairParams,
    xi_min: f32,
    pw: &[f32],
    n: &[f32],
    prev_clean: &[f32],
    gamma: &mut [f32],
    v: &mut [f32],
) {
    let nb = pw.len();
    let (n, prev, gamma, v) = (&n[..nb], &prev_clean[..nb], &mut gamma[..nb], &mut v[..nb]);
    let (alpha, dd, a, two_step) = (p.over_subtraction, p.decision_directed, p.dd_alpha, p.two_step_snr);
    for k in 0..nb {
        let an = alpha * n[k];
        let g = pw[k] / an;
        let ml = (g - 1.0).max(0.0);
        let xi = if dd { a * prev[k] / an + (1.0 - a) * ml } else { ml }.clamp(xi_min, XI_MAX);
        let g1 = xi / (1.0 + xi);
        let xi = if two_step { (g1 * g1 * g).clamp(xi_min, XI_MAX) } else { xi };
        gamma[k] = g;
        v[k] = xi / (1.0 + xi) * g;
    }
}

/// The rest of the rule and what follows it; `w.ratio` holds `exp(-v / 2)` where [`i0e`] uses it.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
fn mmse_gains(
    p: &RepairParams,
    legacy: bool,
    use_mask: bool,
    g_floor: f32,
    pw: &[f32],
    n: &[f32],
    w: &LsaScratch,
    prev_clean: &mut [f32],
    raw: &mut [f32],
) {
    let nb = pw.len();
    let (n, gamma, v, e, mask) = (&n[..nb], &w.gamma[..nb], &w.xi[..nb], &w.ratio[..nb], &w.floor[..nb]);
    let (prev, raw) = (&mut prev_clean[..nb], &mut raw[..nb]);
    let (beta, knee) = (p.spectral_floor, p.soft_knee);
    for k in 0..nb {
        let v = v[k];
        let (i0, i1) = i0e_i1e(0.5 * v, e[k]);
        let g = 0.886_226_9 * v.sqrt() / gamma[k] * ((1.0 + v) * i0 + v * i1);
        let g = g.max((beta * n[k] / pw[k]).sqrt()).min(1.0);
        let g = if legacy {
            g
        } else {
            let g = if knee { (g * g + g_floor * g_floor).sqrt() } else { g };
            let m = if use_mask { (mask[k] / n[k]).sqrt().clamp(g_floor, 1.0) } else { g_floor };
            g.clamp(g_floor, 1.0).max(m).min(1.0)
        };
        let g = if pw[k] <= TINY { 1.0 } else { g };
        prev[k] = g * g * pw[k];
        raw[k] = if g.is_finite() { g.clamp(g_floor, 1.0) } else { 1.0 };
    }
}

/// The mean over `r` bins to each side, fewer at the ends. Each sum takes its
/// bins in rising order; away from the ends all sums grow side by side.
fn smooth_bins(raw: &[f32], sm: &mut [f32], r: usize) {
    let nb = raw.len();
    if r == 0 {
        sm.copy_from_slice(raw);
        return;
    }
    let edge = r.min(nb);
    for k in (0..edge).chain(edge.max(nb.saturating_sub(r))..nb) {
        let window = &raw[k.saturating_sub(r)..(k + r + 1).min(nb)];
        sm[k] = window.iter().fold(0.0, |a, v| a + v) / window.len() as f32;
    }
    if nb > 2 * r {
        let mid = &mut sm[r..nb - r];
        mid.fill(0.0);
        for j in 0..=2 * r {
            for (m, v) in mid.iter_mut().zip(&raw[j..]) {
                *m += v;
            }
        }
        for m in mid {
            *m /= (2 * r + 1) as f32;
        }
    }
}

/// Attack and release over time, kept in `gain` and copied to `out`.
fn smooth_time(target: &[f32], gain: &mut [f32], out: &mut [f32], att: f32, rel: f32, g_floor: f32) {
    for ((target, cur), out) in target.iter().zip(gain).zip(out) {
        let c = if *target > *cur { att } else { rel };
        *cur = (c * *cur + (1.0 - c) * target).clamp(g_floor, 1.0);
        *out = *cur;
    }
}

impl Core {
    fn apply_params(&mut self, p: RepairParams) {
        let d = self.params;
        let f = |v: f32, lo: f32, hi: f32, old: f32| if v.is_finite() { v.clamp(lo, hi) } else { old };
        let q = RepairParams {
            enabled: p.enabled,
            mode: p.mode,
            amount_db: f(p.amount_db, 0.0, MAX_AMOUNT_DB, d.amount_db),
            listen_removed: p.listen_removed,
            threshold_db: f(p.threshold_db, -20.0, 60.0, d.threshold_db),
            rule: p.rule,
            over_subtraction: f(p.over_subtraction, 0.1, 10.0, d.over_subtraction),
            spectral_floor: f(p.spectral_floor, 0.0, 1.0, d.spectral_floor),
            decision_directed: p.decision_directed,
            dd_alpha: f(p.dd_alpha, 0.0, 0.999, d.dd_alpha),
            attack_ms: f(p.attack_ms, 0.0, 2000.0, d.attack_ms),
            release_ms: f(p.release_ms, 0.0, 2000.0, d.release_ms),
            freq_smooth_bins: p.freq_smooth_bins.min(MAX_SMOOTH_BINS),
            noise_source: p.noise_source,
            track_window_ms: f(
                p.track_window_ms,
                TRACK_WINDOW_MIN_MS,
                TRACK_WINDOW_MAX_MS,
                d.track_window_ms,
            ),
            track_limit_db: f(p.track_limit_db, 0.0, MAX_AMOUNT_DB, d.track_limit_db),
            stereo_link: p.stereo_link,
            transient_preserve: p.transient_preserve,
            transient_hold_ms: f(p.transient_hold_ms, 0.0, 250.0, d.transient_hold_ms),
            transient_sensitivity: f(p.transient_sensitivity, 1.1, 10.0, d.transient_sensitivity),
            masking_strength: f(p.masking_strength, 0.0, 4.0, d.masking_strength),
            soft_knee: p.soft_knee,
            two_step_snr: p.two_step_snr,
            xi_min_db: f(p.xi_min_db, -50.0, -5.0, d.xi_min_db),
        };
        let coef = |ms: f32| {
            if ms <= 0.0 {
                0.0
            } else {
                (-(self.hop as f32) / (self.sample_rate * ms * 1e-3)).exp()
            }
        };
        self.att = coef(q.attack_ms);
        self.rel = coef(q.release_ms);
        self.g_min = 10f32.powf(-q.amount_db / 20.0);
        self.g_floor = if q.noise_source == NoiseSource::Tracked {
            self.g_min.max(10f32.powf(-q.track_limit_db / 20.0))
        } else {
            self.g_min
        };
        // The default is the very constant used before the floor was a parameter.
        self.xi_min = if q.xi_min_db == -25.0 { XI_MIN } else { 10f32.powf(q.xi_min_db / 10.0) };
        self.thr = 10f32.powf(q.threshold_db / 10.0);
        self.hold_frames = ((q.transient_hold_ms * 1e-3 * self.sample_rate) / self.hop.max(1) as f32)
            .round()
            .clamp(0.0, 1000.0) as u16;
        let domain_changed =
            (q.stereo_link == StereoLink::MidSide) != (d.stereo_link == StereoLink::MidSide);
        if q.noise_source != d.noise_source || q.track_window_ms != d.track_window_ms || domain_changed {
            for c in &mut self.ch {
                c.reset_tracker();
                if domain_changed {
                    c.gain.fill(1.0);
                    c.prev_clean.fill(0.0);
                    c.prev_pw.fill(0.0);
                    c.bin_hold.fill(0);
                    c.flux_avg = 0.0;
                }
            }
        }
        self.params = q;
    }

    fn active(&self) -> bool {
        self.params.enabled && self.params.amount_db > 0.0
    }

    /// Mid/side noise powers for a left/right profile that came without them:
    /// `(P_L + P_R) / 4` each, exact when the two channels' noise is
    /// uncorrelated (see "Profile" in the module docs).
    fn derive_mid_side(&mut self) {
        if self.ch.len() < 2 {
            return;
        }
        for k in 0..self.bins {
            let avg = 0.25 * (self.ch[0].profile[k] + self.ch[1].profile[k]);
            self.ch[0].profile_ms[k] = avg;
            self.ch[1].profile_ms[k] = avg;
        }
    }

    fn bypass_frame(&mut self, channel: usize, bins: &[Complex<f32>]) {
        let s = &mut self.ch[channel];
        for (((g, c), p), x) in s
            .gain
            .iter_mut()
            .zip(s.prev_clean.iter_mut())
            .zip(s.prev_pw.iter_mut())
            .zip(bins)
        {
            let pw = x.re * x.re + x.im * x.im;
            *g = 1.0;
            *c = pw;
            *p = pw;
        }
        s.bin_hold.fill(0);
        s.flux_avg = 0.0;
    }

    /// Compute per-bin final gains into `self.out_gain[..nb]`; returns `false` on bypass.
    fn compute_frame_gains(&mut self, channel: usize, bins: &[Complex<f32>], use_ms: bool) -> bool {
        let p0 = self.params;
        let legacy0 = !(p0.soft_knee
            || p0.masking_strength > 0.0
            || p0.two_step_snr
            || p0.transient_preserve);
        if legacy0
            && p0.mode == RepairMode::Reduce
            && matches!(p0.rule, GainRule::LogSpectralAmplitude | GainRule::OmLsa)
        {
            return self.legacy_lsa_frame(channel, bins, use_ms);
        }
        let nb = self.bins;
        let warm = self.ch[channel].warm;
        if warm < self.warm_frames {
            self.ch[channel].warm = warm + 1;
        }
        if self.learning {
            let s = &mut self.ch[channel];
            // Frames that still hold the zeros of start-up are not noise.
            if warm >= self.warm_frames {
                for (a, x) in s.sum.iter_mut().zip(bins.iter()) {
                    *a += (x.re * x.re + x.im * x.im) as f64;
                }
                s.sum_frames = s.sum_frames.saturating_add(1);
            }
            self.bypass_frame(channel, bins);
            return false;
        }
        let tracked = self.params.noise_source == NoiseSource::Tracked;
        if !self.active() || (!tracked && self.ch[channel].profile_frames == 0) {
            self.bypass_frame(channel, bins);
            return false;
        }

        let p = self.params;
        let g_floor = self.g_floor;
        let thr = self.thr;
        let alpha = p.over_subtraction;
        let beta = p.spectral_floor;
        let use_mask = p.masking_strength > 0.0 && p.mode == RepairMode::Reduce;
        // No music feature on: the decision-directed state and the tracker's
        // weight are the ones from before those features, bit for bit.
        let legacy = !(p.soft_knee
            || p.masking_strength > 0.0
            || p.two_step_snr
            || p.transient_preserve);
        let track_alpha = if legacy { p.dd_alpha } else { TRACK_DD_ALPHA };
        let s = &mut self.ch[channel];
        let fresh = tracked && !s.track_ready;
        let smooth_coef = self.track_smoothing;

        // One ring of completed sub-block means over the long minimum window.
        let sub_len = ((p.track_window_ms * 1e-3 * self.sample_rate / self.hop as f32).round()
            as usize
            / TRACK_SLOTS)
            .max(1);
        if tracked {
            if fresh {
                s.min_hist.fill(f32::INFINITY);
                s.sub_sum.fill(0.0);
                s.sub_count = 0;
                s.finalized = 0;
                s.min_phase = 0;
                s.min_slot = 0;
            }
            if s.min_phase == 0 {
                if s.sub_count > 0 {
                    let inv = 1.0 / s.sub_count as f32;
                    for k in 0..nb {
                        s.min_hist[k * TRACK_SLOTS + s.min_slot] = s.sub_sum[k] * inv;
                        s.sub_sum[k] = 0.0;
                    }
                    s.finalized = (s.finalized + 1).min(TRACK_SLOTS as u8);
                    if s.finalized as usize == TRACK_SLOTS {
                        for k in 0..nb {
                            let hist = &s.min_hist[k * TRACK_SLOTS..(k + 1) * TRACK_SLOTS];
                            s.min_cache[k] = hist.iter().copied().fold(f32::INFINITY, f32::min);
                        }
                    }
                }
                s.sub_count = 0;
                s.min_slot = (s.min_slot + 1) % TRACK_SLOTS;
            }
        }

        // Pass 1: frame bin powers, noise estimate `n`, Bark signal energy, and onset flux.
        let frame = (nb.saturating_sub(1) * 2).max(4);
        let k_300 = ((300.0 * frame as f32 / self.sample_rate).round() as usize).clamp(1, nb);
        let mut flux_num = 0.0f32;
        let mut flux_den = 1e-12f32;
        let mut bark_e = [0.0f32; NUM_BARK];
        let mut log_sum = 0.0f32;
        let mut lin_sum = 0.0f32;
        let mut cnt = 0usize;

        if !tracked {
            let profile = if use_ms { &s.profile_ms[..nb] } else { &s.profile[..nb] };
            for ((pw, n), (x, v)) in
                self.pw_buf.iter_mut().zip(&mut self.n_buf).zip(bins.iter().zip(profile))
            {
                *pw = x.re * x.re + x.im * x.im;
                *n = v.max(1e-20);
            }
        }
        for k in 0..if tracked { nb } else { 0 } {
            let x = bins[k];
            let pw = x.re * x.re + x.im * x.im;
            self.pw_buf[k] = pw;
            self.n_buf[k] = if fresh {
                // Start from the profile if there is one, else from this frame.
                let init = if s.profile_frames > 0 {
                    if use_ms {
                        s.profile_ms[k]
                    } else {
                        s.profile[k]
                    }
                } else {
                    pw
                }
                .max(TINY);
                s.track[k] = init;
                s.track_smooth[k] = init;
                init
            } else {
                let n_prev = s.track[k].max(TINY);
                let gamma = pw / n_prev;
                let ml = (gamma - 1.0).max(0.0);
                let xi = if p.decision_directed {
                    track_alpha * s.prev_clean[k] / n_prev + (1.0 - track_alpha) * ml
                } else {
                    ml
                }
                .clamp(XI_MIN, XI_MAX);
                let presence = speech_presence(xi, gamma);
                let n_new = (presence * n_prev + (1.0 - presence) * pw).max(TINY);
                s.track[k] = if n_new.is_finite() { n_new } else { n_prev };
                let smooth = s.track_smooth[k];
                s.track_smooth[k] = smooth_coef * smooth + (1.0 - smooth_coef) * s.track[k];
                if s.finalized as usize == TRACK_SLOTS {
                    // The same fold, taken when the slot was written.
                    s.min_cache[k] * TRACK_BIAS
                } else {
                    s.track_smooth[k]
                }
            };
            s.sub_sum[k] += s.track_smooth[k];
        }
        if p.transient_preserve {
            let (num, den) = (&mut self.lsa.gamma[..nb], &mut self.lsa.xi[..nb]);
            let (pw, n, prev) = (&self.pw_buf[..nb], &self.n_buf[..nb], &s.prev_pw[..nb]);
            for k in 0..nb {
                let mag = pw[k].sqrt();
                num[k] = (mag - prev[k].sqrt()).max(0.0);
                den[k] = mag + n[k].sqrt();
            }
        }
        for k in 0..if legacy { 0 } else { nb } {
            if p.transient_preserve && k >= k_300 {
                flux_num += self.lsa.gamma[k];
                flux_den += self.lsa.xi[k];
            }
            if use_mask {
                let pw = self.pw_buf[k];
                bark_e[self.bin_band[k]] += (pw - self.n_buf[k]).max(0.0);
                if k > 0 {
                    let v = pw.max(TINY);
                    log_sum += v.ln();
                    lin_sum += v;
                    cnt += 1;
                }
            }
        }
        if tracked {
            s.sub_count += 1;
            s.track_ready = true;
            s.min_phase = (s.min_phase + 1) % sub_len as u32;
        }

        let mut is_onset = false;
        if p.transient_preserve {
            let flux = flux_num / flux_den;
            is_onset = flux > p.transient_sensitivity * s.flux_avg.max(0.02);
            let mut avg = 0.92 * s.flux_avg + 0.08 * flux;
            if !avg.is_finite() || avg < 1e-30 {
                avg = 0.0;
            }
            s.flux_avg = avg;
        }

        let mut mask_t = [0.0f32; NUM_BARK];
        if use_mask {
            let tonality = if cnt > 0 && lin_sum > 0.0 {
                let geom_db = (log_sum / cnt as f32) * 4.342_945;
                let arith_db = 10.0 * (lin_sum / cnt as f32).log10();
                ((geom_db - arith_db) / -60.0).clamp(0.0, 1.0)
            } else {
                0.0
            };
            for i in 0..NUM_BARK {
                let c_cnt = self.band_counts[i];
                if c_cnt == 0 {
                    continue;
                }
                let mut exc = 0.0f32;
                let row = i * NUM_BARK;
                for j in 0..NUM_BARK {
                    exc += self.spread[row + j] * bark_e[j];
                }
                // Johnston numbers the critical bands from one.
                let offset_db = tonality * (14.5 + (i + 1) as f32) + (1.0 - tonality) * 5.5;
                mask_t[i] = exc * 10f32.powf(-offset_db / 10.0) / c_cnt as f32 * p.masking_strength;
            }
        }

        // Pass 2: gain rule, Virag perceptual masking floor, and soft-knee floor.
        // Without a music feature the simple rules run as loops without branches.
        let (pw, n) = (&self.pw_buf[..nb], &self.n_buf[..nb]);
        let floored = |g: f32, pw: f32, n: f32| {
            let g = g.max((beta * n / pw).sqrt()).min(1.0);
            if pw <= TINY { 1.0 } else { g }
        };
        let straight = legacy
            && match (p.mode, p.rule) {
                (RepairMode::Gate, _) => {
                    rule_gains(pw, n, &mut s.prev_clean, &mut self.raw, g_floor, |pw, n, _| {
                        if pw >= n * thr { 1.0 } else { g_floor }
                    });
                    true
                }
                (_, GainRule::SpectralSubtraction) => {
                    rule_gains(pw, n, &mut s.prev_clean, &mut self.raw, g_floor, |pw, n, _| {
                        floored(((pw - alpha * n) / pw).max(0.0).sqrt(), pw, n)
                    });
                    true
                }
                (_, GainRule::Wiener) => {
                    let (xi_min, dd, a) = (self.xi_min, p.decision_directed, p.dd_alpha);
                    rule_gains(pw, n, &mut s.prev_clean, &mut self.raw, g_floor, |pw, n, prev| {
                        let an = alpha * n;
                        let ml = (pw / an - 1.0).max(0.0);
                        let xi = if dd { a * prev / an + (1.0 - a) * ml } else { ml }.clamp(xi_min, XI_MAX);
                        floored(xi / (1.0 + xi), pw, n)
                    });
                    true
                }
                _ => false,
            };
        // An onset frame opens bins one by one, below; the others share the MMSE loops.
        let straight = straight
            || p.mode == RepairMode::Reduce && p.rule == GainRule::MmseStsa && !is_onset && {
                let w = &mut self.lsa;
                mmse_snr(&p, self.xi_min, pw, n, &s.prev_clean, &mut w.gamma, &mut w.xi);
                for (e, v) in w.ratio.iter_mut().zip(&w.xi) {
                    let h = 0.5 * v;
                    *e = if h < 3.75 { (-h).exp() } else { 0.0 };
                }
                if use_mask {
                    for (m, b) in w.floor.iter_mut().zip(&self.bin_band) {
                        *m = mask_t[*b];
                    }
                }
                mmse_gains(&p, legacy, use_mask, g_floor, pw, n, w, &mut s.prev_clean, &mut self.raw);
                if p.transient_preserve {
                    s.prev_pw.copy_from_slice(pw);
                }
                true
            };
        for k in 0..if straight { 0 } else { nb } {
            let pw = self.pw_buf[k];
            let n = self.n_buf[k];
            let g_mask = if use_mask {
                (mask_t[self.bin_band[k]] / n).sqrt().clamp(g_floor, 1.0)
            } else {
                g_floor
            };
            let g = if p.mode == RepairMode::Gate {
                if pw >= n * thr {
                    1.0
                } else {
                    g_floor
                }
            } else if pw <= TINY {
                1.0
            } else {
                // Both criteria need a frame onset (never set with the feature
                // off): in stationary noise a single bin jumps like this by
                // chance about once in a hundred frames.
                let bin_transient = is_onset
                    && ((pw > 2.0 * s.prev_pw[k] && pw > 2.0 * n)
                        || (pw > p.transient_sensitivity * p.transient_sensitivity * s.prev_pw[k]
                            && pw > 4.0 * n));
                if bin_transient {
                    // At least the onset frame itself, so a zero hold time
                    // still gets the instant attack.
                    s.bin_hold[k] = self.hold_frames.max(1);
                }
                let an = alpha * n;
                let gamma = pw / an;
                let ml = (gamma - 1.0).max(0.0);
                let mut xi = if p.decision_directed && !bin_transient {
                    p.dd_alpha * s.prev_clean[k] / an + (1.0 - p.dd_alpha) * ml
                } else {
                    ml
                }
                .clamp(self.xi_min, XI_MAX);
                if p.two_step_snr {
                    let g1 = xi / (1.0 + xi);
                    xi = (g1 * g1 * gamma).clamp(self.xi_min, XI_MAX);
                }
                let g = match p.rule {
                    GainRule::SpectralSubtraction => ((pw - an) / pw).max(0.0).sqrt(),
                    GainRule::Wiener => xi / (1.0 + xi),
                    GainRule::MmseStsa => {
                        let v = xi / (1.0 + xi) * gamma;
                        let h = 0.5 * v;
                        0.886_226_9 * v.sqrt() / gamma * ((1.0 + v) * i0e(h) + v * i1e(h))
                    }
                    GainRule::LogSpectralAmplitude => lsa_gain(xi, gamma),
                    GainRule::OmLsa => {
                        let presence = speech_presence(xi, gamma);
                        om_lsa_gain(xi, gamma, presence, g_floor)
                    }
                };
                let g = g.max((beta * n / pw).sqrt()).min(1.0);
                if legacy {
                    // The rule's gain before the floor is what `prev_clean` takes.
                    g
                } else {
                    let g = if p.soft_knee {
                        (g * g + g_floor * g_floor).sqrt()
                    } else {
                        g
                    };
                    g.clamp(g_floor, 1.0).max(g_mask).min(1.0)
                }
            };
            s.prev_clean[k] = g * g * pw;
            if p.transient_preserve {
                s.prev_pw[k] = pw;
            }
            self.raw[k] = if g.is_finite() { g.clamp(g_floor, 1.0) } else { 1.0 };
        }
        // Frequency smoothing.
        smooth_bins(&self.raw[..nb], &mut self.sm[..nb], p.freq_smooth_bins);
        if !p.transient_preserve {
            smooth_time(&self.sm[..nb], &mut s.gain, &mut self.out_gain, self.att, self.rel, g_floor);
            return true;
        }
        // Time smoothing into `out_gain` with per-bin transient hold.
        for k in 0..nb {
            let target = self.sm[k];
            let cur = s.gain[k];
            let held = s.bin_hold[k] > 0;
            let c = if target > cur {
                if held { 0.0 } else { self.att }
            } else if held {
                1.0
            } else {
                self.rel
            };
            if held {
                s.bin_hold[k] -= 1;
            }
            let g = (c * cur + (1.0 - c) * target).clamp(g_floor, 1.0);
            s.gain[k] = g;
            self.out_gain[k] = g;
        }
        true
    }

    fn apply_gain_slice(bins: &mut [Complex<f32>], gains: &[f32], listen_removed: bool) {
        for (bin, &g) in bins.iter_mut().zip(gains.iter()) {
            let m = if listen_removed { 1.0 - g } else { g };
            *bin = Complex::new(bin.re * m, bin.im * m);
        }
    }
}

impl ChannelState {
    fn reset_tracker(&mut self) {
        self.track.fill(0.0);
        self.track_smooth.fill(0.0);
        self.min_hist.fill(f32::INFINITY);
        self.sub_sum.fill(0.0);
        self.sub_count = 0;
        self.finalized = 0;
        self.track_ready = false;
        self.min_phase = 0;
        self.min_slot = 0;
    }
}

impl SpectralProcessor for Core {
    fn process_frame(&mut self, channel: usize, bins: &mut [Complex<f32>]) {
        let nb = self.bins;
        if bins.len() != nb || channel >= self.ch.len() {
            return;
        }
        if self.compute_frame_gains(channel, bins, false) {
            let listen_removed = self.params.listen_removed;
            Self::apply_gain_slice(bins, &self.out_gain[..nb], listen_removed);
        }
    }
}

impl StereoSpectralProcessor for Core {
    fn process_stereo_frame(&mut self, left: &mut [Complex<f32>], right: &mut [Complex<f32>]) {
        let nb = self.bins;
        if left.len() != nb || right.len() != nb || self.ch.len() < 2 {
            return;
        }
        if self.learning {
            // Learn both L/R and M/S noise statistics from L/R spectra before any encoding.
            let warm_both =
                self.ch[0].warm >= self.warm_frames && self.ch[1].warm >= self.warm_frames;
            if warm_both {
                for k in 0..nb {
                    let m_re = 0.5 * (left[k].re + right[k].re);
                    let m_im = 0.5 * (left[k].im + right[k].im);
                    let s_re = 0.5 * (left[k].re - right[k].re);
                    let s_im = 0.5 * (left[k].im - right[k].im);
                    self.ch[0].sum_ms[k] += (m_re * m_re + m_im * m_im) as f64;
                    self.ch[1].sum_ms[k] += (s_re * s_re + s_im * s_im) as f64;
                }
                self.ch[0].sum_ms_frames = self.ch[0].sum_ms_frames.saturating_add(1);
                self.ch[1].sum_ms_frames = self.ch[1].sum_ms_frames.saturating_add(1);
            }
            self.compute_frame_gains(0, left, false);
            self.compute_frame_gains(1, right, false);
            return;
        }
        let listen_removed = self.params.listen_removed;
        match self.params.stereo_link {
            StereoLink::Independent => {
                if self.compute_frame_gains(0, left, false) {
                    Self::apply_gain_slice(left, &self.out_gain[..nb], listen_removed);
                }
                if self.compute_frame_gains(1, right, false) {
                    Self::apply_gain_slice(right, &self.out_gain[..nb], listen_removed);
                }
            }
            StereoLink::LinkedMax => {
                let ok0 = self.compute_frame_gains(0, left, false);
                if ok0 {
                    self.link_gain[..nb].copy_from_slice(&self.out_gain[..nb]);
                }
                let ok1 = self.compute_frame_gains(1, right, false);
                if ok0 && ok1 {
                    for k in 0..nb {
                        let g = self.link_gain[k].max(self.out_gain[k]);
                        self.out_gain[k] = g;
                        self.ch[0].gain[k] = g;
                        self.ch[1].gain[k] = g;
                    }
                    Self::apply_gain_slice(left, &self.out_gain[..nb], listen_removed);
                    Self::apply_gain_slice(right, &self.out_gain[..nb], listen_removed);
                } else if ok0 || ok1 {
                    // One side is bypassed (it has no profile): its gain is one,
                    // and the maximum of the pair wins, so neither is reduced.
                    self.ch[0].gain.fill(1.0);
                    self.ch[1].gain.fill(1.0);
                }
            }
            StereoLink::MidSide => {
                for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                    let m = Complex::new(0.5 * (l.re + r.re), 0.5 * (l.im + r.im));
                    let s = Complex::new(0.5 * (l.re - r.re), 0.5 * (l.im - r.im));
                    *l = m;
                    *r = s;
                }
                if self.compute_frame_gains(0, left, true) {
                    Self::apply_gain_slice(left, &self.out_gain[..nb], listen_removed);
                }
                if self.compute_frame_gains(1, right, true) {
                    Self::apply_gain_slice(right, &self.out_gain[..nb], listen_removed);
                }
                for (m, s) in left.iter_mut().zip(right.iter_mut()) {
                    let l = *m + *s;
                    let r = *m - *s;
                    *m = l;
                    *s = r;
                }
            }
        }
    }
}

/// Exponentially scaled `exp(-x) I0(x)`, `x >= 0` (Abramowitz and Stegun 9.8.1, 9.8.2).
fn i0e(x: f32) -> f32 {
    i0e_i1e(x, (-x).exp()).0
}

/// Exponentially scaled `exp(-x) I1(x)`, `x >= 0` (A&S 9.8.3, 9.8.4).
fn i1e(x: f32) -> f32 {
    i0e_i1e(x, (-x).exp()).1
}

/// [`i0e`] and [`i1e`] of one argument; `e` is `exp(-x)`, used where `x < 3.75` only.
#[inline(always)]
fn i0e_i1e(x: f32, e: f32) -> (f32, f32) {
    let t = x / 3.75;
    let y = t * t;
    let p0 = 1.0
        + y * (3.515_622_9
            + y * (3.089_942_4
                + y * (1.206_749_2 + y * (0.265_973_2 + y * (0.036_076_8 + y * 0.004_581_3)))));
    let p1 = 0.5
        + y * (0.878_905_94
            + y * (0.514_988_69
                + y * (0.150_849_34 + y * (0.026_587_33 + y * (0.003_015_32 + y * 0.000_324_11)))));
    let small = (p0 * e, x * p1 * e);
    let (t, root) = (3.75 / x, x.sqrt());
    let p0 = 0.398_942_28
        + t * (0.013_285_92
            + t * (0.002_253_19
                + t * (-0.001_575_65
                    + t * (0.009_162_81
                        + t * (-0.020_577_06
                            + t * (0.026_355_37 + t * (-0.016_476_33 + t * 0.003_923_77)))))));
    let p1 = 0.398_942_28
        + t * (-0.039_880_24
            + t * (-0.003_620_18
                + t * (0.001_638_01
                    + t * (-0.010_315_55
                        + t * (0.022_829_67
                            + t * (-0.028_953_12 + t * (0.017_876_54 + t * -0.004_200_59)))))));
    if x < 3.75 { small } else { (p0 / root, p1 / root) }
}

/// Speech presence probability with a prior of one half, from the a-priori
/// SNR `xi` and the a-posteriori SNR `gamma`: Gerkmann and Hendriks 2012;
/// the likelihood-ratio form of Cohen and Berdugo 2001.
fn speech_presence(xi: f32, gamma: f32) -> f32 {
    let denom = 1.0 + (1.0 + xi) * (-gamma * xi / (1.0 + xi)).exp();
    if denom.is_finite() && denom > 0.0 {
        1.0 / denom
    } else {
        1.0
    }
}

/// Exponential integral `E1(v) = ∫_v^∞ e^(-t)/t dt`, `v > 0`
/// (Abramowitz and Stegun 5.1.1): its power series below one and the continued
/// fraction of A&S 5.1.22 above, in f64.
fn e1(v: f64) -> f64 {
    if v < 1.0 {
        let mut sum = 0.0;
        let mut term = 1.0;
        for k in 1..=80 {
            term *= -v / k as f64;
            sum += term / k as f64;
            if term.abs() < 1e-18 {
                break;
            }
        }
        return -0.577_215_664_901_532_9 - v.ln() - sum;
    }
    let mut f = 0.0;
    for k in (1..=128).rev() {
        let num = ((k + 1) / 2) as f64;
        let den = if k % 2 == 0 { v } else { 1.0 };
        f = num / (den + f);
    }
    (-v).exp() / (v + f)
}

/// Ephraim and Malah 1985 log-spectral amplitude gain:
/// `xi / (1 + xi) * exp(E1(v) / 2)`, `v = xi / (1 + xi) * gamma`.
fn lsa_gain(xi: f32, gamma: f32) -> f32 {
    let ratio = xi / (1.0 + xi);
    let v = (ratio as f64 * gamma as f64).max(1e-300);
    (ratio as f64 * (0.5 * e1(v)).exp()) as f32
}

/// Cohen and Berdugo 2001 OM-LSA gain: `g_lsa^p * G_min^(1 - p)`.
fn om_lsa_gain(xi: f32, gamma: f32, presence: f32, floor: f32) -> f32 {
    let lsa = lsa_gain(xi, gamma).max(1e-12) as f64;
    let floor = (floor as f64).clamp(1e-12, 1.0);
    let presence = (presence as f64).clamp(0.0, 1.0);
    (presence * lsa.ln() + (1.0 - presence) * floor.ln()).exp() as f32
}


/// Steps of the continued fraction of [`e1`].
const FRACTION_STEPS: u32 = 128;

/// Steps `from`, `from - 1`, ..., 1 of the continued fraction of A&S 5.1.22
/// for `v`, starting from zero.
fn fraction(v: f64, from: u32) -> f64 {
    let mut f = 0.0;
    for k in (1..=from).rev() {
        let num = k.div_ceil(2) as f64;
        let den = if k % 2 == 0 { v } else { 1.0 };
        f = num / (den + f);
    }
    f
}

/// `E1(v)` from the value `f` of its continued fraction.
fn e1_from_fraction(v: f64, f: f64) -> f64 {
    (-v).exp() / (v + f)
}

/// Fractions evaluated side by side: the processor overlaps their divisions,
/// which one chain of 128 dependent steps does not allow.
const LANES: usize = 8;

/// [`fraction`] for `LANES` values at once, carrying on from `f`. Each lane
/// does the operations of the scalar loop, in its order.
fn fraction_lanes(v: &[f64; LANES], f: &mut [f64; LANES], from: u32) {
    for k in (1..=from).rev() {
        let num = k.div_ceil(2) as f64;
        if k % 2 == 0 {
            for l in 0..LANES {
                f[l] = num / (v[l] + f[l]);
            }
        } else {
            for l in 0..LANES {
                f[l] = num / (1.0 + f[l]);
            }
        }
    }
}

/// The sum of the series of [`e1`], `sum_k (-v)^k / (k k!)`, cut after 14 terms:
/// the coefficients `(-1)^k / (k k!)`.
const SERIES: [f64; 14] = [
    -1.0,
    1.0 / 4.0,
    -1.0 / 18.0,
    1.0 / 96.0,
    -1.0 / 600.0,
    1.0 / 4_320.0,
    -1.0 / 35_280.0,
    1.0 / 322_560.0,
    -1.0 / 3_265_920.0,
    1.0 / 36_288_000.0,
    -1.0 / 439_084_800.0,
    1.0 / 5_748_019_200.0,
    -1.0 / 80_951_270_400.0,
    1.0 / 1_220_496_076_800.0,
];

/// A close value of the sum that the series loop of [`e1`] computes, for
/// `0 <= v < 1`, without a division: within 1e-13 of it.
///
/// Both are near the exact sum `S`. The loop: its terms carry a relative
/// rounding error of at most `(2k + 1)` half-units, its partial sums stay
/// below one, and it stops when a term is below 1e-18, so it is within 1e-14
/// of `S`. This polynomial: the terms left out are below `1 / (15 * 15!)`,
/// 5.1e-14, and the rounding of 14 steps on values below 1.4 is under 1e-14.
fn series_close(v: f64, terms: usize) -> f64 {
    let mut s = 0.0;
    for c in SERIES[..terms].iter().rev() {
        s = s * v + c;
    }
    s * v
}

/// Half-width, relative, of the interval around a gain from a close `E1` that
/// must round to one f32: see [`certified_lsa`].
const CLOSE: f64 = 1e-10;

/// The LSA gain from `e1_close`, a value within 1e-11 of the `E1` that the
/// plain path computes, when that is certain to be the plain path's f32;
/// `None` when it is not certain.
///
/// Let `e` be the plain path's `E1`, `y = ratio * exp(e / 2)` its gain before
/// the rounding to f32, and `y'` the same from `e_close`. With the platform's
/// `exp` within 1e-11 (relative) of the true exponential (the module's
/// assumption) and `|e - e_close| <= 1e-11`, the two differ by at most
/// `exp(5e-12) (1 + 1e-11)^2` and two f64 roundings: `|y - y'| < 2.7e-11 y'`.
/// So `y` lies between `y' (1 - CLOSE)` and `y' (1 + CLOSE)`. Rounding to f32
/// is monotone: when both ends round to the same f32, so does `y`. NaN fails
/// the comparison; an overflow to infinity passes it on both ends.
#[inline]
fn certified_lsa(ratio: f32, e1_close: f64) -> Option<f32> {
    let y = ratio as f64 * (0.5 * e1_close).exp();
    let lo = (y * (1.0 - CLOSE)) as f32;
    let hi = (y * (1.0 + CLOSE)) as f32;
    if lo == hi { Some(lo) } else { None }
}

/// The LSA gain for `v < 1`, with the bits of `lsa_from_e1(ratio, e1(v))`.
///
/// The close `E1` shares the logarithm and the first subtraction with the
/// plain path, so the two differ by the difference of the sums, under 1e-13
/// ([`series_close`]), and by the rounding of the last subtraction, under
/// 1.2e-13 since `E1` is below 691 for `v >= 1e-300`.
#[inline]
fn lsa_below_one(ratio: f32, v: f64, fault: u32) -> f32 {
    let terms = if fault & FAULT_SHORT_SERIES != 0 { 4 } else { SERIES.len() };
    let close = -0.577_215_664_901_532_9 - v.ln() - series_close(v, terms);
    match certified_lsa(ratio, close) {
        Some(lsa) => lsa,
        None => {
            #[cfg(test)]
            exact_tests::count_series_fallback();
            lsa_from_e1(ratio, e1(v))
        }
    }
}

/// Largest distance between the `m`-step and `(m + 1)`-step fractions,
/// relative to `v`, at which the `m`-step one is used as a close value. `E1`
/// is `exp(-v) / (v + f)` and at most 0.22 for `v >= 1`, so the close `E1` is
/// then within 2.2e-12 of the plain path's.
const BRACKET: f64 = 1e-11;

/// Where the early end is tried, and at which depth: for `v` at or above the
/// first number, the `m`-step and `(m + 1)`-step fractions with `m` the
/// second. Below the last entry all 128 steps run. The depths are the largest
/// at which a scan of `v` found the two fractions further apart than half of
/// `BRACKET`, plus two; they decide speed only, never the result.
const BRACKETED: [(f64, u32); 5] = [(300.0, 6), (50.0, 10), (16.0, 15), (8.0, 22), (4.0, 36)];

/// Fills in the LSA gain of every parked bin, with the bits of
/// `lsa_from_e1(ratio, e1(v))`.
///
/// Proof of the bracket. One step of the fraction is `f -> num / (den + f)`
/// with `num > 0` and `den >= 1`. For `f >= 0`, under any monotone rounding
/// (IEEE 754 round to nearest is one), the rounded sum does not fall when `f`
/// rises, and the rounded quotient does not rise when its divisor rises: a
/// step never increases when `f` increases, and its result is not negative.
/// Steps `m, ..., 1` together are therefore a monotone map `G`. The full
/// fraction is `G(y)`, where `y` is what steps `128, ..., m + 1` hand over.
/// `y` is one step `m + 1` applied to a value that is not negative, so
/// `0 <= y <= step_{m+1}(0)`. Hence the full value lies between `G(0)`, the
/// `m`-step fraction, and `G(step_{m+1}(0))`, the `(m + 1)`-step fraction.
///
/// So: if the two are the same number, the full value is that number, and
/// the gain follows with the plain operations. If they are within `BRACKET`,
/// the `m`-step fraction gives a close `E1` for [`certified_lsa`]. In every
/// other case, and when that check fails, the bin runs every step.
fn fractions(parked: &mut [Parked], fault: u32) {
    const HALF: usize = LANES / 2;
    let mut full = [0usize; LANES];
    let mut n_full = 0;
    let mut cut = [[0usize; HALF]; BRACKETED.len()];
    let mut n_cut = [0usize; BRACKETED.len()];
    for i in 0..parked.len() {
        let v = parked[i].v;
        if let Some(c) = BRACKETED.iter().position(|&(from, _)| v >= from) {
            cut[c][n_cut[c]] = i;
            n_cut[c] += 1;
            if n_cut[c] == HALF {
                fractions_bracketed(parked, &cut[c], BRACKETED[c].1, fault);
                n_cut[c] = 0;
            }
        } else {
            full[n_full] = i;
            n_full += 1;
            if n_full == LANES {
                fractions_full(parked, &full);
                n_full = 0;
            }
        }
    }
    fractions_full(parked, &full[..n_full]);
    for c in 0..BRACKETED.len() {
        fractions_bracketed(parked, &cut[c][..n_cut[c]], BRACKETED[c].1, fault);
    }
}

/// All 128 steps for up to `LANES` parked bins.
fn fractions_full(parked: &mut [Parked], which: &[usize]) {
    if which.is_empty() {
        return;
    }
    // Lanes without a bin work on 1.0 and are dropped.
    let mut v = [1.0; LANES];
    for (lane, &i) in v.iter_mut().zip(which) {
        *lane = parked[i].v;
    }
    let mut f = [0.0; LANES];
    fraction_lanes(&v, &mut f, FRACTION_STEPS);
    for (&i, f) in which.iter().zip(f) {
        let q = &mut parked[i];
        q.lsa = lsa_from_e1(q.ratio, e1_from_fraction(q.v, f));
    }
}

/// The `m`-step and `(m + 1)`-step fractions for up to `LANES / 2` parked
/// bins, and the gain from them where [`fractions`] allows it.
fn fractions_bracketed(parked: &mut [Parked], which: &[usize], m: u32, fault: u32) {
    const HALF: usize = LANES / 2;
    if which.is_empty() {
        return;
    }
    let m = if fault & FAULT_SHALLOW != 0 { 2 } else { m };
    let unchecked = fault & (FAULT_UNCHECKED | FAULT_SHALLOW) != 0;
    let mut v = [1.0; LANES];
    for (l, &i) in which.iter().enumerate() {
        v[l] = parked[i].v;
        v[HALF + l] = parked[i].v;
    }
    // The upper lanes take step m + 1 first.
    let mut f = [0.0; LANES];
    let num = (m + 1).div_ceil(2) as f64;
    for l in HALF..LANES {
        let den = if (m + 1) % 2 == 0 { v[l] } else { 1.0 };
        f[l] = num / (den + f[l]);
    }
    fraction_lanes(&v, &mut f, m);
    #[cfg(test)]
    let (mut same, mut close, mut fell_back) = (0u64, 0u64, 0u64);
    for (l, &i) in which.iter().enumerate() {
        let q = &mut parked[i];
        let (below, above) = (f[l], f[HALF + l]);
        let lsa = if below.to_bits() == above.to_bits() || unchecked {
            #[cfg(test)]
            {
                same += 1;
            }
            Some(lsa_from_e1(q.ratio, e1_from_fraction(q.v, below)))
        } else if (above - below).abs() <= BRACKET * q.v {
            #[cfg(test)]
            {
                close += 1;
            }
            certified_lsa(q.ratio, e1_from_fraction(q.v, below))
        } else {
            None
        };
        q.lsa = match lsa {
            Some(lsa) => lsa,
            None => {
                #[cfg(test)]
                {
                    fell_back += 1;
                }
                lsa_from_e1(q.ratio, e1_from_fraction(q.v, fraction(q.v, FRACTION_STEPS)))
            }
        };
    }
    #[cfg(test)]
    exact_tests::count_bracketed(same, close, fell_back);
}

/// The LSA gain is the ratio times at most this factor above its exact value
/// `ratio * exp(E1(v) / 2)`, squared: see [`lsa_below_floor`].
const SKIP_MARGIN: f64 = 1.000_003;

/// True only when the LSA gain of the bin (and, for OM-LSA, the weighted gain)
/// is certain to be below the spectral floor `floor`, so that
/// `gain.max(floor)` is `floor` whatever the gain's bits. `om_bound` is the
/// clamped gain floor of OM-LSA, or zero for plain LSA. NaN anywhere gives
/// false.
///
/// The exact LSA gain is `G = ratio * exp(E1(v) / 2)`. Bounds on `exp(E1(v))`:
///
/// * `v < 1`: the series `E1(v) = -gamma_E - ln v + v - v^2/4 + v^3/18 - ...`
///   alternates with falling terms, so `E1(v) <= -gamma_E - ln v + v`, and
///   `e^v <= 1 + v + (e - 2) v^2` on `[0, 1]` because `(e^v - 1 - v) / v^2` has
///   a power series with positive coefficients and is `e - 2` at one. So
///   `exp(E1(v)) <= e^(-gamma_E) (1 + v + (e - 2) v^2) / v`.
/// * `v >= 1`: `E1` falls, so `exp(E1(v)) <= exp(E1(1)) < 1.2454`.
///
/// The bin is skipped when `G^2 * SKIP_MARGIN < floor^2`, tested without a
/// division. `SKIP_MARGIN` is `(1 + 1e-6)^2` and a little more. It covers
/// what separates the gain this module computes from `G`: the rounding of the
/// gain to f32 twice (6e-8 each), the f64 rounding of the series and of this
/// test (under 1e-13), the 128-step fraction's distance from `E1` (under 1e-12
/// relative), and the platform's `ln` and `exp`. With these within 1e-11
/// (relative; the module's assumption, and 2.4e-10 would do here), the
/// computed `E1` is within 2e-7 of the true one (the logarithm is below 691
/// in magnitude because `v >= 1e-300`), the computed gain is within 4e-7
/// (relative) of `G`, and the OM-LSA mean, a mean of two logarithms that are
/// each at most `ln` of the larger gain, is within 4e-7 of `max(G, om_bound)`.
#[inline(always)]
fn lsa_below_floor(ratio: f32, v: f64, om_bound: f64, floor: f32, margin: f64) -> bool {
    /// `e^(-gamma_E)`, rounded up.
    const C: f64 = 0.561_459_5;
    /// `e - 2`, rounded up.
    const E2: f64 = 0.718_281_9;
    /// `exp(E1(1))`, rounded up.
    const ABOVE_ONE: f64 = 1.2454;
    let r = ratio as f64;
    let fl = floor as f64;
    let g2 = r * r * margin;
    let fl2 = fl * fl;
    // Both bounds and then a choice: no branch, so a loop of these can be vectorised.
    let below_one = g2 * C * (1.0 + v + E2 * v * v) < fl2 * v;
    let above_one = g2 * ABOVE_ONE < fl2;
    let lsa_below = if v < 1.0 { below_one } else { above_one };
    lsa_below & (om_bound * om_bound * margin < fl2)
}

/// Ephraim and Malah 1985 log-spectral amplitude gain from the ratio
/// `xi / (1 + xi)` and `E1(v)`: `ratio * exp(E1(v) / 2)`.
fn lsa_from_e1(ratio: f32, e1: f64) -> f32 {
    (ratio as f64 * (0.5 * e1).exp()) as f32
}

/// The OM-LSA gain with the logarithm of the clamped floor already taken: the
/// floor is one number per frame, and its logarithm one number with it.
fn om_lsa_with(lsa: f32, presence: f32, ln_floor: f64) -> f32 {
    let lsa = lsa.max(1e-12) as f64;
    let presence = (presence as f64).clamp(0.0, 1.0);
    (presence * lsa.ln() + (1.0 - presence) * ln_floor).exp() as f32
}

// Faults for the negative controls of the tests; never set outside them.
/// Flip the lowest bit of one gain per frame.
const FAULT_GAIN_BIT: u32 = 1;
/// The floor skip with a bound four times too low.
const FAULT_UNSOUND_SKIP: u32 = 2;
/// Take the `m`-step fraction without any check.
const FAULT_UNCHECKED: u32 = 4;
/// Take the two-step fraction without any check.
const FAULT_SHALLOW: u32 = 8;
/// Cut the series polynomial to four terms and trust it as before.
const FAULT_SHORT_SERIES: u32 = 16;

#[cfg(test)]
fn fault_bits() -> u32 {
    exact_tests::FAULT.with(|f| f.get())
}

#[cfg(not(test))]
#[inline(always)]
fn fault_bits() -> u32 {
    0
}

/// What the bin loops need of one frame.
#[derive(Clone, Copy)]
struct Frame {
    p: RepairParams,
    g_floor: f32,
    tracked: bool,
    /// The tracker starts with this frame.
    fresh: bool,
    smooth_coef: f32,
    xi_min: f32,
    use_ms: bool,
}

impl ChannelState {
    /// The noise power of bin `k` for a frame whose power there is `pw`: the
    /// profile, or one step of the tracker.
    #[inline(always)]
    fn noise(&mut self, k: usize, pw: f32, f: &Frame) -> f32 {
        if !f.tracked {
            return self.profile[k].max(1e-20);
        }
        let p = &f.p;
        let n = if f.fresh {
            // Start from the profile if there is one, else from this frame.
            let init = if self.profile_frames > 0 {
                if f.use_ms {
                    self.profile_ms[k]
                } else {
                    self.profile[k]
                }
            } else {
                pw
            }
            .max(TINY);
            self.track[k] = init;
            self.track_smooth[k] = init;
            init
        } else {
            let n_prev = self.track[k].max(TINY);
            let gamma = pw / n_prev;
            let ml = (gamma - 1.0).max(0.0);
            let xi = if p.decision_directed {
                p.dd_alpha * self.prev_clean[k] / n_prev + (1.0 - p.dd_alpha) * ml
            } else {
                ml
            }
            .clamp(f.xi_min, XI_MAX);
            let presence = speech_presence(xi, gamma);
            let n_new = (presence * n_prev + (1.0 - presence) * pw).max(TINY);
            self.track[k] = if n_new.is_finite() { n_new } else { n_prev };
            let smooth = self.track_smooth[k];
            self.track_smooth[k] = f.smooth_coef * smooth + (1.0 - f.smooth_coef) * self.track[k];
            if self.finalized as usize == TRACK_SLOTS {
                self.min_cache[k] * TRACK_BIAS
            } else {
                self.track_smooth[k]
            }
        };
        self.sub_sum[k] += self.track_smooth[k];
        n
    }
}

/// The a-posteriori SNR, the a-priori SNR, the spectral floor and the ratio
/// `xi / (1 + xi)` of every bin: the arithmetic of the plain loop, bin by
/// bin. Nothing in the loop calls or branches, and each slice is an argument
/// of its own so that the compiler knows none overlaps another: it may then
/// do several bins at once, each with the same operations.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
fn lsa_ratios(
    p: &RepairParams,
    xi_min: f32,
    pw: &[f32],
    n: &[f32],
    prev_clean: &[f32],
    gamma: &mut [f32],
    xi: &mut [f32],
    floor: &mut [f32],
    ratio: &mut [f32],
) {
    let (alpha, beta, dd_alpha) = (p.over_subtraction, p.spectral_floor, p.dd_alpha);
    let nb = pw.len();
    let (n, prev_clean) = (&n[..nb], &prev_clean[..nb]);
    let (gamma, xi, floor, ratio) = (&mut gamma[..nb], &mut xi[..nb], &mut floor[..nb], &mut ratio[..nb]);
    for k in 0..nb {
        let an = alpha * n[k];
        let g = pw[k] / an;
        let ml = (g - 1.0).max(0.0);
        let x = if p.decision_directed {
            dd_alpha * prev_clean[k] / an + (1.0 - dd_alpha) * ml
        } else {
            ml
        }
        .clamp(xi_min, XI_MAX);
        gamma[k] = g;
        xi[k] = x;
        floor[k] = (beta * n[k] / pw[k]).sqrt();
        ratio[k] = x / (1.0 + x);
    }
}

/// The two LSA rules, with the bits of the plain loop: the bins the
/// spectral floor decides are skipped, the others take a close value where
/// the rounding to f32 hides it, and the continued fractions run side by side
/// after the loop. A bin's values depend on no other bin, so the order of
/// evaluation is free. (For a bin without power the plain loop computes no
/// SNR; here it is computed and not used.)
fn lsa_gains(
    s: &mut ChannelState,
    raw: &mut [f32],
    parked: &mut [Parked],
    w: &mut LsaScratch,
    bins: &[Complex<f32>],
    f: &Frame,
) {
    let p = &f.p;
    let g_floor = f.g_floor;
    let nb = bins.len();
    let om = p.rule == GainRule::OmLsa;
    // OM-LSA is a weighted geometric mean of the LSA gain and this floor, so
    // it is below the spectral floor only when both are.
    let om_bound = if om { (g_floor as f64).clamp(1e-12, 1.0) } else { 0.0 };
    let fault = fault_bits();
    let skip_margin = if fault & FAULT_UNSOUND_SKIP != 0 { SKIP_MARGIN / 16.0 } else { SKIP_MARGIN };
    for k in 0..nb {
        let x = bins[k];
        let pw = x.re * x.re + x.im * x.im;
        w.pw[k] = pw;
        w.n[k] = s.noise(k, pw, f);
    }
    lsa_ratios(p, f.xi_min, &w.pw[..nb], &w.n, &s.prev_clean, &mut w.gamma, &mut w.xi, &mut w.floor, &mut w.ratio);
    lsa_keep(&w.pw[..nb], &w.gamma, &w.ratio, &w.floor, om_bound, skip_margin, &mut w.v, &mut w.keep);
    // The bins that need a gain, sorted by the way E1 is computed. Every bin
    // is written to both lists; a list grows only when the bin belongs to it.
    let (mut n_series, mut n_parked) = (0, 0);
    for k in 0..nb {
        let v = w.v[k];
        let keep = w.keep[k] != 0;
        let above = v >= 1.0;
        w.series[n_series] = k as u32;
        n_series += (keep & !above) as usize;
        parked[n_parked] = Parked { v, k: k as u32, ratio: w.ratio[k], lsa: 0.0 };
        n_parked += (keep & above) as usize;
    }
    // Any gain below the floor gives the same maximum: zero stands for it.
    w.gain[..nb].fill(0.0);
    // `om_lsa_from` takes this logarithm per bin, of the same number.
    let ln_floor = if om { om_bound.ln() } else { 0.0 };
    for &k in &w.series[..n_series] {
        let k = k as usize;
        let lsa = lsa_below_one(w.ratio[k], w.v[k], fault);
        w.gain[k] = if om { om_lsa_with(lsa, speech_presence(w.xi[k], w.gamma[k]), ln_floor) } else { lsa };
    }
    fractions(&mut parked[..n_parked], fault);
    for q in &parked[..n_parked] {
        let k = q.k as usize;
        w.gain[k] = if om { om_lsa_with(q.lsa, speech_presence(w.xi[k], w.gamma[k]), ln_floor) } else { q.lsa };
    }
    #[cfg(test)]
    {
        let with_power = w.pw[..nb].iter().filter(|&&pw| has_power(pw)).count();
        exact_tests::count((with_power - n_series - n_parked) as u64, n_series as u64, n_parked as u64);
    }
    let (pw, floor, gain) = (&w.pw[..nb], &w.floor[..nb], &w.gain[..nb]);
    let (prev_clean, raw) = (&mut s.prev_clean[..nb], &mut raw[..nb]);
    for k in 0..nb {
        let g = if pw[k] <= TINY { 1.0 } else { gain[k].max(floor[k]).min(1.0) };
        prev_clean[k] = g * g * pw[k];
        raw[k] = if g.is_finite() { g.clamp(g_floor, 1.0) } else { 1.0 };
    }
}

/// Not `pw <= TINY`, the plain loop's test for a bin without power: true
/// for a NaN as well.
#[inline(always)]
fn has_power(pw: f32) -> bool {
    (pw > TINY) | pw.is_nan()
}

/// `v` of every bin, and whether the bin needs the rule's gain: it has power
/// and [`lsa_below_floor`] does not settle it. No call and no branch per bin.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
fn lsa_keep(
    pw: &[f32],
    gamma: &[f32],
    ratio: &[f32],
    floor: &[f32],
    om_bound: f64,
    margin: f64,
    v: &mut [f64],
    keep: &mut [u8],
) {
    let nb = pw.len();
    let (gamma, ratio, floor) = (&gamma[..nb], &ratio[..nb], &floor[..nb]);
    let (v, keep) = (&mut v[..nb], &mut keep[..nb]);
    for k in 0..nb {
        let x = (ratio[k] as f64 * gamma[k] as f64).max(1e-300);
        v[k] = x;
        keep[k] = (has_power(pw[k]) & !lsa_below_floor(ratio[k], x, om_bound, floor[k], margin)) as u8;
    }
}


impl Core {
    fn legacy_lsa_frame(&mut self, channel: usize, bins: &[Complex<f32>], use_ms: bool) -> bool {
            let nb = self.bins;
            if bins.len() != nb || channel >= self.ch.len() {
                return false;
            }
            let warm = self.ch[channel].warm;
            if warm < self.warm_frames {
                self.ch[channel].warm = warm + 1;
            }
            if self.learning {
                let s = &mut self.ch[channel];
                // Frames that still hold the zeros of start-up are not noise.
                if warm >= self.warm_frames {
                    for (a, x) in s.sum.iter_mut().zip(bins.iter()) {
                        *a += (x.re * x.re + x.im * x.im) as f64;
                    }
                    s.sum_frames = s.sum_frames.saturating_add(1);
                }
                self.bypass_frame(channel, bins);
                return false;
            }
            let tracked = self.params.noise_source == NoiseSource::Tracked;
            if !self.active() || (!tracked && self.ch[channel].profile_frames == 0) {
                self.bypass_frame(channel, bins);
                return false;
            }

            let p = self.params;
            let g_floor = self.g_floor;
            let s = &mut self.ch[channel];
            let fresh = tracked && !s.track_ready;

            // One ring of completed sub-block means over the long minimum window.
            let sub_len = ((p.track_window_ms * 1e-3 * self.sample_rate / self.hop as f32).round()
                as usize
                / TRACK_SLOTS)
                .max(1);
            if tracked {
                if fresh {
                    s.min_hist.fill(f32::INFINITY);
                    s.sub_sum.fill(0.0);
                    s.sub_count = 0;
                    s.finalized = 0;
                    s.min_phase = 0;
                    s.min_slot = 0;
                }
                if s.min_phase == 0 {
                    if s.sub_count > 0 {
                        let inv = 1.0 / s.sub_count as f32;
                        for k in 0..nb {
                            s.min_hist[k * TRACK_SLOTS + s.min_slot] = s.sub_sum[k] * inv;
                            s.sub_sum[k] = 0.0;
                        }
                        s.finalized = (s.finalized + 1).min(TRACK_SLOTS as u8);
                        if s.finalized as usize == TRACK_SLOTS {
                            // The slots change only here, so the minimum the bin
                            // loop reads is folded here, in the same order. Every
                            // place that clears the slots also zeroes `finalized`.
                            for k in 0..nb {
                                let hist = &s.min_hist[k * TRACK_SLOTS..(k + 1) * TRACK_SLOTS];
                                s.min_cache[k] = hist.iter().copied().fold(f32::INFINITY, f32::min);
                            }
                        }
                    }
                    s.sub_count = 0;
                    s.min_slot = (s.min_slot + 1) % TRACK_SLOTS;
                }
            }
            let frame = Frame {
                p,
                g_floor,
                tracked,
                fresh,
                smooth_coef: self.track_smoothing,
                xi_min: self.xi_min,
                use_ms,
            };
            lsa_gains(s, &mut self.raw, &mut self.parked, &mut self.lsa, bins, &frame);
            if fault_bits() & FAULT_GAIN_BIT != 0 {
                self.raw[nb / 2] = f32::from_bits(self.raw[nb / 2].to_bits() ^ 1);
            }
            if tracked {
                s.sub_count += 1;
                s.track_ready = true;
                s.min_phase = (s.min_phase + 1) % sub_len as u32;
            }
            // Frequency smoothing.
            smooth_bins(&self.raw[..nb], &mut self.sm[..nb], p.freq_smooth_bins);
            // Time smoothing and application.
            smooth_time(&self.sm[..nb], &mut s.gain, &mut self.out_gain, self.att, self.rel, g_floor);
            true
        }
}

/// Settings for [`SpectralRepair::new`].
/// # Example
///
/// ```
/// use openplugin_dsp::spectral_repair::RepairConfig;
///
/// let config = RepairConfig::new(48_000.0, 2, 2048);
/// assert_eq!(config.hop, 512);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RepairConfig {
    /// Sample rate, Hz; one that is not finite and positive counts as 48 kHz.
    pub sample_rate: f32,
    /// Channel count; 0 counts as 1.
    pub channels: usize,
    /// STFT frame, a power of two of at least 4 (2048 at 48 kHz is typical).
    pub frame: usize,
    /// STFT hop; `frame / 4` keeps the sqrt-Hann pair exactly COLA.
    pub hop: usize,
}

impl RepairConfig {
    /// A configuration with the hop at `frame / 4`.
    pub fn new(sample_rate: f32, channels: usize, frame: usize) -> Self {
        Self { sample_rate, channels, frame, hop: frame / 4 }
    }
}

/// Spectral gate and learned-profile noise reduction.
/// `new` allocates everything; processing, learning and `load_profile` do
/// not. Feed it on the audio thread; `save_profile` allocates.
///
/// # Example
///
/// ```
/// use openplugin_dsp::spectral_repair::{RepairConfig, SpectralRepair};
///
/// let mut repair = SpectralRepair::new(RepairConfig::new(48_000.0, 1, 1024)).unwrap();
///
/// // Learn the noise from a passage of noise only.
/// let noise: Vec<f32> = (0..24_000u32)
///     .map(|n| (n.wrapping_mul(2_654_435_761) >> 8) as f32 / 16_777_216.0 * 0.02 - 0.01)
///     .collect();
/// let mut out = vec![0.0f32; noise.len()];
/// repair.start_learning();
/// repair.process(0, &noise, &mut out);
/// assert!(repair.stop_learning());
///
/// // Now the same noise is reduced.
/// repair.process(0, &noise, &mut out);
/// let energy = |x: &[f32]| x.iter().map(|s| s * s).sum::<f32>();
/// assert!(energy(&out[12_000..]) < energy(&noise[12_000..]));
/// assert_eq!(repair.latency(), 1024);
/// ```
pub struct SpectralRepair {
    pub(crate) stft: Stft,
    pub(crate) core: Core,
    frame: usize,
    hop: usize,
}

impl SpectralRepair {
    /// Prepare: allocates everything. Sqrt-Hann analysis and synthesis.
    pub fn new(config: RepairConfig) -> Result<Self, StftError> {
        let channels = config.channels.max(1);
        let stft = Stft::new(channels, Self::stft_config(config.frame, config.hop))?;
        let bins = stft.bins();
        let sr = if config.sample_rate.is_finite() && config.sample_rate > 0.0 {
            config.sample_rate
        } else {
            48_000.0
        };
        let mut bin_band = vec![0usize; bins];
        let mut band_counts = [0usize; NUM_BARK];
        for (k, b_out) in bin_band.iter_mut().enumerate() {
            let f_hz = k as f32 * sr / config.frame as f32;
            let z = 13.0 * (0.000_76 * f_hz).atan() + 3.5 * ((f_hz / 7500.0).powi(2)).atan();
            let b = (z.floor() as usize).min(NUM_BARK - 1);
            *b_out = b;
            band_counts[b] += 1;
        }
        let mut spread = [0.0f32; NUM_BARK * NUM_BARK];
        for i in 0..NUM_BARK {
            let mut row_sum = 0.0f32;
            for j in 0..NUM_BARK {
                let dz = i as f32 - j as f32;
                let t = dz + 0.474;
                let db = 15.81 + 7.5 * t - 17.5 * (1.0 + t * t).sqrt();
                let w = 10f32.powf(db / 10.0);
                spread[i * NUM_BARK + j] = w;
                row_sum += w;
            }
            if row_sum > 0.0 {
                for j in 0..NUM_BARK {
                    spread[i * NUM_BARK + j] /= row_sum;
                }
            }
        }
        let mut core = Core {
            bins,
            warm_frames: (config.frame / config.hop.max(1)) as u32,
            ch: (0..channels)
                .map(|_| ChannelState {
                    profile: vec![0.0; bins],
                    profile_ms: vec![0.0; bins],
                    profile_frames: 0,
                    sum: vec![0.0; bins],
                    sum_ms: vec![0.0; bins],
                    sum_frames: 0,
                    sum_ms_frames: 0,
                    gain: vec![1.0; bins],
                    prev_clean: vec![0.0; bins],
                    prev_pw: vec![0.0; bins],
                    bin_hold: vec![0; bins],
                    flux_avg: 0.0,
                    warm: 0,
                    track: vec![0.0; bins],
                    track_smooth: vec![0.0; bins],
                    min_hist: vec![f32::INFINITY; bins * TRACK_SLOTS],
                    min_cache: vec![0.0; bins],
                    sub_sum: vec![0.0; bins],
                    sub_count: 0,
                    finalized: 0,
                    track_ready: false,
                    min_phase: 0,
                    min_slot: 0,
                })
                .collect(),
            raw: vec![1.0; bins],
            sm: vec![1.0; bins],
            parked: vec![Parked::default(); bins],
            lsa: LsaScratch::new(bins),
            out_gain: vec![1.0; bins],
            link_gain: vec![1.0; bins],
            pw_buf: vec![0.0; bins],
            n_buf: vec![0.0; bins],
            bin_band,
            band_counts,
            spread,
            params: RepairParams::default(),
            att: 0.0,
            rel: 0.0,
            g_min: 1.0,
            g_floor: 1.0,
            xi_min: XI_MIN,
            track_smoothing: (-(config.hop as f32) / (sr * TRACK_SMOOTH_MS * 1e-3)).exp(),
            thr: 1.0,
            hold_frames: 0,
            learning: false,
            sample_rate: sr,
            hop: config.hop,
        };
        core.apply_params(RepairParams::default());
        Ok(Self { stft, core, frame: config.frame, hop: config.hop })
    }

    /// The STFT configuration used for `frame` and `hop`. A plain [`Stft`] built
    /// from it with [`crate::Identity`] is the reference for the identity path.
    pub fn stft_config(frame: usize, hop: usize) -> StftConfig {
        StftConfig {
            frame,
            hop,
            analysis: WindowKind::SqrtHann,
            synthesis: WindowKind::SqrtHann,
        }
    }

    /// The parameters in use (after clamping).
    pub fn params(&self) -> RepairParams {
        self.core.params
    }

    /// Applies parameters: out-of-range values are clamped and non-finite ones
    /// ignored. Realtime-safe.
    pub fn set_params(&mut self, p: RepairParams) {
        self.core.apply_params(p);
    }

    /// Latency in samples for `Plugin::latency`: the STFT's.
    pub fn latency(&self) -> usize {
        self.stft.latency()
    }

    /// The channel count (at least 1).
    pub fn channels(&self) -> usize {
        self.core.ch.len()
    }

    /// Bins per spectrum, `frame / 2 + 1`.
    pub fn bins(&self) -> usize {
        self.core.bins
    }

    /// The STFT frame size, samples.
    pub fn frame(&self) -> usize {
        self.frame
    }

    /// The STFT hop, samples.
    pub fn hop(&self) -> usize {
        self.hop
    }

    /// Clear signal history and gain state; the profile is kept.
    pub fn reset(&mut self) {
        self.stft.reset();
        for c in &mut self.core.ch {
            c.gain.fill(1.0);
            c.prev_clean.fill(0.0);
            c.prev_pw.fill(0.0);
            c.bin_hold.fill(0);
            c.flux_avg = 0.0;
            c.warm = 0;
            c.reset_tracker();
        }
    }

    /// Begin a learn period: the accumulators are cleared, the old profile
    /// stays in use until [`Self::stop_learning`]. Audio passes unchanged.
    pub fn start_learning(&mut self) {
        for c in &mut self.core.ch {
            c.sum.fill(0.0);
            c.sum_ms.fill(0.0);
            c.sum_frames = 0;
            c.sum_ms_frames = 0;
        }
        self.core.learning = true;
    }

    /// End the learn period. A channel that saw at least one frame gets the mean
    /// power as its profile; others keep theirs. Returns whether channel 0 did.
    ///
    /// The mid/side powers follow: frames that came through
    /// [`Self::process_stereo`] give measured ones; when channel 0 or 1 got a
    /// new profile through the per-channel calls only, they are derived as
    /// `(P_L + P_R) / 4`; a period with no frames keeps them.
    pub fn stop_learning(&mut self) -> bool {
        self.core.learning = false;
        let mut pair_learned = false;
        for (i, c) in self.core.ch.iter_mut().enumerate() {
            if c.sum_frames > 0 {
                pair_learned |= i < 2;
                let inv = 1.0 / c.sum_frames as f64;
                for (p, s) in c.profile.iter_mut().zip(&c.sum) {
                    let v = (*s * inv) as f32;
                    *p = if v.is_finite() { v } else { 0.0 };
                }
                c.profile_frames = c.sum_frames;
                c.track_ready = false;
            }
            if c.sum_ms_frames > 0 {
                let inv = 1.0 / c.sum_ms_frames as f64;
                for (p, s) in c.profile_ms.iter_mut().zip(&c.sum_ms) {
                    let v = (*s * inv) as f32;
                    *p = if v.is_finite() { v } else { 0.0 };
                }
            }
        }
        if pair_learned && self.core.ch[0].sum_ms_frames == 0 {
            self.core.derive_mid_side();
        }
        self.core.ch[0].sum_frames > 0
    }

    /// Whether a learn period is running.
    pub fn is_learning(&self) -> bool {
        self.core.learning
    }

    /// Frames averaged into the profile of `channel` (0 when there is none).
    pub fn profile_frames(&self, channel: usize) -> u32 {
        self.core.ch.get(channel).map_or(0, |c| c.profile_frames)
    }

    /// The learned mean power per bin of `channel` (windowed-DFT units).
    pub fn profile(&self, channel: usize) -> Option<&[f32]> {
        self.core
            .ch
            .get(channel)
            .filter(|c| c.profile_frames > 0)
            .map(|c| &c.profile[..])
    }

    /// Forget every profile.
    pub fn clear_profile(&mut self) {
        for c in &mut self.core.ch {
            c.profile.fill(0.0);
            c.profile_ms.fill(0.0);
            c.profile_frames = 0;
            c.track_ready = false;
        }
    }

    /// Install a profile for `channel` from powers per bin (`bins()` values,
    /// finite and not negative). Returns false and changes nothing otherwise.
    /// A profile for channel 0 or 1 is a new left/right profile: with two or
    /// more channels the mid/side powers are derived again as
    /// `(P_L + P_R) / 4`, as for version 1 bytes. A profile for a further
    /// channel leaves them as they are.
    pub fn set_profile(&mut self, channel: usize, power: &[f32]) -> bool {
        let bins = self.core.bins;
        let Some(c) = self.core.ch.get_mut(channel) else { return false };
        if power.len() != bins || power.iter().any(|v| !v.is_finite() || *v < 0.0) {
            return false;
        }
        c.profile.copy_from_slice(power);
        c.profile_frames = 1;
        c.track_ready = false;
        // Mid and side are of channels 0 and 1 alone.
        if channel < 2 {
            self.core.derive_mid_side();
        }
        true
    }

    /// Profile bytes: `"OPNP"`, version, frame, hop, channels, then per
    /// channel a frame count and `bins` f32 powers, then an FNV-1a checksum of
    /// everything before it. All little-endian. A one-channel instance writes
    /// version 1. With two or more channels the version is 2, and `bins` mid
    /// powers and `bins` side powers of channels 0 and 1 stand between the
    /// last channel and the checksum. Allocates; not for the audio thread.
    pub fn save_profile(&self) -> Vec<u8> {
        let pair = self.core.ch.len() >= 2;
        let mut out = Vec::with_capacity(
            24 + self.core.ch.len() * (4 + 4 * self.core.bins) + if pair { 8 * self.core.bins } else { 0 },
        );
        out.extend_from_slice(&MAGIC);
        let version = if pair { VERSION_MS } else { VERSION };
        for v in [version, self.frame as u32, self.hop as u32, self.core.ch.len() as u32] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for c in &self.core.ch {
            out.extend_from_slice(&c.profile_frames.to_le_bytes());
            for p in &c.profile {
                out.extend_from_slice(&p.to_le_bytes());
            }
        }
        if pair {
            for c in &self.core.ch[..2] {
                for p in &c.profile_ms {
                    out.extend_from_slice(&p.to_le_bytes());
                }
            }
        }
        let sum = fnv1a(&out);
        out.extend_from_slice(&sum.to_le_bytes());
        out
    }

    /// Load bytes from [`Self::save_profile`], version 1 or 2. All-or-nothing:
    /// on any error the current profile is unchanged. Does not allocate.
    ///
    /// Version 1 bytes for two or more channels hold no mid/side powers: they
    /// are derived as `(P_L + P_R) / 4`, the same every time, so
    /// [`StereoLink::MidSide`] then works from an estimate (see "Profile" in
    /// the module docs).
    pub fn load_profile(&mut self, bytes: &[u8]) -> Result<(), ProfileError> {
        let bins = self.core.bins;
        let channels = self.core.ch.len();
        if bytes.len() < 20 {
            return Err(ProfileError::Truncated);
        }
        if bytes[..4] != MAGIC {
            return Err(ProfileError::BadMagic);
        }
        let u32_at = |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
        let version = u32_at(4);
        if version != VERSION && version != VERSION_MS {
            return Err(ProfileError::UnsupportedVersion(version));
        }
        let has_ms = version == VERSION_MS;
        if u32_at(8) as usize != self.frame
            || u32_at(12) as usize != self.hop
            || u32_at(16) as usize != channels
        {
            return Err(ProfileError::Mismatch);
        }
        // Mid and side belong to a pair of channels.
        if has_ms && channels < 2 {
            return Err(ProfileError::Mismatch);
        }
        let want = 20 + channels * (4 + 4 * bins) + if has_ms { 8 * bins } else { 0 } + 4;
        if bytes.len() < want {
            return Err(ProfileError::Truncated);
        }
        if bytes.len() > want || fnv1a(&bytes[..want - 4]) != u32_at(want - 4) {
            return Err(ProfileError::Corrupt);
        }
        // Validate everything before writing anything.
        let mut at = 20;
        for _ in 0..channels {
            let frames = u32_at(at);
            at += 4;
            for _ in 0..bins {
                let v = f32::from_bits(u32_at(at));
                at += 4;
                if !v.is_finite() || v < 0.0 || (frames == 0 && v != 0.0) {
                    return Err(ProfileError::BadValue);
                }
            }
        }
        if has_ms {
            for _ in 0..2 * bins {
                let v = f32::from_bits(u32_at(at));
                at += 4;
                if !v.is_finite() || v < 0.0 {
                    return Err(ProfileError::BadValue);
                }
            }
        }
        let mut at = 20;
        for c in &mut self.core.ch {
            c.profile_frames = u32_at(at);
            at += 4;
            for p in c.profile.iter_mut() {
                *p = f32::from_bits(u32_at(at));
                at += 4;
            }
            c.track_ready = false;
        }
        if has_ms {
            for c in &mut self.core.ch[..2] {
                for p in c.profile_ms.iter_mut() {
                    *p = f32::from_bits(u32_at(at));
                    at += 4;
                }
            }
        } else {
            self.core.derive_mid_side();
        }
        Ok(())
    }

    /// Process `input` into `output` (same length) for one channel.
    pub fn process(&mut self, channel: usize, input: &[f32], output: &mut [f32]) {
        let channel = channel.min(self.core.ch.len() - 1);
        self.stft.process(channel, input, output, &mut self.core);
    }

    /// Process a buffer in place for one channel.
    pub fn process_in_place(&mut self, channel: usize, buffer: &mut [f32]) {
        let channel = channel.min(self.core.ch.len() - 1);
        self.stft.process_in_place(channel, buffer, &mut self.core);
    }

    /// Process paired stereo buffers in place through channels 0 and 1, using
    /// [`RepairParams::stereo_link`]; further channels are not touched.
    ///
    /// At the edges, as in [`Stft::process_stereo`]: on a one-channel instance
    /// `left` is processed as channel 0 and `right` is silenced; of buffers
    /// of unequal length the common part is processed and the rest of the
    /// longer one silenced; and after per-channel calls that left the pair at
    /// different points of its hop, the two are brought together within one
    /// hop at the fixed latency.
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32]) {
        if self.core.ch.len() < 2 {
            self.process_in_place(0, left);
            right.fill(0.0);
            return;
        }
        self.stft.process_stereo(left, right, &mut self.core);
    }

    /// One sample in, one out, delayed by [`Self::latency`].
    pub fn tick(&mut self, channel: usize, x: f32) -> f32 {
        let channel = channel.min(self.core.ch.len() - 1);
        self.stft.tick(channel, x, &mut self.core)
    }
}

fn fnv1a(bytes: &[u8]) -> u32 {
    let mut h = 0x811c_9dc5u32;
    for b in bytes {
        h ^= *b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Power series for I_nu(x) in f64.
    fn series(nu: u32, x: f64) -> f64 {
        let mut term = (x / 2.0).powi(nu as i32) / (1..=nu).map(|k| k as f64).product::<f64>();
        let mut sum = term;
        for k in 1..400 {
            term *= (x * x / 4.0) / (k as f64 * (k + nu) as f64);
            sum += term;
        }
        sum
    }

    #[test]
    fn scaled_bessel_matches_series() {
        for &x in &[0.0f32, 0.1, 0.5, 1.0, 2.0, 3.0, 3.7, 3.8, 5.0, 10.0, 25.0, 60.0] {
            let want0 = series(0, x as f64) * (-(x as f64)).exp();
            let want1 = series(1, x as f64) * (-(x as f64)).exp();
            assert!((i0e(x) as f64 - want0).abs() < 2e-6 * want0.max(1e-3), "i0e({x})");
            assert!((i1e(x) as f64 - want1).abs() < 2e-6 * want1.max(1e-3) + 1e-7, "i1e({x})");
        }
    }

    #[test]
    fn mmse_gain_limits() {
        let gain = |xi: f32, gamma: f32| {
            let v = xi / (1.0 + xi) * gamma;
            0.886_226_9 * v.sqrt() / gamma * ((1.0 + v) * i0e(0.5 * v) + v * i1e(0.5 * v))
        };
        // High SNR: the gain tends to the Wiener gain, which tends to 1.
        assert!((gain(1000.0, 1001.0) - 1.0).abs() < 0.01);
        assert!(gain(0.003, 1.0) < 0.25);
        // Hand value: xi = 1, gamma = 1 gives v = 0.5 and 0.886 sqrt(0.5) (1.5 I0e(.25) + .5 I1e(.25)).
        let g = gain(1.0, 1.0);
        let v = 0.5f64;
        let want = 0.5 * std::f64::consts::PI.sqrt() * v.sqrt()
            * (-v / 2.0).exp()
            * ((1.0 + v) * series(0, v / 2.0) + v * series(1, v / 2.0));
        assert!((g as f64 - want).abs() < 1e-5, "{g} vs {want}");
    }

    #[test]
    fn exponential_integral_and_lsa_limits() {
        // Known values of E1: the series below one, the continued fraction above.
        for (x, want) in [
            (0.5f64, 0.559_773_594_776_065_8),
            (1.0, 0.219_383_934_395_520_3),
            (2.0, 0.048_900_510_708_061_12),
            (5.0, 0.001_148_295_591_275_115_8),
            (10.0, 4.156_968_929_684_525e-6),
        ] {
            let got = e1(x);
            assert!((got - want).abs() < 1e-6 * want.max(1e-12), "E1({x}): {got} vs {want}");
        }
        // High SNR: the LSA gain tends to the Wiener gain, which tends to 1.
        assert!((lsa_gain(1000.0, 1001.0) - 1.0).abs() < 0.01);
        assert!(lsa_gain(0.003, 1.0) < 0.25);
        // OM-LSA is the LSA gain at presence 1 and the floor at presence 0.
        let lsa = lsa_gain(1.0, 2.0);
        assert!((om_lsa_gain(1.0, 2.0, 1.0, 0.1) - lsa).abs() < 1e-5);
        assert!((om_lsa_gain(1.0, 2.0, 0.0, 0.1) - 0.1).abs() < 1e-5);
        // Presence probability: 1 at high SNR, about 1/2 at the noise-only
        // a-posteriori SNR of 0 dB with a tiny a-priori SNR.
        assert!((speech_presence(1000.0, 1000.0) - 1.0).abs() < 1e-4);
        assert!(speech_presence(0.003, 0.0) < 0.5);
    }

    #[test]
    fn bad_bytes_refused() {
        let mut r = SpectralRepair::new(RepairConfig::new(48_000.0, 1, 64)).unwrap();
        assert_eq!(r.load_profile(&[]), Err(ProfileError::Truncated));
        assert_eq!(r.load_profile(&[0u8; 40]), Err(ProfileError::BadMagic));
        assert!(r.set_profile(0, &vec![1.0; r.bins()]));
        let good = r.save_profile();
        assert_eq!(r.load_profile(&good), Ok(()));
    }

    /// A one-channel instance with a flat profile of power one, and one frame
    /// of its bins to fill.
    fn flat(p: RepairParams) -> (SpectralRepair, Vec<Complex<f32>>) {
        let mut r = SpectralRepair::new(RepairConfig::new(48_000.0, 1, 2048)).unwrap();
        let bins = r.bins();
        assert!(r.set_profile(0, &vec![1.0; bins]));
        r.set_params(p);
        (r, vec![Complex::new(0.0, 0.0); bins])
    }

    #[test]
    fn transient_preservation_opens_no_bin_of_stationary_noise() {
        let (mut r, mut frame) = flat(RepairParams::music());
        let mut seed = 1u32;
        let mut opened = 0;
        for t in 0..400 {
            // Noise at the profile's level: per bin an exponential power of mean one.
            for bin in frame.iter_mut() {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let u = ((seed >> 8) as f32 + 1.0) / 16_777_217.0;
                *bin = Complex::new((-u.ln()).sqrt(), 0.0);
            }
            assert!(r.core.compute_frame_gains(0, &frame, false));
            // The first frames after silence are an onset, and the flux average settles.
            if t >= 50 {
                opened += r.core.ch[0].bin_hold.iter().filter(|h| **h > 0).count();
            }
        }
        assert_eq!(opened, 0, "bins of stationary noise were held open");
    }

    #[test]
    fn an_onset_gets_the_instant_attack_with_a_zero_hold_time() {
        let (mut r, mut frame) = flat(RepairParams {
            transient_hold_ms: 0.0,
            attack_ms: 500.0,
            ..RepairParams::music()
        });
        // Steady input at the noise level: reduced.
        frame.fill(Complex::new(1.0, 0.0));
        for _ in 0..80 {
            assert!(r.core.compute_frame_gains(0, &frame, false));
        }
        let quiet = r.core.out_gain[100];
        assert!(quiet < 0.5, "{quiet}");
        // 40 dB up in one frame: every bin opens at once, where the 500 ms
        // attack alone would have moved about two percent of the way.
        frame.fill(Complex::new(100.0, 0.0));
        assert!(r.core.compute_frame_gains(0, &frame, false));
        let nb = r.core.bins;
        assert_eq!(r.core.out_gain[..nb], r.core.sm[..nb]);
        assert!(r.core.out_gain[..nb].iter().all(|g| *g > 0.9));
        // And nothing is held after the onset frame.
        assert!(r.core.ch[0].bin_hold.iter().all(|h| *h == 0));
    }

    #[test]
    fn two_step_snr_matches_the_hand_value() {
        // Wiener, maximum-likelihood first step, N = 1 and P = 4 in every bin:
        // gamma = 4 and xi = 3, so the first gain is 3/4; the second step has
        // xi = (3/4)^2 * 4 = 9/4, and the gain is (9/4) / (13/4) = 9/13.
        let p = RepairParams {
            rule: GainRule::Wiener,
            over_subtraction: 1.0,
            spectral_floor: 0.0,
            amount_db: 96.0,
            attack_ms: 0.0,
            release_ms: 0.0,
            freq_smooth_bins: 0,
            xi_min_db: -50.0,
            ..RepairParams::default()
        };
        for (two_step, want) in [(false, 0.75f32), (true, 9.0 / 13.0)] {
            let (mut r, mut frame) = flat(RepairParams { two_step_snr: two_step, ..p });
            frame.fill(Complex::new(2.0, 0.0));
            assert!(r.core.compute_frame_gains(0, &frame, false));
            let nb = r.core.bins;
            assert!(
                r.core.out_gain[..nb].iter().all(|g| (g - want).abs() < 1e-6),
                "two-step {two_step}: {} against {want}",
                r.core.out_gain[0]
            );
        }
    }

    #[test]
    fn masking_floor_matches_the_cited_formulas() {
        // One strong bin near 1 kHz over a spectrum far below the noise: the
        // tonality is one, only the masker's band has energy above the noise,
        // and the rule's own gain is at the floor, so each bin's gain is the
        // masking floor of its band.
        let (mut r, mut frame) = flat(RepairParams {
            rule: GainRule::Wiener,
            over_subtraction: 1.0,
            spectral_floor: 0.0,
            amount_db: 96.0,
            attack_ms: 0.0,
            release_ms: 0.0,
            freq_smooth_bins: 0,
            masking_strength: 1.0,
            xi_min_db: -50.0,
            ..RepairParams::default()
        });
        let nb = r.core.bins;
        let masker = 43;
        frame.fill(Complex::new(1e-9f32.sqrt(), 0.0));
        frame[masker] = Complex::new(10.0, 0.0);
        assert!(r.core.compute_frame_gains(0, &frame, false));

        // The formulas again, from the papers, in f64. Zwicker and Terhardt
        // (1980): z = 13 atan(0.76 f/kHz) + 3.5 atan((f / 7.5 kHz)^2), and the
        // band is the whole part of z.
        let band = |k: usize| {
            let f = k as f32 * 48_000.0 / 2048.0;
            let z = 13.0 * (0.000_76 * f).atan() + 3.5 * (f / 7500.0).powi(2).atan();
            (z.floor() as usize).min(NUM_BARK - 1)
        };
        let mut count = [0usize; NUM_BARK];
        for k in 0..nb {
            count[band(k)] += 1;
        }
        // Schroeder, Atal and Hall (1979): the spread in dB at dz Bark above
        // the masker is 15.81 + 7.5 (dz + 0.474) - 17.5 sqrt(1 + (dz + 0.474)^2).
        // Each maskee's row is scaled to sum to one.
        let spread = |dz: f64| {
            let t = dz + 0.474;
            10f64.powf((15.81 + 7.5 * t - 17.5 * (1.0 + t * t).sqrt()) / 10.0)
        };
        let g_floor = 10f64.powf(-96.0 / 20.0);
        let from = band(masker);
        let want: Vec<f64> = (0..NUM_BARK)
            .map(|i| {
                let row: f64 = (0..NUM_BARK).map(|j| spread(i as f64 - j as f64)).sum();
                let excitation = spread(i as f64 - from as f64) / row * (100.0 - 1.0);
                // Johnston (1988): a tonal masker in band i, counted from one,
                // masks 14.5 + i dB below the excitation.
                let threshold = excitation * 10f64.powf(-(14.5 + (i + 1) as f64) / 10.0);
                (threshold / count[i].max(1) as f64).sqrt().clamp(g_floor, 1.0)
            })
            .collect();
        // The masker's own band and its neighbours sit inside the range.
        assert!(want[from] > 0.05 && want[from] < 0.9, "{}", want[from]);
        assert!(want[from + 1] > 0.01 && want[from + 1] < want[from]);
        for k in (0..nb).filter(|k| *k != masker) {
            let (got, want) = (r.core.out_gain[k] as f64, want[band(k)]);
            assert!((got - want).abs() <= 1e-3 * want + 1e-7, "bin {k}: {got} against {want}");
        }
    }

    use super::reference;

    fn ref_params(p: RepairParams) -> reference::RepairParams {
        use reference::{GainRule as RG, NoiseSource as RN, RepairMode as RM, StereoLink as RS};
        reference::RepairParams {
            enabled: p.enabled,
            mode: match p.mode {
                RepairMode::Gate => RM::Gate,
                RepairMode::Reduce => RM::Reduce,
            },
            amount_db: p.amount_db,
            listen_removed: p.listen_removed,
            threshold_db: p.threshold_db,
            rule: match p.rule {
                GainRule::SpectralSubtraction => RG::SpectralSubtraction,
                GainRule::Wiener => RG::Wiener,
                GainRule::MmseStsa => RG::MmseStsa,
                GainRule::LogSpectralAmplitude => RG::LogSpectralAmplitude,
                GainRule::OmLsa => RG::OmLsa,
            },
            over_subtraction: p.over_subtraction,
            spectral_floor: p.spectral_floor,
            decision_directed: p.decision_directed,
            dd_alpha: p.dd_alpha,
            attack_ms: p.attack_ms,
            release_ms: p.release_ms,
            freq_smooth_bins: p.freq_smooth_bins,
            noise_source: match p.noise_source {
                NoiseSource::Learned => RN::Learned,
                NoiseSource::Tracked => RN::Tracked,
            },
            track_window_ms: p.track_window_ms,
            track_limit_db: p.track_limit_db,
            stereo_link: match p.stereo_link {
                StereoLink::Independent => RS::Independent,
                StereoLink::LinkedMax => RS::LinkedMax,
                StereoLink::MidSide => RS::MidSide,
            },
            transient_preserve: p.transient_preserve,
            transient_hold_ms: p.transient_hold_ms,
            transient_sensitivity: p.transient_sensitivity,
            masking_strength: p.masking_strength,
            soft_knee: p.soft_knee,
            two_step_snr: p.two_step_snr,
            xi_min_db: p.xi_min_db,
        }
    }

    /// The optimised module and the frozen reference, fed the same frames.
    struct Pair {
        a: SpectralRepair,
        b: reference::SpectralRepair,
        seed: u32,
        saw_partial: bool,
        saw_full: bool,
        saw_hold: bool,
    }

    impl Pair {
        fn new(cfg: RepairConfig) -> Self {
            let mut a = SpectralRepair::new(cfg).unwrap();
            let mut b = reference::SpectralRepair::new(reference::RepairConfig {
                sample_rate: cfg.sample_rate,
                channels: cfg.channels,
                frame: cfg.frame,
                hop: cfg.hop,
            })
            .unwrap();
            for c in 0..a.channels() {
                let pw: Vec<f32> =
                    (0..a.bins()).map(|k| 0.001 + 0.01 * ((k * 7 + c * 3) % 11) as f32).collect();
                assert!(a.set_profile(c, &pw));
                assert!(b.set_profile(c, &pw));
            }
            Self { a, b, seed: 1, saw_partial: false, saw_full: false, saw_hold: false }
        }

        fn flat_profile(&mut self, p: f32) {
            let pw = vec![p; self.a.bins()];
            for c in 0..self.a.channels() {
                assert!(self.a.set_profile(c, &pw));
                assert!(self.b.set_profile(c, &pw));
            }
        }

        fn set(&mut self, p: RepairParams) {
            self.a.set_params(p);
            self.b.set_params(ref_params(p));
        }

        fn reset(&mut self) {
            self.a.reset();
            self.b.reset();
        }

        fn noise(&mut self, len: usize, hostile: bool) -> Vec<f32> {
            (0..len)
                .map(|i| {
                    self.seed = self.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let u = (self.seed >> 8) as f32 / 16_777_216.0;
                    if hostile && i % 11 == 3 {
                        [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX, -f32::MAX, 0.0, 1e-40]
                            [(i / 11) % 7]
                    } else {
                        (u - 0.5) * 1.2
                    }
                })
                .collect()
        }

        fn same(x: &[f32], y: &[f32]) {
            assert_eq!(x.len(), y.len());
            if let Some(i) = x.iter().zip(y).position(|(a, b)| a.to_bits() != b.to_bits()) {
                panic!("sample {i}: {:#x} vs {:#x}", x[i].to_bits(), y[i].to_bits());
            }
        }

        /// The cached minimum is the fold the reference does per bin.
        fn check_cache(&mut self) {
            assert_eq!(self.a.save_profile(), self.b.save_profile());
            if self.a.core.ch.iter().any(|s| s.bin_hold.iter().any(|&h| h > 0)) {
                self.saw_hold = true;
            }
            for (i, s) in self.a.core.ch.iter().enumerate() {
                if s.finalized as usize == TRACK_SLOTS {
                    self.saw_full = true;
                    for k in 0..self.a.core.bins {
                        let hist = &s.min_hist[k * TRACK_SLOTS..(k + 1) * TRACK_SLOTS];
                        let want = hist.iter().copied().fold(f32::INFINITY, f32::min);
                        assert_eq!(s.min_cache[k].to_bits(), want.to_bits(), "ch {i} bin {k}");
                    }
                } else if s.finalized > 0 {
                    self.saw_partial = true;
                }
            }
        }

        fn feed(&mut self, l: &[f32], r: &[f32]) {
            let (mut la, mut lb) = (l.to_vec(), l.to_vec());
            let (mut ra, mut rb) = (r.to_vec(), r.to_vec());
            self.a.process_stereo(&mut la, &mut ra);
            self.b.process_stereo(&mut lb, &mut rb);
            Self::same(&la, &lb);
            Self::same(&ra, &rb);
            self.check_cache();
        }

        /// Silence long enough for the flux average to settle, then a loud burst.
        fn onset(&mut self, hop: usize) {
            let silence = vec![0.0f32; hop];
            for _ in 0..80 {
                self.feed(&silence, &silence);
            }
            let burst: Vec<f32> = (0..hop).map(|i| if i % 2 == 0 { 0.9 } else { -0.9 }).collect();
            for _ in 0..4 {
                self.feed(&burst, &burst);
            }
            for _ in 0..4 {
                self.stereo(hop, false);
            }
        }

        fn mono_bins(&mut self, bins: &mut [Complex<f32>]) {
            let mut b = bins.to_vec();
            crate::stft::SpectralProcessor::process_frame(&mut self.a.core, 0, bins);
            super::reference_stft::SpectralProcessor::process_frame(&mut self.b.core, 0, &mut b);
            for (i, (x, y)) in bins.iter().zip(&b).enumerate() {
                assert_eq!(x.re.to_bits(), y.re.to_bits(), "bin {i} re");
                assert_eq!(x.im.to_bits(), y.im.to_bits(), "bin {i} im");
            }
            self.check_cache();
        }

        fn mono(&mut self, len: usize, hostile: bool) {
            let x = self.noise(len, hostile);
            let (mut ya, mut yb) = (x.clone(), x);
            self.a.process_in_place(0, &mut ya);
            self.b.process_in_place(0, &mut yb);
            Self::same(&ya, &yb);
            self.check_cache();
        }

        fn stereo(&mut self, len: usize, hostile: bool) {
            let l = self.noise(len, hostile);
            let r = self.noise(len, hostile);
            let (mut la, mut lb) = (l.clone(), l);
            let (mut ra, mut rb) = (r.clone(), r);
            self.a.process_stereo(&mut la, &mut ra);
            self.b.process_stereo(&mut lb, &mut rb);
            Self::same(&la, &lb);
            Self::same(&ra, &rb);
            self.check_cache();
        }
    }

    #[test]
    fn tracked_minimum_cache_matches_the_reference_after_events() {
        let mut t = Pair::new(RepairConfig { sample_rate: 48_000.0, channels: 2, frame: 64, hop: 16 });
        let tracked = RepairParams {
            noise_source: NoiseSource::Tracked,
            track_window_ms: 100.0,
            rule: GainRule::Wiener,
            decision_directed: true,
            amount_db: 12.0,
            ..RepairParams::default()
        };
        t.set(tracked);
        // 16 sub-blocks of 18 frames fill the history.
        for _ in 0..400 {
            t.stereo(16, false);
        }
        assert!(t.saw_full);
        t.reset();
        for _ in 0..400 {
            t.stereo(16, false);
        }
        // A new window restarts the tracker.
        t.set(RepairParams { track_window_ms: 200.0, ..tracked });
        for _ in 0..700 {
            t.stereo(16, false);
        }
        // Both noise sources, the mid/side domain, profiles and learning.
        t.set(RepairParams { noise_source: NoiseSource::Learned, ..tracked });
        for _ in 0..50 {
            t.stereo(16, false);
        }
        t.set(tracked);
        for _ in 0..400 {
            t.stereo(16, false);
        }
        t.set(RepairParams { stereo_link: StereoLink::MidSide, ..tracked });
        for _ in 0..400 {
            t.stereo(16, false);
        }
        let pw: Vec<f32> = (0..t.a.bins()).map(|k| 0.002 + 0.03 * (k % 7) as f32).collect();
        assert!(t.a.set_profile(0, &pw));
        assert!(t.b.set_profile(0, &pw));
        for _ in 0..400 {
            t.stereo(16, false);
        }
        let bytes = t.a.save_profile();
        assert_eq!(bytes, t.b.save_profile());
        assert!(t.a.load_profile(&bytes).is_ok());
        assert!(t.b.load_profile(&bytes).is_ok());
        for _ in 0..400 {
            t.stereo(16, false);
        }
        t.a.clear_profile();
        t.b.clear_profile();
        for _ in 0..20 {
            t.stereo(16, false);
        }
        assert!(t.a.set_profile(0, &pw));
        assert!(t.b.set_profile(0, &pw));
        assert!(t.a.set_profile(1, &pw));
        assert!(t.b.set_profile(1, &pw));
        for _ in 0..400 {
            t.stereo(16, false);
        }
        t.a.start_learning();
        t.b.start_learning();
        for _ in 0..20 {
            t.stereo(16, false);
        }
        assert_eq!(t.a.stop_learning(), t.b.stop_learning());
        for _ in 0..400 {
            t.stereo(16, false);
        }
        // A fresh instance with another frame and hop.
        let mut u = Pair::new(RepairConfig { sample_rate: 48_000.0, channels: 1, frame: 32, hop: 8 });
        u.set(tracked);
        for _ in 0..700 {
            u.mono(8, false);
        }
        assert!(u.saw_full);
    }

    #[test]
    fn straight_spectral_subtraction_matches_the_reference_bits() {
        let mut t = Pair::new(RepairConfig { sample_rate: 48_000.0, channels: 2, frame: 64, hop: 16 });
        let d = RepairParams::default();
        t.set(d);
        for _ in 0..8 {
            t.stereo(16, false);
        }
        let changes = [
            RepairParams { amount_db: 0.0, ..d },
            RepairParams { amount_db: 3.0, ..d },
            RepairParams { amount_db: 96.0, ..d },
            RepairParams { over_subtraction: 0.1, ..d },
            RepairParams { over_subtraction: 10.0, ..d },
            RepairParams { spectral_floor: 0.0, ..d },
            RepairParams { spectral_floor: 1.0, ..d },
            RepairParams { attack_ms: 0.0, ..d },
            RepairParams { attack_ms: 2000.0, ..d },
            RepairParams { release_ms: 0.0, ..d },
            RepairParams { release_ms: 2000.0, ..d },
            RepairParams { freq_smooth_bins: 0, ..d },
            RepairParams { freq_smooth_bins: 3, ..d },
            RepairParams { freq_smooth_bins: 32, ..d },
            RepairParams { listen_removed: true, ..d },
            RepairParams { enabled: false, ..d },
            RepairParams { stereo_link: StereoLink::LinkedMax, ..d },
            RepairParams { stereo_link: StereoLink::MidSide, ..d },
            RepairParams { noise_source: NoiseSource::Tracked, ..d },
            d,
            RepairParams { decision_directed: true, ..d },
            d,
            RepairParams { mode: RepairMode::Gate, ..d },
            d,
            RepairParams { rule: GainRule::Wiener, ..d },
            d,
            RepairParams { rule: GainRule::MmseStsa, ..d },
            d,
            RepairParams { rule: GainRule::LogSpectralAmplitude, ..d },
            d,
            RepairParams { rule: GainRule::OmLsa, ..d },
            d,
            RepairParams { soft_knee: true, ..d },
            d,
            RepairParams { masking_strength: 1.0, ..d },
            d,
            RepairParams { two_step_snr: true, ..d },
            d,
            RepairParams { transient_preserve: true, ..d },
            d,
            RepairParams { threshold_db: 60.0, ..d },
            RepairParams { dd_alpha: 0.5, ..d },
            RepairParams { track_window_ms: 100.0, ..d },
            RepairParams { track_limit_db: 96.0, ..d },
            RepairParams { xi_min_db: -5.0, ..d },
            RepairParams { transient_hold_ms: 0.0, transient_sensitivity: 10.0, ..d },
            d,
        ];
        for p in changes {
            t.set(p);
            for _ in 0..4 {
                t.stereo(16, false);
            }
        }
        t.reset();
        for _ in 0..4 {
            t.stereo(16, true);
        }
        t.a.start_learning();
        t.b.start_learning();
        for _ in 0..4 {
            t.stereo(16, false);
        }
        assert_eq!(t.a.stop_learning(), t.b.stop_learning());
        for _ in 0..4 {
            t.stereo(16, false);
        }
        let bytes = t.a.save_profile();
        assert_eq!(bytes, t.b.save_profile());
        t.a.clear_profile();
        t.b.clear_profile();
        for _ in 0..4 {
            t.stereo(16, false);
        }
        assert!(t.a.load_profile(&bytes).is_ok());
        assert!(t.b.load_profile(&bytes).is_ok());
        for _ in 0..4 {
            t.stereo(16, false);
        }
        // Small frames: the boundary sums and `nb <= 2 * r`.
        for &(frame, hop, r) in &[(8usize, 2usize, 4usize), (4, 1, 32), (16, 4, 1), (256, 64, 4)] {
            let mut u = Pair::new(RepairConfig { sample_rate: 48_000.0, channels: 1, frame, hop });
            for &rr in &[r, 0] {
                u.set(RepairParams { freq_smooth_bins: rr, ..d });
                for _ in 0..4 {
                    u.mono(hop, false);
                }
            }
            u.set(d);
            u.reset();
            for _ in 0..4 {
                u.mono(hop, true);
            }
        }
    }

    #[test]
    fn rules_music_onsets_and_tracker_match_the_reference_bits() {
        let mut t = Pair::new(RepairConfig { sample_rate: 48_000.0, channels: 2, frame: 64, hop: 16 });
        let d = RepairParams::default();
        let gate = RepairParams { mode: RepairMode::Gate, ..d };
        let wiener = RepairParams { rule: GainRule::Wiener, ..d };
        let mmse = RepairParams { rule: GainRule::MmseStsa, ..d };
        let music = RepairParams::music();
        let seq = [
            gate,
            RepairParams { rule: GainRule::Wiener, decision_directed: true, ..gate },
            RepairParams { masking_strength: 1.0, ..gate },
            RepairParams { soft_knee: true, ..gate },
            wiener,
            RepairParams { decision_directed: true, ..wiener },
            RepairParams { xi_min_db: -50.0, ..wiener },
            RepairParams { decision_directed: true, xi_min_db: -5.0, ..wiener },
            RepairParams { two_step_snr: true, ..wiener },
            mmse,
            RepairParams { decision_directed: true, ..mmse },
            RepairParams { xi_min_db: -50.0, ..mmse },
            RepairParams { decision_directed: true, xi_min_db: -5.0, ..mmse },
            RepairParams { soft_knee: true, ..mmse },
            RepairParams { masking_strength: 1.0, ..mmse },
            RepairParams { two_step_snr: true, ..mmse },
            RepairParams { transient_preserve: true, ..mmse },
            RepairParams { transient_preserve: true, transient_hold_ms: 0.0, ..mmse },
            RepairParams { soft_knee: true, masking_strength: 1.0, ..mmse },
            RepairParams {
                soft_knee: true,
                masking_strength: 1.0,
                two_step_snr: true,
                transient_preserve: true,
                ..mmse
            },
            music,
            RepairParams { stereo_link: StereoLink::Independent, ..music },
            RepairParams { stereo_link: StereoLink::LinkedMax, ..music },
            RepairParams { stereo_link: StereoLink::MidSide, ..music },
            RepairParams { soft_knee: true, ..d },
            RepairParams { masking_strength: 1.0, ..d },
            RepairParams { two_step_snr: true, ..d },
            RepairParams { transient_preserve: true, ..d },
            RepairParams { rule: GainRule::LogSpectralAmplitude, ..d },
            RepairParams { rule: GainRule::OmLsa, ..d },
            RepairParams { rule: GainRule::LogSpectralAmplitude, soft_knee: true, ..d },
            RepairParams { rule: GainRule::OmLsa, masking_strength: 1.0, ..d },
            d,
        ];
        for p in seq {
            t.set(p);
            for _ in 0..6 {
                t.stereo(16, false);
            }
            if p.transient_preserve {
                t.saw_hold = false;
                t.onset(16);
                assert!(t.saw_hold, "no onset hold with {p:?}");
            }
        }
        // Tracked, with the slots filling and then full, for the straight and
        // music loops.
        let tracked = RepairParams {
            noise_source: NoiseSource::Tracked,
            track_window_ms: 100.0,
            ..d
        };
        let tracked_seq = [
            RepairParams { rule: GainRule::Wiener, decision_directed: true, ..tracked },
            RepairParams { rule: GainRule::MmseStsa, ..tracked },
            RepairParams { rule: GainRule::MmseStsa, decision_directed: true, ..tracked },
            RepairParams {
                rule: GainRule::MmseStsa,
                soft_knee: true,
                masking_strength: 1.0,
                two_step_snr: true,
                ..tracked
            },
            RepairParams { noise_source: NoiseSource::Tracked, track_window_ms: 100.0, ..music },
            RepairParams {
                noise_source: NoiseSource::Tracked,
                track_window_ms: 100.0,
                stereo_link: StereoLink::Independent,
                ..music
            },
            RepairParams { mode: RepairMode::Gate, ..tracked },
            RepairParams { rule: GainRule::SpectralSubtraction, ..tracked },
            tracked,
        ];
        let mut u = Pair::new(RepairConfig { sample_rate: 48_000.0, channels: 2, frame: 64, hop: 16 });
        for p in tracked_seq {
            u.reset();
            u.saw_partial = false;
            u.saw_full = false;
            u.set(p);
            for _ in 0..420 {
                u.stereo(16, false);
            }
            assert!(u.saw_partial, "slots never filling for {p:?}");
            assert!(u.saw_full, "slots never full for {p:?}");
            if p.transient_preserve {
                u.saw_hold = false;
                u.onset(16);
                assert!(u.saw_hold, "no tracked onset hold with {p:?}");
            }
        }
    }

    #[test]
    fn mmse_mask_floor_matches_the_reference_bits() {
        let mut t = Pair::new(RepairConfig { sample_rate: 48_000.0, channels: 1, frame: 2048, hop: 512 });
        t.flat_profile(1.0);
        t.set(RepairParams {
            rule: GainRule::MmseStsa,
            masking_strength: 1.0,
            over_subtraction: 1.0,
            spectral_floor: 0.0,
            amount_db: 96.0,
            attack_ms: 0.0,
            release_ms: 0.0,
            freq_smooth_bins: 0,
            ..RepairParams::default()
        });
        let mut bins = vec![Complex::new(1.0, 0.0); t.a.bins()];
        bins[43] = Complex::new(10.0, 0.0);
        for _ in 0..4 {
            t.mono_bins(&mut bins);
        }
    }
}
