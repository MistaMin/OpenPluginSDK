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
fn a_fixed_mode_finds_a_fundamental_half_hertz_off() {
    for (mains, frequency) in [(Mains::Hz50, 49.5), (Mains::Hz60, 60.5)] {
        let input = hum(5 * SR, frequency, 0.0, 8);
        let (d, output) = run(params(mains), &input);
        let reduction = db(rms(&input[4 * SR..]), rms(&output[4 * SR..]));
        println!(
            "{frequency} Hz: tracked {:.4} Hz, hum {reduction:.2} dB less",
            d.tracked_hz(0)
        );
        assert!((f64::from(d.tracked_hz(0)) - frequency).abs() < 0.02);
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
        22_050.0_f32,
        44_100.0,
        48_000.0,
        88_200.0,
        96_000.0,
        176_400.0,
        192_000.0,
        384_000.0,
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

fn realistic_music(n: usize, sr: f64) -> Vec<f32> {
    let bass_notes = [41.20, 55.00, 65.41, 73.42];
    let chord = [110.0, 220.0, 329.63, 440.0, 880.0, 1318.5, 2200.0];
    let beat = (0.5 * sr) as usize;
    let mut out = vec![0.0_f32; n];
    let mut kick_phase = 0.0_f64;
    for (i, dst) in out.iter_mut().enumerate() {
        let t = i as f64 / sr;
        let bi = (i / beat) % bass_notes.len();
        let in_beat = (i % beat) as f64 / sr;
        let bf = bass_notes[bi];
        let env = (in_beat / 0.015).min(1.0) * (-in_beat / 0.35).exp();
        let mut s = 0.25 * env * ((TAU * bf * t).sin() + 0.4 * (TAU * 2.0 * bf * t).sin());
        if in_beat < 0.25 {
            let kf = 45.0 + 50.0 * (-in_beat / 0.035).exp();
            kick_phase += TAU * kf / sr;
            s += 0.35 * (-in_beat / 0.08).exp() * kick_phase.sin();
        } else {
            kick_phase = 0.0;
        }
        for (idx, &cf) in chord.iter().enumerate() {
            s += (0.04 / (idx as f64 + 1.0).sqrt()) * (TAU * cf * t).sin();
        }
        *dst = s as f32;
    }
    out
}

fn hum_amp(n: usize, from: f64, hz_per_s: f64, harmonics: usize, amp: f64) -> Vec<f32> {
    let mut phase = 0.0_f64;
    (0..n)
        .map(|i| {
            let f = from + hz_per_s * i as f64 / SR as f64;
            phase = (phase + TAU * f / SR as f64).rem_euclid(TAU);
            (1..=harmonics)
                .map(|h| {
                    let hf = h as f64;
                    (amp / hf * (hf * phase + 0.3 * hf).sin()) as f32
                })
                .sum()
        })
        .collect()
}

fn residual_hum_reduction_db(
    music: &[f32],
    hum_sig: &[f32],
    mains: Mains,
    harmonics: usize,
    eval_start: usize,
) -> (f32, f64) {
    let mix = add(music, hum_sig);
    let (d, out) = run(
        DehumParams {
            mains,
            harmonics,
            ..DehumParams::default()
        },
        &mix,
    );
    // Pass clean music through fixed notches at the settled frequency to isolate the hum residual.
    let mut ref_d = Dehum::new(SR as f32, 1);
    ref_d.set_params(DehumParams {
        mains,
        harmonics,
        ..DehumParams::default()
    });
    // Pre-train reference filter on pure tone at settled frequency so its notches sit identically.
    let settled = f64::from(d.tracked_hz(0));
    let warmup = tone(2 * SR, settled, 0.1);
    let mut warm_buf = warmup;
    process(&mut ref_d, &mut warm_buf);
    let mut clean_filtered = music.to_vec();
    process(&mut ref_d, &mut clean_filtered);
    let residual: Vec<f32> = out[eval_start..]
        .iter()
        .zip(&clean_filtered[eval_start..])
        .map(|(a, b)| a - b)
        .collect();
    let red = db(rms(&hum_sig[eval_start..]), rms(&residual));
    (d.tracked_hz(0), red)
}

#[test]
fn output_never_contains_denormals() {
    let mut d = Dehum::new(SR as f32, 1);
    d.set_params(DehumParams {
        mains: Mains::Hz50,
        harmonics: 1,
        width_hz: 20.0,
        depth_db: 48.0,
    });
    let mut decay: Vec<f32> = (0..3 * SR)
        .map(|i| (1e-28 * 0.9999_f64.powi(i as i32) * (TAU * 1000.0 * i as f64 / SR as f64).sin()) as f32)
        .collect();
    process(&mut d, &mut decay);
    assert_eq!(decay.iter().filter(|v| **v != 0.0 && v.is_subnormal()).count(), 0);

    for mains in [Mains::Auto, Mains::Hz50] {
        let mut d2 = Dehum::new(SR as f32, 1);
        d2.set_params(DehumParams {
            mains,
            ..DehumParams::default()
        });
        let mut sub = vec![1e-40_f32; 512];
        d2.process_in_place(0, &mut sub);
        assert_eq!(sub.iter().filter(|v| **v != 0.0 && v.is_subnormal()).count(), 0);
    }
}

#[test]
fn fixed_tracks_off_nominal_and_drifting_hum_under_music() {
    let sr_f = SR as f64;
    let clean = realistic_music(10 * SR, sr_f);
    for (label, amp) in [("-14 dB", 0.055), ("-20 dB", 0.028)] {
        let h = hum_amp(10 * SR, 60.3, 0.0, 12, amp);
        let mut d = Dehum::new(SR as f32, 1);
        d.set_params(DehumParams {
            mains: Mains::Hz60,
            harmonics: 12,
            ..DehumParams::default()
        });
        let mix = add(&clean, &h);
        let mut out = mix.clone();
        let mut settle_s = None;
        for (i, chunk) in out.chunks_mut(960).enumerate() {
            d.process_in_place(0, chunk);
            if settle_s.is_none() && (f64::from(d.tracked_hz(0)) - 60.3).abs() < 0.05 {
                settle_s = Some((i + 1) as f64 * 0.02);
            }
        }
        let (tracked, red) = residual_hum_reduction_db(&clean, &h, Mains::Hz60, 12, 8 * SR);
        println!("fixed 60.3 Hz {label} under music: settled_0.05Hz={settle_s:?}s, tracked={tracked:.4} Hz, hum_reduction={red:.2} dB");
        assert!(settle_s.is_some());
        assert!((f64::from(tracked) - 60.3).abs() < 0.05);
        assert!(red >= 20.0, "hum reduction {red:.2} dB");
    }

    // Drifting 59.5 -> 60.5 Hz under music
    let h_dr = hum_amp(10 * SR, 59.5, 0.1, 8, 0.028);
    let mix_dr = add(&clean, &h_dr);
    let mut d_dr = Dehum::new(SR as f32, 1);
    d_dr.set_params(DehumParams {
        mains: Mains::Hz60,
        harmonics: 8,
        ..DehumParams::default()
    });
    let mut buf = mix_dr;
    let mut max_err = 0.0_f64;
    for sec in 0..10 {
        process(&mut d_dr, &mut buf[sec * SR..(sec + 1) * SR]);
        let truth = 59.5 + 0.1 * (sec + 1) as f64;
        if sec >= 1 {
            max_err = max_err.max((f64::from(d_dr.tracked_hz(0)) - truth).abs());
        }
    }
    println!("fixed drift 59.5->60.5 under music: max_err={max_err:.4} Hz");
    assert!(max_err < 0.15, "max_err={max_err}");
}

#[test]
fn auto_engages_under_music_releases_ended_tone_and_shares_stereo() {
    let sr_f = SR as f64;
    let clean = realistic_music(8 * SR, sr_f);
    let mix = add(&clean, &hum_amp(8 * SR, 60.3, 0.0, 12, 0.028));
    let mut d = Dehum::new(SR as f32, 1);
    let mut out = mix;
    let mut found_s = None;
    for (i, chunk) in out.chunks_mut(960).enumerate() {
        d.process_in_place(0, chunk);
        if found_s.is_none() && d.detected_mains(0).is_some() {
            found_s = Some((i + 1) as f64 * 0.02);
        }
    }
    println!(
        "auto -20 dB 60.3 Hz with no lead-in: engaged={found_s:?}s, det={:?}, tracked={:.4} Hz",
        d.detected_mains(0),
        d.tracked_hz(0)
    );
    assert_eq!(d.detected_mains(0), Some(Mains::Hz60));
    assert!((f64::from(d.tracked_hz(0)) - 60.3).abs() < 0.05);

    // Steady tone ends while music keeps playing: Auto must release.
    let mut tone_and_music = add(
        &clean,
        &[hum_amp(3 * SR, 60.2, 0.0, 4, 0.05), vec![0.0; 5 * SR]].concat(),
    );
    let mut d_rel = Dehum::new(SR as f32, 1);
    let mut lock_t = None;
    let mut rel_t = None;
    for (i, chunk) in tone_and_music.chunks_mut(960).enumerate() {
        d_rel.process_in_place(0, chunk);
        let t = (i + 1) as f64 * 0.02;
        if lock_t.is_none() && d_rel.detected_mains(0).is_some() {
            lock_t = Some(t);
        }
        if lock_t.is_some() && rel_t.is_none() && d_rel.detected_mains(0).is_none() {
            rel_t = Some(t);
        }
    }
    println!("auto ended tone under music: locked={lock_t:?}s, released={rel_t:?}s, end_det={:?}", d_rel.detected_mains(0));
    assert!(lock_t.is_some() && rel_t.is_some());
    assert_eq!(d_rel.detected_mains(0), None);

    // Stereo shares one tracker decision across asymmetric channels.
    let mut left = hum_amp(3 * SR, 50.1, 0.0, 8, 0.1);
    let mut right = add(&clean[..3 * SR], &hum_amp(3 * SR, 50.1, 0.0, 8, 0.02));
    let mut d_st = Dehum::new(SR as f32, 2);
    d_st.process_all(&mut [&mut left, &mut right]);
    assert_eq!(d_st.detected_mains(0), Some(Mains::Hz50));
    assert_eq!(d_st.detected_mains(0), d_st.detected_mains(1));
    assert_eq!(d_st.tracked_hz(0), d_st.tracked_hz(1));
}

#[test]
fn fixed_keeps_49_hz_bass_note_and_tracks_half_hertz_range() {
    let mut g1 = vec![0.0_f32; 4 * SR];
    for (i, v) in g1.iter_mut().enumerate() {
        let t = i as f64 / SR as f64;
        *v = (0.25 * (TAU * 49.0 * t).sin()
            + 0.12 * (TAU * 98.0 * t).sin()
            + 0.06 * (TAU * 147.0 * t).sin()) as f32;
    }
    let (d_g1, out_g1) = run(params(Mains::Hz50), &g1);
    let loss = db(rms(&out_g1[3 * SR..]), rms(&g1[3 * SR..]));
    println!("fixed Hz50 on G1 49.00 Hz bass: tracked={:.4} Hz, change={loss:.3} dB", d_g1.tracked_hz(0));
    assert!(loss > -1.0, "G1 lost {loss:.2} dB");

    for freq in [49.5, 50.5] {
        let h = hum(4 * SR, freq, 0.0, 8);
        let (d, out) = run(params(Mains::Hz50), &h);
        let red = db(rms(&h[3 * SR..]), rms(&out[3 * SR..]));
        println!("fixed Hz50 on {freq:.1} Hz hum: tracked={:.4} Hz, reduction={red:.2} dB", d.tracked_hz(0));
        assert!((f64::from(d.tracked_hz(0)) - freq).abs() < 0.02);
        assert!(red >= 40.0);
    }
}

#[test]
fn step_settles_without_overshoot_and_follows_one_hz_per_second_drift() {
    let mut step_sig = hum(3 * SR, 60.0, 0.0, 8);
    step_sig.extend(hum(4 * SR, 60.6, 0.0, 8));
    let mut d = Dehum::new(SR as f32, 1);
    d.set_params(DehumParams {
        harmonics: 8,
        ..params(Mains::Hz60)
    });
    process(&mut d, &mut step_sig[..3 * SR]);
    let mut settle_s = None;
    let mut max_over = 0.0_f64;
    for (i, chunk) in step_sig[3 * SR..].chunks_mut(960).enumerate() {
        d.process_in_place(0, chunk);
        let f = f64::from(d.tracked_hz(0));
        let t = (i + 1) as f64 * 0.02;
        if settle_s.is_none() && (f - 60.6).abs() <= 0.05 {
            settle_s = Some(t);
        }
        max_over = max_over.max(f - 60.6);
    }
    println!("0.6 Hz step: settle_0.05={settle_s:?}s, max_overshoot={max_over:+.4} Hz");
    assert!(settle_s.is_some());
    assert!(max_over <= 0.05, "overshoot {max_over}");

    // Continuous 1 Hz/s sweep from 59.5 to 60.5 Hz
    let mut phase = 0.0_f64;
    let mut drift: Vec<f32> = (0..4 * SR)
        .map(|i| {
            let t = i as f64 / SR as f64;
            let f = if t < 1.0 {
                59.5
            } else if t < 2.0 {
                59.5 + (t - 1.0)
            } else {
                60.5
            };
            phase = (phase + TAU * f / SR as f64).rem_euclid(TAU);
            (1..=8)
                .map(|h| {
                    let hf = h as f64;
                    (0.1 / hf * (hf * phase + 0.3 * hf).sin()) as f32
                })
                .sum()
        })
        .collect();
    let mut d_dr = Dehum::new(SR as f32, 1);
    d_dr.set_params(DehumParams {
        harmonics: 8,
        ..params(Mains::Hz60)
    });
    process(&mut d_dr, &mut drift[..SR]);
    let mut max_err = 0.0_f64;
    for (i, chunk) in drift[SR..2 * SR].chunks_mut(960).enumerate() {
        d_dr.process_in_place(0, chunk);
        let t = (i + 1) as f64 * 0.02;
        let truth = 59.5 + t;
        max_err = max_err.max((f64::from(d_dr.tracked_hz(0)) - truth).abs());
    }
    println!("1.0 Hz/s drift: max_err={max_err:.4} Hz");
    assert!(max_err <= 0.1, "max_err={max_err}");
}

#[test]
fn notch_width_stays_accurate_near_nyquist_and_channels_match() {
    // 48th harmonic of 60 Hz = 2880 Hz at 22,050 Hz, plus 2640 Hz at 6,000 Hz (0.44*sr).
    for (sr, freq, bw) in [(22_050.0_f64, 2880.0_f64, 10.0_f64), (6_000.0_f64, 2640.0_f64, 10.0_f64)] {
        let sru = sr as usize;
        let n = 10 * sru;
        let h = (freq / 60.0).round() as usize;
        // Feed 60 Hz cue alongside -bw/2 probe so tracker holds nominal 60.0 Hz.
        let mut sig: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f64 / sr;
                (0.1 * (TAU * 60.0 * t).sin() + 0.2 * (TAU * (freq - bw * 0.5) * t).sin()) as f32
            })
            .collect();
        let mut d = Dehum::new(sr as f32, 1);
        d.set_params(DehumParams {
            mains: Mains::Hz60,
            harmonics: h,
            width_hz: bw as f32,
            depth_db: 60.0,
        });
        d.process_in_place(0, &mut sig);
        let tail = 8 * sru;
        let probe_amp = (0..n - tail)
            .fold((0.0_f64, 0.0_f64), |(sa, ca), j| {
                let p = TAU * (freq - bw * 0.5) * (tail + j) as f64 / sr;
                let v = f64::from(sig[tail + j]);
                (sa + v * p.sin(), ca + v * p.cos())
            });
        let amp_out = 2.0 * probe_amp.0.hypot(probe_amp.1) / (n - tail) as f64;
        let gain_db = db(amp_out, 0.2);
        println!("notch width sr={sr} f={freq} bw={bw}: gain at -bw/2 = {gain_db:.2} dB (ideal -3.01)");
        assert!((gain_db + 3.01).abs() < 0.3, "gain_db={gain_db}");
    }

    // Out-of-range channel bypasses identically across process_in_place, process, and tick.
    let mut d = Dehum::new(SR as f32, 1);
    let mut buf = [0.42_f32; 4];
    d.process_in_place(3, &mut buf);
    assert_eq!(buf, [0.42_f32; 4]);
    let mut out = [0.0_f32; 4];
    d.process(3, &[0.42_f32; 4], &mut out);
    assert_eq!(out, [0.42_f32; 4]);
    assert_eq!(d.tick(3, 0.42), 0.42);
}

#[test]
fn rapid_parameter_modulation_and_reset_stay_bounded() {
    for sr in [22_050.0_f32, 48_000.0, 192_000.0, 384_000.0] {
        let n = (2.0 * sr) as usize;
        let mut s = 0xDEAD_BEEF_u64;
        let mut buf: Vec<f32> = (0..n)
            .map(|_| {
                s = s.wrapping_mul(6364136223846793005).wrapping_add(1);
                (((s >> 32) as u32 as f32) / (u32::MAX as f32 * 0.5) - 1.0) * 0.5
            })
            .collect();
        let mut d = Dehum::new(sr, 1);
        for chunk in buf.chunks_mut(32) {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1);
            let mains = match (s >> 62) % 3 {
                0 => Mains::Hz50,
                1 => Mains::Hz60,
                _ => Mains::Auto,
            };
            let harmonics = if (s & 1) == 0 { 1 } else { 48 };
            let width_hz = if (s & 2) == 0 { 0.25 } else { 20.0 };
            let depth_db = if (s & 4) == 0 { 6.0 } else { 60.0 };
            d.set_params(DehumParams {
                mains,
                harmonics,
                width_hz,
                depth_db,
            });
            d.process_in_place(0, chunk);
        }
        let peak = buf.iter().fold(0.0_f32, |m, v| if v.is_finite() { m.max(v.abs()) } else { f32::INFINITY });
        assert!(peak < 1.5, "sr={sr} peak={peak}");
    }

    // Reset after Auto lock clears tracker and filter state.
    let mut d = Dehum::new(SR as f32, 2);
    let mut h50 = hum_amp(3 * SR, 50.2, 0.0, 16, 0.2);
    d.process_in_place(0, &mut h50);
    assert_eq!(d.detected_mains(0), Some(Mains::Hz50));
    d.reset();
    assert_eq!(d.detected_mains(0), None);
    assert_eq!(d.tracked_hz(0), 0.0);
    let mut silence = vec![0.0_f32; 4096];
    d.process_in_place(0, &mut silence);
    assert!(silence.iter().all(|v| *v == 0.0));
}
