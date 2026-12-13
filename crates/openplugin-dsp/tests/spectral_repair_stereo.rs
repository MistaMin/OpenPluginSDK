//! The stereo contract of `SpectralRepair`: the Mid/Side noise profile through
//! save, load, `set_profile` and relearning; the edges of `process_stereo`
//! (one channel, unequal buffers, a bypassed side under the link); mixing it
//! with the per-channel calls; and hostile host blocks in every stereo mode.

use openplugin_dsp::{
    Identity, NoiseSource, ProfileError, RepairConfig, RepairParams, SpectralRepair, StereoLink,
    Stft, WhiteNoise,
};

const SR: f32 = 48_000.0;
const FRAME: usize = 1024;

fn white(n: usize, seed: u64, sigma: f32) -> Vec<f32> {
    let mut g = WhiteNoise::new(seed);
    (0..n).map(|_| g.next() * sigma * 3f32.sqrt()).collect()
}

fn tone(n: usize, hz: f64, amplitude: f32) -> Vec<f32> {
    (0..n)
        .map(|i| amplitude * (2.0 * std::f64::consts::PI * hz * i as f64 / SR as f64).sin() as f32)
        .collect()
}

fn power(x: &[f32]) -> f64 {
    x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len().max(1) as f64
}

fn repair(channels: usize) -> SpectralRepair {
    SpectralRepair::new(RepairConfig::new(SR, channels, FRAME)).unwrap()
}

fn stereo(r: &mut SpectralRepair, left: &mut [f32], right: &mut [f32], block: usize) {
    for (a, b) in left.chunks_mut(block).zip(right.chunks_mut(block)) {
        r.process_stereo(a, b);
    }
}

/// A stereo instance that learned, in stereo, noise common to both channels:
/// all of it is in the mid and none in the side.
fn learned_centre() -> SpectralRepair {
    learned_centre_of(2)
}

/// The same with `channels` channels, of which 0 and 1 are the pair.
fn learned_centre_of(channels: usize) -> SpectralRepair {
    let mut r = repair(channels);
    let noise = white(48_000, 7, 0.05);
    let (mut l, mut rr) = (noise.clone(), noise);
    r.start_learning();
    stereo(&mut r, &mut l, &mut rr, 512);
    assert!(r.stop_learning());
    r
}

/// Profile bytes of a stereo instance that learned independent noise per channel.
fn independent_profile() -> Vec<u8> {
    let mut r = repair(2);
    let (mut l, mut rr) = (white(48_000, 51, 0.05), white(48_000, 52, 0.05));
    r.start_learning();
    stereo(&mut r, &mut l, &mut rr, 512);
    assert!(r.stop_learning());
    r.save_profile()
}

fn fnv(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5u32, |h, b| (h ^ *b as u32).wrapping_mul(0x0100_0193))
}

/// Puts the right checksum on changed profile bytes.
fn reseal(bytes: &mut [u8]) {
    let body = bytes.len() - 4;
    let sum = fnv(&bytes[..body]);
    bytes[body..].copy_from_slice(&sum.to_le_bytes());
}

/// The left/right profiles of `r` as version 1 bytes, which hold nothing else.
fn v1_bytes(r: &SpectralRepair) -> Vec<u8> {
    let mut out = b"OPNP".to_vec();
    for v in [1u32, r.frame() as u32, r.hop() as u32, r.channels() as u32] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for ch in 0..r.channels() {
        out.extend_from_slice(&r.profile_frames(ch).to_le_bytes());
        match r.profile(ch) {
            Some(p) => p.iter().for_each(|v| out.extend_from_slice(&v.to_le_bytes())),
            None => out.resize(out.len() + 4 * r.bins(), 0),
        }
    }
    let sum = fnv(&out);
    out.extend_from_slice(&sum.to_le_bytes());
    out
}

/// The mid powers, then the side powers, from the end of version 2 bytes.
fn mid_side(bytes: &[u8], bins: usize) -> Vec<f32> {
    let end = bytes.len() - 4;
    bytes[end - 8 * bins..end]
        .chunks(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

/// A mid tone, a side tone and noise common to both channels through the music
/// preset (Mid/Side), from a reset.
fn music_output(r: &mut SpectralRepair) -> (Vec<f32>, Vec<f32>) {
    let n = 48_000;
    let noise = white(n, 8, 0.05);
    let (mid, side) = (tone(n, 440.0, 0.2), tone(n, 1_300.0, 0.1));
    let mut l: Vec<f32> = (0..n).map(|i| mid[i] + side[i] + noise[i]).collect();
    let mut rr: Vec<f32> = (0..n).map(|i| mid[i] - side[i] + noise[i]).collect();
    r.reset();
    r.set_params(RepairParams::music());
    stereo(r, &mut l, &mut rr, 512);
    (l, rr)
}

#[test]
fn mid_side_profile_survives_save_and_load() {
    let mut a = learned_centre();
    let bytes = a.save_profile();
    assert_eq!(bytes[4], 2, "a stereo profile is version 2");
    let want = music_output(&mut a);

    let mut b = repair(2);
    assert_eq!(b.load_profile(&bytes), Ok(()));
    assert_eq!(b.save_profile(), bytes);
    assert!(music_output(&mut b) == want, "a reloaded profile changed the Mid/Side output");
    // What a plug-in does in every prepare: a new instance, and the bytes of the old one.
    let mut c = repair(2);
    assert_eq!(c.load_profile(&b.save_profile()), Ok(()));
    assert!(music_output(&mut c) == want);

    // Version 1 bytes hold no mid/side powers. They load, the derived powers
    // are the same every time, and here (noise common to both channels) they
    // are not the measured ones.
    let old = v1_bytes(&a);
    let (mut d, mut e) = (repair(2), repair(2));
    assert_eq!(d.load_profile(&old), Ok(()));
    assert_eq!(e.load_profile(&old), Ok(()));
    assert_eq!(d.save_profile(), e.save_profile());
    let derived = music_output(&mut d);
    assert!(music_output(&mut e) == derived);
    assert!(derived != want, "the fixture does not tell measured mid/side powers from derived ones");
    // `set_profile` derives them the same way.
    let mut f = repair(2);
    for ch in 0..2 {
        assert!(f.set_profile(ch, a.profile(ch).unwrap()));
    }
    assert!(music_output(&mut f) == derived);
}

#[test]
fn an_empty_learn_period_keeps_every_profile() {
    let mut a = learned_centre();
    let before = a.save_profile();
    a.start_learning();
    assert!(!a.stop_learning());
    assert_eq!(a.save_profile(), before);
}

#[test]
fn mid_side_powers_are_measured_in_stereo_and_derived_otherwise() {
    // Installed per channel, or loaded from version 1 bytes: (P_L + P_R) / 4 for both.
    let mut a = repair(2);
    let bins = a.bins();
    assert!(a.set_profile(0, &vec![1e-3; bins]));
    assert!(a.set_profile(1, &vec![4e-3; bins]));
    let want = 0.25 * (1e-3f32 + 4e-3f32);
    assert!(mid_side(&a.save_profile(), bins).iter().all(|v| *v == want));
    let mut b = repair(2);
    assert_eq!(b.load_profile(&v1_bytes(&a)), Ok(()));
    assert_eq!(b.save_profile(), a.save_profile());

    // Learned in stereo from noise common to both channels: all of it is mid.
    let mut c = learned_centre();
    let measured = mid_side(&c.save_profile(), bins);
    let sum = |p: &[f32]| p.iter().map(|v| *v as f64).sum::<f64>();
    assert!(sum(&measured[..bins]) > 0.0 && sum(&measured[bins..]) < 1e-9 * sum(&measured[..bins]));

    // A new left profile through the per-channel call: derived again.
    let noise = white(24_000, 9, 0.05);
    let mut out = vec![0.0; noise.len()];
    c.start_learning();
    c.process(0, &noise, &mut out);
    assert!(c.stop_learning());
    let derived = mid_side(&c.save_profile(), bins);
    let (left, right) = (c.profile(0).unwrap(), c.profile(1).unwrap());
    assert!(derived[..bins].iter().zip(left.iter().zip(right)).all(|(m, (l, r))| *m == 0.25 * (l + r)));
    assert_eq!(derived[..bins], derived[bins..]);
}

#[test]
fn a_profile_for_a_further_channel_leaves_the_pair_alone() {
    // Two instances of three channels with the same measured mid and side
    // powers. Derived ones would be equal to each other; these are not.
    let (mut a, mut b) = (learned_centre_of(3), learned_centre_of(3));
    let bins = a.bins();
    let before = b.save_profile();
    let measured = mid_side(&before, bins);
    assert!(measured[..bins] != measured[bins..]);

    // Both reduce the same stream in Mid/Side. Part way, `b` gets a profile
    // for channel 2. The pair must not notice: not in the audio that
    // follows, and not in what it saves.
    for r in [&mut a, &mut b] {
        r.reset();
        r.set_params(RepairParams::music());
    }
    let x = (white(40_000, 81, 0.1), white(40_000, 82, 0.1));
    let (mut al, mut ar) = x.clone();
    let (mut bl, mut br) = x;
    let cut = 20_000;
    stereo(&mut a, &mut al[..cut], &mut ar[..cut], 512);
    stereo(&mut b, &mut bl[..cut], &mut br[..cut], 512);
    assert!(b.set_profile(2, &vec![1e-3; bins]));
    stereo(&mut a, &mut al[cut..], &mut ar[cut..], 512);
    stereo(&mut b, &mut bl[cut..], &mut br[cut..], 512);
    assert!(al == bl && ar == br, "a profile for channel 2 changed the pair's audio");
    let after = b.save_profile();
    let pair = 20 + 2 * (4 + 4 * bins);
    assert_eq!(after[..pair], before[..pair]);
    assert_eq!(mid_side(&after, bins), measured);
    assert_eq!(b.profile(2), Some(&vec![1e-3; bins][..]));

    // Refused powers change nothing, for a channel of the pair as for another.
    for ch in [0, 2] {
        assert!(!b.set_profile(ch, &vec![f32::NAN; bins]));
        assert!(!b.set_profile(ch, &vec![1e-3; bins - 1]));
    }
    assert!(!b.set_profile(3, &vec![1e-3; bins]));
    assert_eq!(b.save_profile(), after);

    // A profile for channel 0 or 1 is the pair's own: mid and side follow it.
    assert!(b.set_profile(1, &vec![4e-3; bins]));
    let derived = mid_side(&b.save_profile(), bins);
    let left = b.profile(0).unwrap();
    assert!(derived[..bins].iter().zip(left).all(|(m, l)| *m == 0.25 * (*l + 4e-3)));
    assert_eq!(derived[..bins], derived[bins..]);
}

#[test]
fn version_2_bytes_are_checked_like_version_1() {
    let bytes = learned_centre().save_profile();
    let mut b = repair(2);
    let mut bad = bytes.clone();
    bad[4] = 3;
    assert_eq!(b.load_profile(&bad), Err(ProfileError::UnsupportedVersion(3)));
    // A side power that is not a number, under a good checksum.
    let mut nan = bytes.clone();
    let at = nan.len() - 8;
    nan[at..at + 4].copy_from_slice(&f32::NAN.to_le_bytes());
    reseal(&mut nan);
    assert_eq!(b.load_profile(&nan), Err(ProfileError::BadValue));
    for cut in (0..bytes.len()).step_by(7) {
        assert!(b.load_profile(&bytes[..cut]).is_err(), "cut at {cut}");
    }
    for i in (0..bytes.len()).step_by(7) {
        let mut flipped = bytes.clone();
        flipped[i] ^= 0x10;
        assert!(b.load_profile(&flipped).is_err(), "flip at {i}");
    }
    assert_eq!(b.profile_frames(0), 0, "a refused load changed the profile");

    // One channel still writes version 1, and has no place for mid and side.
    let mut mono = repair(1);
    assert!(mono.set_profile(0, &vec![1e-3; mono.bins()]));
    let one = mono.save_profile();
    assert_eq!(one[4], 1);
    let mut two = one.clone();
    two[4] = 2;
    reseal(&mut two);
    assert_eq!(mono.load_profile(&two), Err(ProfileError::Mismatch));
    assert_eq!(mono.load_profile(&one), Ok(()));
}

#[test]
fn a_one_channel_instance_keeps_left_and_silences_right() {
    for block in [FRAME, 256, 1] {
        let mut r = repair(1);
        let mut l = vec![0.0f32; 4 * FRAME];
        l[0] = 1.0;
        let mut rr = vec![0.7f32; 4 * FRAME];
        stereo(&mut r, &mut l, &mut rr, block);
        assert!(rr.iter().all(|v| *v == 0.0), "block {block}: right is not silent");
        // The impulse leaves the left at the latency, and nowhere else.
        assert_eq!(r.latency(), FRAME);
        assert!((l[FRAME] - 1.0).abs() < 1e-4, "block {block}: {}", l[FRAME]);
        l[FRAME] = 0.0;
        let rest = l.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(rest < 1e-4, "block {block}: {rest}");
    }
}

#[test]
fn unequal_buffers_leave_no_dry_samples() {
    let mut r = repair(2);
    let (mut l, mut rr) = (vec![0.5f32; 600], vec![0.5f32; 250]);
    r.process_stereo(&mut l, &mut rr);
    // Inside the first frame the delayed output is still silence.
    assert!(l.iter().chain(&rr).all(|v| v.abs() < 1e-6));
    let (mut l, mut rr) = (vec![0.5f32; 100], vec![0.5f32; 900]);
    r.process_stereo(&mut l, &mut rr);
    assert!(rr[100..].iter().all(|v| *v == 0.0));
}

#[test]
fn linked_max_never_reduces_one_side_only() {
    let mut r = repair(2);
    assert!(r.set_profile(0, &vec![1.0; r.bins()]));
    r.set_params(RepairParams { stereo_link: StereoLink::LinkedMax, ..RepairParams::music() });
    let noise = white(24_000, 41, 0.05);
    let (mut l, mut rr) = (noise.clone(), noise.clone());
    stereo(&mut r, &mut l, &mut rr, 512);
    // The right has no profile, so its gain is one, and the link gives the
    // left the same: both are the delayed input.
    assert!(l == rr, "the link reduced one side");
    let lat = r.latency();
    assert!(l[lat..].iter().zip(&noise).all(|(y, x)| (y - x).abs() < 1e-4));
}

#[test]
fn linked_max_applies_one_gain_to_both_channels() {
    // The right is half the left, over profiles learned from different noise:
    // with one gain for both the right output is half the left output.
    let bytes = independent_profile();
    let run = |link: StereoLink| {
        let mut r = repair(2);
        r.load_profile(&bytes).unwrap();
        r.set_params(RepairParams { stereo_link: link, ..RepairParams::music() });
        let mut l = white(48_000, 53, 0.1);
        let mut rr: Vec<f32> = l.iter().map(|v| 0.5 * v).collect();
        stereo(&mut r, &mut l, &mut rr, 512);
        let apart: Vec<f32> = l.iter().zip(&rr).map(|(a, b)| 0.5 * a - b).collect();
        10.0 * (power(&apart).max(1e-30) / power(&rr).max(1e-30)).log10()
    };
    let linked = run(StereoLink::LinkedMax);
    let independent = run(StereoLink::Independent);
    println!("right against half the left: linked {linked:.1} dB, independent {independent:.1} dB");
    assert!(linked < -100.0, "the link's gains differ between the channels: {linked:.1} dB");
    assert!(independent > -20.0, "the fixture does not tell the link from none: {independent:.1} dB");
}

#[test]
fn stereo_without_a_profile_is_the_identity_path() {
    let x = (white(9_000, 81, 0.2), white(9_000, 82, 0.2));
    let mut plain = Stft::new(2, SpectralRepair::stft_config(FRAME, FRAME / 4)).unwrap();
    let (mut want_l, mut want_r) = x.clone();
    plain.process_in_place(0, &mut want_l, &mut Identity);
    plain.process_in_place(1, &mut want_r, &mut Identity);
    for link in [StereoLink::Independent, StereoLink::LinkedMax, StereoLink::MidSide] {
        let mut r = repair(2);
        r.set_params(RepairParams { stereo_link: link, ..RepairParams::music() });
        let (mut l, mut rr) = x.clone();
        stereo(&mut r, &mut l, &mut rr, 100);
        let worst = l
            .iter()
            .zip(&want_l)
            .chain(rr.iter().zip(&want_r))
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        if link == StereoLink::MidSide {
            // Encoding to mid and side and back rounds.
            assert!(worst < 1e-6, "{link:?}: {worst}");
        } else {
            assert!(worst == 0.0, "{link:?}: {worst}");
        }
    }
}

#[test]
fn reset_after_stereo_processing_starts_over() {
    let mut r = learned_centre();
    let first = music_output(&mut r);
    assert!(music_output(&mut r) == first);
    for source in [NoiseSource::Learned, NoiseSource::Tracked] {
        for link in [StereoLink::LinkedMax, StereoLink::MidSide] {
            let p = RepairParams { noise_source: source, stereo_link: link, ..RepairParams::music() };
            let mut run = || {
                r.reset();
                r.set_params(p);
                let (mut l, mut rr) = (white(30_000, 91, 0.1), white(30_000, 92, 0.1));
                stereo(&mut r, &mut l, &mut rr, 333);
                (l, rr)
            };
            let first = run();
            assert!(run() == first, "{source:?} {link:?}");
        }
    }
}

#[test]
fn per_channel_calls_before_and_between_stereo_calls_keep_the_audio() {
    // No profile: the identity path shows the transform alone. Part of a hop
    // on either channel must not stop the pair's frames.
    for ch in 0..2 {
        let mut r = repair(2);
        let mut before = vec![0.0f32; 100];
        r.process_in_place(ch, &mut before);
        let x = tone(24_000, 1_000.0, 0.3);
        let (mut l, mut rr) = (x.clone(), x.clone());
        stereo(&mut r, &mut l, &mut rr, 256);
        let lat = r.latency();
        for y in [&l, &rr] {
            assert!(
                y[3 * lat..].iter().zip(&x[2 * lat..]).all(|(a, b)| (a - b).abs() < 1e-4),
                "part of a hop on channel {ch}"
            );
        }
    }
    // Switching both ways under every link, reducing: the frames keep coming.
    let bytes = independent_profile();
    for link in [StereoLink::Independent, StereoLink::LinkedMax, StereoLink::MidSide] {
        let mut r = repair(2);
        r.load_profile(&bytes).unwrap();
        r.set_params(RepairParams { stereo_link: link, ..RepairParams::music() });
        let x = white(40_000, 61, 0.1);
        let mut at = 0;
        let mut last = (Vec::new(), Vec::new());
        for round in 0..12 {
            let (mut l, mut rr) = (x[at..at + 3_000].to_vec(), x[at..at + 3_000].to_vec());
            at += 3_000;
            stereo(&mut r, &mut l, &mut rr, 333);
            let mut alone = x[at..at + 41 + round].to_vec();
            at += 41 + round;
            r.process_in_place(round % 2, &mut alone);
            assert!(l.iter().chain(&rr).chain(&alone).all(|v| v.is_finite()), "{link:?}");
            last = (l, rr);
        }
        // The reduction is at most 18 dB, and a short hop only adds overlap.
        let p_in = power(&x);
        for y in [&last.0, &last.1] {
            let p = power(y);
            assert!(p > 0.01 * p_in && p < 8.0 * p_in, "{link:?}: {p:e} against {p_in:e}");
        }
    }
}

#[test]
fn stereo_modes_take_hostile_blocks_and_input() {
    let bytes = independent_profile();
    let n = 20_000;
    let mut xl: Vec<f32> = white(n, 71, 0.1).iter().zip(tone(n, 440.0, 0.2)).map(|(a, b)| a + b).collect();
    let mut xr = white(n, 72, 0.1);
    for i in (0..n).step_by(997) {
        xl[i] = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e30, 0.0][i % 5];
        xr[n - 1 - i] = [f32::NEG_INFINITY, 0.0, f32::NAN, -1e30, f32::INFINITY][i % 5];
    }
    for link in [StereoLink::Independent, StereoLink::LinkedMax, StereoLink::MidSide] {
        for source in [NoiseSource::Learned, NoiseSource::Tracked] {
            let p = RepairParams { stereo_link: link, noise_source: source, ..RepairParams::music() };
            let run = |block: usize| {
                let mut r = repair(2);
                r.load_profile(&bytes).unwrap();
                r.set_params(p);
                let (mut l, mut rr) = (xl.clone(), xr.clone());
                stereo(&mut r, &mut l, &mut rr, block);
                (l, rr)
            };
            let whole = run(n);
            assert!(whole.0.iter().chain(&whole.1).all(|v| v.is_finite()), "{link:?} {source:?}");
            // The host's block size is no part of the result.
            for block in [1, 37, 4096] {
                assert!(run(block) == whole, "{link:?} {source:?}: block {block} changed the output");
            }
        }
    }
    // Changing the link mid-stream, the Mid/Side domain included.
    let mut r = repair(2);
    r.load_profile(&bytes).unwrap();
    let (mut l, mut rr) = (xl.clone(), xr.clone());
    for (i, (a, b)) in l.chunks_mut(700).zip(rr.chunks_mut(700)).enumerate() {
        let link = [StereoLink::Independent, StereoLink::MidSide, StereoLink::LinkedMax][i % 3];
        r.set_params(RepairParams { stereo_link: link, ..RepairParams::music() });
        r.process_stereo(a, b);
    }
    assert!(l.iter().chain(&rr).all(|v| v.is_finite()));
}
