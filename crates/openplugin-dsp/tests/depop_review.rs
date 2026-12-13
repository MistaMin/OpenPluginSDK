//! The cases an independent review of `Depop` raised: channels, rates, level,
//! warm-up, second pops, mode overlaps, hostile input. `reduction` is how far a
//! pop is brought down: its energy over the energy of what is left of it.

use std::f64::consts::{PI, TAU};
use std::time::Instant;

use openplugin_dsp::{Depop, DepopMode, DepopParams};

const SR: usize = 48_000;
const S: f64 = SR as f64;

// ---- helpers (the same signals as tests/depop_proof.rs) ----

fn params(mode: DepopMode) -> DepopParams {
    DepopParams {
        mode,
        ..DepopParams::default()
    }
}

fn run(p: DepopParams, input: &[f32]) -> (Depop, Vec<f32>) {
    run_at(p, input, S)
}

fn run_at(p: DepopParams, input: &[f32], rate: f64) -> (Depop, Vec<f32>) {
    let mut d = Depop::new(rate as f32, 1);
    d.set_params(p);
    let mut out = input.to_vec();
    out.resize(input.len() + d.latency(), 0.0);
    for block in out.chunks_mut(512) {
        d.process(&mut [block]);
    }
    let latency = d.latency();
    out.drain(..latency);
    (d, out)
}

fn stereo(p: DepopParams, left: &[f32], right: &[f32]) -> (Depop, Vec<f32>, Vec<f32>) {
    let mut d = Depop::new(S as f32, 2);
    d.set_params(p);
    let n = left.len().min(right.len());
    let total = n + d.latency();
    let mut l = left[..n].to_vec();
    let mut r = right[..n].to_vec();
    l.resize(total, 0.0);
    r.resize(total, 0.0);
    for i in (0..total).step_by(512) {
        let end = (i + 512).min(total);
        let (lm, rm) = (&mut l[i..end], &mut r[i..end]);
        d.process(&mut [lm, rm]);
    }
    let latency = d.latency();
    l.drain(..latency);
    r.drain(..latency);
    (d, l, r)
}

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|v| f64::from(*v).powi(2)).sum()
}

fn db(a: f64, b: f64) -> f64 {
    10.0 * (a / b).log10()
}

/// How far the pop in `range` is brought down, decibels.
fn reduction(input: &[f32], out: &[f32], range: std::ops::Range<usize>) -> f64 {
    db(energy(&input[range.clone()]), energy(&out[range]))
}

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

fn thump(into: &mut [f32], at: usize, level: f64) {
    thump_at(into, at, level, S);
}

fn thump_at(into: &mut [f32], at: usize, level: f64, rate: f64) {
    let click = (rate / 2000.0).max(1.0) as usize;
    for n in 0..click {
        if let Some(sample) = into.get_mut(at + n) {
            *sample += (level * 1.4 * (PI * n as f64 / click as f64).sin()) as f32;
        }
    }
    let mut phase = 0.0_f64;
    for n in 0..rate as usize / 2 {
        let t = n as f64 / rate;
        phase += TAU * (25.0 + 95.0 * (-t / 0.05).exp()) / rate;
        if let Some(sample) = into.get_mut(at + n) {
            *sample += (level * (-t / 0.08).exp() * phase.cos()) as f32;
        }
    }
}

/// A plucked bass note: 55 Hz, 5 ms attack, 250 ms decay.
fn pluck(into: &mut [f32], at: usize, level: f64) {
    for n in 0..SR / 3 {
        let t = n as f64 / S;
        let envelope = (1.0 - (-t / 0.005).exp()) * (-t / 0.25).exp();
        if let Some(sample) = into.get_mut(at + n) {
            *sample += (level * envelope * (TAU * 55.0 * t).sin()) as f32;
        }
    }
}

// ---- findings and checks ----

#[test]
fn no_subnormal_sample_comes_out() {
    let mut d = Depop::new(SR as f32, 1);
    let latency = d.latency();
    let mut buf = vec![0.0f32; latency + 1000];
    for sample in buf.iter_mut().take(1000) {
        *sample = f32::from_bits(1);
    }
    d.process(&mut [&mut buf]);
    assert!(buf.iter().all(|v| !v.is_subnormal()));
}

/// The right channel's tone stops into digital silence: that is no pop either.
#[test]
fn a_pop_on_one_channel_with_a_loud_other_channel() {
    let n = 2 * SR;
    let mut left = vec![0.0f32; n];
    thump(&mut left, SR, 0.8);
    let right: Vec<f32> = (0..n)
        .map(|i| (2.0 * (TAU * 2000.0 * i as f64 / S).sin()) as f32)
        .collect();
    let (d, out, other) = stereo(params(DepopMode::Thump), &left, &right);
    let down = reduction(&left, &out, 0..n);
    println!(
        "left pop, right tone at 2.0: {} events, pop {down:.1} dB down",
        d.events()
    );
    assert_eq!(d.events(), 1);
    assert!(down > 10.0);
    assert_eq!(other, right);
}

#[test]
fn an_event_leaves_the_other_channel_alone() {
    let n = 2 * SR;
    let mut left = vec![0.0f32; n];
    thump(&mut left, SR, 0.8);
    let right: Vec<f32> = (0..n)
        .map(|i| (0.02 * (TAU * 55.0 * i as f64 / S).sin()) as f32)
        .collect();
    let (d, _, out) = stereo(params(DepopMode::Thump), &left, &right);
    assert_eq!(d.events(), 1);
    assert_eq!(out, right);
}

#[test]
fn a_second_pop_inside_an_open_event_is_removed_like_the_first() {
    type Pop = fn(&mut [f32], usize, f64);
    let kinds: [(DepopMode, Pop); 2] = [(DepopMode::Thump, thump), (DepopMode::Plosive, puff)];
    for (mode, pop) in kinds {
        for gap in [SR / 10, SR / 5, SR * 7 / 20] {
            let mut input = vec![0.0f32; 3 * SR];
            pop(&mut input, SR, 0.5);
            pop(&mut input, SR + gap, 0.5);
            let (d, out) = run(params(mode), &input);
            let first = reduction(&input, &out, SR..SR + gap);
            let second = reduction(&input, &out, SR + gap..SR + gap + SR / 5);
            println!(
                "{mode:?}, two pops {} ms apart: {} events, {first:.1} and {second:.1} dB down",
                gap * 1000 / SR,
                d.events()
            );
            assert!(first > 10.0);
            assert!(
                second > first - 3.0,
                "the second pop was not removed like the first"
            );
        }
    }
}

#[test]
fn warm_up_is_one_look_ahead() {
    let mut early = vec![0.0f32; 2 * SR];
    thump(&mut early, SR / 100, 0.8); // 10 ms
    let (at_10ms, _) = run(params(DepopMode::Thump), &early);
    let mut after = vec![0.0f32; 2 * SR];
    thump(&mut after, SR * 3 / 50, 0.8); // 60 ms
    let (at_60ms, _) = run(params(DepopMode::Thump), &after);
    assert_eq!(at_10ms.events(), 0, "the stated one-look-ahead warm-up");
    assert_eq!(at_60ms.events(), 1, "a pop after the warm-up was missed");
    // So short a warm-up must still learn the level of a programme with a beating bass.
    for mode in [DepopMode::Thump, DepopMode::Plosive] {
        let mut p = params(mode);
        p.sensitivity = 1.0;
        assert_eq!(run(p, &music(2)).0.events(), 0, "{mode:?}");
    }
}

/// A pop at -46 dBFS: the detector's floor follows the material.
#[test]
fn a_quiet_pop_is_found() {
    let mut input = vec![0.0f32; 2 * SR];
    thump(&mut input, SR, 0.005);
    let (d, out) = run(params(DepopMode::Thump), &input);
    let down = reduction(&input, &out, 0..input.len());
    println!("pop at -46 dBFS: {} events, {down:.1} dB down", d.events());
    assert_eq!(d.events(), 1);
    assert!(down > 10.0);
}

#[test]
fn a_plucked_bass_opens_no_event() {
    let mut input = vec![0.0f32; 4 * SR];
    for k in 0..6 {
        pluck(&mut input, k * SR / 2, 0.5);
    }
    let (d, _) = run(params(DepopMode::Thump), &input);
    assert_eq!(d.events(), 0);
}

/// The same thump at 22.05, 48 and 384 kHz comes down within 3 dB of the 48 kHz figure.
#[test]
fn a_thump_at_22_05_48_and_384_khz() {
    let down = [48_000.0, 22_050.0, 384_000.0].map(|rate| {
        let mut input = vec![0.0f32; rate as usize * 2];
        thump_at(&mut input, rate as usize, 0.8, rate);
        let (d, out) = run_at(params(DepopMode::Thump), &input, rate);
        let down = reduction(&input, &out, 0..input.len());
        println!(
            "{rate} Hz: latency {}, thump {down:.1} dB down",
            d.latency()
        );
        assert_eq!(d.events(), 1, "{rate} Hz");
        down
    });
    for other in down {
        assert!(other > 10.0 && (other - down[0]).abs() < 3.0, "{down:?}");
    }
}

/// Reset mid-stream: no event, no output, no state carried over.
#[test]
fn reset_clears_the_state() {
    let mut d = Depop::new(SR as f32, 1);
    let mut first = vec![0.0f32; SR];
    thump(&mut first, SR / 5, 0.8); // after the warm-up
    d.process(&mut [&mut first]);
    let before = d.events();
    d.reset();
    let mut silence = vec![0.0f32; 2 * d.latency()];
    d.process(&mut [&mut silence]);
    println!("reset: {before} event(s) before, {} after", d.events());
    assert_eq!(before, 1);
    assert_eq!(d.events(), 0);
    assert!(silence.iter().all(|v| *v == 0.0));
}

/// Hostile hosts: NaN, infinities and huge finite values stay out of the output.
#[test]
fn hostile_input_stays_finite() {
    let mut d = Depop::new(SR as f32, 1);
    let values = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        1e30,
        -1e30,
        f32::from_bits(1),
    ];
    let mut buf = vec![0.0f32; 2 * SR];
    for (i, sample) in buf.iter_mut().enumerate() {
        if i % 97 == 0 {
            *sample = values[(i / 97) % values.len()];
        }
    }
    d.process(&mut [&mut buf]);
    assert!(buf.iter().all(|v| v.is_finite()), "non-finite output");
    println!("hostile input: output finite");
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

/// One mode's event is open, the mode is switched, and the other kind of pop comes: the second
/// event takes over without a step. Both orders.
#[test]
fn an_overlap_of_the_two_modes_makes_no_click() {
    type Pop = fn(&mut [f32], usize, f64);
    let cases: [(DepopMode, Pop, DepopMode, Pop, usize); 2] = [
        (DepopMode::Plosive, puff, DepopMode::Thump, thump, SR / 10),
        (DepopMode::Thump, thump, DepopMode::Plosive, puff, SR / 5),
    ];
    for (mode, pop, then_mode, then_pop, later) in cases {
        let mut input = vec![0.0f32; 3 * SR];
        pop(&mut input, SR, 0.5);
        then_pop(&mut input, SR + later, 0.6);
        let mut d = Depop::new(S as f32, 1);
        d.set_params(params(mode));
        let mut out = input.clone();
        out.resize(input.len() + d.latency(), 0.0);
        let (before, after) = out.split_at_mut(SR + SR / 20);
        d.process(&mut [before]);
        d.set_params(params(then_mode));
        d.process(&mut [after]);
        out.drain(..d.latency());
        assert_eq!(d.events(), 2, "{mode:?} then {then_mode:?}");
        // A thump's onset is a step in the input; away from the two onsets it is smooth.
        let step = |x: &[f32], onsets: bool| {
            x.windows(2)
                .enumerate()
                .filter(|(i, _)| {
                    onsets
                        || ![SR, SR + later]
                            .iter()
                            .any(|&at| (at - 96..at + 144).contains(i))
                })
                .map(|(_, w)| (w[1] - w[0]).abs())
                .fold(0.0f32, f32::max)
        };
        for onsets in [true, false] {
            let (got, was) = (step(&out, onsets), step(&input, onsets));
            println!("{mode:?} then {then_mode:?}, onsets {onsets}: step {got:.4}, input {was:.4}");
            assert!(
                got <= 1.1 * was,
                "the mode overlap clicked: {got:.4} against {was:.4}"
            );
        }
    }
}

/// A rough cost figure for one stereo second at 48 kHz, against the cookbook's 0.1 % claim.
#[test]
fn cost_of_ten_seconds() {
    let mut d = Depop::new(SR as f32, 2);
    let left = music(10);
    let right = music(10);
    let mut l = left.clone();
    let mut r = right.clone();
    let start = Instant::now();
    for i in (0..left.len()).step_by(512) {
        let end = (i + 512).min(left.len());
        let (lm, rm) = (&mut l[i..end], &mut r[i..end]);
        d.process(&mut [lm, rm]);
    }
    let elapsed = start.elapsed().as_secs_f64();
    println!(
        "ten stereo seconds processed in {:.3} s: {:.2} % of one core",
        elapsed,
        100.0 * elapsed / 10.0
    );
}
