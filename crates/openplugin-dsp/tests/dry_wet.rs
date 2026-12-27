use openplugin_dsp::{DryWet, SoftBypass};

fn noise(seed: u64, len: usize) -> Vec<f32> {
    let mut state = seed;
    (0..len)
        .map(|_| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let bits = (state >> 40) as u32;
            (bits as f32 / (1u32 << 24) as f32) * 2.0 - 1.0
        })
        .collect()
}

#[test]
fn mix_one_is_the_wet_signal_bit_for_bit_with_noise_dry() {
    let frames = 512;
    let mut dry = noise(1, frames);
    let wet_in = noise(2, frames);
    dry[17] = f32::NAN;
    dry[300] = f32::INFINITY;
    let mut wet = wet_in.clone();
    let mut dw = DryWet::prepare(1, 64, 48_000.0);
    dw.set_latency(37);
    dw.set_mix(1.0);
    dw.snap();
    dw.mix(&[&dry], &mut [&mut wet]);
    for (i, (out, expected)) in wet.iter().zip(&wet_in).enumerate() {
        assert_eq!(out.to_bits(), expected.to_bits(), "frame {i}");
    }
}

#[test]
fn mix_zero_is_the_delayed_dry_signal_bit_for_bit() {
    let latency = 37;
    let frames = 256;
    let dry = noise(3, frames);
    let mut wet = noise(4, frames);
    let mut dw = DryWet::prepare(1, 64, 48_000.0);
    dw.set_latency(latency);
    dw.set_mix(0.0);
    dw.snap();
    dw.mix(&[&dry], &mut [&mut wet]);
    for (i, out) in wet.iter().enumerate() {
        let expected = if i >= latency { dry[i - latency] } else { 0.0 };
        assert_eq!(out.to_bits(), expected.to_bits(), "frame {i}");
    }
}

#[test]
fn delayed_wet_comes_out_equal_at_mix_0_0_5_and_1() {
    let latency = 37;
    let frames = 512;
    let dry = noise(5, frames);
    let wet_signal: Vec<f32> = (0..frames).map(|i| if i >= latency { dry[i - latency] } else { 0.0 }).collect();
    for mix in [0.0f32, 0.5, 1.0] {
        let mut dw = DryWet::prepare(1, 64, 48_000.0);
        dw.set_latency(latency);
        dw.set_mix(mix);
        dw.snap();
        let mut wet = wet_signal.clone();
        dw.mix(&[&dry], &mut [&mut wet]);
        for (i, &out) in wet.iter().enumerate() {
            let expected = wet_signal[i];
            if mix == 0.5 {
                assert!(out == expected || (out - expected).abs() <= f32::EPSILON * expected.abs(), "mix {mix} frame {i}: {out} vs {expected}");
            } else {
                assert_eq!(out.to_bits(), expected.to_bits(), "mix {mix} frame {i}");
            }
        }
    }
}

#[test]
fn mix_step_glides_no_faster_than_ten_ms() {
    let sample_rate = 48_000.0;
    let frames = 1024;
    let dry = [0.25f32; 1024];
    let wet_signal = [0.75f32; 1024];
    let mut dw = DryWet::prepare(1, 0, sample_rate);
    dw.set_latency(0);
    dw.set_mix(0.0);
    dw.snap();
    dw.set_mix(1.0);
    let mut wet = wet_signal;
    dw.mix(&[&dry], &mut [&mut wet]);
    let allowed = (0.75f32 - 0.25).abs() / (sample_rate * 0.01) + 1e-6;
    let mut previous = 0.25f32;
    let mut max_step = 0.0f32;
    for (i, &out) in wet.iter().enumerate() {
        let step = (out - previous).abs();
        max_step = max_step.max(step);
        assert!(step <= allowed, "frame {i}: step {step} > {allowed}");
        assert!((0.25..=0.75).contains(&out), "frame {i}: {out}");
        previous = out;
    }
    assert!(max_step > 0.0, "the mix did not move");
    assert_eq!(wet[frames - 1], 0.75, "the glide must finish");
}

#[test]
fn non_finite_mix_is_ignored_and_finite_mix_is_clamped() {
    let mut dw = DryWet::prepare(1, 0, 48_000.0);
    dw.set_mix(0.25);
    dw.snap();
    assert_eq!(dw.mix_value(), 0.25);
    dw.set_mix(f32::NAN);
    dw.set_mix(f32::INFINITY);
    dw.set_mix(f32::NEG_INFINITY);
    dw.snap();
    assert_eq!(dw.mix_value(), 0.25);
    dw.set_mix(2.0);
    dw.snap();
    assert_eq!(dw.mix_value(), 1.0);
    dw.set_mix(-2.0);
    dw.snap();
    assert_eq!(dw.mix_value(), 0.0);
}

#[test]
fn non_finite_wet_is_silence_like_soft_bypass() {
    let dry = [0.0f32; 4];
    let mut dw = DryWet::prepare(1, 4, 48_000.0);
    dw.set_latency(0);
    dw.set_mix(1.0);
    dw.snap();
    let mut wet = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.5];
    dw.mix(&[&dry], &mut [&mut wet]);
    assert_eq!(wet, [0.0, 0.0, 0.0, 0.5]);

    let mut bypass = SoftBypass::prepare(1, 4, 48_000.0);
    bypass.set_latency(0);
    let mut wet2 = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.5];
    bypass.mix(&[&dry], &mut [&mut wet2]);
    assert_eq!(wet2, wet);
}

#[test]
fn output_does_not_depend_on_block_size() {
    let frames = 700;
    let dry_left = noise(6, frames);
    let dry_right = noise(7, frames);
    let wet_left = noise(8, frames);
    let wet_right = noise(9, frames);
    let mut reference: Option<Vec<f32>> = None;
    for block in [1usize, 7, 64, 512] {
        let mut dw = DryWet::prepare(2, 64, 48_000.0);
        dw.set_latency(37);
        dw.set_mix(0.0);
        dw.snap();
        dw.set_mix(0.8);
        let mut left = wet_left.clone();
        let mut right = wet_right.clone();
        let mut offset = 0;
        while offset < frames {
            let len = block.min(frames - offset);
            let dry = [&dry_left[offset..offset + len], &dry_right[offset..offset + len]];
            let mut wet = [&mut left[offset..offset + len], &mut right[offset..offset + len]];
            dw.mix(&dry, &mut wet);
            offset += len;
        }
        let mut out = left;
        out.extend_from_slice(&right);
        match &reference {
            None => reference = Some(out),
            Some(reference) => {
                for (i, (a, b)) in out.iter().zip(reference).enumerate() {
                    assert_eq!(a.to_bits(), b.to_bits(), "block {block} sample {i}");
                }
            }
        }
    }
}
