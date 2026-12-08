//! Behavioural measurements for `Depop`: disc thumps, vocal plosives, signals
//! without pops and a kick drum. Run with `-- --nocapture` for the figures.

use std::f64::consts::{PI, TAU};

use openplugin_dsp::{Depop, DepopMode, DepopParams};

const SR: usize = 48_000;
const S: f64 = SR as f64;

fn params(mode: DepopMode) -> DepopParams {
    DepopParams {
        mode,
        ..DepopParams::default()
    }
}

/// Runs a mono signal and takes the latency back out.
fn run(p: DepopParams, input: &[f32]) -> (Depop, Vec<f32>) {
    let mut d = Depop::new(SR as f32, 1);
    d.set_params(p);
    let mut out = input.to_vec();
    out.resize(input.len() + d.latency(), 0.0);
    for block in out.chunks_mut(512) {
        d.process(&mut [block]);
    }
    out.drain(..d.latency());
    (d, out)
}

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|v| f64::from(*v).powi(2)).sum()
}

fn db(a: f64, b: f64) -> f64 {
    10.0 * (a / b).log10()
}

fn add(a: &[f32], b: &[f32]) -> Vec<f32> {
    a.iter().zip(b).map(|(x, y)| x + y).collect()
}

fn sub(a: &[f32], b: &[f32]) -> Vec<f32> {
    a.iter().zip(b).map(|(x, y)| x - y).collect()
}

/// A windowed-sinc low-pass without delay, for measuring a band.
fn below(x: &[f32], hz: f64) -> Vec<f32> {
    const HALF: usize = 1200;
    let c = hz / S;
    let taps: Vec<f64> = (0..=2 * HALF)
        .map(|i| {
            let k = i as f64 - HALF as f64;
            let sinc = if k == 0.0 {
                2.0 * c
            } else {
                (TAU * c * k).sin() / (PI * k)
            };
            sinc * (0.54 + 0.46 * (PI * k / HALF as f64).cos())
        })
        .collect();
    (0..x.len())
        .map(|n| {
            let lo = n.saturating_sub(HALF);
            let hi = (n + HALF + 1).min(x.len());
            (lo..hi)
                .map(|i| taps[i + HALF - n] * f64::from(x[i]))
                .sum::<f64>() as f32
        })
        .collect()
}

/// Chords over a bass note, with a slow swell: no pops.
fn music(seconds: usize) -> Vec<f32> {
    const PARTS: &[(f64, f64)] = &[
        (55.0, 0.05),
        (110.0, 0.04),
        (220.0, 0.08),
        (277.2, 0.06),
        (329.6, 0.06),
        (659.3, 0.04),
        (1318.5, 0.025),
        (2637.0, 0.012),
    ];
    (0..seconds * SR)
        .map(|n| {
            let t = n as f64 / S;
            let swell = 0.8 + 0.2 * (TAU * 0.4 * t).sin();
            (swell
                * PARTS
                    .iter()
                    .map(|(f, a)| a * (TAU * f * t + f).sin())
                    .sum::<f64>()) as f32
        })
        .collect()
}

/// A disc thump: half a millisecond of click, then a pulse that slows from 120
/// to 25 Hz while it dies away.
fn thump(into: &mut [f32], at: usize, level: f64) {
    let click = SR / 2000;
    for n in 0..click {
        into[at + n] += (level * 1.4 * (PI * n as f64 / click as f64).sin()) as f32;
    }
    let mut phase = 0.0_f64;
    for n in 0..SR / 2 {
        let t = n as f64 / S;
        phase += TAU * (25.0 + 95.0 * (-t / 0.05).exp()) / S;
        if let Some(sample) = into.get_mut(at + n) {
            *sample += (level * (-t / 0.08).exp() * phase.cos()) as f32;
        }
    }
}

/// Syllables of a voice at 130 Hz with two formants: 250 ms on, 150 ms off.
fn voice(seconds: usize, f0: f64) -> Vec<f32> {
    let harmonics: Vec<(f64, f64)> = (1..=24)
        .map(|k| {
            let f = f0 * f64::from(k);
            let formants = 1.0
                + 5.0 * (-((f - 550.0) / 180.0).powi(2)).exp()
                + 3.0 * (-((f - 1500.0) / 300.0).powi(2)).exp();
            (f, 0.05 * formants / f64::from(k))
        })
        .collect();
    (0..seconds * SR)
        .map(|n| {
            let t = n as f64 / S;
            let in_syllable = t % 0.4;
            let envelope = if in_syllable < 0.25 {
                let edge = in_syllable.min(0.25 - in_syllable) / 0.03;
                0.5 - 0.5 * (PI * edge.min(1.0)).cos()
            } else {
                0.0
            };
            (envelope
                * harmonics
                    .iter()
                    .map(|(f, a)| a * (TAU * f * t + f).sin())
                    .sum::<f64>()) as f32
        })
        .collect()
}

/// The puff of a "p": 30 to 90 Hz, up in 4 ms and gone in some 60 ms.
fn puff(into: &mut [f32], at: usize, level: f64) {
    for n in 0..SR / 5 {
        let t = n as f64 / S;
        let envelope = (1.0 - (-t / 0.004).exp()) * (-t / 0.025).exp();
        let body = (TAU * 38.0 * t).sin()
            + 0.6 * (TAU * 63.0 * t + 1.0).sin()
            + 0.4 * (TAU * 87.0 * t + 2.0).sin();
        if let Some(sample) = into.get_mut(at + n) {
            *sample += (level * envelope * body) as f32;
        }
    }
}

#[test]
fn a_thump_is_taken_off_the_music() {
    let clean = music(6);
    let starts = [SR, 5 * SR / 2, 4 * SR + 123];
    for level in [0.8, 0.4] {
        let mut pulses = vec![0.0; clean.len()];
        for at in starts {
            thump(&mut pulses, at, level);
        }
        let input = add(&clean, &pulses);
        let (d, out) = run(params(DepopMode::Thump), &input);
        assert_eq!(d.events(), 3, "level {level}");
        let error = sub(&out, &clean);
        let (mut left, mut pulse, mut music) = (0.0, 0.0, 0.0);
        let (mut left_late, mut pulse_late) = (0.0, 0.0);
        for at in starts {
            // Without the first 5 ms, which are the click's.
            let tail = at + SR / 200..at + 3 * SR / 10;
            left += energy(&error[tail.clone()]);
            pulse += energy(&pulses[tail.clone()]);
            music += energy(&clean[tail]);
            let late = at + SR / 20..at + 3 * SR / 10;
            left_late += energy(&error[late.clone()]);
            pulse_late += energy(&pulses[late]);
        }
        println!(
            "thump at {level}: pulse {:.1} dB over the music; 5 to 300 ms after the onset \
             {:.1} dB of it is left, error {:.1} dB against the music; from 50 ms on {:.1} dB left",
            db(pulse, music),
            db(left, pulse),
            db(left, music),
            db(left_late, pulse_late),
        );
        assert!(db(left, pulse) < -10.0);
        // Before each onset and between the events nothing is touched.
        for at in starts {
            let before = at - SR / 2..at - SR / 100;
            assert_eq!(out[before.clone()], input[before]);
        }
    }
}

#[test]
fn a_plosive_loses_its_low_burst_and_nothing_above() {
    let clean = voice(5, 130.0);
    let starts = [SR * 4 / 5, SR * 2, SR * 16 / 5];
    let mut puffs = vec![0.0; clean.len()];
    for at in starts {
        puff(&mut puffs, at - SR / 100, 0.5);
    }
    let input = add(&clean, &puffs);
    let (d, out) = run(params(DepopMode::Plosive), &input);
    assert_eq!(d.events(), 3);
    let error = sub(&out, &clean);
    let (low_error, low_puffs) = (below(&error, 150.0), below(&puffs, 150.0));
    // The puffs without the voice, to tell the burst from the voice's own lows.
    let (_, alone) = run(params(DepopMode::Plosive), &puffs);
    let low_alone = below(&alone, 150.0);
    let changed = sub(&out, &input);
    let high_change = sub(&changed, &below(&changed, 300.0));
    let high_clean = sub(&clean, &below(&clean, 300.0));
    let (mut left, mut burst, mut high, mut voice_high) = (0.0, 0.0, 0.0, 0.0);
    let mut left_alone = 0.0;
    for at in starts {
        let window = at - SR / 50..at + 3 * SR / 20;
        left += energy(&low_error[window.clone()]);
        left_alone += energy(&low_alone[window.clone()]);
        burst += energy(&low_puffs[window.clone()]);
        high += energy(&high_change[window.clone()]);
        voice_high += energy(&high_clean[window]);
    }
    println!(
        "plosive: burst energy under 150 Hz {:.1} dB down on the voice ({:.1} % removed), \
         {:.1} dB down alone; change above 300 Hz {:.1} dB against the voice there",
        -db(left, burst),
        100.0 * (1.0 - left / burst),
        -db(left_alone, burst),
        db(high, voice_high),
    );
    assert!(db(left, burst) < -10.0);
    assert!(db(high, voice_high) < -40.0);
}

#[test]
fn without_a_pop_the_output_is_the_input() {
    let cases = [
        ("music", music(4)),
        ("voice at 130 Hz", voice(4, 130.0)),
        ("voice at 100 Hz", voice(4, 100.0)),
        ("voice at 220 Hz", voice(4, 220.0)),
    ];
    for (name, input) in &cases {
        for mode in [DepopMode::Thump, DepopMode::Plosive] {
            let (d, out) = run(params(mode), input);
            println!("{name}, {mode:?}: {} events", d.events());
            assert_eq!(d.events(), 0, "{name} {mode:?}");
            assert_eq!(&out, input, "{name} {mode:?}");
        }
    }
}

#[test]
fn a_kick_drum_is_taken_for_a_pop() {
    // 120 a minute: a sweep from 150 to 50 Hz with 100 ms of decay.
    let mut kick = vec![0.0_f32; 4 * SR];
    for beat in 1..8 {
        let mut phase = 0.0_f64;
        for n in 0..SR / 2 {
            let t = n as f64 / S;
            phase += TAU * (50.0 + 100.0 * (-t / 0.03).exp()) / S;
            if let Some(s) = kick.get_mut(beat * SR / 2 + n) {
                *s += (0.6 * (-t / 0.1).exp() * phase.sin()) as f32;
            }
        }
    }
    for (name, bed) in [("alone", vec![0.0; kick.len()]), ("in music", music(4))] {
        let input = add(&bed, &kick);
        for mode in [DepopMode::Thump, DepopMode::Plosive] {
            let mut p = params(mode);
            p.monitor = true;
            let (d, removed) = run(p, &input);
            // An event that has ended must not hide the next hit.
            assert_eq!(d.events(), 7, "kick {name}, {mode:?}");
            println!(
                "kick {name}, {mode:?}: {} of 7 hits taken, removed {:.1} dB against the kick",
                d.events(),
                db(energy(&removed), energy(&kick)),
            );
        }
    }
}

#[test]
fn monitor_and_output_add_up_to_the_input() {
    let mut input = music(3);
    thump(&mut input, SR, 0.8);
    for mode in [DepopMode::Thump, DepopMode::Plosive] {
        let (_, kept) = run(params(mode), &input);
        let mut p = params(mode);
        p.monitor = true;
        let mut d = Depop::new(SR as f32, 1);
        d.set_params(p);
        d.reset();
        let mut removed = input.clone();
        removed.resize(input.len() + d.latency(), 0.0);
        d.process(&mut [&mut removed]);
        removed.drain(..d.latency());
        let worst = add(&kept, &removed)
            .iter()
            .zip(&input)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(worst < 1e-6, "{mode:?}: {worst}");
    }
}

#[test]
fn turning_the_corner_during_an_event_does_not_step() {
    let mut input = voice(2, 130.0);
    puff(&mut input, SR, 0.5);
    let largest = |x: &[f32]| {
        x.windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max)
    };
    let mut d = Depop::new(SR as f32, 1);
    let mut out = input.clone();
    for (n, block) in out.chunks_mut(64).enumerate() {
        let mut p = params(DepopMode::Plosive);
        // Through the burst, which leaves the output 50 ms late.
        p.highpass_hz = if n % 2 == 0 { 40.0 } else { 300.0 };
        d.set_params(p);
        d.process(&mut [block]);
    }
    println!(
        "corner switched every 64 samples: largest step {:.4}, input {:.4}",
        largest(&out),
        largest(&input)
    );
    assert!(largest(&out) < 1.2 * largest(&input));
}

#[test]
fn any_block_size_gives_the_same_output() {
    let mut input = music(2);
    thump(&mut input, SR, 0.8);
    let (_, whole) = run(params(DepopMode::Thump), &input);
    for size in [1, 7, 64, 4096] {
        let mut d = Depop::new(SR as f32, 1);
        d.set_params(params(DepopMode::Thump));
        let mut out = input.clone();
        out.resize(input.len() + d.latency(), 0.0);
        for block in out.chunks_mut(size) {
            d.process(&mut [block]);
        }
        assert_eq!(out[d.latency()..], whole[..], "block size {size}");
    }
}

#[test]
fn every_common_rate_finds_and_reduces_the_thump() {
    for rate in [
        44_100.0_f32,
        48_000.0,
        88_200.0,
        96_000.0,
        176_400.0,
        192_000.0,
    ] {
        let sr = f64::from(rate);
        let mut pulse = vec![0.0_f32; (2.0 * sr) as usize];
        let mut phase = 0.0_f64;
        for (n, s) in pulse.iter_mut().skip(sr as usize).enumerate() {
            let t = n as f64 / sr;
            phase += TAU * (25.0 + 95.0 * (-t / 0.05).exp()) / sr;
            *s = (0.7 * (-t / 0.08).exp() * phase.cos()) as f32;
        }
        let mut d = Depop::new(rate, 1);
        d.set_params(params(DepopMode::Thump));
        let mut out = pulse.clone();
        out.resize(pulse.len() + d.latency(), 0.0);
        d.process(&mut [&mut out]);
        out.drain(..d.latency());
        let tail = (1.005 * sr) as usize..(1.3 * sr) as usize;
        let left = db(energy(&out[tail.clone()]), energy(&pulse[tail]));
        println!(
            "{rate} Hz: latency {} samples, {} event, {left:.1} dB of the pulse left",
            d.latency(),
            d.events()
        );
        assert_eq!(d.events(), 1);
        assert!(left < -12.0);
    }
}
