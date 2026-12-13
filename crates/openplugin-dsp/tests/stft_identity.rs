//! Identity resynthesis: no processing reproduces the input delayed by `latency()`.

use openplugin_dsp::{Complex, Identity, Stft, StftConfig, WindowKind};

fn noise(n: usize) -> Vec<f32> {
    let mut s = 0x1234_5678u32;
    (0..n)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            (s as f32 / u32::MAX as f32) * 1.8 - 0.9
        })
        .collect()
}

fn run(cfg: StftConfig, block: usize, input: &[f32]) -> (Stft, Vec<f32>) {
    let mut stft = Stft::new(1, cfg).unwrap();
    let mut out = vec![0.0; input.len()];
    let mut i = 0;
    let mut k = 0usize;
    while i < input.len() {
        // Vary the block around its nominal size so call boundaries shift.
        let len = if block > 1 { (block - (k % 3)).max(1) } else { 1 }.min(input.len() - i);
        let (a, b) = (&input[i..i + len], &mut out[i..i + len]);
        stft.process(0, a, b, &mut Identity);
        i += len;
        k += 1;
    }
    (stft, out)
}

#[test]
fn identity_is_a_pure_delay_for_several_pairs_and_blocks() {
    use WindowKind::*;
    let input = noise(20_000);
    // (frame, hop, analysis, synthesis)
    let pairs = [
        (256, 64, Hann, Rectangular),
        (256, 128, Hann, Rectangular),
        (1024, 256, Hann, Rectangular),
        (512, 256, Hamming, Rectangular),
        (1024, 256, BlackmanHarris, Rectangular),
        (512, 128, SqrtHann, SqrtHann),
        (1024, 512, SqrtHann, SqrtHann),
        (2048, 512, Hann, Hann), // WOLA: hann^2 at 75 % overlap
        (512, 1, Hann, Rectangular),
    ];
    let mut worst = 0.0f32;
    for (frame, hop, analysis, synthesis) in pairs {
        let cfg = StftConfig { frame, hop, analysis, synthesis };
        for block in [1, 7, 64, 512] {
            let (stft, out) = run(cfg, block, &input);
            assert!(stft.ola_error().is_cola(1e-5), "{cfg:?}: {:?}", stft.ola_error());
            let lat = stft.latency();
            assert_eq!(lat, frame);
            // Silence in, so only FFT rounding (about 1e-9) may appear.
            for v in out.iter().take(lat) {
                assert!(v.abs() < 1e-6, "{cfg:?} block {block}: output before latency");
            }
            for t in lat..input.len() {
                let e = (out[t] - input[t - lat]).abs();
                worst = worst.max(e);
                assert!(e < 2e-5, "{cfg:?} block {block} t {t}: err {e}");
            }
        }
    }
    println!("worst identity error {worst:e}");
}

#[test]
fn a_bad_pair_is_not_an_identity_and_says_so() {
    let cfg = StftConfig {
        frame: 256,
        hop: 192,
        analysis: WindowKind::Hann,
        synthesis: WindowKind::Rectangular,
    };
    let input = vec![1.0f32; 4000];
    let (stft, out) = run(cfg, 64, &input);
    assert!(stft.ola_error().ripple > 0.5);
    let tail = &out[1000..];
    let (lo, hi) = tail.iter().fold((f32::MAX, f32::MIN), |(l, h), &v| (l.min(v), h.max(v)));
    assert!(hi - lo > 0.3, "expected modulation, got {lo}..{hi}");
}

#[test]
fn processing_in_the_spectrum_filters() {
    // Zero every bin above a quarter of Nyquist: a tone above is removed, a tone below passes.
    let (frame, sr) = (1024usize, 48_000.0f32);
    let mut stft = Stft::new(1, StftConfig::hann(frame)).unwrap();
    let cutoff = frame / 8;
    let mut lowpass = |_: usize, bins: &mut [Complex<f32>]| {
        for b in &mut bins[cutoff..] {
            *b = Complex::new(0.0, 0.0);
        }
    };
    let tone = |f: f32, n: usize| -> Vec<f32> {
        (0..n).map(|i| (std::f64::consts::TAU * f as f64 * i as f64 / sr as f64).sin() as f32).collect()
    };
    let rms = |v: &[f32]| (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt();
    let mut low = tone(1500.0, 16_384);
    stft.process_in_place(0, &mut low, &mut lowpass);
    stft.reset();
    let mut high = tone(9000.0, 16_384);
    stft.process_in_place(0, &mut high, &mut lowpass);
    assert!((rms(&low[4096..]) - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.01, "{}", rms(&low[4096..]));
    assert!(rms(&high[4096..]) < 1e-3, "{}", rms(&high[4096..]));
}

#[test]
fn channels_are_independent() {
    let input = noise(5000);
    let mut stft = Stft::new(2, StftConfig::hann(256)).unwrap();
    let mut a = input.clone();
    let mut b = vec![0.0; 5000];
    stft.process_in_place(0, &mut a, &mut Identity);
    stft.process_in_place(1, &mut b, &mut Identity);
    assert!(b.iter().all(|&v| v == 0.0));
    assert!((a[300] - input[300 - 256]).abs() < 2e-5);
}

/// The identity through `process_stereo`, in host blocks of `block`.
fn run_stereo(stft: &mut Stft, block: usize, left: &mut [f32], right: &mut [f32]) {
    let mut identity = |_: &mut [Complex<f32>], _: &mut [Complex<f32>]| {};
    for (l, r) in left.chunks_mut(block).zip(right.chunks_mut(block)) {
        stft.process_stereo(l, r, &mut identity);
    }
}

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|v| (*v as f64).powi(2)).sum()
}

#[test]
fn stereo_identity_is_the_per_channel_path_bit_for_bit() {
    let left = noise(9_000);
    let right = noise(9_100)[100..].to_vec();
    let cfg = StftConfig {
        frame: 512,
        hop: 128,
        analysis: WindowKind::SqrtHann,
        synthesis: WindowKind::SqrtHann,
    };
    let mut per_channel = Stft::new(2, cfg).unwrap();
    let (mut want_l, mut want_r) = (left.clone(), right.clone());
    per_channel.process_in_place(0, &mut want_l, &mut Identity);
    per_channel.process_in_place(1, &mut want_r, &mut Identity);
    let same = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits());
    for block in [1, 7, 64, 500, 4096] {
        let mut stft = Stft::new(2, cfg).unwrap();
        let (mut l, mut r) = (left.clone(), right.clone());
        run_stereo(&mut stft, block, &mut l, &mut r);
        assert!(same(&l, &want_l) && same(&r, &want_r), "block {block}");
        // Both channels are the input delayed by the frame, after silence.
        let lat = stft.latency();
        assert_eq!(lat, 512);
        for (out, input) in [(&l, &left), (&r, &right)] {
            assert!(out[..lat].iter().all(|v| v.abs() < 1e-6), "block {block}");
            let worst = out[lat..].iter().zip(input.iter()).map(|(y, x)| (y - x).abs()).fold(0.0, f32::max);
            assert!(worst < 2e-5, "block {block}: {worst}");
        }
        // After a reset the same input gives the same output.
        stft.reset();
        let (mut l2, mut r2) = (left.clone(), right.clone());
        run_stereo(&mut stft, block, &mut l2, &mut r2);
        assert!(same(&l2, &l) && same(&r2, &r), "reset, block {block}");
    }
}

#[test]
fn mixing_per_channel_and_stereo_calls_keeps_the_frames_coming() {
    let cfg = StftConfig::hann(256);
    let lat = 256;
    let close = |out: &[f32], input: &[f32]| out.iter().zip(input).all(|(y, x)| (y - x).abs() < 1e-4);

    // Part of a hop on either channel first, then the pair.
    for ch in 0..2 {
        let mut stft = Stft::new(2, cfg).unwrap();
        let mut before = noise(100);
        stft.process_in_place(ch, &mut before, &mut Identity);
        let input = noise(4_000);
        let (mut l, mut r) = (input.clone(), input.clone());
        run_stereo(&mut stft, 37, &mut l, &mut r);
        for out in [&l, &r] {
            assert!(out.iter().all(|v| v.is_finite()));
            assert!(close(&out[3 * lat..], &input[2 * lat..]), "part of a hop on channel {ch}");
        }
    }

    // Switching back and forth, in blocks that are no multiple of the hop.
    // Each channel's stream is everything it was fed, through either call.
    let mut stft = Stft::new(2, cfg).unwrap();
    let mut source = noise(40_000).into_iter();
    let mut take = |len: usize| -> Vec<f32> { source.by_ref().take(len).collect() };
    let mut fed = [Vec::new(), Vec::new()];
    let mut got = [Vec::new(), Vec::new()];
    for round in 0..20 {
        let (mut l, mut r) = (take(300), take(300));
        fed[0].extend_from_slice(&l);
        fed[1].extend_from_slice(&r);
        run_stereo(&mut stft, 300, &mut l, &mut r);
        got[0].extend_from_slice(&l);
        got[1].extend_from_slice(&r);
        let ch = round % 2;
        let mut alone = take(37 + round);
        fed[ch].extend_from_slice(&alone);
        stft.process_in_place(ch, &mut alone, &mut Identity);
        got[ch].extend_from_slice(&alone);
    }
    let (mut l, mut r) = (take(2_000), take(2_000));
    fed[0].extend_from_slice(&l);
    fed[1].extend_from_slice(&r);
    run_stereo(&mut stft, 64, &mut l, &mut r);
    got[0].extend_from_slice(&l);
    got[1].extend_from_slice(&r);
    for (out, input) in got.iter().zip(&fed) {
        // Never silent and never wild while the calls alternate: a short hop
        // only adds overlap.
        assert!(out.iter().all(|v| v.is_finite() && v.abs() < 4.0));
        let len = out.len();
        assert!(energy(&out[lat..]) > 0.9 * energy(&input[..len - lat]));
        // The latency never moved, and once the pair hops together again the
        // output is the delayed input.
        assert!(close(&out[len - 1_000..], &input[len - 1_000 - lat..]));
    }
}

#[test]
fn stereo_edges_are_silent_not_dry() {
    let mut identity = |_: &mut [Complex<f32>], _: &mut [Complex<f32>]| {};
    // No pair of channels: silence, as `tick` gives for a channel that is missing.
    let mut mono = Stft::new(1, StftConfig::hann(256)).unwrap();
    let (mut l, mut r) = (vec![0.5f32; 300], vec![0.5f32; 300]);
    mono.process_stereo(&mut l, &mut r, &mut identity);
    assert!(l.iter().chain(&r).all(|v| *v == 0.0));
    // Unequal buffers: the common part is processed, the rest is silenced.
    let mut stft = Stft::new(2, StftConfig::hann(256)).unwrap();
    let (mut l, mut r) = (vec![0.5f32; 700], vec![0.5f32; 400]);
    stft.process_stereo(&mut l, &mut r, &mut identity);
    assert!(l[400..].iter().all(|v| *v == 0.0));
    assert!(l[..256].iter().chain(&r[..256]).all(|v| v.abs() < 1e-6));
    assert!((l[399] - 0.5).abs() < 1e-4 && (r[399] - 0.5).abs() < 1e-4, "{} {}", l[399], r[399]);
}
