//! Behavioural measurements for `Dehum`: hum reduction, signal preservation,
//! drift tracking, automatic 50/60 Hz detection, signals without hum and
//! changes of setting. Run with `-- --nocapture` for the figures.

use std::f64::consts::TAU;

use openplugin_dsp::{Dehum, DehumParams, Mains};

const SR: usize = 48_000;
const HARMONICS: usize = 16;

/// Partials of the music-like signal: two below the mains and the others half
/// way between harmonics of 60 Hz, inside the range the notches cover.
const PARTS: &[(f64, f64)] = &[
    (35.0, 0.08),
    (90.0, 0.10),
    (210.0, 0.09),
    (390.0, 0.07),
    (570.0, 0.06),
    (930.0, 0.05),
    (1475.0, 0.04),
    (2025.0, 0.025),
];

fn tone(n: usize, frequency: f64, amplitude: f64) -> Vec<f32> {
    (0..n)
        .map(|i| (amplitude * (TAU * frequency * i as f64 / SR as f64).sin()) as f32)
        .collect()
}

fn add(a: &[f32], b: &[f32]) -> Vec<f32> {
    a.iter().zip(b).map(|(x, y)| x + y).collect()
}

fn music(n: usize) -> Vec<f32> {
    PARTS
        .iter()
        .fold(vec![0.0; n], |sum, (f, a)| add(&sum, &tone(n, *f, *a)))
}

/// Hum with harmonics at `1/h`, its fundamental sliding from `from` hertz.
fn hum(n: usize, from: f64, hz_per_s: f64, harmonics: usize) -> Vec<f32> {
    let mut phase = 0.0_f64;
    (0..n)
        .map(|i| {
            let f = from + hz_per_s * i as f64 / SR as f64;
            phase = (phase + TAU * f / SR as f64) % TAU;
            (1..=harmonics)
                .map(|h| {
                    let hf = h as f64;
                    (0.08 / hf * (hf * phase + 0.3 * hf).sin()) as f32
                })
                .sum()
        })
        .collect()
}

fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>() / x.len() as f64).sqrt()
}

/// Amplitude at `frequency`, exact over a whole number of seconds.
fn tone_amplitude(x: &[f32], frequency: f64) -> f64 {
    let mut sin = 0.0;
    let mut cos = 0.0;
    for (n, v) in x.iter().enumerate() {
        let phase = TAU * frequency * n as f64 / SR as f64;
        sin += f64::from(*v) * phase.sin();
        cos += f64::from(*v) * phase.cos();
    }
    2.0 * (sin * sin + cos * cos).sqrt() / x.len() as f64
}

fn hum_level(x: &[f32], fundamental: f64, harmonics: usize) -> f64 {
    (1..=harmonics)
        .map(|h| tone_amplitude(x, fundamental * h as f64).powi(2))
        .sum::<f64>()
        .sqrt()
        / std::f64::consts::SQRT_2
}

fn db(numerator: f64, denominator: f64) -> f64 {
    20.0 * (numerator / denominator).log10()
}

fn params(mains: Mains) -> DehumParams {
    DehumParams {
        mains,
        harmonics: HARMONICS,
        ..DehumParams::default()
    }
}

fn process(d: &mut Dehum, samples: &mut [f32]) {
    for block in samples.chunks_mut(512) {
        d.process_in_place(0, block);
    }
}

fn run(p: DehumParams, input: &[f32]) -> (Dehum, Vec<f32>) {
    let mut d = Dehum::new(SR as f32, 1);
    d.set_params(p);
    let mut output = input.to_vec();
    process(&mut d, &mut output);
    (d, output)
}

#[test]
fn hum_is_at_least_40_db_down_and_music_level_is_kept() {
    let clean = music(5 * SR);
    let input = add(&clean, &hum(5 * SR, 60.0, 0.0, HARMONICS));
    let (_, output) = run(params(Mains::Hz60), &input);

    let tail = 4 * SR;
    let before = hum_level(&input[tail..], 60.0, HARMONICS);
    let after = hum_level(&output[tail..], 60.0, HARMONICS);
    let reduction = db(before, after);
    println!("60 Hz, 16 harmonics: hum {before:.6} -> {after:.6} ({reduction:.2} dB less)");
    assert!(reduction >= 40.0, "hum reduction {reduction:.2} dB");

    let (_, kept) = run(params(Mains::Hz60), &clean);
    let level = db(rms(&kept[tail..]), rms(&clean[tail..]));
    let worst = PARTS
        .iter()
        .map(|(f, a)| db(tone_amplitude(&kept[tail..], *f), *a))
        .fold(0.0_f64, |m, v| if v.abs() > m.abs() { v } else { m });
    println!("music alone: level change {level:.4} dB, worst partial {worst:.4} dB");
    assert!(level.abs() < 0.5 && worst.abs() < 0.5);
}

#[test]
fn drifting_fundamental_is_tracked_and_removed() {
    let input = hum(10 * SR, 59.5, 0.1, 8);
    let mut output = input.clone();
    let mut d = Dehum::new(SR as f32, 1);
    d.set_params(DehumParams {
        harmonics: 8,
        ..params(Mains::Hz60)
    });

    let mut max_error = 0.0_f64;
    for second in 0..10 {
        process(&mut d, &mut output[second * SR..(second + 1) * SR]);
        let truth = 59.5 + 0.1 * (second + 1) as f64;
        let error = f64::from(d.tracked_hz(0)) - truth;
        // The tracker has the first second to find the hum.
        if second >= 1 {
            max_error = max_error.max(error.abs());
        }
        println!(
            "t={} s: true {truth:.3} Hz, tracked {:.4} Hz, error {error:+.4} Hz",
            second + 1,
            d.tracked_hz(0),
        );
    }
    let reduction = db(rms(&input[8 * SR..]), rms(&output[8 * SR..]));
    println!("drift: max tracking error {max_error:.4} Hz, hum {reduction:.2} dB less");
    assert!(max_error < 0.05, "maximum tracking error {max_error:.4} Hz");
    assert!(reduction >= 40.0, "drift hum reduction {reduction:.2} dB");
}

#[test]
fn a_fixed_mode_finds_a_fundamental_one_hertz_off() {
    for (mains, frequency) in [(Mains::Hz50, 49.0), (Mains::Hz60, 61.0)] {
        let input = hum(5 * SR, frequency, 0.0, 8);
        let (d, output) = run(params(mains), &input);
        let reduction = db(rms(&input[4 * SR..]), rms(&output[4 * SR..]));
        println!(
            "{frequency} Hz: tracked {:.4} Hz, hum {reduction:.2} dB less",
            d.tracked_hz(0)
        );
        assert!((f64::from(d.tracked_hz(0)) - frequency).abs() < 0.01);
        assert!(reduction >= 40.0);
    }
}

#[test]
fn auto_finds_50_and_60_hz() {
    for (mains, frequency) in [(Mains::Hz50, 50.0), (Mains::Hz60, 60.0)] {
        let input = add(&music(6 * SR), &hum(6 * SR, frequency, 0.0, 12));
        let mut output = input.clone();
        let mut d = Dehum::new(SR as f32, 1);
        d.set_params(DehumParams {
            harmonics: 12,
            ..params(Mains::Auto)
        });
        let mut found = None;
        for (i, block) in output.chunks_mut(512).enumerate() {
            d.process_in_place(0, block);
            if found.is_none() && d.detected_mains(0).is_some() {
                found = Some((i + 1) as f64 * 512.0 / SR as f64);
            }
        }
        assert_eq!(d.detected_mains(0), Some(mains));
        let tracked = f64::from(d.tracked_hz(0));
        let reduction = db(
            hum_level(&input[5 * SR..], frequency, 12),
            hum_level(&output[5 * SR..], frequency, 12),
        );
        println!(
            "auto {frequency} Hz: found after {:.2} s, tracked {tracked:.4} Hz, hum {reduction:.2} dB less",
            found.unwrap_or(f64::NAN)
        );
        assert!((tracked - frequency).abs() < 0.05, "tracked {tracked}");
        assert!(reduction >= 40.0, "hum reduction {reduction:.2} dB");
    }
}

#[test]
fn without_hum_auto_mode_changes_nothing() {
    // Held bass notes next to the mains, and a drum at 50 Hz twice a second.
    let drum: Vec<f32> = (0..4 * SR)
        .map(|n| {
            let t = (n % (SR / 2)) as f64 / SR as f64;
            (0.8 * (TAU * 50.0 * t).sin() * (-t / 0.15).exp()) as f32
        })
        .collect();
    let cases = [
        ("music", music(4 * SR)),
        ("49.00 Hz note", tone(4 * SR, 49.0, 0.3)),
        ("51.91 Hz note", tone(4 * SR, 51.91, 0.3)),
        ("58.27 Hz note", tone(4 * SR, 58.27, 0.3)),
        ("61.74 Hz note", tone(4 * SR, 61.74, 0.3)),
        ("drum", drum),
    ];
    for (name, input) in &cases {
        let (d, output) = run(params(Mains::Auto), input);
        assert_eq!(d.detected_mains(0), None, "{name}");
        assert_eq!(&output, input, "{name}");
        println!("no hum, auto, {name}: bit-identical");
    }
}

#[test]
fn without_hum_a_fixed_mode_changes_little() {
    let clean = music(5 * SR);
    for mains in [Mains::Hz50, Mains::Hz60] {
        let (_, output) = run(params(mains), &clean);
        let error: Vec<f32> = output.iter().zip(&clean).map(|(y, x)| y - x).collect();
        println!(
            "no hum, {mains:?}: level change {:.4} dB, difference {:.2} dB",
            db(rms(&output[4 * SR..]), rms(&clean[4 * SR..])),
            db(rms(&error[4 * SR..]), rms(&clean[4 * SR..])),
        );
        assert!(db(rms(&error[4 * SR..]), rms(&clean[4 * SR..])) < -20.0);
    }
}

fn largest_step(x: &[f32]) -> f32 {
    x.windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn changing_settings_does_not_click() {
    // A tone on a notch that comes and goes is the worst case for a step.
    let input = add(&tone(8 * SR, 50.0, 0.3), &tone(8 * SR, 500.0, 0.2));
    let mut output = input.clone();
    let mut d = Dehum::new(SR as f32, 1);
    let base = params(Mains::Hz50);
    let changes = [
        DehumParams {
            harmonics: 4,
            ..base
        },
        // Raising the count once left new sections far from identity.
        DehumParams {
            harmonics: 48,
            ..base
        },
        DehumParams {
            harmonics: 2,
            ..base
        },
        DehumParams {
            depth_db: 6.0,
            ..base
        },
        DehumParams {
            width_hz: 20.0,
            ..base
        },
        DehumParams {
            mains: Mains::Hz60,
            ..base
        },
        DehumParams {
            mains: Mains::Auto,
            ..base
        },
        base,
    ];
    for (second, p) in output.chunks_mut(SR).zip(changes) {
        d.set_params(p);
        process(&mut d, second);
    }
    let peak = output.iter().fold(0.0_f32, |m, v| m.max(v.abs()));
    let (step, input_step) = (largest_step(&output), largest_step(&input));
    println!(
        "settings changes: peak {peak:.4} (input 0.5), largest step {step:.6} (input {input_step:.6})"
    );
    assert!(peak < 0.75, "peak {peak}");
    assert!(step < input_step * 1.1, "step {step} against {input_step}");
}

#[test]
fn any_block_size_gives_the_same_output() {
    let input = add(&music(2 * SR), &hum(2 * SR, 60.2, 0.0, 8));
    let (_, whole) = run(params(Mains::Auto), &input);
    for size in [1, 7, 64, 4096] {
        let mut d = Dehum::new(SR as f32, 1);
        d.set_params(params(Mains::Auto));
        let mut output = input.clone();
        for block in output.chunks_mut(size) {
            d.process_in_place(0, block);
        }
        assert_eq!(output, whole, "block size {size}");
    }
}

#[test]
fn every_common_rate_removes_the_hum() {
    for rate in [
        44_100.0_f32,
        48_000.0,
        88_200.0,
        96_000.0,
        176_400.0,
        192_000.0,
    ] {
        let sr = f64::from(rate);
        let input: Vec<f32> = (0..(5.0 * sr) as usize)
            .map(|n| {
                (1..=8)
                    .map(|h| {
                        (0.08 / f64::from(h) * (TAU * 50.1 * f64::from(h) * n as f64 / sr).sin())
                            as f32
                    })
                    .sum()
            })
            .collect();
        let mut d = Dehum::new(rate, 1);
        let mut output = input.clone();
        process(&mut d, &mut output);
        let tail = (4.0 * sr) as usize;
        let reduction = db(rms(&input[tail..]), rms(&output[tail..]));
        println!("{rate} Hz: auto, hum at 50.1 Hz {reduction:.2} dB less");
        assert_eq!(d.detected_mains(0), Some(Mains::Hz50));
        assert!(reduction >= 40.0);
    }
}
