//! Behavior of the `example-sampler` instrument through the `Plugin` trait,
//! and the conformance kit on it (roadmap 1.6 task 2).

use openplugin::core::Plugin;
use openplugin::dsp::sampler::ZoneError;
use example_sampler::{SamplerPlugin, VOICES};
use openplugin_testing::{conformance, Options};

openplugin_testing::install_allocator!();

const SR: f64 = 48_000.0;
const TAU: f64 = std::f64::consts::TAU;

fn render(p: &mut SamplerPlugin, frames: usize, block: usize) -> (Vec<f32>, Vec<f32>) {
    let mut l = vec![0.0f32; frames];
    let mut r = vec![0.0f32; frames];
    let mut at = 0;
    while at < frames {
        let n = (frames - at).min(block);
        {
            let lo = &mut l[at..at + n];
            let ro = &mut r[at..at + n];
            p.process(&mut [lo, ro], n);
        }
        at += n;
    }
    (l, r)
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, &v| m.max(v.abs()))
}

/// Refined frequency: demodulates at `approx_hz` and measures phase slope of
/// 512-sample block phasors. Accurate to far better than 1 cent for stationary tones.
fn refined_freq(x: &[f32], sr: f64, approx_hz: f64) -> f64 {
    let block = 512usize;
    let w = TAU * approx_hz / sr;
    let mut phasors = Vec::new();
    for b in x.chunks_exact(block) {
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (k, &v) in b.iter().enumerate() {
            let ph = -w * k as f64;
            let (s, c) = ph.sin_cos();
            re += f64::from(v) * c;
            im += f64::from(v) * s;
        }
        phasors.push((re, im));
    }
    let (mut sre, mut sim) = (0.0f64, 0.0f64);
    for pair in phasors.windows(2) {
        let (r0, i0) = pair[0];
        let (r1, i1) = pair[1];
        // z1 * conj(z0) gives phase advance per block.
        let nr = r1 * r0 + i1 * i0;
        let ni = i1 * r0 - r1 * i0;
        sre += nr;
        sim += ni;
    }
    let mean_advance = sim.atan2(sre);
    let span = sr / block as f64;
    let raw = mean_advance * sr / (TAU * block as f64);
    let k = ((approx_hz - raw) / span).round();
    raw + k * span
}

fn cents(a: f64, b: f64) -> f64 {
    1200.0 * (a / b).log2()
}

#[test]
fn three_zones_make_sound_and_unmapped_keys_and_velocities_stay_silent_without_voices() {
    let mut p = SamplerPlugin::default();
    p.prepare(48_000.0, 512, 2);

    // Low zone: note 45 (keys 36..=59).
    p.note_on(0, 45, 100);
    let (l_low, r_low) = render(&mut p, 8_192, 64);
    assert!(peak(&l_low) > 0.01, "low zone silent");
    assert!(peak(&r_low) > 0.01);
    assert_eq!(p.active_voices(), 1);

    // Soft upper zone: note 72 velocity 60 (1..=95); bright upper zone: note 72 velocity 110 (96..=127).
    p.reset();
    p.note_on(0, 72, 60);
    let (l_soft, _) = render(&mut p, 8_192, 64);
    assert!(peak(&l_soft) > 0.01 && p.active_voices() == 1);
    assert_eq!(l_soft.len(), l_low.len());

    p.reset();
    p.note_on(0, 72, 110);
    let (l_bright, _) = render(&mut p, 8_192, 64);
    assert!(peak(&l_bright) > 0.01 && p.active_voices() == 1);
    let diff_soft_bright: f32 = l_soft.iter().zip(&l_bright).map(|(a, b)| (a - b).abs()).sum();
    assert!(diff_soft_bright > 1.0, "soft and bright velocity layers should differ: {diff_soft_bright}");

    // Stereo zones differ between left and right; mono low zone has L == R? Low zone is mono: check L == R.
    assert_eq!(l_low, r_low, "mono low zone should give equal L and R");

    // Unmapped keys (outside 36..=95) are silent and take no voice.
    for &key in &[0u8, 10, 35, 96, 120, 127] {
        p.reset();
        p.note_on(0, key, 100);
        let (l, r) = render(&mut p, 2_048, 64);
        assert!(l.iter().chain(&r).all(|&v| v == 0.0), "key {key} outside zones made sound");
        assert_eq!(p.active_voices(), 0, "key {key} took a voice");
    }

    // Velocity outside a custom zone's velocity range via set_zones.
    let mut custom = example_sampler::default_zones().into_iter().take(1).collect::<Vec<_>>();
    custom[0].velocities = (50, 90);
    p.set_zones(custom).unwrap();
    p.set_offline(true); // apply submitted maps synchronously in process
    for &vel in &[1u8, 49, 91, 127] {
        p.reset();
        p.note_on(0, 45, vel);
        let (l, _) = render(&mut p, 1_024, 64);
        assert!(l.iter().all(|&v| v == 0.0), "velocity {vel} outside (50, 90) made sound");
        assert_eq!(p.active_voices(), 0, "velocity {vel} took a voice");
    }
    p.note_on(0, 45, 70);
    let (ok_l, _) = render(&mut p, 1_024, 64);
    assert!(peak(&ok_l) > 0.01, "in-range velocity silent");
    p.set_offline(false);

    // Bad zone refused by set_zones and leaves current map untouched.
    let bad = {
        let mut z = example_sampler::default_zones();
        z[0].loop_points = Some((0, 999_999)); // loop past sample
        z
    };
    assert!(matches!(p.set_zones(bad), Err(ZoneError::LoopRange)));
    p.reset();
    p.note_on(0, 45, 80);
    let (still_ok, _) = render(&mut p, 1_024, 64);
    assert!(peak(&still_ok) > 0.01, "failed set_zones broke current map");

    // Parameters clamp and read back.
    assert!(p.set_param("gain", -12.0));
    assert_eq!(p.param("gain"), Some(-12.0));
    assert!((p.param("attack").unwrap() - 0.005).abs() < 1e-9);
    assert!(!p.set_param("no-such-param", 1.0));
}

#[test]
fn example_root_pitch_rate_conversion_and_pitch_bend() {
    let mut p = SamplerPlugin::default();
    p.prepare(48_000.0, 512, 2);
    // Zone 0 root is key 48: plays its 44.1 kHz file at 262.5 Hz fundamental unchanged in pitch
    // (262.5 Hz at 44.1 kHz -> 262.5 Hz at 48 kHz host, not 262.5 * 48/44.1).
    p.note_on(0, 48, 127);
    let (l, _) = render(&mut p, 40_000, 64);
    let f = refined_freq(&l[8_192..], SR, 262.5);
    let err_cents = cents(f, 262.5).abs();
    assert!(err_cents < 1.0, "root pitch in 48 kHz host off by {err_cents} cents ({f} Hz)");
    assert!(cents(f, 262.5 * 48.0 / 44.1).abs() > 50.0, "file rate was not converted");

    // Pitch bend wheel +2 semitones.
    p.midi(0, [0xE0, 0x7F, 0x7F]);
    let (lb, _) = render(&mut p, 40_000, 64);
    let fb = refined_freq(&lb[8_192..], SR, 262.5 * 2f64.powf(2.0 / 12.0));
    assert!(cents(fb, 262.5 * 2f64.powf(2.0 / 12.0)).abs() < 1.0, "pitch bend pitch off: {fb}");
}

#[test]
fn voice_count_limit_is_allocator_voices() {
    let mut p = SamplerPlugin::default();
    p.prepare(48_000.0, 512, 2);
    // Keys 36..=59 has 24 distinct keys; play all 24 -> 24 voices (< 32), plus none outside.
    for k in 36u8..=59 {
        p.note_on(0, k, 90);
    }
    let _ = render(&mut p, 64, 64);
    assert_eq!(p.active_voices(), 24);
    assert_eq!(p.engine().allocator().voice_info(), openplugin::core::VoiceInfo::new(VOICES as u32, VOICES as u32));
}

#[test]
fn sampler_passes_the_conformance_kit() {
    let options = if cfg!(debug_assertions) { Options::quick() } else { Options::default() };
    let report = conformance(SamplerPlugin::default, options);
    println!("{report}");
    report.assert_pass();
}
