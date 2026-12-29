//! Proofs for `openplugin_dsp::sampler`: zone mapping and isolation, silent
//! misses without taking voices, pitch and rate conversion, exact unity reads,
//! seamless loops and voice freeing, allocator-owned stealing without clicks,
//! block-size and sample-offset invariance, and zero allocation or free in
//! `process` including a map swap.

use std::sync::Arc;
use std::time::Duration;

use openplugin_core::mpe::bend_unit;
use openplugin_core::{Expression, NoteRef, SharedCache};
use openplugin_dsp::sampler::{SampleZone, Sampler, ZoneError, ZoneMap, MAX_ZONES_PER_NOTE};
use openplugin_dsp::samples::{decode, Samples};
use openplugin_dsp::{Quality, SincKernel};
use openplugin_testing::{thd_n_db, tone_amplitude};

openplugin_testing::install_allocator!();

const SR: f64 = 48_000.0;
const TAU: f64 = std::f64::consts::TAU;

fn samples(rate: f64, channels: Vec<Vec<f32>>) -> Arc<Samples> {
    Arc::new(Samples { sample_rate: rate, channels })
}

fn sine(rate: f64, freq: f64, n: usize) -> Vec<f32> {
    (0..n).map(|i| (TAU * freq * i as f64 / rate).sin() as f32).collect()
}

fn rich_wave(rate: f64, n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| {
            let t = i as f64 / rate;
            (0.45 * (TAU * 523.0 * t).sin() + 0.3 * (TAU * 1291.0 * t + 0.4).sin() + 0.15 * (TAU * 3113.0 * t + 1.1).sin()) as f32
        })
        .collect()
}

fn tone_loop_map(freq: f64, cycles_per_loop: usize, ls_cycles: usize, keys: (u8, u8), root: u8, gain: f32) -> (ZoneMap, Arc<Samples>) {
    let period = SR / freq; // exact integer for 1000 Hz -> 48, 2500 Hz -> 19.2 (avoid)
    assert!((period - period.round()).abs() < 1e-9, "use frequencies with whole-sample periods");
    let period = period.round() as usize;
    let total = (ls_cycles + cycles_per_loop + 20) * period + 64;
    let sample = samples(SR, vec![sine(SR, freq, total)]);
    let ls = ls_cycles * period;
    let le = ls + cycles_per_loop * period;
    let zone = SampleZone::new(sample.clone(), keys, (1, 127), root).with_range(0, total).with_loop(ls, le).with_gain(gain);
    (ZoneMap::new(vec![zone]).unwrap(), sample)
}

fn run_blocks<const N: usize>(s: &mut Sampler<N>, frames: usize, block: usize) -> (Vec<f32>, Vec<f32>) {
    let mut l = vec![0.0f32; frames];
    let mut r = vec![0.0f32; frames];
    let mut at = 0;
    while at < frames {
        let n = (frames - at).min(block);
        {
            let lo = &mut l[at..at + n];
            let ro = &mut r[at..at + n];
            s.process(&mut [lo, ro], n);
        }
        at += n;
    }
    (l, r)
}

/// Upward zero-crossing linear-regression frequency estimate (Hz).
fn estimate_freq(x: &[f32], sr: f64) -> f64 {
    let mut times = Vec::with_capacity(4096);
    for i in 1..x.len() {
        let a = f64::from(x[i - 1]);
        let b = f64::from(x[i]);
        if a <= 0.0 && b > 0.0 {
            times.push((i - 1) as f64 + (-a / (b - a)));
        }
    }
    assert!(times.len() >= 8, "too few zero crossings: {}", times.len());
    let m = times.len() as f64;
    let mean_t = times.iter().sum::<f64>() / m;
    let mean_k = (m - 1.0) / 2.0;
    let mut cov = 0.0;
    let mut var = 0.0;
    for (k, &t) in times.iter().enumerate() {
        let dk = k as f64 - mean_k;
        cov += dk * (t - mean_t);
        var += dk * dk;
    }
    let period_samples = cov / var;
    sr / period_samples
}

fn cents(actual: f64, expected: f64) -> f64 {
    1200.0 * (actual / expected).log2()
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, &v| m.max(v.abs()))
}

// ---------------------------------------------------------------------------
// 1. Two notes play two zones; each output has its own zone's sound only.
// ---------------------------------------------------------------------------

#[test]
fn two_notes_play_two_zones_only_and_swapping_zones_fails() {
    let sample_a = samples(SR, vec![sine(SR, 1000.0, 48_000)]);
    let sample_b = samples(SR, vec![sine(SR, 2500.0, 48_000)]);
    // Loop lengths are exact integer numbers of cycles of 1000 Hz (9600 frames = 200 cycles)
    // and of 2500 Hz (9600 frames = 500 cycles): both render pure sines at root.
    let zone_a = SampleZone::new(sample_a.clone(), (36, 59), (1, 127), 48).with_range(0, 9600).with_loop(0, 9600).with_gain(0.5);
    let zone_b = SampleZone::new(sample_b.clone(), (60, 83), (1, 127), 60).with_range(0, 9600).with_loop(0, 9600).with_gain(0.5);
    let map = ZoneMap::new(vec![zone_a.clone(), zone_b.clone()]).unwrap();

    let amp_a_expected = 0.5 * (100.0 / 127.0);
    let amp_b_expected = amp_a_expected;

    // Note 48 plays zone A's 1000 Hz sound only.
    let (mut sa, _la) = Sampler::<8>::with_loader(48_000.0, map.clone(), 4);
    sa.set_adsr(0.002, 0.01, 1.0, 0.05);
    sa.note_on(0, 48, 100);
    assert_eq!(sa.active_voices(), 0, "events apply inside process");
    let (l, r) = run_blocks(&mut sa, 20_000, 64);
    assert_eq!(sa.active_voices(), 1);
    let seg_a = &l[4_000..19_000];
    let a1 = tone_amplitude(seg_a, 1000.0, SR).unwrap_or(0.0);
    let b_in_a = tone_amplitude(seg_a, 2500.0, SR).unwrap_or(0.0);
    let thdn_a = thd_n_db(seg_a, 1000.0, SR).unwrap_or(0.0);
    assert!((a1 - amp_a_expected).abs() < 0.02, "zone A level {a1} vs {amp_a_expected}");
    assert!(b_in_a < 1e-3, "zone B's 2500 Hz leaked into note 48: {b_in_a}");
    assert!(thdn_a < -70.0, "note 48 not pure zone A tone: THD+N {thdn_a} dB");
    assert_eq!(l, r, "mono zones play equally on both channels");

    // Note 60 plays zone B's 2500 Hz sound only.
    let (mut sb, _lb) = Sampler::<8>::with_loader(48_000.0, map.clone(), 4);
    sb.set_adsr(0.002, 0.01, 1.0, 0.05);
    sb.note_on(0, 60, 100);
    let (l_b, _) = run_blocks(&mut sb, 20_000, 64);
    let seg_b = &l_b[4_000..19_000];
    let b1 = tone_amplitude(seg_b, 2500.0, SR).unwrap_or(0.0);
    let a_in_b = tone_amplitude(seg_b, 1000.0, SR).unwrap_or(0.0);
    let thdn_b = thd_n_db(seg_b, 2500.0, SR).unwrap_or(0.0);
    assert!((b1 - amp_b_expected).abs() < 0.02, "zone B level {b1} vs {amp_b_expected}");
    assert!(a_in_b < 1e-3, "zone A's 1000 Hz leaked into note 60: {a_in_b}");
    assert!(thdn_b < -70.0, "note 60 not pure zone B tone: THD+N {thdn_b} dB");

    // Both notes together: two voices, both zones' sounds in the mix.
    let (mut sboth, _lc) = Sampler::<8>::with_loader(48_000.0, map.clone(), 4);
    sboth.set_adsr(0.002, 0.01, 1.0, 0.05);
    sboth.note_on(0, 48, 100);
    sboth.note_on(0, 60, 100);
    let (l_both, _) = run_blocks(&mut sboth, 20_000, 64);
    assert_eq!(sboth.active_voices(), 2);
    let seg_both = &l_both[4_000..19_000];
    let ta = tone_amplitude(seg_both, 1000.0, SR).unwrap_or(0.0);
    let tb = tone_amplitude(seg_both, 2500.0, SR).unwrap_or(0.0);
    assert!((ta - amp_a_expected).abs() < 0.03 && (tb - amp_b_expected).abs() < 0.03, "chord levels {ta}, {tb}");

    // Negative control inside the test: swap the two zones' sample assignments
    // (zone A's range now holds zone B's sound, and vice versa).
    let swapped_a = SampleZone::new(sample_b, (36, 59), (1, 127), 48).with_range(0, 9600).with_loop(0, 9600).with_gain(0.5);
    let swapped_b = SampleZone::new(sample_a, (60, 83), (1, 127), 60).with_range(0, 9600).with_loop(0, 9600).with_gain(0.5);
    let swapped_map = ZoneMap::new(vec![swapped_a, swapped_b]).unwrap();
    let (mut sw, _ls) = Sampler::<8>::with_loader(48_000.0, swapped_map, 4);
    sw.set_adsr(0.002, 0.01, 1.0, 0.05);
    sw.note_on(0, 48, 100);
    let (l_sw, _) = run_blocks(&mut sw, 20_000, 64);
    let sw_seg = &l_sw[4_000..19_000];
    let sw_a = tone_amplitude(sw_seg, 1000.0, SR).unwrap_or(0.0);
    let sw_b = tone_amplitude(sw_seg, 2500.0, SR).unwrap_or(0.0);
    let passes_original = (sw_a - amp_a_expected).abs() < 0.02 && sw_b < 1e-3;
    assert!(!passes_original, "swapping zones must fail the original check");
    assert!(sw_b > 0.3 && sw_a < 1e-3, "swapped zone plays the other sound: a={sw_a}, b={sw_b}");
}

// ---------------------------------------------------------------------------
// 2. Note outside every zone and velocity outside every range: silent, no voice.
// ---------------------------------------------------------------------------

#[test]
fn outside_zone_or_velocity_is_silent_and_takes_no_voice() {
    let sample = samples(SR, vec![rich_wave(SR, 48_000)]);
    let zone = SampleZone::new(sample, (40, 50), (60, 100), 45).with_gain(0.5);
    let map = ZoneMap::new(vec![zone]).unwrap();

    for &note in &[0u8, 39, 51, 127] {
        let (mut s, _l) = Sampler::<8>::with_loader(48_000.0, map.clone(), 4);
        s.note_on(0, note, 80);
        let (l, r) = run_blocks(&mut s, 2048, 64);
        assert!(l.iter().all(|&v| v == 0.0) && r.iter().all(|&v| v == 0.0), "note {note} outside zone must be silent");
        assert_eq!(s.active_voices(), 0, "note {note} took a voice");
        assert_eq!(s.allocator().ended_len(), 0, "outside note produced an ended note");
        assert!(s.pop_ended().is_none());
    }

    for &vel in &[0u8, 1, 59, 101, 127] {
        let (mut s, _l) = Sampler::<8>::with_loader(48_000.0, map.clone(), 4);
        s.note_on(0, 45, vel);
        let (l, r) = run_blocks(&mut s, 2048, 64);
        assert!(l.iter().all(|&v| v == 0.0) && r.iter().all(|&v| v == 0.0), "velocity {vel} outside range must be silent");
        assert_eq!(s.active_voices(), 0, "velocity {vel} took a voice");
        assert_eq!(s.allocator().ended_len(), 0);
    }

    // Inclusive boundaries do sound.
    for &(note, vel) in &[(40u8, 60u8), (50, 100), (40, 100), (50, 60)] {
        let (mut s, _l) = Sampler::<8>::with_loader(48_000.0, map.clone(), 4);
        s.note_on(0, note, vel);
        let (l, _) = run_blocks(&mut s, 1024, 64);
        assert!(peak(&l[100..]) > 0.05, "boundary ({note}, {vel}) should sound");
        assert_eq!(s.active_voices(), 1);
    }

    // An outside note while a valid note sounds neither takes a voice nor disturbs it.
    let (mut ref_s, _l1) = Sampler::<8>::with_loader(48_000.0, map.clone(), 4);
    ref_s.note_on(0, 45, 80);
    let (ref_l, ref_r) = run_blocks(&mut ref_s, 1024, 64);

    let (mut s, _l2) = Sampler::<8>::with_loader(48_000.0, map, 4);
    s.note_on(0, 45, 80);
    s.note_on(16, 39, 80); // outside key at sample offset 16
    s.note_on(32, 45, 30); // inside key but velocity below range
    let mut l = vec![0.0f32; 1024];
    let mut r = vec![0.0f32; 1024];
    s.process(&mut [&mut l, &mut r], 1024);
    assert_eq!(s.active_voices(), 1);
    assert_eq!(l, ref_l, "outside notes disturbed sounding note");
    assert_eq!(r, ref_r);
}

// ---------------------------------------------------------------------------
// 3. Pitch: root unchanged at file rate, octave up 2x, 44.1k in 48k within 1 cent.
// ---------------------------------------------------------------------------

#[test]
fn root_key_octave_and_44k1_pitch_exactness() {
    // 3a. Root key at file rate == host rate: exact file samples bit-for-bit
    // (outside the 32-sample start fade and 32-frame non-loop end fade, with
    // gain 1, velocity 127 and sustain 1 after a zero-length attack).
    let mut left = rich_wave(SR, 32_768);
    // Make left non-sine and varied so a bad interpolator cannot accidentally match.
    for (i, v) in left.iter_mut().enumerate() {
        if i % 197 == 0 {
            *v += 0.2;
        }
    }
    let right: Vec<f32> = rich_wave(SR, 32_768).into_iter().map(|v| v * 0.7 - 0.05).collect();
    let sample = samples(SR, vec![left.clone(), right.clone()]);
    let (start, end) = (123usize, 123 + 20_000usize);
    let zone = SampleZone::new(sample, (60, 60), (1, 127), 60).with_range(start, end);
    let map = ZoneMap::new(vec![zone]).unwrap();
    let (mut s, _l) = Sampler::<4>::with_loader(48_000.0, map, 4);
    s.set_gain(1.0);
    s.set_adsr(0.0, 0.0, 1.0, 0.05);
    s.note_on(0, 60, 127);
    let (l, r) = run_blocks(&mut s, end - start, 64);
    for i in 32..(end - start - 32) {
        assert_eq!(l[i].to_bits(), left[start + i].to_bits(), "left mismatch at {i}");
        assert_eq!(r[i].to_bits(), right[start + i].to_bits(), "right mismatch at {i}");
    }

    // 3b. Octave up is twice the frequency (within 1 cent and 2x ratio).
    let sine_sample = samples(SR, vec![sine(SR, 1000.0, 96_000)]);
    let z = SampleZone::new(sine_sample, (60, 72), (1, 127), 60).with_loop(0, 9600);
    let m = ZoneMap::new(vec![z]).unwrap();
    let (mut so, _lo) = Sampler::<4>::with_loader(48_000.0, m, 4);
    so.set_adsr(0.001, 0.0, 1.0, 0.05);
    so.note_on(0, 60, 127);
    let (root_l, _) = run_blocks(&mut so, 48_000, 64);
    so.note_on(0, 72, 127);
    let (up_l, _) = run_blocks(&mut so, 48_000, 64);
    let f_root = estimate_freq(&root_l[4096..], SR);
    let f_up = estimate_freq(&up_l[4096..], SR);
    let cents_oct = cents(f_up, 2.0 * f_root).abs();
    println!("root {f_root:.4} Hz, octave up {f_up:.4} Hz, octave error {cents_oct:.5} cents");
    assert!(cents(f_root, 1000.0).abs() < 1.0, "root freq {f_root}");
    assert!(cents_oct < 1.0, "octave up is {f_up} Hz vs 2x root {} ({cents_oct} cents)", 2.0 * f_root);
    assert!((f_up / f_root - 2.0).abs() < 0.001, "f_up/f_root = {}", f_up / f_root);

    // 3c. A 44.1 kHz file in a 48 kHz host keeps its pitch within 1 cent.
    let rate44 = 44_100.0;
    let f44 = 1500.0; // 441 frames = 15 exact cycles at 44.1 kHz
    let s44 = samples(rate44, vec![sine(rate44, f44, 44_100)]);
    let z44 = SampleZone::new(s44, (69, 81), (1, 127), 69).with_range(0, 44_100).with_loop(0, 441);
    let m44 = ZoneMap::new(vec![z44]).unwrap();
    let (mut s441, _l44) = Sampler::<4>::with_loader(48_000.0, m44.clone(), 4);
    s441.set_adsr(0.001, 0.0, 1.0, 0.05);
    s441.note_on(0, 69, 127);
    let (l441, _) = run_blocks(&mut s441, 48_000, 64);
    let f_meas = estimate_freq(&l441[4800..], SR);
    let c_err = cents(f_meas, f44).abs();
    println!("44.1 kHz sine at root in 48 kHz host: measured {f_meas:.5} Hz, error {c_err:.5} cents");
    assert!(c_err < 1.0, "44.1 kHz file pitch error {c_err} cents ({f_meas} Hz)");

    // Pitch bend (+2 semitones at max wheel with default range) and fine tune and Tuning expression.
    let bend_semi = bend_unit(16383) * 2.0;
    s441.midi(0, [0xE0, 0x7F, 0x7F]);
    let (l_bend, _) = run_blocks(&mut s441, 48_000, 64);
    let f_bend = estimate_freq(&l_bend[4800..], SR);
    let expected_bend = f44 * 2f64.powf(bend_semi as f64 / 12.0);
    assert!(cents(f_bend, expected_bend).abs() < 1.0, "pitch bend freq {f_bend} vs {expected_bend}");
    assert!(cents(f_bend, f44).abs() > 100.0, "pitch bend must change pitch");

    // Fine tune +100 cents on a fresh zone = +1 semitone.
    let z_fine = SampleZone::new(samples(rate44, vec![sine(rate44, f44, 44_100)]), (60, 60), (1, 127), 60)
        .with_fine_tune_cents(100.0)
        .with_loop(0, 441);
    let mf = ZoneMap::new(vec![z_fine]).unwrap();
    let (mut sf, _lf) = Sampler::<4>::with_loader(48_000.0, mf, 4);
    sf.set_adsr(0.001, 0.0, 1.0, 0.05);
    sf.note_on(0, 60, 127);
    let (lf, _) = run_blocks(&mut sf, 48_000, 64);
    let f_fine = estimate_freq(&lf[4800..], SR);
    assert!(cents(f_fine, f44 * 2f64.powf(1.0 / 12.0)).abs() < 1.0, "fine tune +100c gave {f_fine}");

    // Per-note Expression::Tuning (+7 semitones) with zero smoothing.
    let (mut st, _lt) = Sampler::<4>::with_loader(48_000.0, m44, 4);
    st.set_adsr(0.001, 0.0, 1.0, 0.05);
    st.allocator_mut().set_expression_smoothing(0.0);
    st.note_on(0, 69, 127);
    let _ = run_blocks(&mut st, 4_800, 64);
    st.note_expression(0, NoteRef::key(69), Expression::Tuning, 7.0);
    let (lt, _) = run_blocks(&mut st, 48_000, 64);
    let f_tune = estimate_freq(&lt[4800..], SR);
    assert!(cents(f_tune, f44 * 2f64.powf(7.0 / 12.0)).abs() < 1.0, "Expression::Tuning gave {f_tune}");
}

// ---------------------------------------------------------------------------
// 4. Loops and one-shot freeing.
// ---------------------------------------------------------------------------

#[test]
fn loop_runs_seconds_without_step_at_seam_and_one_shot_frees_voice() {
    // Loop of 1000 Hz sine over 960 source frames (20 exact cycles) inside a longer
    // continuous sine, so periodic extension of the loop equals the original sine:
    // ANY click or seam phase jump creates sidebands that fail THD+N and slew bounds.
    // Sub-region loop ls > 0 with a lead-in start < ls.
    for (q, label) in [(Quality::Medium, "Medium"), (Quality::High, "High")] {
        for note_offset in [0u8, 3] {
            let sample = samples(SR, vec![sine(SR, 1000.0, 48_000)]);
            let (ls, le) = (240usize, 1200usize);
            let zone = SampleZone::new(sample, (60, 72), (1, 127), 60).with_range(0, 48_000).with_loop(ls, le).with_gain(1.0);
            let map = ZoneMap::new(vec![zone]).unwrap();
            let (mut s, _l) = Sampler::<4>::with_quality_and_loader(48_000.0, map, 4, q);
            s.set_adsr(0.001, 0.0, 1.0, 0.05);
            s.note_on(0, 60 + note_offset, 127);
            let total = 4 * SR as usize; // 4 seconds
            let (l, r) = run_blocks(&mut s, total, 512);
            assert_eq!(s.active_voices(), 1, "{label} loop stopped while held");
            let ratio = 2f64.powf(f64::from(note_offset) / 12.0);
            let f_out = 1000.0 * ratio;
            let steady = &l[48_000..(total - 4_800)]; // skip lead-in + first loop entry + end
            let thdn = thd_n_db(steady, f_out, SR).unwrap_or(0.0);
            // Theoretical max sample-to-sample step of a sine of amplitude ~1 at f_out.
            let max_slew = 2.0 * (std::f64::consts::PI * f_out / SR).sin() as f32;
            let mut worst_step = 0.0f32;
            for n in 1..steady.len() {
                worst_step = worst_step.max((steady[n] - steady[n - 1]).abs());
            }
            println!("{label} loop note+{note_offset}: f_out={f_out:.2} Hz, 4 s loop THD+N {thdn:.2} dB, max step {worst_step:.5} (sine bound {max_slew:.5})");
            assert!(thdn < -60.0, "{label} note+{note_offset} loop not seamless: THD+N {thdn} dB");
            assert!(worst_step <= max_slew * 1.02, "{label} step at seam: {worst_step} > {max_slew}");
            assert_eq!(l, r);
        }
    }

    // Non-integer-cycle loop content (68.75 cycles per loop): loop must be
    // periodic at the seam — compare each period against the previous period.
    {
        let f = 1100.0;
        let data = sine(SR, f, 48_000);
        let sample = samples(SR, vec![data.clone()]);
        let (ls, le) = (1000usize, 4000usize); // 3000 frames = 68.75 cycles (non-integer)
        let zone = SampleZone::new(sample, (60, 60), (1, 127), 60).with_range(200, 40_000).with_loop(ls, le);
        let map = ZoneMap::new(vec![zone]).unwrap();
        let (mut s, _l) = Sampler::<4>::with_loader(48_000.0, map, 4);
        s.set_adsr(0.001, 0.0, 1.0, 0.05);
        s.note_on(0, 60, 127);
        let (l, _) = run_blocks(&mut s, 4 * SR as usize, 64);
        // Once past the first loop entry the continuous signal is periodic with
        // period span/ratio in source... in output samples the period is
        // span (at ratio 1): sample n and sample n + span must be identical.
        let span = le - ls;
        let late = 2 * SR as usize;
        let mut p = 200usize;
        for _ in 0..late {
            p += 1;
            if p >= le {
                p = ls + (p - le);
            }
        }
        for j in 0..4 * span {
            assert_eq!(l[late + j].to_bits(), data[p].to_bits(), "loop sample mismatch at j={j} (pos {p})");
            p += 1;
            if p >= le {
                p = ls + (p - le);
            }
        }
        let seam_step = (data[ls] - data[le - 1]).abs();
        let max_step = l[late..late + 20_000].windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
        println!("non-integer loop bit-exact over 4 periods; seam file step {seam_step:.4}, max step {max_step:.4}");
        assert!(max_step <= seam_step.max(0.15) + 1e-6, "extra step at loop seam: {max_step} > seam {seam_step}");
    }

    // One-shot (no loop) with sustain 1.0 and key still held: ends and frees its voice.
    let len = 4_800usize;
    let sample = samples(SR, vec![sine(SR, 1000.0, len)]);
    let zone = SampleZone::new(sample, (60, 60), (1, 127), 60).with_range(0, len);
    let map = ZoneMap::new(vec![zone]).unwrap();
    let (mut s, _l) = Sampler::<4>::with_loader(48_000.0, map.clone(), 4);
    s.set_adsr(0.0, 0.0, 1.0, 0.1);
    s.note_on(0, 60, 127);
    let mut l = vec![0.0f32; len - 1];
    let mut r = vec![0.0f32; len - 1];
    s.process(&mut [&mut l, &mut r], len - 1);
    assert_eq!(s.active_voices(), 1, "voice freed before sample end");
    assert_eq!(s.allocator().ended_len(), 0);
    s.process(&mut [&mut [0.0f32; 1][..], &mut [0.0f32; 1][..]], 1);
    assert_eq!(s.active_voices(), 0, "voice not freed at sample end");
    assert_eq!(s.pop_ended(), Some(NoteRef::key(60)), "ended note reported once");
    assert_eq!(s.pop_ended(), None);
    let (after_l, _) = run_blocks(&mut s, 1024, 64);
    assert!(after_l.iter().all(|&v| v == 0.0), "one-shot kept sounding after end");

    // Same sample WITH a loop: does not free while held, keeps looping during release,
    // and frees when release ends.
    let looped_zone = SampleZone::new(samples(SR, vec![sine(SR, 1000.0, len)]), (60, 60), (1, 127), 60).with_range(0, len).with_loop(0, 480);
    let map_l = ZoneMap::new(vec![looped_zone]).unwrap();
    let (mut sl, _ll) = Sampler::<4>::with_loader(48_000.0, map_l, 4);
    sl.set_adsr(0.001, 0.0, 1.0, 0.05);
    sl.note_on(0, 60, 127);
    let (held_l, _) = run_blocks(&mut sl, len * 4, 64); // way past sample end
    assert_eq!(sl.active_voices(), 1, "looping voice freed while held");
    assert!(peak(&held_l[len * 4 - 960..]) > 0.1, "loop stopped sounding after sample end");
    sl.note_off(0, 60);
    // Render half the 50 ms release: still sounding (loop continues during release).
    let rel_samples = (0.05 * SR) as usize;
    let (half_l, _) = run_blocks(&mut sl, rel_samples / 2, 64);
    assert_eq!(sl.active_voices(), 1, "looping voice freed before release ended");
    assert!(peak(&half_l[..]) > 0.05, "loop went silent during release: peak {}", peak(&half_l));
    let _ = run_blocks(&mut sl, rel_samples * 2, 64);
    assert_eq!(sl.active_voices(), 0, "looping voice not freed after release ended");
}

// ---------------------------------------------------------------------------
// 5. More notes than voices: VoiceAllocator rules decide, stolen voice no click.
// ---------------------------------------------------------------------------

#[test]
fn more_notes_than_voices_follow_allocator_and_steals_do_not_click() {
    for policy in [openplugin_dsp::StealPolicy::Oldest, openplugin_dsp::StealPolicy::Quietest] {
        let (map, _) = tone_loop_map(1000.0, 100, 0, (0, 127), 60, 0.4);
        let (mut s, _l) = Sampler::<4>::with_loader(48_000.0, map, 4);
        s.allocator_mut().set_policy(policy);
        s.set_adsr(0.005, 0.05, 1.0, 0.05);
        // 4 initial notes -> 4 voices busy.
        for (i, n) in [60u8, 64, 67, 71].into_iter().enumerate() {
            s.note_on(i * 10, n, 100);
        }
        let (warm, _) = run_blocks(&mut s, 12_000, 64);
        assert_eq!(s.active_voices(), 4);
        assert!(peak(&warm) < 2.0);

        // Steady segment before steals: measure normal max sample-to-sample step.
        let base_max_step = warm[4_000..12_000].windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));

        // 6 more notes -> 6 steals (more than 4 voices). Spread them over time.
        let steal_offsets = [100usize, 900, 1700, 2500, 3300, 4100];
        for (k, &off) in steal_offsets.iter().enumerate() {
            s.note_on(off, 72 + k as u8, 100);
        }
        let (l, _) = run_blocks(&mut s, 6_000, 64);
        assert!(s.active_voices() <= 4, "allocator exceeded voice count: {}", s.active_voices());
        assert_eq!(s.allocator().active(), s.active_voices());

        // VoiceAllocator's own rules: held notes are still tracked by the allocator,
        // and ended notes came from allocator.free or displacement.
        let mut ended = Vec::new();
        while let Some(n) = s.pop_ended() {
            ended.push(n.key);
        }
        assert!(!ended.is_empty(), "steals/displacements pushed no ended notes");
        for n in &ended {
            assert!([60i16, 64, 67, 71].contains(n) || (72..78).contains(n), "unexpected ended key {n}");
        }

        // Click check around every steal: single-sample step never jumps far above
        // normal multi-sine slew. With crossfading tails a steal is just a smooth fade.
        let steal_step_max = l.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
        println!("policy {policy:?}: base max step {base_max_step:.4}, steal-window max step {steal_step_max:.4}");
        assert!(steal_step_max < base_max_step * 2.0 + 0.05, "{policy:?} steal click: step {steal_step_max} vs base {base_max_step}");

        // Oldest policy: the oldest 6 voices are taken in order, leaving the 4 newest notes.
        if policy == openplugin_dsp::StealPolicy::Oldest {
            let mut notes: Vec<u8> = (0..4).map(|i| s.allocator().voice(i).unwrap().note()).collect();
            notes.sort_unstable();
            assert_eq!(notes, vec![74, 75, 76, 77], "VoiceAllocator Oldest rule not followed");
        }
    }

    // Extreme simultaneous steal storm in one block: bounded, finite, no panic.
    let (map, _) = tone_loop_map(2000.0, 50, 0, (0, 127), 60, 0.3);
    let (mut s, _l) = Sampler::<4>::with_loader(48_000.0, map, 4);
    s.set_adsr(0.001, 0.0, 1.0, 0.05);
    for n in 0..80u8 {
        s.note_on(0, n, 127);
    }
    let (l, r) = run_blocks(&mut s, 4096, 64);
    assert!(s.active_voices() <= 4);
    assert!(l.iter().chain(&r).all(|v| v.is_finite() && v.abs() < 8.0));
}

// ---------------------------------------------------------------------------
// 6. Block sizes give identical output, offsets exact, no allocation in process
//    including a map swap.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum ScriptEv {
    On(NoteRef, u8),
    Off(NoteRef),
    Midi([u8; 3]),
    Expr(NoteRef, Expression, f32),
}

fn push_script<const N: usize>(s: &mut Sampler<N>, ev: ScriptEv, rel_off: usize) {
    match ev {
        ScriptEv::On(r, v) => s.note_on_ref(rel_off, r, v),
        ScriptEv::Off(r) => s.note_off_ref(rel_off, r),
        ScriptEv::Midi(m) => s.midi(rel_off, m),
        ScriptEv::Expr(r, e, v) => s.note_expression(rel_off, r, e, v),
    }
}

fn render_script<const N: usize>(map: &ZoneMap, policy: openplugin_dsp::StealPolicy, block: usize, total: usize, script: &[(usize, ScriptEv)]) -> (Vec<f32>, Vec<f32>) {
    let (mut s, _loader) = Sampler::<N>::with_loader(48_000.0, map.clone(), 4);
    s.allocator_mut().set_policy(policy);
    s.allocator_mut().set_expression_smoothing(0.003);
    s.set_adsr(0.008, 0.04, 0.75, 0.06);
    s.set_gain(0.8);
    let mut l = Vec::with_capacity(total);
    let mut r = Vec::with_capacity(total);
    let mut pos = 0usize;
    let mut ev_idx = 0usize;
    while pos < total {
        let n = block.min(total - pos);
        while ev_idx < script.len() && script[ev_idx].0 < pos + n {
            let (abs_off, ev) = script[ev_idx];
            push_script(&mut s, ev, abs_off - pos);
            ev_idx += 1;
        }
        let mut bl = vec![0.0f32; n];
        let mut br = vec![0.0f32; n];
        s.process(&mut [&mut bl, &mut br], n);
        l.extend_from_slice(&bl);
        r.extend_from_slice(&br);
        pos += n;
    }
    (l, r)
}

fn rich_map() -> ZoneMap {
    let s1 = samples(SR, vec![rich_wave(SR, 32_768)]);
    let stereo_l = rich_wave(SR, 32_768);
    let stereo_r: Vec<f32> = stereo_l.iter().map(|v| v * -0.6).collect();
    let s2 = samples(44_100.0, vec![stereo_l, stereo_r]); // different rate + stereo + loop
    let z1 = SampleZone::new(s1, (40, 90), (1, 127), 60)
        .with_range(17, 30_000)
        .with_loop(500, 12_345)
        .with_gain(0.4)
        .with_fine_tune_cents(-12.0);
    let z2 = SampleZone::new(s2, (60, 72), (50, 127), 67).with_range(100, 20_000).with_gain(0.3).with_fine_tune_cents(25.0);
    ZoneMap::new(vec![z1, z2]).unwrap()
}

#[test]
fn blocks_of_1_7_64_1024_give_identical_output() {
    let map = rich_map();
    // Events at offsets that do not align with 7, 64 or 1024.
    let script = [
        (0usize, ScriptEv::On(NoteRef::midi(0, 60), 90)),
        (13, ScriptEv::On(NoteRef::midi(0, 48), 100)),
        (37, ScriptEv::On(NoteRef::midi(2, 66), 70)),
        (101, ScriptEv::Midi([0xE0, 0x40, 0x60])),
        (233, ScriptEv::Off(NoteRef::midi(0, 48))),
        (401, ScriptEv::Expr(NoteRef::midi(0, 60), Expression::Tuning, 1.5)),
        (517, ScriptEv::Midi([0xB0, 64, 100])), // sustain pedal down
        (733, ScriptEv::Off(NoteRef::midi(0, 60))),
        (977, ScriptEv::Midi([0xB0, 64, 0])), // sustain pedal up
        (1203, ScriptEv::On(NoteRef::midi(1, 61), 110)),
        (2111, ScriptEv::Off(NoteRef::midi(2, 66))),
        (3333, ScriptEv::Off(NoteRef::midi(1, 61))),
    ];
    for policy in [openplugin_dsp::StealPolicy::Oldest, openplugin_dsp::StealPolicy::Quietest] {
        let total = 8_192;
        let (ref_l, ref_r) = render_script::<8>(&map, policy, 64, total, &script);
        assert!(peak(&ref_l) > 0.01, "script must produce sound for a non-vacuous test");
        for b in [1usize, 7, 64, 1024, 333] {
            let (l, r) = render_script::<8>(&map, policy, b, total, &script);
            let diff_l = l.iter().zip(&ref_l).filter(|(a, b)| a.to_bits() != b.to_bits()).count();
            let diff_r = r.iter().zip(&ref_r).filter(|(a, b)| a.to_bits() != b.to_bits()).count();
            assert_eq!((diff_l, diff_r), (0, 0), "{policy:?} block size {b} differs from 64 at ({diff_l}, {diff_r}) samples");
        }
    }

    // Negative control: moving ONE event by 1 sample changes output (test is not deaf).
    let mut shifted = script;
    shifted[1].0 += 1;
    let (l1, _) = render_script::<8>(&map, openplugin_dsp::StealPolicy::Oldest, 64, 8_192, &script);
    let (l2, _) = render_script::<8>(&map, openplugin_dsp::StealPolicy::Oldest, 64, 8_192, &shifted);
    assert_ne!(l1, l2, "1-sample shift of an event must change output");
}

#[test]
fn events_land_on_exact_sample_offset() {
    let map = rich_map();

    // Note-on at offset 37 inside a single 200-sample block equals note-on at offset 0
    // shifted by 37 samples; samples 0..37 are exact silence.
    let (mut a, _la) = Sampler::<8>::with_loader(48_000.0, map.clone(), 4);
    a.set_adsr(0.002, 0.02, 0.8, 0.05);
    a.note_on(37, 60, 100);
    let (la, ra) = run_blocks(&mut a, 200, 200);
    assert!(la[..37].iter().all(|&v| v == 0.0), "note-on before offset 37 produced sound");

    let (mut c, _lc) = Sampler::<8>::with_loader(48_000.0, map.clone(), 4);
    c.set_adsr(0.002, 0.02, 0.8, 0.05);
    c.note_on(0, 60, 100);
    let (lc, rc) = run_blocks(&mut c, 163, 163);
    assert_eq!(la[37..], lc[..], "note-on at offset 37 not exact");
    assert_eq!(ra[37..], rc[..]);

    // Note-off at offset 53 mid-block equals note-off at 0 after 53 samples.
    let (mut d1, _ld1) = Sampler::<8>::with_loader(48_000.0, map.clone(), 4);
    d1.set_adsr(0.002, 0.02, 0.8, 0.05);
    d1.note_on(0, 60, 100);
    d1.note_off(53, 60);
    let (ld1, _) = run_blocks(&mut d1, 653, 653);

    let (mut d2, _ld2) = Sampler::<8>::with_loader(48_000.0, map.clone(), 4);
    d2.set_adsr(0.002, 0.02, 0.8, 0.05);
    d2.note_on(0, 60, 100);
    let _ = run_blocks(&mut d2, 53, 53);
    d2.note_off(0, 60);
    let (ld2_tail, _) = run_blocks(&mut d2, 600, 600);
    assert!(ld1[..53].iter().all(|v| v.is_finite()));
    assert_eq!(ld1[53..], ld2_tail[..], "note-off at offset 53 not sample-exact");

    // Also for midi pitch bend and note-off at offset 1 in block of 1 (no block rounding).
    let (mut e1, _le) = Sampler::<8>::with_loader(48_000.0, map, 4);
    e1.set_adsr(0.001, 0.0, 1.0, 0.05);
    e1.note_on(0, 60, 100);
    let mut l1 = vec![0.0f32; 500];
    let mut r1 = vec![0.0f32; 500];
    for i in 0..500 {
        if i == 17 {
            e1.midi(0, [0xE0, 0x7F, 0x7F]);
        }
        e1.process(&mut [&mut l1[i..i + 1], &mut r1[i..i + 1]], 1);
    }
    let (mut e2, _le2) = Sampler::<8>::with_loader(48_000.0, rich_map(), 4);
    e2.set_adsr(0.001, 0.0, 1.0, 0.05);
    e2.note_on(0, 60, 100);
    let (l2a, _) = run_blocks(&mut e2, 17, 17);
    e2.midi(0, [0xE0, 0x7F, 0x7F]);
    let (l2b, _) = run_blocks(&mut e2, 483, 483);
    assert_eq!(l1[..17], l2a[..]);
    assert_eq!(l1[17..], l2b[..], "pitch bend offset inside 1-sample blocks not exact");
}

#[test]
fn process_and_map_swap_do_not_allocate_or_free_on_audio_thread() {
    use openplugin_testing::alloc::{is_installed, measure};
    assert!(is_installed());

    // Probe: counter sees allocations and frees on this thread.
    let (_, probe) = measure(|| drop(vec![0u8; 64]));
    assert!(probe.allocs > 0 && probe.frees > 0, "allocator probe saw nothing");

    let map0 = rich_map();
    // Prebuild maps with distinct first-zone gains and lengths (building allocates off audio thread).
    let mut maps = Vec::new();
    for k in 0..8usize {
        let gain = 0.11 + k as f32 * 0.02;
        let sample_a = samples(SR, vec![sine(SR, 900.0 + k as f64 * 110.0, 20_000 + k * 333)]);
        let mut zs = vec![SampleZone::new(sample_a.clone(), (20, 110), (1, 127), 60).with_loop(100, 4000).with_gain(gain)];
        if k % 3 == 1 {
            zs.push(SampleZone::new(sample_a.clone(), (30, 80), (1, 127), 55).with_gain(0.2));
        } else if k % 3 == 2 {
            zs.push(SampleZone::new(sample_a.clone(), (30, 80), (1, 127), 55).with_gain(0.2));
            zs.push(SampleZone::new(sample_a, (40, 70), (1, 127), 62).with_gain(0.15));
        }
        maps.push(ZoneMap::new(zs).unwrap());
    }

    let (mut s, mut loader) = Sampler::<16>::with_loader(48_000.0, map0, 16);
    s.prepare(48_000.0);
    let mut l = vec![0.0f32; 64];
    let mut r = vec![0.0f32; 64];

    for _ in 0..8 {
        s.process(&mut [&mut l, &mut r], 64);
    }
    assert!(loader.wait_idle(Duration::from_secs(10)));

    // Every round submits a different map and proves that map became live inside
    // the measured process blocks while playing and stealing notes.
    for round in 0..16usize {
        let next_map = maps[round % maps.len()].clone();
        let want_gain = next_map.zones()[0].gain;
        let prev_gain = s.map().zones()[0].gain;
        assert!(want_gain.to_bits() != prev_gain.to_bits(), "consecutive maps must differ");
        loader.submit(move || next_map).unwrap();

        let ((), counts) = measure(|| {
            for b in 0..128usize {
                s.note_on(b, 30 + (b as u8 % 60), 100);
                if b % 3 == 0 {
                    s.note_off(b, 30 + (b as u8 % 60));
                }
                if b % 5 == 0 {
                    s.midi(b, [0xE0, 0x33, 0x61]);
                }
                s.process(&mut [&mut l, &mut r], 64);
                if s.map().zones()[0].gain.to_bits() == want_gain.to_bits() {
                    break;
                }
            }
        });
        assert_eq!((counts.allocs, counts.frees), (0, 0), "round {round}: process allocated {} / freed {}", counts.allocs, counts.frees);
        assert_eq!(s.map().zones()[0].gain.to_bits(), want_gain.to_bits(), "map swap did not land inside measured process");
    }
    assert!(loader.wait_idle(Duration::from_secs(10)), "worker idle");
    std::thread::sleep(Duration::from_millis(30));
}

// ---------------------------------------------------------------------------
// ZoneMap validation errors (off audio thread).
// ---------------------------------------------------------------------------

#[test]
fn bad_zones_return_specific_errors_and_good_map_unchanged_on_failure() {
    fn check(z: SampleZone) -> Result<(), ZoneError> {
        ZoneMap::new(vec![z]).map(|_| ())
    }
    let ok_sample = || samples(SR, vec![sine(SR, 440.0, 1000)]);
    let base = || SampleZone::new(ok_sample(), (40, 60), (10, 100), 50);

    assert!(check(base()).is_ok());
    assert_eq!(check(base().with_range(100, 100)), Err(ZoneError::SampleRange));
    assert_eq!(check(base().with_range(500, 200)), Err(ZoneError::SampleRange));
    assert_eq!(check(base().with_range(0, 1001)), Err(ZoneError::SampleRange));

    assert_eq!(check(base().with_loop(200, 200)), Err(ZoneError::LoopRange));
    assert_eq!(check(base().with_loop(300, 250)), Err(ZoneError::LoopRange));
    assert_eq!(check(base().with_loop(500, 1200)), Err(ZoneError::LoopRange)); // le > end (1000)
    assert_eq!(check(base().with_range(100, 800).with_loop(50, 200)), Err(ZoneError::LoopRange)); // ls < start
    assert_eq!(check(base().with_range(100, 800).with_loop(200, 900)), Err(ZoneError::LoopRange)); // le > end
    assert!(check(base().with_range(100, 800).with_loop(100, 800)).is_ok());

    assert_eq!(check(SampleZone { keys: (60, 40), ..base() }), Err(ZoneError::KeyRange));
    assert_eq!(check(SampleZone { keys: (10, 200), ..base() }), Err(ZoneError::KeyRange));
    assert_eq!(check(SampleZone { velocities: (100, 20), ..base() }), Err(ZoneError::VelocityRange));
    assert_eq!(check(SampleZone { velocities: (1, 250), ..base() }), Err(ZoneError::VelocityRange));
    assert_eq!(check(SampleZone { root: 128, ..base() }), Err(ZoneError::RootKey));
    assert_eq!(check(base().with_fine_tune_cents(f32::NAN)), Err(ZoneError::FineTune));
    assert_eq!(check(base().with_fine_tune_cents(f32::INFINITY)), Err(ZoneError::FineTune));
    assert_eq!(check(base().with_gain(f32::NAN)), Err(ZoneError::Gain));
    assert_eq!(check(base().with_gain(f32::INFINITY)), Err(ZoneError::Gain));

    assert_eq!(check(SampleZone::new(samples(SR, vec![vec![]]), (40, 60), (1, 127), 50)), Err(ZoneError::NoSamples));
    assert_eq!(check(SampleZone::new(samples(SR, vec![]), (40, 60), (1, 127), 50)), Err(ZoneError::NoSamples));
    assert_eq!(check(SampleZone::new(samples(0.0, vec![vec![0.0; 10]]), (40, 60), (1, 127), 50)), Err(ZoneError::SampleRate));
    assert_eq!(check(SampleZone::new(samples(f64::NAN, vec![vec![0.0; 10]]), (40, 60), (1, 127), 50)), Err(ZoneError::SampleRate));
    assert_eq!(check(SampleZone::new(samples(SR, vec![vec![0.0; 10]; 3]), (40, 60), (1, 127), 50)), Err(ZoneError::ChannelCount));
    assert_eq!(check(SampleZone::new(samples(SR, vec![vec![0.0; 10], vec![0.0; 9]]), (40, 60), (1, 127), 50)), Err(ZoneError::ChannelCount));

    // A failed ZoneMap::new never replaces the live map in Sampler.
    let initial = ZoneMap::new(vec![base()]).unwrap();
    let (mut s, mut loader) = Sampler::<4>::with_loader(48_000.0, initial, 4);
    assert_eq!(s.map().len(), 1);
    let orig_rate = s.map().zones()[0].sample.sample_rate;
    if let Ok(bad_map) = ZoneMap::new(vec![base().with_loop(0, 5000)]) {
        let _ = loader.submit(move || bad_map);
        panic!("bad loop outside sample was accepted");
    }
    let _ = run_blocks(&mut s, 256, 64);
    assert_eq!(s.map().len(), 1);
    assert_eq!(s.map().zones()[0].sample.sample_rate.to_bits(), orig_rate.to_bits());
    assert_eq!(s.map().zones()[0].end, 1000);
}

#[test]
fn shared_cache_and_decoded_files_and_overlap_limit_and_stereo() {
    // SharedCache<Samples>: two zones (and two plugin instances) get the SAME Arc<Samples>.
    static CACHE: SharedCache<Samples> = SharedCache::new();
    let bytes = wav_bytes(16, SR as u32, &sine(SR, 1000.0, 9600));
    let decode_copy = || decode(&bytes).unwrap();
    let arc1 = CACHE.get_or_build(7, decode_copy);
    let arc2 = CACHE.get_or_build(7, decode_copy);
    assert!(Arc::ptr_eq(&arc1, &arc2), "SharedCache did not share the Arc<Samples>");

    let z1 = SampleZone::new(arc1.clone(), (0, 127), (1, 127), 60);
    assert_eq!(z1.sample.channels[0].len(), 9600);
    assert!(Arc::ptr_eq(&z1.sample, &arc2));

    // Decoded stereo WAV: root key plays both channels exactly after fade-in, and stereo stays stereo.
    let mut left = sine(SR, 1000.0, 9600);
    for v in left.iter_mut() {
        *v *= 0.5;
    }
    let right: Vec<f32> = sine(SR, 1500.0, 9600).into_iter().map(|v| v * 0.4).collect();
    let st_wav = wav_stereo_bytes(24, SR as u32, &left, &right);
    let st_dec = decode(&st_wav).unwrap();
    assert_eq!(st_dec.channels.len(), 2);
    let st_arc = Arc::new(st_dec);
    let st_zone = SampleZone::new(st_arc.clone(), (60, 60), (1, 127), 60).with_gain(1.0);
    let map = ZoneMap::new(vec![st_zone]).unwrap();
    let (mut s, _l) = Sampler::<4>::with_loader(48_000.0, map, 4);
    s.set_adsr(0.0, 0.0, 1.0, 0.05);
    s.note_on(0, 60, 127);
    let (ol, or) = run_blocks(&mut s, 9600, 64);
    for i in 32..(9600 - 32) {
        assert_eq!(ol[i].to_bits(), st_arc.channels[0][i].to_bits(), "stereo L at {i}");
        assert_eq!(or[i].to_bits(), st_arc.channels[1][i].to_bits(), "stereo R at {i}");
    }
    assert_ne!(&ol[32..900], &or[32..900], "stereo channels were collapsed to mono");

    // Overlapping zones: two matching zones both sound; limit MAX_ZONES_PER_NOTE enforced.
    let sa = samples(SR, vec![sine(SR, 1000.0, 9600)]);
    let sb = samples(SR, vec![sine(SR, 2500.0, 9600)]);
    // Both zones cover note 60 at root of each sample's sine... give both root 60 and play note 60:
    // z1 sample is 1000 Hz, z2 sample is 2500 Hz; play both alone to get references, then together.
    let o1 = SampleZone::new(sa.clone(), (60, 60), (1, 127), 60).with_loop(0, 9600).with_gain(0.3);
    let o2 = SampleZone::new(sb.clone(), (60, 60), (1, 127), 60).with_loop(0, 9600).with_gain(0.3);
    let build = |zs: Vec<SampleZone>| {
        let (mut s, _l) = Sampler::<4>::with_loader(48_000.0, ZoneMap::new(zs).unwrap(), 4);
        s.set_adsr(0.0, 0.0, 1.0, 0.05);
        s.note_on(0, 60, 127);
        run_blocks(&mut s, 4800, 64).0
    };
    let alone1 = build(vec![o1.clone()]);
    let alone2 = build(vec![o2.clone()]);
    let both = build(vec![o1.clone(), o2.clone()]);
    let mut max_sum_err = 0.0f32;
    for n in 64..4700 {
        max_sum_err = max_sum_err.max((both[n] - (alone1[n] + alone2[n])).abs());
    }
    assert!(max_sum_err < 1e-5, "overlapping zones did not sum: err {max_sum_err}");
    assert!(peak(&both[64..1000]) > peak(&alone1[64..1000]), "second overlapping zone did not add sound");

    // Cap: MAX_ZONES_PER_NOTE + 3 identical zones -> same amplitude as MAX_ZONES_PER_NOTE zones.
    let single = build(vec![o1.clone()]);
    let at_limit = build(vec![o1.clone(); MAX_ZONES_PER_NOTE]);
    let over_limit = build(vec![o1.clone(); MAX_ZONES_PER_NOTE + 3]);
    assert_eq!(at_limit, over_limit, "more than MAX_ZONES_PER_NOTE zones played");
    let lim_ratio = peak(&at_limit[64..2000]) / peak(&single[64..2000]);
    assert!((lim_ratio - MAX_ZONES_PER_NOTE as f32).abs() < 0.02, "limit layer gain ratio {lim_ratio}");

    // Hostile inputs: NaN/inf buffers, wrong channel counts, short slices, 0 channels, empty blocks.
    let mut nan_buf = vec![0.0f32; 1000];
    nan_buf[10] = f32::NAN;
    nan_buf[11] = f32::INFINITY;
    let ns = samples(SR, vec![nan_buf]);
    let nz = SampleZone::new(ns, (60, 60), (1, 127), 60);
    let nm = ZoneMap::new(vec![nz]).unwrap();
    let (mut hs, _l) = Sampler::<4>::with_loader(48_000.0, nm, 4);
    hs.set_adsr(f32::NAN, f32::NAN, f32::NAN, f32::NAN); // ignored
    hs.set_gain(f32::NAN); // ignored
    hs.note_on(0, 60, 127);
    hs.note_on_ref(10, NoteRef::new(-1, -1, -1, 999), 100); // impossible key ignored
    hs.midi(20, [0xFF, 0xFF, 0xFF]);
    let mut a = vec![0.0f32; 32];
    let mut b = vec![0.0f32; 16]; // shorter than frames!
    hs.process(&mut [&mut a, &mut b], 64);
    assert!(a.iter().chain(&b).all(|v| v.is_finite()));
    assert_eq!(a[10], 0.0, "NaN sample in buffer must read as silence");
    assert_eq!(a[11], 0.0, "inf sample in buffer must read as silence");
    hs.process(&mut [&mut a], 32); // mono out
    hs.process(&mut [], 32); // no channels: advances voices, does not panic
    hs.process(&mut [&mut a, &mut b], 0); // empty block
    hs.reset();
    assert_eq!(hs.active_voices(), 0);
    hs.all_notes_off();
    hs.note_off(0, 60);
    let mut c = vec![0.0f32; 64];
    hs.process(&mut [&mut c], 64);
    assert!(c.iter().all(|v| v.is_finite()));
}

// Minimal WAV encoders (PCM 16-bit and 24-bit) built in code, decoded with samples::decode.
fn wav_bytes(bits: u16, rate: u32, mono: &[f32]) -> Vec<u8> {
    wav_stereo_bytes(bits, rate, mono, &[]) // empty right -> mono
}

fn wav_stereo_bytes(bits: u16, rate: u32, left: &[f32], right: &[f32]) -> Vec<u8> {
    let ch = if right.is_empty() { 1u16 } else { 2u16 };
    let bytes_per = (bits / 8) as usize;
    let block_align = ch * bytes_per as u16;
    let frames = left.len().min(if right.is_empty() { left.len() } else { right.len() });
    let data_len = frames * block_align as usize;
    let mut v = Vec::with_capacity(44 + data_len);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data_len as u32).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0");
    v.extend_from_slice(&ch.to_le_bytes());
    v.extend_from_slice(&rate.to_le_bytes());
    v.extend_from_slice(&(rate * u32::from(block_align)).to_le_bytes());
    v.extend_from_slice(&block_align.to_le_bytes());
    v.extend_from_slice(&bits.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&(data_len as u32).to_le_bytes());
    let push = |x: f32, v: &mut Vec<u8>| match bits {
        16 => {
            let i = (x.clamp(-1.0, 1.0) * 32767.0).round() as i16;
            v.extend_from_slice(&i.to_le_bytes());
        }
        _ => {
            let i = (x.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
            v.extend_from_slice(&i.to_le_bytes()[..3]);
        }
    };
    for i in 0..frames {
        push(left[i], &mut v);
        if ch == 2 {
            push(right[i], &mut v);
        }
    }
    v
}

// ---------------------------------------------------------------------------
// Pitch-up anti-aliasing with the default sampler kernel (SincKernel Medium).
// ---------------------------------------------------------------------------

#[test]
fn pitch_up_sine_near_top_of_band_does_not_alias_badly() {
    // Integer-cycle sine loops at 48 kHz so each output is a pure sine at 2*f_src.
    // Returns (amplitude at measure_hz, THD+N relative to measure_hz in dB).
    let play_octave_up = |src_hz: f64, measure_hz: f64| -> (f64, f64) {
        let unit = match src_hz as u32 {
            9_000 => 16,  // 16 samples = 3 cycles of 9000 Hz
            10_000 => 24, // 24 samples = 5 cycles of 10000 Hz
            14_000 => 48, // 48 samples = 14 cycles of 14000 Hz
            other => panic!("unexpected src {other}"),
        };
        let loop_len = unit * 100;
        let s = samples(SR, vec![sine(SR, src_hz, loop_len)]);
        let z = SampleZone::new(s, (72, 72), (1, 127), 60).with_range(0, loop_len).with_loop(0, loop_len);
        let (mut sampler, _l) = Sampler::<4>::with_loader(48_000.0, ZoneMap::new(vec![z]).unwrap(), 4);
        sampler.set_adsr(0.001, 0.0, 1.0, 0.05);
        sampler.note_on(0, 72, 127);
        let (out, _) = run_blocks(&mut sampler, 40_000, 512);
        let seg = &out[4_000..36_000];
        (tone_amplitude(seg, measure_hz, SR).unwrap_or(0.0), thd_n_db(seg, measure_hz, SR).unwrap_or(0.0))
    };

    // 1. Sine at 9 kHz played an octave up -> 18 kHz (top octave of band).
    let (amp18, thdn18) = play_octave_up(9_000.0, 18_000.0);
    println!("Default (Medium) 9 kHz -> octave up 18 kHz: fundamental {:.2} dBFS, THD+N {:.2} dB", 20.0 * amp18.log10(), thdn18);
    assert!(20.0 * amp18.log10() > -1.5, "18 kHz fundamental drooped too much: {}", 20.0 * amp18.log10());
    assert!(thdn18 < -80.0, "18 kHz output has spurious/alias content: {thdn18} dB");

    // 2. Sine at 10 kHz played an octave up -> 20 kHz (top of 20 Hz..20 kHz band).
    let (amp20, thdn20) = play_octave_up(10_000.0, 20_000.0);
    println!("Default (Medium) 10 kHz -> octave up 20 kHz: fundamental {:.2} dBFS, THD+N {:.2} dB", 20.0 * amp20.log10(), thdn20);
    assert!(20.0 * amp20.log10() > -6.0, "20 kHz fundamental too low: {}", 20.0 * amp20.log10());
    assert!(thdn20 < -80.0, "20 kHz output not clean: {thdn20} dB");

    // 3. 14 kHz source octave up wants 28 kHz (above 24 kHz Nyquist): an unfiltered reader
    // folds it to 48 - 28 = 20 kHz. Default kernel must suppress that alias below -85 dBFS.
    let (alias20, _) = play_octave_up(14_000.0, 20_000.0);
    let alias20_db = 20.0 * alias20.max(1e-12).log10();
    println!("Default (Medium) 14 kHz source octave up (folds to 20 kHz): alias at 20 kHz = {alias20_db:.2} dBFS");
    assert!(alias20_db < -85.0, "pitch-up alias too loud: {alias20_db} dBFS");

    // High preset comparison for docs/report.
    {
        let loop_len = 24 * 100;
        let s = samples(SR, vec![sine(SR, 10_000.0, loop_len)]);
        let z = SampleZone::new(s, (72, 72), (1, 127), 60).with_loop(0, loop_len);
        let (mut sampler, _l) = Sampler::<4>::with_quality_and_loader(48_000.0, ZoneMap::new(vec![z]).unwrap(), 4, Quality::High);
        sampler.set_adsr(0.001, 0.0, 1.0, 0.05);
        sampler.note_on(0, 72, 127);
        let (out, _) = run_blocks(&mut sampler, 40_000, 512);
        let seg = &out[4_000..36_000];
        let amp = tone_amplitude(seg, 20_000.0, SR).unwrap_or(0.0);
        let thdn = thd_n_db(seg, 20_000.0, SR).unwrap_or(0.0);
        println!("High preset 10 kHz -> octave up 20 kHz: fundamental {:.2} dBFS, THD+N {:.2} dB", 20.0 * amp.log10(), thdn);
        assert!(20.0 * amp.log10() > -1.0 && thdn < -80.0);
    }

    assert_eq!(SincKernel::new(Quality::Medium).half_width(), 16);
}

// ---------------------------------------------------------------------------
// Map swaps during sounding voices/tails, event queue order past MAX_EVENTS,
// and keeping voices alive until their tails finish fading.
// ---------------------------------------------------------------------------

use std::sync::Weak;

fn looped_tone_map(freq: f64, gain: f32) -> (ZoneMap, Arc<Samples>) {
    assert!(freq.fract() == 0.0 && freq > 0.0 && freq < 20_000.0, "use whole-Hz frequencies below 20 kHz");
    // 48,000 frames at 48 kHz is exactly 1 s: any integer Hz frequency loops seamlessly over it.
    let total = 48_000usize;
    let sample = samples(SR, vec![sine(SR, freq, total)]);
    let zone = SampleZone::new(sample.clone(), (0, 127), (1, 127), 60).with_range(0, total).with_loop(0, total).with_gain(gain);
    (ZoneMap::new(vec![zone]).unwrap(), sample)
}

/// Hann-windowed sine amplitude estimate over a short window (no minimum period count).
fn hann_amp(x: &[f32], freq: f64, sr: f64) -> f64 {
    let n = x.len();
    if n < 2 {
        return 0.0;
    }
    let (mut re, mut im, mut wsum) = (0.0f64, 0.0f64, 0.0f64);
    for (i, &v) in x.iter().enumerate() {
        let w = 0.5 - 0.5 * (TAU * i as f64 / (n - 1) as f64).cos();
        let ph = TAU * freq * i as f64 / sr;
        re += f64::from(v) * w * ph.cos();
        im += f64::from(v) * w * ph.sin();
        wsum += w;
    }
    2.0 * (re * re + im * im).sqrt() / wsum.max(1e-12)
}

#[test]
fn held_note_over_map_swap_keeps_its_pitch_and_new_notes_play_new_map() {
    use openplugin_testing::alloc::{is_installed, measure};
    assert!(is_installed());

    let (map_a, sample_a) = looped_tone_map(100.0, 0.5);
    let weak_a: Weak<Samples> = Arc::downgrade(&sample_a);
    drop(sample_a); // only Sampler holds map A's buffer from here on
    let (map_b, _sample_b) = looped_tone_map(1000.0, 0.25);

    let (mut s, mut loader) = Sampler::<8>::with_loader(48_000.0, map_a, 4);
    s.set_adsr(0.001, 0.0, 1.0, 0.01);
    s.note_on(0, 60, 127);

    let total = 24_576usize;
    let mut l = vec![0.0f32; total];
    let mut r = vec![0.0f32; total];
    {
        let (lo, ro) = (&mut l[..4_800], &mut r[..4_800]);
        s.process(&mut [lo, ro], 4_800);
    }
    let f_before = estimate_freq(&l[480..4_800], SR);
    assert!(cents(f_before, 100.0).abs() < 2.0, "pre-swap pitch {f_before} Hz");

    loader.submit(move || map_b).unwrap();
    assert!(loader.wait_idle(Duration::from_secs(10)));

    let (swap_at, counts) = measure(|| {
        let mut swap_at = usize::MAX;
        let mut pos = 4_800usize;
        while pos < 4_800 + 12_288 {
            s.process(&mut [&mut l[pos..pos + 64], &mut r[pos..pos + 64]], 64);
            pos += 64;
            if swap_at == usize::MAX && s.map().zones()[0].gain.to_bits() != 0.5f32.to_bits() {
                swap_at = pos - 64;
            }
        }
        swap_at
    });
    assert_eq!((counts.allocs, counts.frees), (0, 0), "process with map swap allocated {} / freed {}", counts.allocs, counts.frees);
    assert_ne!(swap_at, usize::MAX, "new map never became live");

    // The held note either keeps its 100 Hz pitch on the old map or fades out;
    // it never plays the new map's 1000 Hz sound, and never clicks.
    let seg = &l[swap_at + 128..swap_at + 8_000];
    let held_peak = peak(seg);
    if held_peak > 0.02 {
        let f_after = estimate_freq(seg, SR);
        assert!(cents(f_after, 100.0).abs() < 5.0, "held note changed pitch after map swap: {f_before:.2} Hz before, {f_after:.2} Hz after");
    }
    let a1000_after = tone_amplitude(seg, 1000.0, SR).unwrap_or(0.0);
    assert!(a1000_after < 0.03, "held note plays new map's 1000 Hz sound: amplitude {a1000_after:.4}");
    let swap_max_step = l[swap_at - 64..swap_at + 8_000].windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
    let fade_step_bound = 0.5 * (TAU * 100.0 / SR).sin() as f32 + 0.5 / 64.0;
    println!(
        "map swap held note: {f_before:.2} Hz -> seg peak {held_peak:.4}, 1000 Hz amp {a1000_after:.5}, max step {swap_max_step:.5} (fade bound {fade_step_bound:.5})"
    );
    assert!(swap_max_step <= fade_step_bound, "step at map swap {swap_max_step} exceeds fade bound {fade_step_bound}");

    // Notes started after the swap play the new map; releasing the old-map note
    // (which returns the old map to the worker) also never allocates or frees.
    let mut nl = vec![0.0f32; 12_000];
    let mut nr = vec![0.0f32; 12_000];
    let release_counts = measure(|| {
        s.note_off(0, 60);
        let (lo, ro) = (&mut nl[..4_000], &mut nr[..4_000]);
        s.process(&mut [lo, ro], 4_000);
    });
    assert_eq!(
        (release_counts.1.allocs, release_counts.1.frees),
        (0, 0),
        "releasing old-map note allocated {} / freed {} on audio thread",
        release_counts.1.allocs,
        release_counts.1.frees
    );
    assert_eq!(s.active_voices(), 0, "released old-map note did not free its voice");

    // Old map buffers are really freed in the end (on the worker thread), while Sampler is still alive.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while weak_a.upgrade().is_some() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(weak_a.upgrade().is_none(), "old map's sample buffer was not freed after its notes ended");

    s.note_on(0, 60, 127);
    let (lo, ro) = (&mut nl[4_000..12_000], &mut nr[4_000..12_000]);
    s.process(&mut [lo, ro], 8_000);
    let f_new = estimate_freq(&nl[5_024..11_500], SR);
    println!("note started after swap: {f_new:.2} Hz (want 1000 Hz)");
    assert!(cents(f_new, 1000.0).abs() < 5.0, "note started after swap plays {f_new} Hz instead of new map's 1000 Hz");
}

#[test]
fn tails_over_map_swap_finish_on_old_map_and_free_old_buffer() {
    use openplugin_testing::alloc::measure;
    let (map_a, sample_a) = looped_tone_map(6000.0, 0.5);
    let weak_a = Arc::downgrade(&sample_a);
    drop(sample_a);
    let (map_b, _sb) = looped_tone_map(12000.0, 0.5);

    let (mut s, mut loader) = Sampler::<1>::with_loader(48_000.0, map_a, 4);
    s.set_adsr(0.0, 0.0, 1.0, 0.02);
    s.note_on(0, 60, 127);
    let mut warm_l = [0.0f32; 64];
    let mut warm_r = [0.0f32; 64];
    s.process(&mut [&mut warm_l, &mut warm_r], 64);
    assert_eq!(s.active_voices(), 1);

    // Steal note 60 with a quiet note 64 and swap maps at the same block boundary:
    // the outgoing tail must keep playing map A's 6000 Hz fade while the new map is live.
    s.note_on(0, 64, 1);
    loader.submit(move || map_b).unwrap();
    assert!(loader.wait_idle(Duration::from_secs(10)));
    let mut l = vec![0.0f32; 4_096];
    let mut r = vec![0.0f32; 4_096];
    let ((), counts) = measure(|| {
        s.process(&mut [&mut l[..64], &mut r[..64]], 64);
        let (lo, ro) = (&mut l[64..], &mut r[64..]);
        s.process(&mut [lo, ro], 4_032);
    });
    assert_eq!((counts.allocs, counts.frees), (0, 0), "tail over map swap allocated/freed on audio thread");

    let early = &l[4..60]; // inside the 64-sample tail fade
    let tail_old = hann_amp(early, 6000.0, SR);
    let tail_new = hann_amp(early, 12000.0, SR);
    let max_step = l[..64].windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
    println!("tail over map swap: early 6000 Hz amp {tail_old:.4}, 12000 Hz amp {tail_new:.4}, max step {max_step:.4}");
    assert!(tail_old > 0.1, "tail stopped sounding its old map's 6000 Hz over the swap: {tail_old}");
    assert!(tail_new < 0.05, "tail switched to new map's sample ({tail_new} at 12000 Hz)");
    let fade_slew_bound = 0.5 * (TAU * 6000.0 / SR).sin() as f32 + 0.5 / 64.0;
    assert!(max_step <= fade_slew_bound * 1.05, "step in tail over swap {max_step} exceeds fade slew bound {}", fade_slew_bound * 1.05);

    // Once the tail has faded it must release map A even though note 64 keeps playing on map B.
    let mut spin_l = [0.0f32; 64];
    let mut spin_r = [0.0f32; 64];
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while weak_a.upgrade().is_some() && std::time::Instant::now() < deadline {
        s.process(&mut [&mut spin_l, &mut spin_r], 64);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(weak_a.upgrade().is_none(), "old map buffer still held after its tail faded");
    assert_eq!(s.active_voices(), 1, "new map's note 64 should still be sounding on its loop");
}

#[test]
fn rapid_map_swaps_within_64_samples_are_rt_safe_and_free_all_old_buffers() {
    use openplugin_testing::alloc::{is_installed, measure};
    assert!(is_installed());

    const MAPS: usize = 24;
    let mut maps: Vec<Option<ZoneMap>> = Vec::new();
    let mut gains = Vec::new();
    let mut weaks: Vec<Weak<Samples>> = Vec::new();
    for k in 0..MAPS {
        let (m, s) = looped_tone_map(100.0 + 50.0 * k as f64, 0.4 + 0.01 * k as f32);
        weaks.push(Arc::downgrade(&s));
        drop(s);
        gains.push(0.4 + 0.01 * k as f32);
        maps.push(Some(m));
    }

    let (mut s, mut loader) = Sampler::<24>::with_loader(48_000.0, maps[0].take().unwrap(), 8);
    s.set_adsr(0.0, 0.0, 1.0, 0.005);
    s.note_on(0, 60, 127);
    let mut l = vec![0.0f32; 64];
    let mut r = vec![0.0f32; 64];
    s.process(&mut [&mut l, &mut r], 64);

    // 1) Eleven swaps strictly inside 64 samples (every 4 samples), measured for RT alloc/free.
    let mut total_allocs = 0u64;
    let mut total_frees = 0u64;
    for (k, m_slot) in maps.iter_mut().enumerate().take(12).skip(1) {
        let m = m_slot.take().unwrap();
        loader.submit(move || m).unwrap();
        assert!(loader.wait_idle(Duration::from_secs(10)));
        let want_gain = gains[k];
        let ((), c) = measure(|| {
            s.process(&mut [&mut l[..4], &mut r[..4]], 4);
        });
        total_allocs += c.allocs;
        total_frees += c.frees;
        assert_eq!(s.map().zones()[0].gain.to_bits(), want_gain.to_bits(), "map {k} not live after its block");
    }
    assert_eq!((total_allocs, total_frees), (0, 0), "rapid swaps within 44 samples allocated {total_allocs} / freed {total_frees} on audio thread");

    // Held note 60 never picked up the new maps' frequencies; it kept 100 Hz (or faded).
    let mut hl = vec![0.0f32; 9_600];
    let mut hr = vec![0.0f32; 9_600];
    for (lo, ro) in hl.chunks_exact_mut(64).zip(hr.chunks_exact_mut(64)) {
        s.process(&mut [lo, ro], 64);
    }
    let hp = peak(&hl);
    let h_freq = estimate_freq(&hl[480..], SR);
    println!("after 11 swaps in 44 samples: held note peak {hp:.4}, freq {h_freq:.2} Hz");
    if hp > 0.02 {
        assert!(cents(h_freq, 100.0).abs() < 5.0, "held note after rapid swaps plays {h_freq} Hz instead of 100 Hz");
    }

    // 2) More simultaneous old maps than hold slots: notes started on each new map pin old maps;
    // pool pressure must stay RT-safe and bounded, and all old maps must still free on the worker.
    for (k, m_slot) in maps.iter_mut().enumerate().take(MAPS).skip(12) {
        let m = m_slot.take().unwrap();
        loader.submit(move || m).unwrap();
        assert!(loader.wait_idle(Duration::from_secs(10)));
        s.note_on(0, 60 + (k as u8 % 24), 100);
        let ((), c) = measure(|| {
            s.process(&mut [&mut l, &mut r], 64);
        });
        assert_eq!((c.allocs, c.frees), (0, 0), "pool-pressure swap {k} allocated {} / freed {}", c.allocs, c.frees);
        assert!(l.iter().all(|v| v.is_finite()));
    }

    s.all_notes_off();
    for _ in 0..200 {
        s.process(&mut [&mut l, &mut r], 64);
    }
    // Retire even the last live map so no map is pinned by Slot::current.
    loader.submit(ZoneMap::empty).unwrap();
    assert!(loader.wait_idle(Duration::from_secs(10)));
    s.process(&mut [&mut l, &mut r], 64);

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = weaks.iter().filter(|w| w.upgrade().is_some()).count();
        if remaining == 0 {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{remaining} old map buffers never freed on worker thread");
        std::thread::sleep(Duration::from_millis(10));
        s.process(&mut [&mut l, &mut r], 64); // keep releasing retry-pending slots if queues were full
    }
}

#[test]
fn note_on_300_pitch_bends_and_note_off_in_one_block_keep_order() {
    let (map, _smp) = looped_tone_map(100.0, 0.5);
    for extra in [10usize, 300, 600] {
        let (mut s, _m): (Sampler<8>, _) = Sampler::with_loader(48_000.0, map.clone(), 4);
        s.set_adsr(0.0, 0.0, 1.0, 0.01);
        s.note_on(0, 60, 127);
        for i in 0..extra {
            s.midi(1 + i, [0xE0, (i % 128) as u8, 64]);
        }
        s.note_off(400, 60);
        for _ in 0..50 {
            let (mut l, mut r) = ([0.0f32; 512], [0.0f32; 512]);
            s.process(&mut [&mut l, &mut r], 512);
        }
        let active = s.active_voices();
        println!("{extra} pitch-bend events between note-on and note-off: {active} voices still sounding half a second later");
        assert_eq!(active, 0, "{extra} pitch-bend events between note-on and note-off: {active} voices still sounding half a second later");
        assert_eq!(s.pop_ended(), Some(NoteRef::key(60)), "{extra} bends: note 60 did not end exactly once");
        assert!(s.pop_ended().is_none());
    }
}

#[test]
fn steal_followed_at_once_by_note_off_keeps_tail_until_fade_finishes() {
    for off_off in [0usize, 3] {
        let (map, _smp) = looped_tone_map(1000.0, 0.5);
        let (mut s, _l): (Sampler<1>, _) = Sampler::with_loader(48_000.0, map, 4);
        s.set_adsr(0.0, 0.0, 1.0, 0.001); // minimum 1 ms release = 48 samples < 64-sample tail fade
        s.note_on(0, 60, 127);
        let (mut wl, mut wr) = ([0.0f32; 64], [0.0f32; 64]);
        s.process(&mut [&mut wl, &mut wr], 64);

        // Steal with a quiet velocity-1 note so its own main layer is tiny next to the tail,
        // and release it at once: envelope goes idle at ~48 samples, tail fades for 64.
        s.note_on(0, 64, 1);
        s.note_off(off_off, 64);
        let mut l = [0.0f32; 128];
        let mut r = [0.0f32; 128];
        s.process(&mut [&mut l[..50], &mut r[..50]], 50);
        let active_at_50 = s.active_voices();
        s.process(&mut [&mut l[50..], &mut r[50..]], 78);

        let tail_window_peak = peak(&l[48..64]);
        let max_step = l[..64].windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
        println!("steal+note-off (off {off_off}): active at sample 50 = {active_at_50}, peak[48..64] = {tail_window_peak:.5}, max step[0..64] = {max_step:.5}");
        assert_eq!(active_at_50, 1, "voice freed while its tail was still fading (active at 50 = {active_at_50})");
        assert!(tail_window_peak > 0.02, "tail was cut off before finishing its fade: peak[48..64] = {tail_window_peak}");
        assert_eq!(s.active_voices(), 0, "voice not freed after its tails finished");
        assert!(max_step < 0.09, "click from cut tail: max step {max_step} >= 0.09");
    }
}

// ---------------------------------------------------------------------------
// Mono and legato return-to-held-key (`NoteOff::resumed`), `note_off_now` loop
// stopping when nothing is left to release, and sustained voices still ending.
// ---------------------------------------------------------------------------

use openplugin_dsp::voice_alloc::VoiceMode;
use openplugin_dsp::Stage;

fn key_tone_zone(freq: f64, key: u8, gain: f32) -> SampleZone {
    let total = 48_000usize; // 1 s at 48 kHz: whole-Hz tone loops seamlessly
    let sample = samples(SR, vec![sine(SR, freq, total)]);
    SampleZone::new(sample, (key, key), (1, 127), key).with_range(0, total).with_loop(0, total).with_gain(gain)
}

#[test]
fn mono_and_legato_resume_held_key_plays_right_zone_and_envelope_rule() {
    for mode in [VoiceMode::Mono, VoiceMode::Legato] {
        let map = ZoneMap::new(vec![key_tone_zone(100.0, 60, 0.5), key_tone_zone(1000.0, 62, 0.5)]).unwrap();
        let (mut s, _loader): (Sampler<8>, _) = Sampler::with_loader(48_000.0, map, 4);
        s.allocator_mut().set_mode(mode);
        s.set_adsr(0.02, 0.02, 0.5, 0.03);

        s.note_on(0, 60, 127);
        let (l60, _) = run_blocks(&mut s, 16_000, 64);
        let f60 = estimate_freq(&l60[6_400..], SR);
        assert!(cents(f60, 100.0).abs() < 2.0, "{mode:?}: initial key 60 at {f60} Hz");

        s.note_on(0, 62, 127);
        let (l62, _) = run_blocks(&mut s, 16_000, 64);
        let f62 = estimate_freq(&l62[6_400..], SR);
        assert!(cents(f62, 1000.0).abs() < 2.0, "{mode:?}: key 62 at {f62} Hz");
        assert_eq!(s.allocator().voice(0).unwrap().state.envelope().stage(), Stage::Sustain, "{mode:?}: envelope at sustain before release");

        // Let key 62 go: key 60 is still held down and takes the voice back.
        s.note_off(0, 62);
        let mut l = vec![0.0f32; 28_800];
        let mut r = vec![0.0f32; 28_800];
        s.process(&mut [&mut l[..1], &mut r[..1]], 1);
        let env_after_1 = (s.allocator().voice(0).unwrap().state.envelope().stage(), s.allocator().voice(0).unwrap().state.envelope().level());
        let rest = l.len() - 1;
        s.process(&mut [&mut l[1..], &mut r[1..]], rest);

        let f_back = estimate_freq(&l[7_200..], SR);
        let transition_step = l[..2_048].windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
        let fade_step_bound = 0.5 / 64.0 + 0.5 / 32.0 + 0.5 * (TAU * 1000.0 / SR).sin() as f32;
        let steady_step = l[7_200..].windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
        println!(
            "{mode:?} back on key 60: {f_back:.2} Hz, env after 1 sample ({:?}, {:.4}), transition max step {transition_step:.5} (bound {fade_step_bound:.5}), steady max step {steady_step:.5}",
            env_after_1.0, env_after_1.1
        );

        assert!(cents(f_back, 100.0).abs() < 5.0, "{mode:?}: back on held key 60 plays {f_back:.2} Hz instead of 100 Hz");
        assert!(transition_step <= fade_step_bound, "{mode:?}: step {transition_step} at resume exceeds fade bound {fade_step_bound}");
        assert!(peak(&l[7_200..]) > 0.05, "{mode:?}: resumed key 60 is silent");
        match mode {
            VoiceMode::Mono => {
                assert_eq!(env_after_1.0, Stage::Attack, "{mode:?}: envelope not retriggered on resume (stage {:?})", env_after_1.0);
                assert!(env_after_1.1 < 0.05, "{mode:?}: retriggered envelope level after 1 sample is {} (expected < 0.05)", env_after_1.1);
            }
            _ => {
                assert_eq!(env_after_1.0, Stage::Sustain, "{mode:?}: legato envelope should keep running at sustain, got {:?}", env_after_1.0);
                assert!((env_after_1.1 - 0.5).abs() < 0.02, "{mode:?}: legato envelope level changed on resume: {}", env_after_1.1);
            }
        }
    }
}

#[test]
fn mono_and_legato_three_held_keys_released_in_any_order_play_expected_zones() {
    // Expected frequency for each key when its zone plays at root.
    let expected_hz = |key: u8| -> f64 {
        match key {
            60 => 100.0,
            64 => 300.0,
            67 => 600.0,
            other => panic!("unexpected key {other}"),
        }
    };
    let map = ZoneMap::new(vec![key_tone_zone(100.0, 60, 0.4), key_tone_zone(300.0, 64, 0.4), key_tone_zone(600.0, 67, 0.4)]).unwrap();

    let press_orders: [[u8; 3]; 2] = [[60, 64, 67], [67, 60, 64]];
    let release_orders: [[usize; 3]; 6] = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];

    for mode in [VoiceMode::Mono, VoiceMode::Legato] {
        for press_order in press_orders {
            for rel in release_orders {
                let (mut s, _loader): (Sampler<8>, _) = Sampler::with_loader(48_000.0, map.clone(), 4);
                s.allocator_mut().set_mode(mode);
                s.set_adsr(0.004, 0.01, 0.8, 0.02); // release 20 ms = 960 samples
                let mut stack: Vec<u8> = Vec::new();
                for &k in &press_order {
                    s.note_on(0, k, 110);
                    stack.retain(|&x| x != k);
                    stack.push(k);
                }
                // Let go in the chosen permutation: release perm[j] means releasing press_order[perm[j]].
                for (step, &idx) in rel.iter().enumerate() {
                    let key = press_order[idx];
                    s.note_off(0, key);
                    stack.retain(|&x| x != key);
                    let (l, _) = run_blocks(&mut s, 10_000, 64);
                    let label = format!("{mode:?} press {press_order:?} release step {step} (key {key})");
                    match stack.last().copied() {
                        Some(top) => {
                            assert_eq!(s.active_voices(), 1, "{label}: expected 1 mono voice, got {}", s.active_voices());
                            let hz = expected_hz(top);
                            let f = estimate_freq(&l[4_800..], SR);
                            assert!(cents(f, hz).abs() < 5.0, "{label}: expected held key {top} ({hz:.0} Hz), measured {f:.2} Hz");
                            assert!(peak(&l[4_800..]) > 0.05, "{label}: expected key {top} sounding");
                        }
                        None => {
                            assert_eq!(s.active_voices(), 0, "{label}: all keys released, {} voices still active", s.active_voices());
                            assert!(peak(&l[6_000..]) < 1e-4, "{label}: audible output after all keys released");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn mono_and_legato_resume_after_map_swap_plays_live_map_or_releases() {
    let map0 = ZoneMap::new(vec![key_tone_zone(100.0, 60, 0.4), key_tone_zone(200.0, 62, 0.4)]).unwrap();
    // Live map after swap A: key 60 now maps to a 500 Hz sound (gain 0.3 marker); no key 62 zone needed.
    let map1 = ZoneMap::new(vec![key_tone_zone(500.0, 60, 0.3)]).unwrap();
    // Live map after swap B: only key 64 has a zone (gain 0.2 marker) -> key 60 matches nothing.
    let map2 = ZoneMap::new(vec![key_tone_zone(700.0, 64, 0.2)]).unwrap();

    for mode in [VoiceMode::Mono, VoiceMode::Legato] {
        // With a zone for the older key: resumed layers come from the live (new) map.
        {
            let (mut s, mut loader): (Sampler<8>, _) = Sampler::with_loader(48_000.0, map0.clone(), 4);
            s.allocator_mut().set_mode(mode);
            s.set_adsr(0.002, 0.01, 0.8, 0.03);
            s.note_on(0, 60, 120);
            let _ = run_blocks(&mut s, 6_400, 64);
            s.note_on(0, 62, 120);
            let (l62, _) = run_blocks(&mut s, 6_400, 64);
            let f62 = estimate_freq(&l62[2_400..], SR);
            assert!(cents(f62, 200.0).abs() < 5.0, "{mode:?}: key 62 before swap plays {f62} Hz (expected 200 Hz)");

            let m1 = map1.clone();
            loader.submit(move || m1).unwrap();
            assert!(loader.wait_idle(Duration::from_secs(10)));
            for _ in 0..64 {
                let mut l = [0.0f32; 64];
                let mut r = [0.0f32; 64];
                s.process(&mut [&mut l, &mut r], 64);
                if s.map().zones()[0].gain.to_bits() == 0.3f32.to_bits() {
                    break;
                }
            }
            assert_eq!(s.map().zones()[0].gain.to_bits(), 0.3f32.to_bits(), "{mode:?}: new map did not become live");

            s.note_off(0, 62);
            let (l, _) = run_blocks(&mut s, 16_000, 64);
            let f = estimate_freq(&l[4_800..], SR);
            let max_step = l[..1_024].windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
            println!("{mode:?} resume on new map with zone for 60: {f:.2} Hz (want 500 Hz), max step {max_step:.5}");
            assert!(cents(f, 500.0).abs() < 5.0, "{mode:?}: resumed key 60 after map swap plays {f:.2} Hz instead of new map's 500 Hz");
            assert!(max_step < 0.12, "{mode:?}: step {max_step} at resume over map swap is too large");
        }

        // Without a zone for the older key: voice ends with its release instead of playing a wrong sample.
        {
            let (mut s, mut loader): (Sampler<8>, _) = Sampler::with_loader(48_000.0, map0.clone(), 4);
            s.allocator_mut().set_mode(mode);
            s.set_adsr(0.002, 0.01, 0.8, 0.03); // release 30 ms = 1440 samples
            s.note_on(0, 60, 120);
            let _ = run_blocks(&mut s, 6_400, 64);
            s.note_on(0, 62, 120);
            let _ = run_blocks(&mut s, 6_400, 64);

            let m2 = map2.clone();
            loader.submit(move || m2).unwrap();
            assert!(loader.wait_idle(Duration::from_secs(10)));
            for _ in 0..64 {
                let mut l = [0.0f32; 64];
                let mut r = [0.0f32; 64];
                s.process(&mut [&mut l, &mut r], 64);
                if s.map().zones()[0].gain.to_bits() == 0.2f32.to_bits() {
                    break;
                }
            }
            assert_eq!(s.map().zones()[0].gain.to_bits(), 0.2f32.to_bits(), "{mode:?}: second new map did not become live");

            s.note_off(0, 62);
            let (l, _) = run_blocks(&mut s, 9_600, 64);
            let late_peak = peak(&l[6_000..]);
            println!("{mode:?} resume on map without zone for 60: active after 9600 = {}, late peak {late_peak:.6}", s.active_voices());
            assert_eq!(s.active_voices(), 0, "{mode:?}: voice with no zone for resumed key still active instead of ending with release");
            assert!(late_peak < 1e-5, "{mode:?}: output not silent after release of unmapped resumed key ({late_peak})");
        }
    }
}

#[test]
fn sustain_pedal_on_top_key_release_and_sustained_voices_still_end() {
    // A. Mono/Legato: pedal down while top key 62 is let go still returns to physically held key 60;
    // lifting pedal keeps held key 60 sounding; releasing 60 then ends it.
    for mode in [VoiceMode::Mono, VoiceMode::Legato] {
        let map = ZoneMap::new(vec![key_tone_zone(100.0, 60, 0.5), key_tone_zone(1000.0, 62, 0.5)]).unwrap();
        let (mut s, _loader): (Sampler<8>, _) = Sampler::with_loader(48_000.0, map, 4);
        s.allocator_mut().set_mode(mode);
        s.set_adsr(0.005, 0.01, 0.8, 0.02);

        s.midi(0, [0xB0, 64, 127]); // pedal down
        s.note_on(0, 60, 120);
        let _ = run_blocks(&mut s, 4_800, 64);
        s.note_on(0, 62, 120);
        let _ = run_blocks(&mut s, 4_800, 64);
        s.note_off(0, 62); // top key let go while pedal is down
        let (l, _) = run_blocks(&mut s, 9_600, 64);
        let f = estimate_freq(&l[4_800..], SR);
        println!("{mode:?} pedal down top key release -> {f:.2} Hz (want 100 Hz)");
        assert!(cents(f, 100.0).abs() < 5.0, "{mode:?}: pedal down + release top key should return to held key 60 (100 Hz), got {f:.2} Hz");
        assert_eq!(s.active_voices(), 1);

        s.midi(0, [0xB0, 64, 0]); // pedal up: key 60 still physically held
        let (l2, _) = run_blocks(&mut s, 4_800, 64);
        assert_eq!(s.active_voices(), 1, "{mode:?}: lifting pedal ended a still-held key");
        assert!(peak(&l2[1_000..]) > 0.05);
        s.note_off(0, 60);
        let _ = run_blocks(&mut s, 6_400, 64);
        assert_eq!(s.active_voices(), 0, "{mode:?}: key 60 release after pedal lift did not end voice");
    }

    // B. Pedal-sustained notes (nothing left to release at note-off) must still sound under the pedal
    // and must still end via gate_off when the pedal lifts.
    for mode in [VoiceMode::Mono, VoiceMode::Poly] {
        let map = ZoneMap::new(vec![key_tone_zone(100.0, 60, 0.5), key_tone_zone(300.0, 62, 0.5)]).unwrap();
        let (mut s, _loader): (Sampler<8>, _) = Sampler::with_loader(48_000.0, map, 4);
        s.allocator_mut().set_mode(mode);
        s.set_adsr(0.002, 0.01, 0.8, 0.02);

        s.midi(0, [0xB0, 64, 127]); // pedal down
        s.note_on(0, 60, 120);
        if mode == VoiceMode::Poly {
            s.note_on(0, 62, 120);
        }
        let _ = run_blocks(&mut s, 2_400, 64);
        s.note_off(0, 60);
        s.note_off(0, 62);
        let expected_under_pedal = if mode == VoiceMode::Poly { 2 } else { 1 };
        let (l, _) = run_blocks(&mut s, 9_600, 64);
        assert_eq!(s.active_voices(), expected_under_pedal, "{mode:?}: pedal-sustained voice(s) ended too early ({})", s.active_voices());
        assert!(peak(&l[4_800..]) > 0.05, "{mode:?}: pedal-sustained notes went silent under pedal");

        s.midi(0, [0xB0, 64, 0]); // pedal up -> sustained voices release
        let (l2, _) = run_blocks(&mut s, 9_600, 64);
        assert_eq!(s.active_voices(), 0, "{mode:?}: sustained voices did not end after pedal lift ({})", s.active_voices());
        assert!(peak(&l2[6_000..]) < 1e-5, "{mode:?}: sustained voices still audible after pedal release");
    }

    // C. Poly with pedal UP and a wildcard note-off: loop must keep releasing while `released` is Some
    // and stop once none remain, releasing all matching voices.
    {
        let map = ZoneMap::new(vec![key_tone_zone(100.0, 60, 0.3), key_tone_zone(300.0, 62, 0.3), key_tone_zone(500.0, 64, 0.3)]).unwrap();
        let (mut s, _loader): (Sampler<16>, _) = Sampler::with_loader(48_000.0, map, 4);
        s.set_adsr(0.002, 0.01, 0.8, 0.02);
        s.note_on(0, 60, 100);
        s.note_on(0, 62, 100);
        s.note_on(0, 64, 100);
        let _ = run_blocks(&mut s, 2_400, 64);
        assert_eq!(s.active_voices(), 3);
        s.note_off_ref(0, NoteRef::ALL);
        let _ = run_blocks(&mut s, 6_400, 64);
        assert_eq!(s.active_voices(), 0, "wildcard note-off in Poly did not release all matching voices");
    }
}

#[test]
fn mono_legato_resume_map_swap_and_note_off_paths_allocate_nothing_on_audio_thread() {
    use openplugin_testing::alloc::{is_installed, measure};
    assert!(is_installed());
    let (_, probe) = measure(|| drop(vec![0u8; 64]));
    assert!(probe.allocs > 0 && probe.frees > 0, "counting allocator probe not live");

    let map0 = ZoneMap::new(vec![key_tone_zone(100.0, 60, 0.4), key_tone_zone(200.0, 62, 0.4), key_tone_zone(300.0, 64, 0.4)]).unwrap();
    let map1 = ZoneMap::new(vec![key_tone_zone(100.0, 60, 0.4), key_tone_zone(700.0, 64, 0.4)]).unwrap();
    let (mut s, mut loader): (Sampler<16>, _) = Sampler::with_loader(48_000.0, map0, 4);
    s.set_adsr(0.005, 0.02, 0.7, 0.02);
    loader.submit(move || map1).unwrap();
    assert!(loader.wait_idle(Duration::from_secs(10)));

    let mut l = [0.0f32; 64];
    let mut r = [0.0f32; 64];
    let (resumes_seen, counts) = measure(|| {
        let mut resumes_seen = 0usize;
        for mode in [VoiceMode::Mono, VoiceMode::Legato] {
            s.allocator_mut().set_mode(mode);
            s.note_on(0, 60, 100);
            s.process(&mut [&mut l, &mut r], 64);
            s.note_on(0, 62, 110);
            s.note_on(0, 64, 120);
            for b in 0..300usize {
                match b % 30 {
                    0 => s.note_off(0, 64),
                    5 => s.note_off(0, 62),
                    10 => s.note_on(0, 62, 105),
                    15 => s.note_on(0, 64, 115),
                    20 => s.midi(0, [0xB0, 64, 127]),
                    22 => s.note_off(0, 64),
                    25 => s.midi(0, [0xB0, 64, 0]),
                    27 => s.note_off_ref(0, NoteRef::key(62)),
                    _ => {}
                }
                s.process(&mut [&mut l, &mut r], 64);
                if s.allocator().voice(0).is_some_and(|v| !v.is_free() && v.note() == 60) {
                    resumes_seen += 1;
                }
            }
            s.all_notes_off();
            for _ in 0..20 {
                s.process(&mut [&mut l, &mut r], 64);
            }
        }
        // Poly wildcard and pedal releases in the same measured section.
        s.allocator_mut().set_mode(VoiceMode::Poly);
        for k in 60..75u8 {
            s.note_on(0, k, 100);
        }
        s.note_off_ref(0, NoteRef::ALL);
        s.midi(0, [0xB0, 64, 127]);
        for k in 60..70u8 {
            s.note_on(0, k, 100);
        }
        for k in 60..70u8 {
            s.note_off(0, k);
        }
        for _ in 0..20 {
            s.process(&mut [&mut l, &mut r], 64);
        }
        s.midi(0, [0xB0, 64, 0]);
        for _ in 0..40 {
            s.process(&mut [&mut l, &mut r], 64);
        }
        resumes_seen
    });
    assert_eq!((counts.allocs, counts.frees), (0, 0), "mono/legato resume or note-off loop allocated {} / freed {} on audio thread", counts.allocs, counts.frees);
    assert!(resumes_seen > 0, "test never observed a resume to key 60: non-vacuous check failed");

    // Functional check in the same test so it also fails when resume is broken,
    // on a map known to contain both zones (outside the measured region).
    let map2 = ZoneMap::new(vec![key_tone_zone(100.0, 60, 0.6), key_tone_zone(1000.0, 62, 0.6)]).unwrap();
    loader.submit(move || map2).unwrap();
    assert!(loader.wait_idle(Duration::from_secs(10)));
    for _ in 0..64 {
        s.process(&mut [&mut l, &mut r], 64);
        if s.map().zones()[0].gain.to_bits() == 0.6f32.to_bits() {
            break;
        }
    }
    assert_eq!(s.map().zones()[0].gain.to_bits(), 0.6f32.to_bits(), "map2 did not become live");
    s.reset();
    s.allocator_mut().set_mode(VoiceMode::Mono);
    s.set_adsr(0.002, 0.01, 0.8, 0.02);
    s.note_on(0, 60, 127);
    let (l60, _) = run_blocks(&mut s, 9_600, 64);
    let f60 = estimate_freq(&l60[4_800..], SR);
    assert!(cents(f60, 100.0).abs() < 2.0, "post-measure initial key 60 plays {f60:.2} Hz instead of 100 Hz");
    s.note_on(0, 62, 127);
    let (l62, _) = run_blocks(&mut s, 9_600, 64);
    let f62 = estimate_freq(&l62[4_800..], SR);
    assert!(cents(f62, 1000.0).abs() < 5.0, "post-measure key 62 plays {f62:.2} Hz instead of 1000 Hz");
    s.note_off(0, 62);
    let (l_after, _) = run_blocks(&mut s, 12_000, 64);
    let f = estimate_freq(&l_after[4_800..], SR);
    assert!(cents(f, 100.0).abs() < 5.0, "post-measure Mono resume plays {f:.2} Hz instead of 100 Hz");
}

/// One note-off with wildcards names every key: nothing may hang, with the
/// pedal up or down, and with more keys held than there are voices.
#[test]
fn one_note_off_for_all_keys_ends_every_voice() {
    fn check<const N: usize>(mode: VoiceMode, pedal: bool) {
        let map = ZoneMap::new(vec![key_tone_zone(100.0, 60, 0.5), key_tone_zone(300.0, 64, 0.5), key_tone_zone(500.0, 67, 0.5)]).unwrap();
        let (mut s, _loader): (Sampler<N>, _) = Sampler::with_loader(48_000.0, map, 4);
        s.allocator_mut().set_mode(mode);
        s.set_adsr(0.002, 0.01, 0.8, 0.02);
        for key in [60, 64, 67] {
            s.note_on(0, key, 120);
        }
        let _ = run_blocks(&mut s, 4_800, 64);
        let sounding = s.active_voices();
        if pedal {
            s.midi(0, [0xB0, 64, 127]);
        }
        s.note_off_ref(0, NoteRef::ALL);
        let _ = run_blocks(&mut s, 6_400, 64);
        assert_eq!(s.active_voices(), if pedal { sounding } else { 0 }, "{mode:?}, {N} voices, pedal {pedal}: after the note-off");
        s.midi(0, [0xB0, 64, 0]);
        let _ = run_blocks(&mut s, 6_400, 64);
        assert_eq!(s.active_voices(), 0, "{mode:?}, {N} voices, pedal {pedal}: a voice hangs");
    }
    for mode in [VoiceMode::Poly, VoiceMode::Mono, VoiceMode::Legato] {
        for pedal in [false, true] {
            check::<8>(mode, pedal);
            check::<1>(mode, pedal);
        }
    }
}

// ---- note-offs by id, resumes on a voice that is ending or has ended, offline wait ----

fn id_only(id: i32) -> NoteRef {
    NoteRef { id, port: -1, channel: -1, key: -1 }
}

#[test]
fn note_off_by_id_alone_keeps_the_older_key_in_mono_and_legato() {
    for mode in [VoiceMode::Mono, VoiceMode::Legato] {
        let map = ZoneMap::new(vec![key_tone_zone(100.0, 60, 0.5), key_tone_zone(1000.0, 62, 0.5)]).unwrap();
        let (mut s, _loader): (Sampler<8>, _) = Sampler::with_loader(48_000.0, map, 4);
        s.allocator_mut().set_mode(mode);
        s.set_adsr(0.002, 0.01, 0.8, 0.02);
        s.note_on_ref(0, NoteRef { id: 4, port: 0, channel: 0, key: 60 }, 100);
        s.note_on_ref(0, NoteRef { id: 5, port: 0, channel: 0, key: 62 }, 100);
        let _ = run_blocks(&mut s, 4_800, 64);
        // The host names the note by its id alone; key 60 stays down.
        s.note_off_ref(0, id_only(5));
        let (l, _) = run_blocks(&mut s, 9_600, 64);
        assert_eq!(s.active_voices(), 1, "{mode:?}: key 60 is still down but its voice ended");
        let f = estimate_freq(&l[4_800..], SR);
        assert!(cents(f, 100.0).abs() < 5.0, "{mode:?}: back on key 60 plays {f:.2} Hz");
    }
}

#[test]
fn legato_key_after_a_resume_without_a_zone_sounds() {
    for mode in [VoiceMode::Mono, VoiceMode::Legato] {
        let map0 = ZoneMap::new(vec![key_tone_zone(100.0, 60, 0.4), key_tone_zone(200.0, 62, 0.4)]).unwrap();
        let map2 = ZoneMap::new(vec![key_tone_zone(700.0, 64, 0.2)]).unwrap();
        let (mut s, mut loader): (Sampler<8>, _) = Sampler::with_loader(48_000.0, map0, 4);
        s.allocator_mut().set_mode(mode);
        s.set_adsr(0.002, 0.01, 0.8, 0.03);
        s.note_on(0, 60, 120);
        let _ = run_blocks(&mut s, 6_400, 64);
        s.note_on(0, 62, 120);
        let _ = run_blocks(&mut s, 6_400, 64);
        loader.submit(move || map2).unwrap();
        assert!(loader.wait_idle(Duration::from_secs(10)));
        let _ = run_blocks(&mut s, 640, 64);
        assert_eq!(s.map().zones()[0].gain.to_bits(), 0.2f32.to_bits(), "{mode:?}: new map did not become live");

        // Back to key 60, which has no zone any more: the voice goes into its release.
        s.note_off(0, 62);
        let _ = run_blocks(&mut s, 64, 64);
        // A new key during that release must sound for as long as it is held.
        s.note_on(0, 64, 120);
        let (l, _) = run_blocks(&mut s, 9_600, 64);
        assert_eq!(s.active_voices(), 1, "{mode:?}: key 64 is down but its voice ended");
        assert!(peak(&l[6_000..]) > 0.05, "{mode:?}: key 64 is down but silent");
        let f = estimate_freq(&l[4_800..], SR);
        assert!(cents(f, 700.0).abs() < 5.0, "{mode:?}: key 64 plays {f:.2} Hz");
    }
}

#[test]
fn legato_resume_on_an_ended_voice_starts_no_layer_that_pins_a_map() {
    let long = samples(SR, vec![sine(SR, 100.0, 48_000)]);
    let weak = Arc::downgrade(&long);
    let short = samples(SR, vec![sine(SR, 1000.0, 2_400)]);
    let map = ZoneMap::new(vec![
        SampleZone::new(long, (60, 60), (1, 127), 60).with_range(0, 2_400),
        SampleZone::new(short, (62, 62), (1, 127), 62).with_range(0, 2_400),
    ])
    .unwrap();
    let other = ZoneMap::new(vec![key_tone_zone(700.0, 64, 0.2)]).unwrap();
    let (mut s, mut loader): (Sampler<8>, _) = Sampler::with_loader(48_000.0, map, 4);
    s.allocator_mut().set_mode(VoiceMode::Legato);
    s.set_adsr(0.002, 0.01, 0.8, 0.03);
    s.note_on(0, 60, 120);
    let _ = run_blocks(&mut s, 640, 64);
    s.note_on(0, 62, 120);
    let _ = run_blocks(&mut s, 4_800, 64);
    assert_eq!(s.active_voices(), 0, "the one-shot of key 62 should have ended");
    // Key 62 goes up while key 60 is still down; the voice has ended.
    s.note_off(0, 62);
    let _ = run_blocks(&mut s, 640, 64);
    assert_eq!(s.active_voices(), 0);

    loader.submit(move || other).unwrap();
    assert!(loader.wait_idle(Duration::from_secs(10)));
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while weak.upgrade().is_some() && std::time::Instant::now() < deadline {
        let _ = run_blocks(&mut s, 64, 64);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(weak.upgrade().is_none(), "no voice sounds, but the old map is still held");
}

#[test]
fn offline_process_does_not_wait_when_an_executor_runs_the_jobs() {
    use openplugin_core::worker::{loader, with_executor, Executor, Task, Waker};
    use std::sync::Mutex;

    type Kept = Arc<Mutex<Option<Box<dyn Task>>>>;
    struct Manual(Kept);
    struct Wake(Kept);
    impl Waker for Wake {
        fn wake(&self) {}
        fn detach(&self) {
            *self.0.lock().unwrap() = None;
        }
    }
    impl Executor for Manual {
        fn spawn(&self, task: Box<dyn Task>) -> Result<Arc<dyn Waker>, Box<dyn Task>> {
            *self.0.lock().unwrap() = Some(task);
            Ok(Arc::new(Wake(self.0.clone())))
        }
    }

    let map = ZoneMap::new(vec![key_tone_zone(100.0, 60, 0.5)]).unwrap();
    let next = map.clone();
    // The host runs the jobs in its own time, perhaps on this very thread: here, never.
    let (mut maps, slot) = with_executor(Arc::new(Manual(Kept::default())), || loader(map, 4));
    let mut s: Sampler<4> = Sampler::new(48_000.0, slot);
    s.set_offline(true);
    maps.submit(move || next).unwrap();
    let start = std::time::Instant::now();
    let _ = run_blocks(&mut s, 256, 64);
    let took = start.elapsed();
    println!("4 offline blocks with a pending map under an executor took {took:?}");
    assert!(took < Duration::from_millis(250), "offline process waited {took:?} for a job only the host can run");
}

// A resumed key is itself again (the allocator's held stack carries velocity,
// channel and note id): a note-off by id alone ends it, its own velocity zone
// plays, and a key still down survives the pedal lifting in legato.
fn id_only_ref(id: i32) -> NoteRef {
    NoteRef { id, port: -1, channel: -1, key: -1 }
}

#[test]
fn note_off_by_id_alone_for_the_older_key_after_a_resume() {
    for mode in [VoiceMode::Mono, VoiceMode::Legato] {
        let map = ZoneMap::new(vec![key_tone_zone(100.0, 60, 0.5), key_tone_zone(1000.0, 62, 0.5)]).unwrap();
        let (mut s, _loader): (Sampler<8>, _) = Sampler::with_loader(48_000.0, map, 4);
        s.allocator_mut().set_mode(mode);
        s.set_adsr(0.002, 0.01, 0.8, 0.02);
        s.note_on_ref(0, NoteRef { id: 4, port: 0, channel: 0, key: 60 }, 100);
        s.note_on_ref(0, NoteRef { id: 5, port: 0, channel: 0, key: 62 }, 100);
        let _ = run_blocks(&mut s, 4_800, 64);
        s.note_off_ref(0, NoteRef { id: 5, port: 0, channel: 0, key: 62 });
        let _ = run_blocks(&mut s, 4_800, 64);
        s.note_off_ref(0, id_only_ref(4));
        let _ = run_blocks(&mut s, 9_600, 64);
        assert_eq!(s.active_voices(), 0, "{mode:?}: key 60 was let go by its id but its voice hangs");
    }
}

#[test]
fn resumed_key_plays_its_own_velocity_zone() {
    for mode in [VoiceMode::Mono, VoiceMode::Legato] {
        let tone = |freq: f64, key: u8, vel: (u8, u8)| {
            let sample = samples(SR, vec![sine(SR, freq, 48_000)]);
            SampleZone::new(sample, (key, key), vel, key).with_range(0, 48_000).with_loop(0, 48_000).with_gain(0.5)
        };
        let map = ZoneMap::new(vec![tone(100.0, 60, (1, 63)), tone(300.0, 60, (64, 127)), tone(1000.0, 62, (1, 127))]).unwrap();
        let (mut s, _loader): (Sampler<8>, _) = Sampler::with_loader(48_000.0, map, 4);
        s.allocator_mut().set_mode(mode);
        s.set_adsr(0.002, 0.01, 0.8, 0.02);
        s.note_on(0, 60, 20);
        let _ = run_blocks(&mut s, 4_800, 64);
        s.note_on(0, 62, 120);
        let _ = run_blocks(&mut s, 4_800, 64);
        s.note_off(0, 62);
        let (l, _) = run_blocks(&mut s, 14_400, 64);
        let f = estimate_freq(&l[4_800..], SR);
        assert!(cents(f, 100.0).abs() < 5.0, "{mode:?}: key 60 struck at velocity 20 came back in the loud zone: {f:.2} Hz");
    }
}

#[test]
fn legato_key_still_down_survives_the_pedal_lifting() {
    let map = ZoneMap::new(vec![key_tone_zone(100.0, 60, 0.5), key_tone_zone(1000.0, 62, 0.5)]).unwrap();
    let (mut s, _l): (Sampler<8>, _) = Sampler::with_loader(48_000.0, map, 4);
    s.allocator_mut().set_mode(VoiceMode::Legato);
    s.set_adsr(0.002, 0.01, 0.8, 0.02);
    s.midi(0, [0xB0, 64, 127]);
    s.note_on(0, 60, 100);
    let _ = run_blocks(&mut s, 2_400, 64);
    s.note_off(0, 60);
    let _ = run_blocks(&mut s, 2_400, 64);
    s.note_on(0, 62, 100);
    let _ = run_blocks(&mut s, 2_400, 64);
    s.midi(0, [0xB0, 64, 0]);
    let _ = run_blocks(&mut s, 9_600, 64);
    assert_eq!(s.active_voices(), 1, "key 62 is down, pedal lifted: voice ended");
}
