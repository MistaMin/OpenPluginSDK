//! Shell ABI 15, `op_shell_ara_resample`: what the ARA shells play of a source
//! at another sample rate than the instance (`docs/ARA.md`).

use openplugin_targets::shell::{ara_resample, ara_resample_raw, ara_resampled_len};

fn sine(hz: f64, rate: f64, frames: usize) -> Vec<f32> {
    (0..frames).map(|i| (0.5 * (std::f64::consts::TAU * hz * i as f64 / rate).sin()) as f32).collect()
}

fn resampled(input: &[f32], from: f64, to: f64) -> Vec<f32> {
    let mut out = vec![0.0; ara_resampled_len(input.len() as u64, from, to) as usize];
    assert_eq!(ara_resample(input, from, to, &mut out), out.len());
    out
}

/// Largest difference from the same tone at the new rate, away from the two ends.
fn off_tone(out: &[f32], hz: f64, rate: f64) -> f64 {
    let want = sine(hz, rate, out.len());
    out.iter().zip(&want).skip(200).take(out.len() - 400).map(|(a, b)| f64::from((a - b).abs())).fold(0.0, f64::max)
}

#[test]
fn up_keeps_pitch_level_and_length() {
    let out = resampled(&sine(1000.0, 44_100.0, 44_100), 44_100.0, 48_000.0);
    assert_eq!(out.len(), 48_000);
    assert!(off_tone(&out, 1000.0, 48_000.0) < 1e-4, "{}", off_tone(&out, 1000.0, 48_000.0));
    // The last fraction of a sample is kept: 3 samples at 44.1 kHz are 3.27 at 48 kHz.
    assert_eq!(ara_resampled_len(3, 44_100.0, 48_000.0), 4);
}

#[test]
fn down_removes_what_would_fold() {
    let out = resampled(&sine(1000.0, 96_000.0, 96_000), 96_000.0, 44_100.0);
    assert_eq!(out.len(), 44_100);
    assert!(off_tone(&out, 1000.0, 44_100.0) < 1e-4);
    // 30 kHz is above the new Nyquist and would fold to 14.1 kHz.
    let out = resampled(&sine(30_000.0, 96_000.0, 96_000), 96_000.0, 44_100.0);
    let peak = out[200..out.len() - 200].iter().fold(0.0f32, |m, x| m.max(x.abs()));
    assert!(peak < 0.5e-4, "{peak}");
}

#[test]
fn an_impulse_stays_where_it_is() {
    let mut input = vec![0.0f32; 44_100];
    input[22_050] = 1.0; // 0.5 s
    let out = resampled(&input, 44_100.0, 48_000.0);
    let at = out.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
    assert_eq!(at, 24_000);
}

#[test]
fn refuses_what_it_cannot_do() {
    let input = [0.25f32; 64];
    let mut out = [7.0f32; 64];
    for (from, to) in [
        (0.0, 48_000.0),
        (48_000.0, 0.0),
        (-1.0, 48_000.0),
        (f64::NAN, 48_000.0),
        (48_000.0, f64::INFINITY),
        (384_000.0, 22_050.0),
        (1000.0, 96_000.0),
    ] {
        assert_eq!(ara_resampled_len(64, from, to), 0, "{from} {to}");
        assert_eq!(ara_resample(&input, from, to, &mut out), 0, "{from} {to}");
    }
    assert_eq!(out, [7.0; 64]);
    assert_eq!(ara_resampled_len(0, 44_100.0, 48_000.0), 0);
    assert_eq!(ara_resample(&[], 44_100.0, 48_000.0, &mut out), 0);
    // The limits themselves are taken.
    assert_eq!(ara_resampled_len(64, 16.0, 1.0), 4);
    assert_eq!(ara_resampled_len(1, 1.0, 64.0), 64);
}

#[test]
fn the_c_call_asks_the_length_and_respects_the_room() {
    let input = sine(1000.0, 44_100.0, 4410);
    let whole = resampled(&input, 44_100.0, 48_000.0);
    unsafe {
        assert_eq!(ara_resample_raw(input.as_ptr(), 4410, 44_100.0, 48_000.0, std::ptr::null_mut(), 0), 4800);
        let mut out = vec![9.0f32; 4800];
        assert_eq!(ara_resample_raw(input.as_ptr(), 4410, 44_100.0, 48_000.0, out.as_mut_ptr(), 4800), 4800);
        assert_eq!(out, whole);
        let mut short = vec![9.0f32; 100];
        assert_eq!(ara_resample_raw(input.as_ptr(), 4410, 44_100.0, 48_000.0, short.as_mut_ptr(), 50), 50);
        assert_eq!(short[..50], whole[..50]);
        assert!(short[50..].iter().all(|&x| x == 9.0));
        assert_eq!(ara_resample_raw(std::ptr::null(), 4410, 44_100.0, 48_000.0, out.as_mut_ptr(), 4800), 0);
        assert_eq!(ara_resample_raw(input.as_ptr(), 4410, 44_100.0, 0.0, out.as_mut_ptr(), 4800), 0);
    }
}

/// How long the host waits: printed, and bounded loosely so a debug build passes.
#[test]
fn ten_seconds_take_well_under_ten() {
    let input = sine(1000.0, 44_100.0, 441_000);
    let start = std::time::Instant::now();
    let out = resampled(&input, 44_100.0, 48_000.0);
    let took = start.elapsed();
    println!("10 s mono 44.1 -> 48 kHz: {took:?} for {} samples", out.len());
    assert!(took.as_secs() < 10);
}

/// The length is the kernel's own count: every `i` with `i * from / to < frames`.
/// `ceil(frames * to / from)` alone is one too many where the division rounds up.
#[test]
fn the_length_is_what_the_kernel_writes() {
    // Seen in a host: 21 * 5507 samples at 44056 Hz for 48 kHz are 126000, not 126001.
    assert_eq!(ara_resampled_len(115_647, 44_056.0, 48_000.0), 126_000);
    assert_eq!(resampled(&vec![0.25; 115_647], 44_056.0, 48_000.0).len(), 126_000);
    for (from, step) in [(44_056.0, 5507u64), (47_952.0, 999), (48_048.0, 1001), (44_100.0, 147)] {
        let ratio = from / 48_000.0;
        // Around every length that gives a whole number of samples, and all the short ones.
        let lengths = (1..=400u64).flat_map(|m| [m * step - 1, m * step, m * step + 1]).chain(1..=3000);
        for frames in lengths {
            let len = ara_resampled_len(frames, from, 48_000.0);
            assert!(len >= 1 && (len - 1) as f64 * ratio < frames as f64 && len as f64 * ratio >= frames as f64, "{from} Hz, {frames} samples: {len}");
        }
        for m in 1..=6 {
            let input = vec![0.25f32; (m * step) as usize];
            resampled(&input, from, 48_000.0); // asserts the kernel wrote that many
        }
    }
}

/// Above 2^40 samples the count would not be exact in an `f64` (and from 2^51 on
/// the correction would never end): refused, at once.
#[test]
fn refuses_a_length_no_memory_holds() {
    const BOUND: u64 = 1 << 40;
    assert_eq!(ara_resampled_len(BOUND, 48_000.0, 48_000.0), BOUND);
    assert_eq!(ara_resampled_len(BOUND, 1.0, 64.0), BOUND * 64);
    assert_eq!(ara_resampled_len(BOUND, 44_100.0, 48_000.0), 1_196_747_349_961);
    for frames in [BOUND + 1, 1 << 48, 2_251_799_813_701_086, u64::MAX] {
        for (from, to) in [(44_100.0, 48_000.0), (48_000.0, 44_100.0), (1.0, 64.0), (16.0, 1.0)] {
            assert_eq!(ara_resampled_len(frames, from, to), 0, "{frames} {from} {to}");
            assert_eq!(unsafe { ara_resample_raw(std::ptr::null(), frames, from, to, std::ptr::null_mut(), 0) }, 0);
        }
    }
}
