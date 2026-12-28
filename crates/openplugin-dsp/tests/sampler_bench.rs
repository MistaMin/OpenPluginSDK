//! CPU load and pitch-up aliasing measurements for `openplugin_dsp::sampler`.
//! Ignored by default; run in release with:
//! `cargo test --release -p openplugin-dsp --features sampler --test sampler_bench -- --ignored --nocapture`
//! (one thread: `--test-threads=1`).

use std::sync::Arc;
use std::time::Instant;

use openplugin_dsp::sampler::{SampleZone, Sampler, ZoneMap};
use openplugin_dsp::samples::Samples;
use openplugin_dsp::Quality;
use openplugin_testing::{process_counters, thd_n_db, thread_cpu_time, tone_amplitude};
use rustfft::num_complex::Complex;
use rustfft::FftPlanner;

const SR: f64 = 48_000.0;

fn sine_file(freq: f64, seconds: f64, stereo: bool) -> Arc<Samples> {
    let n = (seconds * SR).round() as usize;
    let l: Vec<f32> = (0..n).map(|i| (std::f64::consts::TAU * freq * i as f64 / SR).sin() as f32).collect();
    let channels = if stereo {
        let r: Vec<f32> = (0..n).map(|i| (std::f64::consts::TAU * freq * i as f64 / SR * 1.0 + 0.3).sin() as f32).collect();
        vec![l, r]
    } else {
        vec![l]
    };
    Arc::new(Samples { sample_rate: SR, channels })
}

fn looped_sine_map(freq: f64, stereo: bool, gain: f32) -> ZoneMap {
    let sample = sine_file(freq, 0.5, stereo);
    let frames = sample.channels[0].len();
    let zone = SampleZone::new(sample, (0, 127), (1, 127), 60).with_range(0, frames).with_loop(0, frames).with_gain(gain);
    ZoneMap::new(vec![zone]).unwrap()
}

/// Renders a looping sine at `note` with the given kernel and returns the steady-state samples.
fn render_steady(quality: Quality, freq: f64, note: u8, len: usize) -> Vec<f32> {
    let map = looped_sine_map(freq, false, 1.0);
    let (mut s, _loader) = Sampler::<1>::with_quality_and_loader(SR as f32, map, 2, quality);
    s.set_adsr(0.001, 0.0, 1.0, 0.05);
    s.note_on(0, note, 127);
    let warm = 12_000usize;
    let mut l = vec![0.0f32; warm + len];
    let mut r = vec![0.0f32; warm + len];
    let mut done = 0;
    while done < warm + len {
        let n = (warm + len - done).min(512);
        {
            let a = &mut l[done..done + n];
            let b = &mut r[done..done + n];
            s.process(&mut [a, b], n);
        }
        done += n;
    }
    l[warm..].to_vec()
}

/// Subtracts the least-squares sine+DC fit at `tone_hz` and finds the largest FFT peak
/// of what remains: true non-fundamental (alias/spur) peaks, with no window skirt of the tone.
fn worst_spurious_db(x: &[f32], tone_hz: f64) -> (f64, f64) {
    let n = 1usize << 15;
    let take = x.len().min(n);
    // Fit 1, sin, cos by normal equations (3x3).
    let mut m = [[0.0f64; 4]; 3];
    for (i, &v) in x[..take].iter().enumerate() {
        let ph = std::f64::consts::TAU * (i as f64 * tone_hz / SR).fract();
        let b = [1.0, ph.sin(), ph.cos()];
        for (r, &br) in m.iter_mut().zip(&b) {
            for (c, &bc) in r.iter_mut().zip(&b) {
                *c += br * bc;
            }
        }
        for (r, &br) in m.iter_mut().zip(&b) {
            r[3] += br * f64::from(v);
        }
    }
    for k in 0..3 {
        let inv = 1.0 / m[k][k];
        for v in m[k].iter_mut() {
            *v *= inv;
        }
        let pivot_row = m[k];
        for (r, row) in m.iter_mut().enumerate() {
            if r != k {
                let f = row[k];
                for (cell, &pv) in row.iter_mut().zip(pivot_row.iter()) {
                    *cell -= f * pv;
                }
            }
        }
    }
    let (dc, s, c) = (m[0][3], m[1][3], m[2][3]);
    let tone_amp = (s * s + c * c).sqrt();
    let mut buf = vec![Complex::new(0.0f64, 0.0); n];
    for (i, slot) in buf.iter_mut().enumerate().take(take) {
        let ph = std::f64::consts::TAU * (i as f64 * tone_hz / SR).fract();
        let res = f64::from(x[i]) - (dc + s * ph.sin() + c * ph.cos());
        let w = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / (take - 1) as f64).cos();
        slot.re = res * w;
    }
    FftPlanner::<f64>::new().plan_fft_forward(n).process(&mut buf);
    let scale = 4.0 / take as f64;
    let hz_per_bin = SR / n as f64;
    let mut worst = 0.0f64;
    let mut worst_hz = 0.0;
    for (b, bin) in buf.iter().enumerate().take(n / 2) {
        let f = b as f64 * hz_per_bin;
        let mag = bin.norm() * scale;
        if f > 40.0 && f < 23_800.0 && mag > worst {
            worst = mag;
            worst_hz = f;
        }
    }
    (20.0 * (worst / tone_amp.max(1e-12)).log10(), worst_hz)
}

#[test]
#[ignore]
fn pitch_up_aliasing_report() {
    println!(
        "| Quality | half width | Source Hz -> note 72 (octave up) | Fundamental level (dBFS) | Worst spurious peak (dB rel.) | Spurious Hz | Non-tone residue thd_n (dB) |"
    );
    println!("|---|---:|---|---:|---:|---:|---:|");
    for (q, hw) in [(Quality::Low, 8), (Quality::Medium, 16), (Quality::High, 32), (Quality::Best, 64)] {
        for src_hz in [9_000.0, 10_000.0, 10_400.0] {
            let x = render_steady(q, src_hz, 72, 32_768);
            let out_hz = src_hz * 2.0;
            let amp = tone_amplitude(&x, out_hz, SR).unwrap_or(0.0);
            let (worst_db, worst_hz) = worst_spurious_db(&x, out_hz);
            let thdn = thd_n_db(&x, out_hz, SR).unwrap_or(f64::NAN);
            println!("| {q:?} | {hw} | {src_hz:.0} -> {out_hz:.0} | {:.2} | {worst_db:.2} | {worst_hz:.1} | {thdn:.2} |", 20.0 * amp.max(1e-12).log10());
        }
    }

    // Out-of-band source content an octave up that would fold below 24 kHz if unfiltered.
    println!("\nOut-of-band source tones an octave up (folded alias level at the alias frequency):");
    println!("| Quality | Source Hz -> wanted Hz (out of band) | Folded alias Hz | Alias peak level (dBFS, source sine peak 1.0) |");
    println!("|---|---|---:|---:|");
    for q in [Quality::Low, Quality::Medium, Quality::High, Quality::Best] {
        for src_hz in [14_000.0, 15_000.0] {
            let wanted = src_hz * 2.0;
            let alias_hz = SR - wanted;
            let x = render_steady(q, src_hz, 72, 32_768);
            let amp = tone_amplitude(&x, alias_hz, SR).unwrap_or(0.0);
            println!("| {q:?} | {src_hz:.0} -> {wanted:.0} | {alias_hz:.0} | {:.2} |", 20.0 * amp.max(1e-12).log10());
        }
    }
}

fn time_run(s: &mut Sampler<32>, l: &mut [f32], r: &mut [f32], blocks: usize) -> (f64, f64) {
    let wall0 = Instant::now();
    let cpu0 = thread_cpu_time();
    for _ in 0..blocks {
        s.process(&mut [l, r], 64);
    }
    let wall = wall0.elapsed().as_secs_f64();
    let cpu = cpu0.zip(thread_cpu_time()).map_or(wall, |(a, b)| (b - a).as_secs_f64());
    (wall, cpu)
}

#[test]
#[ignore]
fn cpu_load_32_stereo_voices() {
    let seconds = 2.0;
    // thread CPU load: CLOCK_THREAD_CPUTIME_ID over audio duration; smallest of 8 runs.

    let blocks = (SR * seconds / 64.0) as usize;
    let n = (4.0 * SR) as usize;
    let l: Vec<f32> = (0..n).map(|i| (0.3 * std::f64::consts::TAU * 220.0 * i as f64 / SR).sin() as f32).collect();
    let r: Vec<f32> = (0..n).map(|i| (0.3 * std::f64::consts::TAU * 330.0 * i as f64 / SR).cos() as f32).collect();
    let sample = Arc::new(Samples { sample_rate: SR, channels: vec![l, r] });

    // Scenarios: (label, zones, notes)
    let root_zones: Vec<SampleZone> = (0..32u8)
        .map(|i| {
            let k = 32 + i;
            SampleZone::new(sample.clone(), (k, k), (1, 127), k).with_loop(10_000, 100_000).with_gain(0.5)
        })
        .collect();
    let scenarios: Vec<(&str, Vec<SampleZone>, Vec<u8>)> = vec![
        ("32 stereo voices at root key (ratio 1.0)", root_zones, (32..64).collect()),
        (
            "32 stereo voices all ratios <= 1 (fixed taps)",
            vec![SampleZone::new(sample.clone(), (0, 127), (1, 127), 90).with_loop(10_000, 100_000).with_gain(0.5)],
            (36..68).collect(),
        ),
        (
            "32 stereo voices root 60, notes 48..79 (ratios ~0.5..3.0)",
            vec![SampleZone::new(sample.clone(), (0, 127), (1, 127), 60).with_loop(10_000, 100_000).with_gain(0.5)],
            (48..80).collect(),
        ),
        (
            "32 stereo notes x 2 overlapping stereo zones (root 60)",
            vec![
                SampleZone::new(sample.clone(), (0, 127), (1, 127), 60).with_loop(10_000, 100_000).with_gain(0.5),
                SampleZone::new(sample.clone(), (0, 127), (1, 127), 60).with_loop(20_000, 120_000).with_gain(0.5),
            ],
            (48..80).collect(),
        ),
    ];

    for q in [Quality::Low, Quality::Medium, Quality::High, Quality::Best] {
        for (label, zones, notes) in &scenarios {
            let map = ZoneMap::new(zones.clone()).unwrap();
            let mut best_wall = f64::INFINITY;
            let mut best_cpu = f64::INFINITY;
            let mut min_instr = u64::MAX;
            for _run in 0..8 {
                let (mut s, _loader) = Sampler::<32>::with_quality_and_loader(SR as f32, map.clone(), 4, q);
                s.set_adsr(0.005, 0.05, 1.0, 0.1);
                for &note in notes {
                    s.note_on(0, note, 100);
                }
                let mut out_l = vec![0.0f32; 64];
                let mut out_r = vec![0.0f32; 64];
                for _ in 0..64 {
                    s.process(&mut [&mut out_l, &mut out_r], 64);
                }
                assert_eq!(s.active_voices(), 32);
                let c0 = process_counters();
                let (wall, cpu) = time_run(&mut s, &mut out_l, &mut out_r, blocks);
                if let (Some(a), Some(b)) = (c0, process_counters()) {
                    if b.instructions > a.instructions {
                        min_instr = min_instr.min(b.instructions - a.instructions);
                    }
                }
                best_wall = best_wall.min(wall / seconds);
                best_cpu = best_cpu.min(cpu / seconds);
            }
            println!(
                "{q:?} | {label}: wall {:.2} %, thread CPU {:.2} % of one core{}",
                best_wall * 100.0,
                best_cpu * 100.0,
                if min_instr < u64::MAX {
                    let per_sample = min_instr as f64 / (seconds * SR);
                    format!(", {:.0} instr/sample ({:.0}/voice-sample)", per_sample, per_sample / 32.0)
                } else {
                    String::new()
                }
            );
        }
    }
}
