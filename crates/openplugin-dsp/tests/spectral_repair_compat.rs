//! Settings that existed before the music features (stereo link, transient
//! preservation, masking floor, soft knee, two-step SNR, `xi_min_db`) must
//! give the output they gave then.
//!
//! The reference below is the frame processor and its gain helpers as they
//! stood before those features, kept verbatim. Every old gain rule, the gate,
//! both noise sources and both a-priori SNR estimates run through it and
//! through `SpectralRepair`, and the outputs are compared bit for bit. A
//! reference in code rather than stored hashes: the bits depend on the
//! platform's `exp` and `ln`, the equality does not.

// The reference is verbatim, and the module it comes from carries this allow:
// per-bin loops over parallel arrays, and the published Bessel digits.
#![allow(clippy::needless_range_loop, clippy::excessive_precision)]

use openplugin_dsp::{
    Complex, GainRule, NoiseSource, RepairConfig, RepairMode, RepairParams, SpectralProcessor,
    SpectralRepair, Stft, WhiteNoise,
};

const SR: f32 = 48_000.0;
const FRAME: usize = 512;
const HOP: usize = FRAME / 4;

const XI_MIN: f32 = 0.003_162_277_7;
const XI_MAX: f32 = 1.0e9;
const TINY: f32 = 1e-30;
const TRACK_SLOTS: usize = 16;
const TRACK_SMOOTH_MS: f32 = 200.0;
const TRACK_BIAS: f32 = 1.8;

struct ChannelState {
    profile: Vec<f32>,
    profile_frames: u32,
    gain: Vec<f32>,
    prev_clean: Vec<f32>,
    track: Vec<f32>,
    track_smooth: Vec<f32>,
    min_hist: Vec<f32>,
    sub_sum: Vec<f32>,
    sub_count: u32,
    finalized: u8,
    track_ready: bool,
    min_phase: u32,
    min_slot: usize,
}

/// The frame processor from before the music features, for one channel that
/// is active (enabled, not learning, and with a profile when the source is
/// the learned one).
struct Before {
    bins: usize,
    ch: Vec<ChannelState>,
    raw: Vec<f32>,
    sm: Vec<f32>,
    params: RepairParams,
    att: f32,
    rel: f32,
    g_floor: f32,
    track_smoothing: f32,
    thr: f32,
    sample_rate: f32,
    hop: usize,
}

impl Before {
    /// `p` must be in range: the reference does not clamp.
    fn new(p: RepairParams, profile: Option<&[f32]>) -> Self {
        let bins = FRAME / 2 + 1;
        let coef = |ms: f32| {
            if ms <= 0.0 {
                0.0
            } else {
                (-(HOP as f32) / (SR * ms * 1e-3)).exp()
            }
        };
        let g_min = 10f32.powf(-p.amount_db / 20.0);
        let (profile, profile_frames) = match profile {
            Some(v) => (v.to_vec(), 1),
            None => (vec![0.0; bins], 0),
        };
        Self {
            bins,
            ch: vec![ChannelState {
                profile,
                profile_frames,
                gain: vec![1.0; bins],
                prev_clean: vec![0.0; bins],
                track: vec![0.0; bins],
                track_smooth: vec![0.0; bins],
                min_hist: vec![f32::INFINITY; bins * TRACK_SLOTS],
                sub_sum: vec![0.0; bins],
                sub_count: 0,
                finalized: 0,
                track_ready: false,
                min_phase: 0,
                min_slot: 0,
            }],
            raw: vec![1.0; bins],
            sm: vec![1.0; bins],
            params: p,
            att: coef(p.attack_ms),
            rel: coef(p.release_ms),
            g_floor: if p.noise_source == NoiseSource::Tracked {
                g_min.max(10f32.powf(-p.track_limit_db / 20.0))
            } else {
                g_min
            },
            track_smoothing: (-(HOP as f32) / (SR * TRACK_SMOOTH_MS * 1e-3)).exp(),
            thr: 10f32.powf(p.threshold_db / 10.0),
            sample_rate: SR,
            hop: HOP,
        }
    }
}

impl SpectralProcessor for Before {
    fn process_frame(&mut self, channel: usize, bins: &mut [Complex<f32>]) {
        let nb = self.bins;
        let tracked = self.params.noise_source == NoiseSource::Tracked;
        // Verbatim from here to the end of the function, but for one match arm.
        let p = self.params;
        let g_floor = self.g_floor;
        let thr = self.thr;
        let alpha = p.over_subtraction;
        let beta = p.spectral_floor;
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
                }
                s.sub_count = 0;
                s.min_slot = (s.min_slot + 1) % TRACK_SLOTS;
            }
        }
        for k in 0..nb {
            let x = bins[k];
            let pw = x.re * x.re + x.im * x.im;
            let n = if tracked {
                if fresh {
                    // Start from the profile if there is one, else from this frame.
                    let init = if s.profile_frames > 0 {
                        s.profile[k]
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
                        p.dd_alpha * s.prev_clean[k] / n_prev + (1.0 - p.dd_alpha) * ml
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
                        let hist = &s.min_hist[k * TRACK_SLOTS..(k + 1) * TRACK_SLOTS];
                        hist.iter().copied().fold(f32::INFINITY, f32::min) * TRACK_BIAS
                    } else {
                        s.track_smooth[k]
                    }
                }
            } else {
                s.profile[k].max(1e-20)
            };
            if tracked {
                s.sub_sum[k] += s.track_smooth[k];
            }
            let g = if p.mode == RepairMode::Gate {
                if pw >= n * thr {
                    1.0
                } else {
                    g_floor
                }
            } else if pw <= TINY {
                1.0
            } else {
                let an = alpha * n;
                let gamma = pw / an;
                let ml = (gamma - 1.0).max(0.0);
                let xi = if p.decision_directed {
                    p.dd_alpha * s.prev_clean[k] / an + (1.0 - p.dd_alpha) * ml
                } else {
                    ml
                }
                .clamp(XI_MIN, XI_MAX);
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
                    // Not in the original: the enum is non-exhaustive outside its crate.
                    _ => unreachable!(),
                };
                g.max((beta * n / pw).sqrt()).min(1.0)
            };
            s.prev_clean[k] = g * g * pw;
            self.raw[k] = if g.is_finite() { g.clamp(g_floor, 1.0) } else { 1.0 };
        }
        if tracked {
            s.sub_count += 1;
            s.track_ready = true;
            s.min_phase = (s.min_phase + 1) % sub_len as u32;
        }
        // Frequency smoothing.
        let r = p.freq_smooth_bins;
        if r == 0 {
            self.sm[..nb].copy_from_slice(&self.raw[..nb]);
        } else {
            for k in 0..nb {
                let lo = k.saturating_sub(r);
                let hi = (k + r).min(nb - 1);
                let mut acc = 0.0f32;
                for v in &self.raw[lo..=hi] {
                    acc += *v;
                }
                self.sm[k] = acc / (hi - lo + 1) as f32;
            }
        }
        // Time smoothing and application.
        for k in 0..nb {
            let target = self.sm[k];
            let cur = s.gain[k];
            let c = if target > cur { self.att } else { self.rel };
            let g = (c * cur + (1.0 - c) * target).clamp(g_floor, 1.0);
            s.gain[k] = g;
            let m = if p.listen_removed { 1.0 - g } else { g };
            bins[k] = Complex::new(bins[k].re * m, bins[k].im * m);
        }
    }
}

/// Exponentially scaled `exp(-x) I0(x)`, `x >= 0` (Abramowitz and Stegun 9.8.1, 9.8.2).
fn i0e(x: f32) -> f32 {
    if x < 3.75 {
        let t = x / 3.75;
        let y = t * t;
        let p = 1.0
            + y * (3.515_622_9
                + y * (3.089_942_4
                    + y * (1.206_749_2 + y * (0.265_973_2 + y * (0.036_076_8 + y * 0.004_581_3)))));
        p * (-x).exp()
    } else {
        let t = 3.75 / x;
        let p = 0.398_942_28
            + t * (0.013_285_92
                + t * (0.002_253_19
                    + t * (-0.001_575_65
                        + t * (0.009_162_81
                            + t * (-0.020_577_06
                                + t * (0.026_355_37 + t * (-0.016_476_33 + t * 0.003_923_77)))))));
        p / x.sqrt()
    }
}

/// Exponentially scaled `exp(-x) I1(x)`, `x >= 0` (A&S 9.8.3, 9.8.4).
fn i1e(x: f32) -> f32 {
    if x < 3.75 {
        let t = x / 3.75;
        let y = t * t;
        let p = 0.5
            + y * (0.878_905_94
                + y * (0.514_988_69
                    + y * (0.150_849_34 + y * (0.026_587_33 + y * (0.003_015_32 + y * 0.000_324_11)))));
        x * p * (-x).exp()
    } else {
        let t = 3.75 / x;
        let p = 0.398_942_28
            + t * (-0.039_880_24
                + t * (-0.003_620_18
                    + t * (0.001_638_01
                        + t * (-0.010_315_55
                            + t * (0.022_829_67
                                + t * (-0.028_953_12 + t * (0.017_876_54 + t * -0.004_200_59)))))));
        p / x.sqrt()
    }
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

fn white(n: usize, seed: u64, sigma: f32) -> Vec<f32> {
    let mut g = WhiteNoise::new(seed);
    (0..n).map(|_| g.next() * sigma * 3f32.sqrt()).collect()
}

#[test]
fn settings_from_before_the_music_features_keep_their_output() {
    let d = RepairParams::default();
    let mut cases: Vec<(String, RepairParams)> = Vec::new();
    for rule in [
        GainRule::SpectralSubtraction,
        GainRule::Wiener,
        GainRule::MmseStsa,
        GainRule::LogSpectralAmplitude,
        GainRule::OmLsa,
    ] {
        for noise_source in [NoiseSource::Learned, NoiseSource::Tracked] {
            for decision_directed in [false, true] {
                cases.push((
                    format!("{rule:?} {noise_source:?} decision-directed {decision_directed}"),
                    RepairParams { rule, noise_source, decision_directed, ..d },
                ));
            }
        }
    }
    cases.push(("gate".into(), RepairParams { mode: RepairMode::Gate, ..d }));
    cases.push((
        "gate, tracked".into(),
        RepairParams { mode: RepairMode::Gate, noise_source: NoiseSource::Tracked, ..d },
    ));
    // Off the defaults: the tracker follows `dd_alpha`, and the reduction floor
    // (12 dB here) sits far above the rule's gain on noise.
    cases.push((
        "tracked, dd_alpha 0.9, short window".into(),
        RepairParams {
            rule: GainRule::MmseStsa,
            noise_source: NoiseSource::Tracked,
            decision_directed: true,
            dd_alpha: 0.9,
            over_subtraction: 1.0,
            spectral_floor: 0.0,
            amount_db: 12.0,
            track_limit_db: 24.0,
            track_window_ms: 500.0,
            ..d
        },
    ));
    cases.push((
        "deep, smoothed, listening to the removed part".into(),
        RepairParams {
            rule: GainRule::Wiener,
            decision_directed: true,
            dd_alpha: 0.95,
            amount_db: 40.0,
            attack_ms: 20.0,
            release_ms: 120.0,
            freq_smooth_bins: 3,
            listen_removed: true,
            ..d
        },
    ));

    let profile = {
        let mut r = SpectralRepair::new(RepairConfig::new(SR, 1, FRAME)).unwrap();
        let noise = white(48_000, 11, 0.05);
        let mut out = vec![0.0; noise.len()];
        r.start_learning();
        r.process(0, &noise, &mut out);
        assert!(r.stop_learning());
        r.profile(0).unwrap().to_vec()
    };
    // Noise with a tone that comes and goes every half second. The tracked
    // cases run long enough to fill the default 3 s minimum window.
    let signal = |n: usize| -> Vec<f32> {
        white(n, 12, 0.05)
            .iter()
            .enumerate()
            .map(|(i, v)| v + if (i / 24_000) % 2 == 1 { 0.2 * (i as f32 * 0.0577).sin() } else { 0.0 })
            .collect()
    };
    let (short, long) = (signal(48_000), signal(192_000));

    let mut compared = 0;
    for (name, p) in &cases {
        let tracked = p.noise_source == NoiseSource::Tracked;
        let x = if tracked { &long } else { &short };
        for with_profile in [true, false] {
            // The learned source without a profile is the identity path.
            if !with_profile && !tracked {
                continue;
            }
            let mut r = SpectralRepair::new(RepairConfig::new(SR, 1, FRAME)).unwrap();
            if with_profile {
                assert!(r.set_profile(0, &profile));
            }
            r.set_params(*p);
            assert_eq!(r.params(), *p, "{name}: the case must be in range");
            let mut got = x.clone();
            for block in got.chunks_mut(480) {
                r.process_in_place(0, block);
            }

            let mut stft = Stft::new(1, SpectralRepair::stft_config(FRAME, HOP)).unwrap();
            let mut before = Before::new(*p, with_profile.then_some(&profile[..]));
            let mut want = x.clone();
            stft.process_in_place(0, &mut want, &mut before);

            let differ = got.iter().zip(&want).filter(|(a, b)| a.to_bits() != b.to_bits()).count();
            assert_eq!(differ, 0, "{name}, profile {with_profile}: {differ} of {} samples differ", x.len());
            // The case does something: the output is not the delayed input.
            let moved = want[FRAME..].iter().zip(x.iter()).filter(|(y, v)| (*y - *v).abs() > 1e-4).count();
            assert!(moved > x.len() / 4, "{name}, profile {with_profile}: only {moved} samples changed");
            compared += 1;
        }
    }
    println!("{compared} settings equal the reference bit for bit");
}
