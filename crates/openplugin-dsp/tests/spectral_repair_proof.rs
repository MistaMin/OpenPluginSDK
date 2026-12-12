//! Proof for `SpectralRepair`: SNR improvement on tone, harmonic and noise
//! mixtures, signal distortion, a musical-noise measure, identity, profile
//! convergence, state bytes and hostile input.

use openplugin_dsp::{
    Complex, GainRule, Identity, NoiseSource, PinkNoise, ProfileError, RepairConfig, RepairMode,
    RepairParams, SpectralRepair, StereoLink, Stft, StftConfig, WhiteNoise,
};

const SR: f32 = 48_000.0;
const FRAME: usize = 2048;
const HOP: usize = 512;

fn db(x: f64) -> f64 {
    10.0 * x.max(1e-30).log10()
}

fn power(x: &[f32]) -> f64 {
    x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len().max(1) as f64
}

/// White noise with standard deviation `sigma`.
fn white(n: usize, seed: u64, sigma: f32) -> Vec<f32> {
    let mut g = WhiteNoise::new(seed);
    (0..n).map(|_| g.next() * sigma * 3f32.sqrt()).collect()
}

fn pink(n: usize, seed: u64, sigma: f32) -> Vec<f32> {
    let mut g = PinkNoise::new(SR, seed);
    // Let the filter settle, then scale to the requested RMS.
    for _ in 0..8192 {
        g.next();
    }
    (0..n).map(|_| g.next() * sigma / openplugin_dsp::PINK_RMS).collect()
}

fn tone(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| 0.3 * (2.0 * std::f64::consts::PI * 1_000.37 * i as f64 / SR as f64).sin() as f32)
        .collect()
}

fn harmonic(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| {
            let t = i as f64 / SR as f64;
            (1..=8)
                .map(|k| (2.0 * std::f64::consts::PI * 220.0 * k as f64 * t).sin() / k as f64)
                .sum::<f64>() as f32
                * 0.25
        })
        .collect()
}

fn add(a: &[f32], b: &[f32]) -> Vec<f32> {
    a.iter().zip(b).map(|(x, y)| x + y).collect()
}

fn run(r: &mut SpectralRepair, x: &[f32]) -> Vec<f32> {
    let mut y = vec![0.0; x.len()];
    for (xi, yi) in x.chunks(256).zip(y.chunks_mut(256)) {
        r.process(0, xi, yi);
    }
    y
}

fn learned(noise_kind: &str, sigma: f32, p: RepairParams) -> SpectralRepair {
    let mut r = SpectralRepair::new(RepairConfig::new(SR, 1, FRAME)).unwrap();
    r.set_params(p);
    let n = if noise_kind == "pink" { pink(96_000, 11, sigma) } else { white(96_000, 11, sigma) };
    r.start_learning();
    run(&mut r, &n);
    assert!(r.stop_learning());
    r
}

struct Measure {
    snr_in: f64,
    snr_out: f64,
    noise_red: f64,
    sdr: f64,
}

/// Total-error SNR of the mixture, noise reduction on the noise alone, and the
/// clean component's own distortion (clean alone through the same settings).
fn measure(kind: &str, clean: &[f32], p: RepairParams) -> Measure {
    let sigma = 0.1;
    let n = 192_000;
    let skip = 48_000;
    let noise = if kind == "pink" { pink(n, 77, sigma) } else { white(n, 77, sigma) };
    let mix = add(clean, &noise);
    let lat = FRAME;
    let seg = |v: &[f32], d: usize| -> Vec<f32> { v[skip + d..n - lat + d].to_vec() };
    let mut r = learned(kind, sigma, p);
    let y = run(&mut r, &mix);
    let c = seg(clean, 0);
    let yy = seg(&y, lat);
    let err: Vec<f32> = yy.iter().zip(&c).map(|(a, b)| a - b).collect();
    let nn = seg(&noise, 0);
    let snr_in = db(power(&c) / power(&nn));
    let snr_out = db(power(&c) / power(&err));
    r.reset();
    let yn = run(&mut r, &noise);
    let noise_red = db(power(&nn) / power(&seg(&yn, lat)));
    r.reset();
    let yc = run(&mut r, clean);
    let dist: Vec<f32> = seg(&yc, lat).iter().zip(&c).map(|(a, b)| a - b).collect();
    let sdr = db(power(&c) / power(&dist));
    Measure { snr_in, snr_out, noise_red, sdr }
}

fn settings() -> Vec<(&'static str, RepairParams)> {
    let d = RepairParams::default();
    vec![
        ("SS a=2 b=.02 30dB", RepairParams { amount_db: 30.0, ..d }),
        ("SS a=1 b=.05 12dB", RepairParams { amount_db: 12.0, over_subtraction: 1.0, spectral_floor: 0.05, ..d }),
        ("SS a=3 b=0 40dB", RepairParams { amount_db: 40.0, over_subtraction: 3.0, spectral_floor: 0.0, ..d }),
        ("Wiener a=1.5", RepairParams { amount_db: 30.0, rule: GainRule::Wiener, over_subtraction: 1.5, ..d }),
        ("Wiener DD", RepairParams { amount_db: 30.0, rule: GainRule::Wiener, decision_directed: true, ..d }),
        ("MMSE-STSA DD", RepairParams { amount_db: 30.0, rule: GainRule::MmseStsa, decision_directed: true, over_subtraction: 1.0, ..d }),
        ("Gate 6dB 30dB", RepairParams { amount_db: 30.0, mode: RepairMode::Gate, threshold_db: 6.0, ..d }),
    ]
}

#[test]
fn snr_improvement_table() {
    let n = 192_000;
    let cases: Vec<(&str, &str, Vec<f32>)> = vec![
        ("tone+white", "white", tone(n)),
        ("tone+pink", "pink", tone(n)),
        ("harmonic+white", "white", harmonic(n)),
    ];
    for (name, kind, clean) in &cases {
        let mut gains: Vec<(&str, f64)> = Vec::new();
        for (label, p) in settings() {
            let m = measure(kind, clean, p);
            println!(
                "{name:15} {label:20} in {:6.2} dB  out {:6.2} dB  gain {:+6.2} dB  noise -{:5.1} dB  clean SDR {:6.1} dB",
                m.snr_in, m.snr_out, m.snr_out - m.snr_in, m.noise_red, m.sdr
            );
            assert!(m.snr_out - m.snr_in > 3.0, "{name} {label}");
            assert!(m.sdr > 10.0, "{name} {label}: clean distortion");
            gains.push((label, m.snr_out - m.snr_in));
        }
        // More over-subtraction (settings 1 -> 0 -> 2) buys more SNR.
        assert!(gains[1].1 < gains[0].1 && gains[0].1 < gains[2].1, "{name}: {gains:?}");
        if name.starts_with("tone") {
            assert!(gains[6].1 > 10.0, "{name}: gate {gains:?}");
        }
    }
}

#[test]
fn identity_when_disabled_or_zero_amount() {
    let x = add(&tone(30_000), &white(30_000, 3, 0.1));
    let mut reference = Stft::new(1, SpectralRepair::stft_config(FRAME, HOP)).unwrap();
    let mut want = vec![0.0; x.len()];
    reference.process(0, &x, &mut want, &mut Identity);
    for (label, p) in [
        ("disabled", RepairParams { enabled: false, ..RepairParams::default() }),
        ("amount 0", RepairParams { amount_db: 0.0, ..RepairParams::default() }),
        ("amount 0 listen", RepairParams { amount_db: 0.0, listen_removed: true, ..RepairParams::default() }),
    ] {
        for mode in [RepairMode::Reduce, RepairMode::Gate] {
            let mut r = learned("white", 0.1, RepairParams { mode, ..p });
            r.reset();
            let y = run(&mut r, &x);
            assert!(y.iter().zip(&want).all(|(a, b)| a.to_bits() == b.to_bits()), "{label} {mode:?}");
        }
    }
    // No profile also passes through; and the delay is the latency.
    let mut r = SpectralRepair::new(RepairConfig::new(SR, 1, FRAME)).unwrap();
    let y = run(&mut r, &x);
    assert!(y.iter().zip(&want).all(|(a, b)| a.to_bits() == b.to_bits()));
    assert_eq!(r.latency(), FRAME);
    let mut worst = 0.0f32;
    for i in FRAME..x.len() {
        worst = worst.max((y[i] - x[i - FRAME]).abs());
    }
    assert!(worst < 1e-5, "{worst}");
}

#[test]
fn reduction_and_floor() {
    let sigma = 0.1;
    let noise = white(192_000, 5, sigma);
    let reduction = |p: RepairParams| {
        let mut r = learned("white", sigma, p);
        let y = run(&mut r, &noise);
        db(power(&noise[60_000..180_000]) / power(&y[60_000 + FRAME..180_000 + FRAME]))
    };
    // A gate set far above the noise closes every bin: the reduction is the
    // amount, not silence.
    for amount in [6.0f32, 12.0, 24.0, 40.0] {
        let red = reduction(RepairParams {
            mode: RepairMode::Gate,
            threshold_db: 25.0,
            amount_db: amount,
            freq_smooth_bins: 0,
            ..RepairParams::default()
        });
        println!("gate, amount {amount} dB: noise reduced by {red:.2} dB");
        assert!((red - amount as f64).abs() < 0.3, "{red} vs {amount}");
    }
    // Spectral subtraction never reduces more than the amount, and reduces more
    // when allowed more.
    let mut last = 0.0;
    for amount in [3.0f32, 6.0, 12.0, 24.0] {
        let red = reduction(RepairParams {
            amount_db: amount,
            over_subtraction: 3.0,
            spectral_floor: 0.0,
            ..RepairParams::default()
        });
        println!("spectral subtraction, amount {amount} dB: noise reduced by {red:.2} dB");
        assert!(red <= amount as f64 + 0.3 && red >= last, "{red} vs {amount}");
        last = red;
    }
}

#[test]
fn listen_removed_is_the_complement() {
    let x = add(&tone(60_000), &white(60_000, 9, 0.1));
    let p = RepairParams { amount_db: 30.0, ..RepairParams::default() };
    let mut a = learned("white", 0.1, p);
    let mut b = learned("white", 0.1, RepairParams { listen_removed: true, ..p });
    a.reset();
    b.reset();
    let ya = run(&mut a, &x);
    let yb = run(&mut b, &x);
    let mut reference = Stft::new(1, SpectralRepair::stft_config(FRAME, HOP)).unwrap();
    let mut id = vec![0.0; x.len()];
    reference.process(0, &x, &mut id, &mut Identity);
    let worst = (0..x.len()).map(|i| (ya[i] + yb[i] - id[i]).abs()).fold(0.0f32, f32::max);
    assert!(worst < 1e-5, "{worst}");
    assert!(power(&yb[20_000..]) < power(&ya[20_000..]));
}

/// Time-frequency power statistics of `x` (Hann 1024, hop 256, bins 8..=500):
/// `(kurtosis, coefficient of variation)` of the bin power over all bins and
/// frames. Gaussian noise has exponentially distributed bin power: kurtosis 9
/// and coefficient of variation 1.
fn power_stats(x: &[f32]) -> (f64, f64) {
    let mut stft = Stft::new(1, StftConfig { frame: 1024, hop: 256, ..StftConfig::hann(1024) }).unwrap();
    let mut vals: Vec<f64> = Vec::new();
    let mut cb = |_: usize, b: &mut [Complex<f32>]| {
        for c in &b[8..=500] {
            vals.push((c.re * c.re + c.im * c.im) as f64);
        }
    };
    let mut sink = vec![0.0; x.len()];
    stft.process(0, x, &mut sink, &mut cb);
    let n = vals.len() as f64;
    let mean = vals.iter().sum::<f64>() / n;
    let m2 = vals.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n;
    let m4 = vals.iter().map(|v| (v - mean).powi(4)).sum::<f64>() / n;
    (m4 / (m2 * m2), m2.sqrt() / mean)
}

/// Musical noise is a residual made of isolated time-frequency peaks that come
/// and go. Two measures of it, both on the residual of noise-only input:
/// the kurtosis ratio of Uemura et al. (2008), the kurtosis of the residual's
/// bin power over that of the input noise (1 for a quieter copy of Gaussian
/// noise, above 1 for peaks), and the coefficient of variation of the bin
/// power (the variance of the residual spectrum over time, normalised by its
/// mean; 1 for Gaussian noise).
///
/// Measured (see the table printed): smoothing the gain over frames lowers
/// both for every rule. Smoothing across bins alone does NOT in this measure:
/// it also deepens the reduction, which leaves a sparser residual. Radius 4
/// together with time smoothing is lower than none.
#[test]
fn smoothing_lowers_musical_noise() {
    let sigma = 0.1;
    let noise = white(288_000, 21, sigma);
    let (k_in, cv_in) = power_stats(&noise[48_000..]);
    println!("input: kurtosis {k_in:.2}, cv {cv_in:.2}");
    let rules = [
        ("SS", RepairMode::Reduce, GainRule::SpectralSubtraction, false, 2.0),
        ("Wiener", RepairMode::Reduce, GainRule::Wiener, false, 2.0),
        ("MMSE DD", RepairMode::Reduce, GainRule::MmseStsa, true, 1.0),
        ("gate", RepairMode::Gate, GainRule::Wiener, false, 1.0),
    ];
    for (name, mode, rule, dd, alpha) in rules {
        let base = RepairParams {
            mode,
            rule,
            decision_directed: dd,
            over_subtraction: alpha,
            threshold_db: 4.0,
            amount_db: 40.0,
            spectral_floor: 0.0,
            freq_smooth_bins: 0,
            attack_ms: 0.0,
            release_ms: 0.0,
            ..RepairParams::default()
        };
        let mut got = Vec::new();
        for (label, p) in [
            ("off", base),
            ("time 20/120 ms", RepairParams { attack_ms: 20.0, release_ms: 120.0, ..base }),
            ("freq 4 + time 40/200", RepairParams { freq_smooth_bins: 4, attack_ms: 40.0, release_ms: 200.0, ..base }),
        ] {
            let mut r = learned("white", sigma, p);
            let y = run(&mut r, &noise);
            let (k, cv) = power_stats(&y[48_000..]);
            println!("{name:8} {label:22} kurtosis ratio {:6.2}  cv {cv:5.2}", k / k_in);
            got.push((k / k_in, cv));
        }
        assert!(got[1].0 < got[0].0 && got[1].1 < got[0].1, "{name} time smoothing: {got:?}");
        assert!(got[2].0 < got[0].0 && got[2].1 < got[0].1, "{name} full smoothing: {got:?}");
        if name == "MMSE DD" {
            // Decision-directed MMSE-STSA with smoothing: essentially Gaussian residual.
            assert!(got[2].0 < 2.0 && got[2].1 < 1.15, "{got:?}");
        }
    }
}

#[test]
fn profile_converges() {
    let sigma = 0.1f64;
    // E|X_k|^2 = sigma^2 * sum(w^2); the sqrt-Hann window squared is Hann: sum = N/2.
    let truth = sigma * sigma * FRAME as f64 / 2.0;
    let mut last = f64::INFINITY;
    for seconds in [0.25f32, 1.0, 4.0, 16.0] {
        let n = (seconds * SR) as usize;
        let mut r = SpectralRepair::new(RepairConfig::new(SR, 1, FRAME)).unwrap();
        r.start_learning();
        run(&mut r, &white(n, 4, sigma as f32));
        r.stop_learning();
        let p = r.profile(0).unwrap();
        let rel: Vec<f64> = p[2..p.len() - 2].iter().map(|v| *v as f64 / truth - 1.0).collect();
        let rms = (rel.iter().map(|e| e * e).sum::<f64>() / rel.len() as f64).sqrt();
        let bias = rel.iter().sum::<f64>() / rel.len() as f64;
        let frames = r.profile_frames(0);
        println!(
            "{seconds:5} s: {frames:4} frames, rms error {rms:.3} (1/sqrt(frames) = {:.3}), bias {bias:+.4}",
            1.0 / (frames as f64).sqrt()
        );
        assert!(rms < last, "error must fall with learn time");
        assert!(rms < 2.0 / (frames as f64).sqrt(), "{rms}");
        assert!(bias.abs() < 0.03);
        last = rms;
    }
    // Pink noise: the profile follows the -3 dB per octave tilt.
    let mut r = SpectralRepair::new(RepairConfig::new(SR, 1, FRAME)).unwrap();
    r.start_learning();
    run(&mut r, &pink(192_000, 8, 0.1));
    r.stop_learning();
    let p = r.profile(0).unwrap();
    let bin = |hz: f32| (hz / SR * FRAME as f32).round() as usize;
    let avg = |hz: f32| {
        let b = bin(hz);
        let w = b / 5;
        p[b - w..=b + w].iter().map(|v| *v as f64).sum::<f64>() / (2 * w + 1) as f64
    };
    let tilt = db(avg(200.0) / avg(6_400.0));
    println!("pink profile tilt 200 Hz -> 6.4 kHz: {tilt:.1} dB (ideal 15.0)");
    assert!((tilt - 15.0).abs() < 2.5, "{tilt}");
}

#[test]
fn state_bytes_round_trip_and_refusals() {
    let mut a = SpectralRepair::new(RepairConfig::new(SR, 2, 512)).unwrap();
    a.start_learning();
    let n = white(20_000, 1, 0.2);
    run(&mut a, &n);
    let mut y = vec![0.0; n.len()];
    a.process(1, &white(20_000, 2, 0.05), &mut y);
    a.stop_learning();
    let bytes = a.save_profile();
    let mut b = SpectralRepair::new(RepairConfig::new(SR, 2, 512)).unwrap();
    assert_eq!(b.load_profile(&bytes), Ok(()));
    for ch in 0..2 {
        assert_eq!(a.profile_frames(ch), b.profile_frames(ch));
        let (pa, pb) = (a.profile(ch).unwrap(), b.profile(ch).unwrap());
        assert!(pa.iter().zip(pb).all(|(x, y)| x.to_bits() == y.to_bits()));
    }
    assert_eq!(b.save_profile(), bytes);
    // Identical behaviour afterwards.
    let x = white(8_000, 6, 0.1);
    let (mut ya, mut yb) = (vec![0.0; 8_000], vec![0.0; 8_000]);
    a.reset();
    b.reset();
    a.process(0, &x, &mut ya);
    b.process(0, &x, &mut yb);
    assert_eq!(ya, yb);

    // Refusals leave the loaded profile alone.
    let before = b.save_profile();
    assert_eq!(b.load_profile(&[]), Err(ProfileError::Truncated));
    assert_eq!(b.load_profile(&bytes[..bytes.len() - 1]), Err(ProfileError::Truncated));
    let mut bad = bytes.clone();
    bad[0] = b'X';
    assert_eq!(b.load_profile(&bad), Err(ProfileError::BadMagic));
    let mut bad = bytes.clone();
    bad[4] = 2;
    assert_eq!(b.load_profile(&bad), Err(ProfileError::UnsupportedVersion(2)));
    let mut bad = bytes.clone();
    bad[9] = 4; // frame 512 -> 1024
    assert_eq!(b.load_profile(&bad), Err(ProfileError::Mismatch));
    let mut bad = bytes.clone();
    bad[100] ^= 0x40;
    assert_eq!(b.load_profile(&bad), Err(ProfileError::Corrupt));
    let mut bad = bytes.clone();
    bad.push(0);
    assert_eq!(b.load_profile(&bad), Err(ProfileError::Corrupt));
    // A profile for another frame size or channel count.
    let other = SpectralRepair::new(RepairConfig::new(SR, 2, 1024)).unwrap().save_profile();
    assert_eq!(b.load_profile(&other), Err(ProfileError::Mismatch));
    let mono = SpectralRepair::new(RepairConfig::new(SR, 1, 512)).unwrap().save_profile();
    assert_eq!(b.load_profile(&mono), Err(ProfileError::Mismatch));
    // Well-formed checksum but a NaN power.
    let mut nan = bytes.clone();
    nan[24..28].copy_from_slice(&f32::NAN.to_le_bytes());
    let body = nan.len() - 4;
    let mut h = 0x811c_9dc5u32;
    for v in &nan[..body] {
        h = (h ^ *v as u32).wrapping_mul(0x0100_0193);
    }
    nan[body..].copy_from_slice(&h.to_le_bytes());
    assert_eq!(b.load_profile(&nan), Err(ProfileError::BadValue));
    assert_eq!(b.save_profile(), before);
    // Every truncation and every single-bit flip is refused without a panic.
    for cut in 0..bytes.len() {
        assert!(b.load_profile(&bytes[..cut]).is_err());
    }
    for i in 0..bytes.len() {
        let mut m = bytes.clone();
        m[i] ^= 0x01;
        assert!(b.load_profile(&m).is_err(), "flip at {i}");
    }
    assert_eq!(b.save_profile(), before);
}

#[test]
fn hostile_input_and_parameters() {
    let mut r = learned("white", 0.1, RepairParams::default());
    r.set_params(RepairParams {
        amount_db: f32::NAN,
        over_subtraction: f32::INFINITY,
        spectral_floor: -5.0,
        threshold_db: f32::NEG_INFINITY,
        attack_ms: f32::NAN,
        freq_smooth_bins: 10_000,
        ..RepairParams::default()
    });
    let p = r.params();
    assert!(p.amount_db.is_finite() && p.over_subtraction.is_finite());
    for rule in [GainRule::SpectralSubtraction, GainRule::Wiener, GainRule::MmseStsa] {
        for mode in [RepairMode::Reduce, RepairMode::Gate] {
            r.set_params(RepairParams { rule, mode, decision_directed: true, ..RepairParams::default() });
            let mut x = white(40_000, 2, 0.1);
            for i in (0..x.len()).step_by(997) {
                x[i] = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e30, 0.0][i % 5];
            }
            let y = run(&mut r, &x);
            assert!(y.iter().all(|v| v.is_finite()), "{rule:?} {mode:?}");
        }
    }
    // Silence in, silence out.
    let y = run(&mut r, &vec![0.0; 20_000]);
    assert!(y[FRAME * 3..].iter().all(|v| *v == 0.0 || v.abs() < 1e-20));
    assert!(!r.set_profile(0, &[f32::NAN; 1025]));
    assert!(!r.set_profile(0, &[1.0; 3]));
    assert!(!r.set_profile(9, &[1.0; 1025]));
    r.set_params(RepairParams {
        transient_hold_ms: f32::NAN,
        transient_sensitivity: 0.2,
        masking_strength: -3.0,
        xi_min_db: f32::INFINITY,
        ..RepairParams::music()
    });
    let pm = r.params();
    assert!(pm.transient_hold_ms.is_finite() && pm.xi_min_db.is_finite());
    assert!(pm.transient_sensitivity >= 1.1 && pm.masking_strength >= 0.0);
}

#[test]
fn stereo_link_preserves_image_and_mid_side_reduces_uncorrelated_noise() {
    let n = 48_000;
    let sig = tone(n);
    let nl = white(n, 101, 0.08);
    let nr = white(n, 202, 0.08);

    let run_stereo = |link: StereoLink| {
        let mut r = SpectralRepair::new(RepairConfig::new(SR, 2, FRAME)).unwrap();
        let mut l_learn = white(48_000, 11, 0.08);
        let mut r_learn = white(48_000, 22, 0.08);
        r.start_learning();
        r.process_stereo(&mut l_learn, &mut r_learn);
        assert!(r.stop_learning());
        r.reset();
        r.set_params(RepairParams {
            amount_db: 24.0,
            rule: GainRule::MmseStsa,
            over_subtraction: 1.0,
            decision_directed: true,
            stereo_link: link,
            ..RepairParams::default()
        });
        let mut l = add(&sig, &nl);
        let mut r_buf = add(&sig, &nr);
        r.process_stereo(&mut l, &mut r_buf);
        (l, r_buf)
    };

    let (l_ind, r_ind) = run_stereo(StereoLink::Independent);
    let (l_max, r_max) = run_stereo(StereoLink::LinkedMax);
    let (l_ms, r_ms) = run_stereo(StereoLink::MidSide);

    let sl = &sig[16_000..n - FRAME];
    let err_pwr = |buf: &[f32]| -> f64 {
        let d: Vec<f32> = buf[16_000 + FRAME..n]
            .iter()
            .zip(sl)
            .map(|(y, s)| y - s)
            .collect();
        power(&d)
    };
    let in_noise_pwr = power(&nl[16_000..n - FRAME]);
    let ms_err = 0.5 * (err_pwr(&l_ms) + err_pwr(&r_ms));
    let ind_err = 0.5 * (err_pwr(&l_ind) + err_pwr(&r_ind));
    let max_ratio =
        (power(&l_max[16_000 + FRAME..n]) / power(&r_max[16_000 + FRAME..n]) - 1.0).abs();

    assert!(ms_err < in_noise_pwr * 0.6, "MidSide error too high: {ms_err} vs {in_noise_pwr}");
    assert!(ms_err < ind_err, "MidSide ({ms_err}) should beat Independent ({ind_err}) on mono + uncorrelated noise");
    assert!(max_ratio < 0.05, "LinkedMax broke center image: {max_ratio}");
}

#[test]
fn transient_preserve_holds_onset_energy() {
    let n = 96_000;
    let burst_at = 48_000;
    let burst_len = 720;
    let mut clean = vec![0.0f32; n];
    for (i, dst) in clean[burst_at..burst_at + burst_len].iter_mut().enumerate() {
        let env = (-((i as f32) / 240.0)).exp();
        let time = i as f32 / SR;
        *dst = 0.6
            * env
            * ((2.0 * std::f32::consts::PI * 900.0 * time).sin()
                + (2.0 * std::f32::consts::PI * 2_700.0 * time).sin());
    }
    let noise = white(n, 303, 0.04);
    let mix = add(&clean, &noise);

    let run_case = |preserve: bool| {
        let mut r = learned(
            "white",
            0.04,
            RepairParams {
                rule: GainRule::MmseStsa,
                over_subtraction: 1.8,
                amount_db: 24.0,
                decision_directed: true,
                dd_alpha: 0.96,
                attack_ms: 20.0,
                release_ms: 80.0,
                transient_preserve: preserve,
                transient_hold_ms: 30.0,
                transient_sensitivity: 2.0,
                ..RepairParams::default()
            },
        );
        let y = run(&mut r, &mix);
        power(&y[burst_at + FRAME..burst_at + FRAME + burst_len])
    };

    let e_off = run_case(false);
    let e_on = run_case(true);
    assert!(e_on > e_off, "transient_preserve did not protect onset: on={e_on} off={e_off}");
}

#[test]
fn perceptual_masking_floor_keeps_masked_energy() {
    let n = 48_000;
    let masker: Vec<f32> = (0..n)
        .map(|i| 0.5 * (2.0 * std::f32::consts::PI * 300.0 * i as f32 / SR).sin())
        .collect();
    let mix = add(&masker, &white(n, 404, 0.03));

    let run_case = |strength: f32| {
        let mut r = learned(
            "white",
            0.03,
            RepairParams {
                rule: GainRule::MmseStsa,
                over_subtraction: 2.0,
                amount_db: 30.0,
                spectral_floor: 0.0,
                decision_directed: true,
                masking_strength: strength,
                ..RepairParams::default()
            },
        );
        let y = run(&mut r, &mix);
        power(&y[24_000..])
    };

    let p_off = run_case(0.0);
    let p_mask = run_case(2.5);
    assert!(p_mask > p_off, "masking_strength should retain more masked power: {p_mask} <= {p_off}");
}

#[test]
fn soft_knee_raises_residual_floor_smoothly() {
    let n = 48_000;
    let noise = white(n, 505, 0.05);
    let run_case = |soft: bool| {
        let mut r = learned(
            "white",
            0.05,
            RepairParams {
                rule: GainRule::MmseStsa,
                amount_db: 18.0,
                over_subtraction: 2.0,
                spectral_floor: 0.0,
                decision_directed: true,
                soft_knee: soft,
                ..RepairParams::default()
            },
        );
        let y = run(&mut r, &noise);
        power(&y[24_000..])
    };

    let p_in = power(&noise[24_000..]);
    let p_hard = run_case(false);
    let p_soft = run_case(true);
    assert!(p_soft > p_hard, "soft_knee should exceed hard floor residual: {p_soft} <= {p_hard}");
    assert!(p_soft < 0.25 * p_in, "soft_knee must still attenuate heavily: {p_soft} vs {p_in}");
}

#[test]
fn two_step_snr_and_xi_min_db_show_effect() {
    let n = 48_000;
    let noise = white(n, 606, 0.06);
    let run_case = |two_step: bool, xi_min_db: f32| {
        let mut r = learned(
            "white",
            0.06,
            RepairParams {
                rule: GainRule::Wiener,
                over_subtraction: 1.0,
                spectral_floor: 0.0,
                amount_db: 40.0,
                decision_directed: true,
                dd_alpha: 0.95,
                two_step_snr: two_step,
                xi_min_db,
                ..RepairParams::default()
            },
        );
        let y = run(&mut r, &noise);
        power(&y[24_000..])
    };

    let p_xi_lo = run_case(false, -35.0);
    let p_xi_hi = run_case(false, -15.0);
    let p_tsnr = run_case(true, -35.0);
    assert!(p_xi_hi > p_xi_lo, "higher xi_min_db should raise noise floor: {p_xi_hi} <= {p_xi_lo}");
    assert!(
        p_tsnr < p_xi_lo,
        "two_step_snr should lower Wiener residual noise bias: {p_tsnr} >= {p_xi_lo}"
    );
}

#[test]
fn music_preset_beats_default_on_stereo_music_fixture() {
    let n = 288_000; // 6 s @ 48 kHz: 1 s lead-in + 5 s stereo music
    let lead = 48_000;
    let mut cl = vec![0.0f32; n];
    let mut cr = vec![0.0f32; n];
    let mut onsets = Vec::new();

    for (i, (lc, rc)) in cl[lead..n].iter_mut().zip(&mut cr[lead..n]).enumerate() {
        let time = i as f32 / SR;
        // Sustained bass + wide stereo harmonic pad.
        let bass = 0.22 * (2.0 * std::f32::consts::PI * 82.4 * time).sin();
        let pad_m = 0.16 * (2.0 * std::f32::consts::PI * 220.0 * time).sin()
            + 0.10 * (2.0 * std::f32::consts::PI * 330.0 * time).sin()
            + 0.06 * (2.0 * std::f32::consts::PI * 660.0 * time).sin();
        let pad_s = 0.08 * (2.0 * std::f32::consts::PI * 440.0 * time + 0.7).sin();
        *lc = bass + pad_m + pad_s;
        *rc = bass + pad_m - pad_s;
    }
    // Sharp percussion bursts every 0.4 s.
    for pos in (lead + 9_600..n - 2_048).step_by(19_200) {
        onsets.push(pos);
        for (j, (lc, rc)) in cl[pos..pos + 480]
            .iter_mut()
            .zip(&mut cr[pos..pos + 480])
            .enumerate()
        {
            let env = (-((j as f32) / 140.0)).exp();
            let tj = j as f32 / SR;
            let hit = 0.35 * env * (2.0 * std::f32::consts::PI * 2_400.0 * tj).sin();
            *lc += hit;
            *rc += 0.8 * hit;
        }
    }

    let nl = add(&white(n, 701, 0.045), &pink(n, 702, 0.045));
    let nr = add(&white(n, 703, 0.045), &pink(n, 704, 0.045));
    let dl = add(&cl, &nl);
    let dr = add(&cr, &nr);

    let eval = |p: RepairParams| {
        let mut r = SpectralRepair::new(RepairConfig::new(SR, 2, FRAME)).unwrap();
        if p.noise_source == NoiseSource::Learned {
            let mut ll = dl[..lead].to_vec();
            let mut lr = dr[..lead].to_vec();
            r.start_learning();
            r.process_stereo(&mut ll, &mut lr);
            assert!(r.stop_learning());
            r.reset();
        }
        r.set_params(p);
        let mut yl = dl.clone();
        let mut yr = dr.clone();
        yl.resize(n + FRAME, 0.0);
        yr.resize(n + FRAME, 0.0);
        r.process_stereo(&mut yl, &mut yr);

        let a = lead + FRAME;
        let b = n - FRAME;
        let sig_p = 0.5 * (power(&cl[lead..b - FRAME]) + power(&cr[lead..b - FRAME]));
        let err_l: Vec<f32> = yl[a..b].iter().zip(&cl[lead..b - FRAME]).map(|(y, c)| y - c).collect();
        let err_r: Vec<f32> = yr[a..b].iter().zip(&cr[lead..b - FRAME]).map(|(y, c)| y - c).collect();
        let err_p = 0.5 * (power(&err_l) + power(&err_r));
        let snr_out = db(sig_p / err_p);
        let onset_keep: f64 = onsets
            .iter()
            .map(|&p0| power(&yl[p0 + FRAME..p0 + FRAME + 240]) / power(&cl[p0..p0 + 240]))
            .sum::<f64>()
            / onsets.len() as f64;
        (snr_out, onset_keep)
    };

    let snr_in = db(
        (power(&cl[lead..n - 2 * FRAME]) + power(&cr[lead..n - 2 * FRAME]))
            / (power(&nl[lead..n - 2 * FRAME]) + power(&nr[lead..n - 2 * FRAME])),
    );
    let (snr_def, onset_def) = eval(RepairParams::default());
    let (snr_mus, onset_mus) = eval(RepairParams::music());
    let (snr_trk_base, _) = eval(RepairParams {
        noise_source: NoiseSource::Tracked,
        rule: GainRule::MmseStsa,
        over_subtraction: 1.0,
        decision_directed: true,
        ..RepairParams::default()
    });
    let (snr_trk_mus, _) = eval(RepairParams {
        noise_source: NoiseSource::Tracked,
        ..RepairParams::music()
    });

    assert!(
        snr_mus > snr_def && onset_mus > onset_def,
        "music preset ({snr_mus:.2} dB, onset {onset_mus:.3}) must beat default ({snr_def:.2} dB, onset {onset_def:.3})"
    );
    assert!(
        snr_trk_mus > snr_in && snr_trk_mus > snr_trk_base,
        "music+Tracked ({snr_trk_mus:.2} dB) must beat input ({snr_in:.2} dB) and bare Tracked ({snr_trk_base:.2} dB)"
    );
}
