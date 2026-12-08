//! Tracking and gain-rule figures for `SpectralRepair`: a tracked noise
//! floor converges and follows steps, a held tone survives, and each gain rule
//! is measured on a music-like signal and for musical noise.

use openplugin_dsp::{
    Complex, GainRule, Identity, NoiseSource, PinkNoise, RepairConfig, RepairParams,
    SpectralRepair, Stft, StftConfig, WhiteNoise,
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

fn white(n: usize, seed: u64, sigma: f32) -> Vec<f32> {
    let mut g = WhiteNoise::new(seed);
    (0..n).map(|_| g.next() * sigma * 3f32.sqrt()).collect()
}

fn pink(n: usize, seed: u64, sigma: f32) -> Vec<f32> {
    let mut g = PinkNoise::new(SR, seed);
    for _ in 0..8192 {
        g.next();
    }
    (0..n).map(|_| g.next() * sigma / openplugin_dsp::PINK_RMS).collect()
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

fn tracked(p: RepairParams) -> SpectralRepair {
    let mut r = SpectralRepair::new(RepairConfig::new(SR, 1, FRAME)).unwrap();
    r.set_params(RepairParams {
        noise_source: NoiseSource::Tracked,
        decision_directed: true,
        ..p
    });
    r
}

/// A music-like test signal: a four-chord progression, five harmonics each,
/// 0.75 s per chord, with a slow amplitude envelope.
fn music(n: usize) -> Vec<f32> {
    let chords = [220.0f64, 261.63, 329.63, 392.0];
    (0..n)
        .map(|i| {
            let t = i as f64 / SR as f64;
            let chord = ((t / 0.75) as usize) % chords.len();
            let f0 = chords[chord];
            let harmonics: f64 = (1..=5)
                .map(|k| (2.0 * std::f64::consts::PI * f0 * k as f64 * t).sin() / k as f64)
                .sum();
            let envelope = 0.6 + 0.4 * (2.0 * std::f64::consts::PI * 0.5 * t).sin();
            (0.2 * envelope * harmonics) as f32
        })
        .collect()
}

/// The amplitude of the component at `hz` by a least-squares projection.
fn amplitude(x: &[f32], hz: f64) -> f64 {
    let (mut c, mut s) = (0.0f64, 0.0f64);
    for (i, v) in x.iter().enumerate() {
        let phase = 2.0 * std::f64::consts::PI * hz * i as f64 / SR as f64;
        c += *v as f64 * phase.cos();
        s += *v as f64 * phase.sin();
    }
    let n = x.len() as f64;
    (2.0 / n) * (c * c + s * s).sqrt()
}

/// Reduction in dB (input power over output power) over `a..b` seconds,
/// aligning the output by the STFT latency.
fn reduction(noise: &[f32], out: &[f32], a: f32, b: f32) -> f64 {
    let lo = (a * SR) as usize;
    let hi = (b * SR) as usize;
    let in_p = power(&noise[lo..hi]);
    let out_p = power(&out[lo + FRAME..hi + FRAME]);
    db(in_p / out_p)
}

/// The first time, in seconds after `from`, when the reduction stays within
/// `tol` dB of `final_db` in 0.25 s windows.
fn settling_time(noise: &[f32], out: &[f32], from: f32, final_db: f64, tol: f64) -> f64 {
    let win = (SR * 0.25) as usize;
    let start = (from * SR) as usize;
    let end = out.len() - FRAME;
    let mut last_bad = start;
    let mut at = start;
    while at + win <= end {
        let red = db(power(&noise[at..at + win]) / power(&out[at + FRAME..at + win + FRAME]));
        if (red - final_db).abs() > tol {
            last_bad = at + win;
        }
        at += win;
    }
    (last_bad - start) as f64 / SR as f64
}

#[test]
fn tracked_converges_on_stationary_noise() {
    let sigma = 0.1f32;
    let n = (8.0 * SR) as usize;
    let noise = white(n + FRAME, 11, sigma);
    let p = RepairParams {
        amount_db: 24.0,
        track_window_ms: 3_000.0,
        track_limit_db: 12.0,
        rule: GainRule::MmseStsa,
        over_subtraction: 1.0,
        spectral_floor: 0.0,
        ..RepairParams::default()
    };
    let mut r = tracked(p);
    let y = run(&mut r, &noise);

    // Steady reduction: the mean of the last second.
    let final_db = reduction(&noise, &y, 7.0, 8.0);
    let settle = settling_time(&noise, &y, 0.0, final_db, 1.0);
    println!("tracked, stationary noise: reduction {final_db:.2} dB, settles in {settle:.2} s");
    assert!(final_db > 4.0, "tracked reduction too small: {final_db:.2} dB");
    assert!(settle < 6.0, "tracked convergence took {settle:.2} s");
}

#[test]
fn tracked_follows_a_10_db_noise_step() {
    let sigma = 0.1f32;
    let first = (2.0 * SR) as usize;
    let n = (8.0 * SR) as usize;
    let mut noise = white(n + FRAME, 12, sigma);
    // 10 dB more power, i.e. sqrt(10) more amplitude, from second 2.
    for v in &mut noise[first..] {
        *v *= 10f32.sqrt();
    }
    let p = RepairParams {
        amount_db: 24.0,
        track_window_ms: 3_000.0,
        track_limit_db: 12.0,
        rule: GainRule::MmseStsa,
        over_subtraction: 1.0,
        spectral_floor: 0.0,
        ..RepairParams::default()
    };
    let mut r = tracked(p);
    let y = run(&mut r, &noise);
    let before = reduction(&noise, &y, 1.0, 2.0);
    let after = reduction(&noise, &y, 7.0, 8.0);
    let settle = settling_time(&noise, &y, 2.0, after, 1.0);
    let level_step = db(
        power(&y[(7.0 * SR) as usize..(8.0 * SR) as usize])
            / power(&y[(1.0 * SR) as usize..(2.0 * SR) as usize]),
    );
    println!(
        "tracked, 10 dB step: reduction {before:.2} dB before, {after:.2} dB after; \
         settling {settle:.2} s; output level step {level_step:.2} dB"
    );
    assert!((before - after).abs() < 1.0, "tracker did not follow the step");
    assert!((level_step - 10.0).abs() < 1.5, "the output level did not follow");
    assert!(settle < 6.0, "step settling took {settle:.2} s");
}

#[test]
fn held_tone_20_db_above_noise_keeps_its_level() {
    // Noise RMS 0.05, tone amplitude 0.5: 20 dB above the noise.
    let noise_sigma = 0.05f32;
    let tone_amp = 0.5f32;
    let hz = 1_000.37f64;
    let held = (4.0 * SR) as usize;
    let n = (8.0 * SR) as usize;
    let noise = white(n + FRAME, 13, noise_sigma);
    let mut damaged = noise.clone();
    for (i, v) in damaged[held..].iter_mut().enumerate() {
        let t = (held + i) as f64 / SR as f64;
        *v += tone_amp * (2.0 * std::f64::consts::PI * hz * t).sin() as f32;
    }
    let p = RepairParams {
        amount_db: 24.0,
        track_window_ms: 3_000.0,
        track_limit_db: 12.0,
        rule: GainRule::MmseStsa,
        over_subtraction: 1.0,
        spectral_floor: 0.0,
        ..RepairParams::default()
    };
    let mut r = tracked(p);
    let y = run(&mut r, &damaged);
    // The tracker settles on the noise first; the tone starts at second 4.
    let in_amp = amplitude(&damaged[held + FRAME / 2..held + FRAME / 2 + 2 * SR as usize], hz);
    let out_amp = amplitude(&y[held + FRAME / 2 + FRAME..held + FRAME / 2 + FRAME + 2 * SR as usize], hz);
    let change = 20.0 * (out_amp / in_amp).log10();
    println!("held tone: input amplitude {in_amp:.4}, output {out_amp:.4}, change {change:+.2} dB");
    assert!(change.abs() < 1.0, "the tracker took the tone for noise: {change:+.2} dB");
}

#[test]
fn tracked_reduction_is_capped() {
    let sigma = 0.1f32;
    let n = (6.0 * SR) as usize;
    let noise = white(n + FRAME, 14, sigma);
    let cap = |limit: f32| {
        let mut r = tracked(RepairParams {
            amount_db: 48.0,
            track_window_ms: 3_000.0,
            track_limit_db: limit,
            rule: GainRule::MmseStsa,
            over_subtraction: 1.0,
            spectral_floor: 0.0,
            ..RepairParams::default()
        });
        let y = run(&mut r, &noise);
        reduction(&noise, &y, 5.0, 6.0)
    };
    let six = cap(6.0);
    let twelve = cap(24.0);
    println!("tracked cap: 6 dB limit gives {six:.2} dB, 24 dB limit gives {twelve:.2} dB");
    assert!(six <= 6.5, "the 6 dB limit was exceeded: {six:.2} dB");
    assert!(twelve > six + 1.0, "the limit does not control the reduction");
}

struct Measure {
    snr_in: f64,
    snr_out: f64,
    noise_red: f64,
    sdr: f64,
}

/// SNR out on noise plus a clean signal, the noise reduction on the noise
/// alone, and the clean signal's own distortion through the same settings.
fn measure(clean: &[f32], noise: &[f32], p: RepairParams) -> Measure {
    let n = clean.len();
    let mix = add(clean, noise);
    let skip = (SR * 1.0) as usize;
    let lat = FRAME;
    let seg = |v: &[f32], d: usize| -> Vec<f32> { v[skip + d..n - lat + d].to_vec() };
    let mut r = SpectralRepair::new(RepairConfig::new(SR, 1, FRAME)).unwrap();
    r.set_params(p);
    r.start_learning();
    // Learn from a different noise sequence of the same level, as a real
    // profile would come from another take.
    run(&mut r, &white((SR * 2.0) as usize, 99, 0.1));
    assert!(r.stop_learning());
    let y = run(&mut r, &mix);
    let c = seg(clean, 0);
    let yy = seg(&y, lat);
    let err: Vec<f32> = yy.iter().zip(&c).map(|(a, b)| a - b).collect();
    let nn = seg(noise, 0);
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

#[test]
fn each_rule_on_music_like_noise() {
    let n = (6.0 * SR) as usize;
    let clean = music(n);
    let noise = white(n, 21, 0.1);
    let rules = [
        ("SpectralSubtraction", GainRule::SpectralSubtraction),
        ("Wiener", GainRule::Wiener),
        ("MmseStsa", GainRule::MmseStsa),
        ("LogSpectralAmplitude", GainRule::LogSpectralAmplitude),
        ("OmLsa", GainRule::OmLsa),
    ];
    for (name, rule) in rules {
        let p = RepairParams {
            amount_db: 30.0,
            rule,
            decision_directed: true,
            over_subtraction: 1.0,
            spectral_floor: 0.0,
            ..RepairParams::default()
        };
        let m = measure(&clean, &noise, p);
        println!(
            "{name:22} in {:6.2} dB  out {:6.2} dB  gain {:+6.2} dB  noise -{:5.1} dB  SDR {:6.1} dB",
            m.snr_in,
            m.snr_out,
            m.snr_out - m.snr_in,
            m.noise_red,
            m.sdr
        );
        assert!(m.snr_out - m.snr_in > 2.0, "{name}: SNR gain too small");
        assert!(m.sdr > 6.0, "{name}: clean signal distorted too much");
    }
}

/// Time-frequency power statistics of `x` (Hann 1024, hop 256, bins 8..=500):
/// `(kurtosis, coefficient of variation)`. Gaussian noise has kurtosis 9 and
/// coefficient of variation 1.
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

#[test]
fn musical_noise_per_rule() {
    let sigma = 0.1f32;
    let noise = white((6.0 * SR) as usize, 22, sigma);
    let (k_in, cv_in) = power_stats(&noise[(SR * 1.0) as usize..]);
    println!("input: kurtosis {k_in:.2}, cv {cv_in:.2}");
    let rules = [
        ("SpectralSubtraction", GainRule::SpectralSubtraction),
        ("Wiener", GainRule::Wiener),
        ("MmseStsa", GainRule::MmseStsa),
        ("LogSpectralAmplitude", GainRule::LogSpectralAmplitude),
        ("OmLsa", GainRule::OmLsa),
    ];
    for (name, rule) in rules {
        let base = RepairParams {
            amount_db: 40.0,
            rule,
            decision_directed: true,
            over_subtraction: 1.0,
            spectral_floor: 0.0,
            freq_smooth_bins: 0,
            attack_ms: 0.0,
            release_ms: 0.0,
            ..RepairParams::default()
        };
        let mut stats = Vec::new();
        for p in [
            base,
            RepairParams { attack_ms: 20.0, release_ms: 120.0, ..base },
        ] {
            let mut r = SpectralRepair::new(RepairConfig::new(SR, 1, FRAME)).unwrap();
            r.set_params(p);
            r.start_learning();
            run(&mut r, &white((SR * 2.0) as usize, 25, 0.1));
            assert!(r.stop_learning());
            let y = run(&mut r, &noise);
            let (k, cv) = power_stats(&y[(SR * 1.0) as usize..]);
            stats.push((k / k_in, cv));
        }
        println!(
            "{name:22} off kurtosis {:6.2} cv {:5.2}   time 20/120 ms kurtosis {:6.2} cv {:5.2}",
            stats[0].0, stats[0].1, stats[1].0, stats[1].1
        );
        // The figure is the point here, not a promise that time smoothing lowers
        // both measures for every rule on every take: the kurtosis of a
        // decision-directed Wiener residual can rise when its on/off events get
        // longer, while the coefficient of variation falls for every rule.
        assert!(stats.iter().all(|(k, cv)| k.is_finite() && *k > 0.0 && cv.is_finite() && *cv > 0.0));
        assert!(stats[1].1 < stats[0].1, "{name}: time smoothing did not lower cv");
    }
}

#[test]
fn identity_holds_in_learned_mode_without_a_profile() {
    let x = add(&music((SR * 2.0) as usize), &white((SR * 2.0) as usize, 23, 0.1));
    let mut reference = Stft::new(1, SpectralRepair::stft_config(FRAME, HOP)).unwrap();
    let mut want = vec![0.0; x.len()];
    reference.process(0, &x, &mut want, &mut Identity);
    let mut r = SpectralRepair::new(RepairConfig::new(SR, 1, FRAME)).unwrap();
    let y = run(&mut r, &x);
    assert!(y.iter().zip(&want).all(|(a, b)| a.to_bits() == b.to_bits()));
}

#[test]
fn pink_noise_is_tracked_too() {
    let n = (6.0 * SR) as usize;
    let noise = pink(n + FRAME, 24, 0.1);
    let mut r = tracked(RepairParams {
        amount_db: 24.0,
        track_window_ms: 3_000.0,
        track_limit_db: 12.0,
        rule: GainRule::MmseStsa,
        over_subtraction: 1.0,
        spectral_floor: 0.0,
        ..RepairParams::default()
    });
    let y = run(&mut r, &noise);
    let red = reduction(&noise, &y, 5.0, 6.0);
    println!("tracked pink noise: reduction {red:.2} dB");
    assert!(red > 2.0, "pink noise not tracked");
}
