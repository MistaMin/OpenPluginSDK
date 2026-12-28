include!("../src/ambi_dirs.rs");
include!("../src/ambi_math.rs");

use std::f64::consts::PI;

use openplugin_binaural::{Binaural, Error, Head};
use openplugin_core::layout::{SpeakerLayout, SURROUND_FC};
use openplugin_dsp::KWeighting;

const RATE: f32 = 48_000.0;
const KU100: &[u8] = include_bytes!("../data/ku100.bin");
const KEMAR: &[u8] = include_bytes!("../data/kemar.bin");
const KU100_HOA: &[u8] = include_bytes!("../data/ku100_hoa.bin");
const KEMAR_HOA: &[u8] = include_bytes!("../data/kemar_hoa.bin");
const HEADS: [Head; 2] = [Head::Ku100, Head::Kemar];
const HEADER: usize = 8;

fn bytes_for(head: Head) -> &'static [u8] {
    if head == Head::Ku100 { KU100_HOA } else { KEMAR_HOA }
}

fn hoa_taps(bytes: &[u8]) -> usize {
    assert_eq!(&bytes[..4], b"OPA1");
    let taps = usize::from(u16::from_le_bytes([bytes[4], bytes[5]]));
    let refs = usize::from(u16::from_le_bytes([bytes[6], bytes[7]]));
    assert_eq!(refs, REF_COUNT);
    assert_eq!(taps, 255);
    taps
}

fn section_offset(taps: usize, order: u8) -> usize {
    let mut off = HEADER;
    for o in 1..order {
        off += 4 + (usize::from(o) + 1).pow(2) * 2 * taps * 2;
    }
    off
}

fn ref_offset(taps: usize) -> usize {
    section_offset(taps, 8)
}

fn stored_filter(bytes: &[u8], order: u8, ch: usize, ear: usize) -> Vec<f32> {
    let taps = hoa_taps(bytes);
    let sec = section_offset(taps, order);
    let scale = f32::from_le_bytes(bytes[sec..sec + 4].try_into().unwrap());
    (0..taps)
        .map(|k| {
            let off = sec + 4 + ((ch * 2 + ear) * taps + k) * 2;
            f32::from(i16::from_le_bytes([bytes[off], bytes[off + 1]])) * scale
        })
        .collect()
}

fn stored_ref(bytes: &[u8], r: usize, ear: usize) -> Vec<f64> {
    let taps = hoa_taps(bytes);
    let base = ref_offset(taps) + (r * 2 + ear) * taps * 4;
    (0..taps)
        .map(|k| {
            let off = base + k * 4;
            f64::from(f32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()))
        })
        .collect()
}

fn noise_f32(frames: usize, mut state: u64) -> Vec<f32> {
    (0..frames)
        .map(|_| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (((state >> 40) as f32) / (1u64 << 24) as f32 * 2.0 - 1.0) * 0.25
        })
        .collect()
}

fn k_energy(signal: &[f32], skip: usize, sr: f32) -> f64 {
    let mut k = KWeighting::new(sr);
    let mut energy = 0.0;
    for (i, &s) in signal.iter().enumerate() {
        let y = k.process(s);
        if i >= skip {
            energy += y * y;
        }
    }
    energy
}

fn fir_lowpass(fc_hz: f64, sr: f64, n_taps: usize) -> Vec<f64> {
    let m = (n_taps - 1) as f64 * 0.5;
    let mut h: Vec<f64> = (0..n_taps)
        .map(|i| {
            let x = i as f64 - m;
            let sinc = if x.abs() < 1e-12 { 2.0 * fc_hz / sr } else { (2.0 * PI * fc_hz * x / sr).sin() / (PI * x) };
            let w = 0.54 - 0.46 * (2.0 * PI * i as f64 / (n_taps - 1) as f64).cos();
            sinc * w
        })
        .collect();
    let sum: f64 = h.iter().sum();
    for v in &mut h {
        *v /= sum;
    }
    h
}

/// Causal convolution `out[i] = sum_k h[k] x[i - k]` of length `x.len()`.
fn causal_fir(x: &[f64], h: &[f64]) -> Vec<f64> {
    (0..x.len())
        .map(|i| {
            let n = (i + 1).min(h.len());
            (0..n).map(|k| h[k] * x[i - k]).sum()
        })
        .collect()
}

fn energy64(v: &[f64], range: std::ops::Range<usize>) -> f64 {
    v[range].iter().map(|&s| s * s).sum()
}

/// Positive means left leads (matches `tests/localisation.rs`).
fn lag(left: &[f64], right: &[f64]) -> i32 {
    let max_lag = 80i32;
    let mut best = (-1.0f64, 0i32);
    for d in -max_lag..=max_lag {
        let mut sum = 0.0f64;
        for (n, &l) in left.iter().enumerate() {
            let j = n as i32 + d;
            if j >= 0 && (j as usize) < right.len() {
                sum += l * right[j as usize];
            }
        }
        if sum > best.0 {
            best = (sum, d);
        }
    }
    best.1
}

fn encoded_source(order: u8, az_deg: f64, el_deg: f64, signal: &[f32]) -> Vec<Vec<f32>> {
    let ch = (usize::from(order) + 1).pow(2);
    let mut b = vec![0.0f64; ch];
    encode_direction(order, az_deg, el_deg, &mut b);
    b.iter().map(|&gain| signal.iter().map(|&s| (gain as f32) * s).collect()).collect()
}

/// The harmonics written out as polynomials of the unit vector, orders 0 to 3.
#[test]
fn harmonics_are_acn_order_and_sn3d_scale() {
    for (az_deg, el_deg) in [(0.0f64, 0.0f64), (90.0, 0.0), (37.0, 21.0), (210.0, -33.0), (90.0, 60.0)] {
        let (az, el) = (az_deg.to_radians(), el_deg.to_radians());
        let (x, y, z) = (el.cos() * az.cos(), el.cos() * az.sin(), el.sin());
        let r = f64::sqrt;
        let want = [
            1.0,
            y,
            z,
            x,
            r(3.0) * x * y,
            r(3.0) * y * z,
            (3.0 * z * z - 1.0) / 2.0,
            r(3.0) * x * z,
            r(3.0) / 2.0 * (x * x - y * y),
            r(5.0 / 8.0) * y * (3.0 * x * x - y * y),
            r(15.0) * x * y * z,
            r(3.0 / 8.0) * y * (5.0 * z * z - 1.0),
            z * (5.0 * z * z - 3.0) / 2.0,
            r(3.0 / 8.0) * x * (5.0 * z * z - 1.0),
            r(15.0) / 2.0 * z * (x * x - y * y),
            r(5.0 / 8.0) * x * (x * x - 3.0 * y * y),
        ];
        let mut got = [0.0f64; 16];
        encode_direction(3, az_deg, el_deg, &mut got);
        for (c, (g, w)) in got.iter().zip(want).enumerate() {
            assert!((g - w).abs() < 1e-14, "ACN {c} at ({az_deg}, {el_deg}): {g} vs {w}");
        }
    }
}

#[test]
fn left_and_right_sources_are_louder_and_earlier_at_that_ear() {
    let lp = fir_lowpass(1_000.0, f64::from(RATE), 129);
    for order in [1u8, 3, 7] {
        let channels = (usize::from(order) + 1).pow(2);
        for head in HEADS {
            let mut b = Binaural::new(SpeakerLayout::Ambisonic(order), head, RATE).unwrap();
            let frames = b.taps() + 8;
            for &(az, left_side) in &[(90.0, true), (270.0, false), (60.0, true), (300.0, false)] {
                let mut sig = vec![0.0f32; frames];
                sig[0] = 1.0;
                let inputs = encoded_source(order, az, 0.0, &sig);
                let refs: Vec<&[f32]> = inputs.iter().map(Vec::as_slice).collect();
                assert_eq!(refs.len(), channels);
                b.reset();
                let mut l = vec![0.0f32; frames];
                let mut r = vec![0.0f32; frames];
                b.process(&refs, &mut l, &mut r);
                let el = l.iter().map(|&s| f64::from(s) * f64::from(s)).sum::<f64>();
                let er = r.iter().map(|&s| f64::from(s) * f64::from(s)).sum::<f64>();
                // ITD is measured below 1 kHz, inside the exact-LS region (below the 1.5 kHz
                // transition start) where interaural phase/time delay is preserved by design.
                let l_lp = causal_fir(&l.iter().map(|&s| f64::from(s)).collect::<Vec<_>>(), &lp);
                let r_lp = causal_fir(&r.iter().map(|&s| f64::from(s)).collect::<Vec<_>>(), &lp);
                let itd_lag = lag(&l_lp, &r_lp);
                if left_side {
                    assert!(el > er * 2.0, "order {order} {head:?} az {az}: left energy {el} vs right {er}");
                    assert!(itd_lag > 4, "order {order} {head:?} az {az}: low-frequency lag {itd_lag} is not left-leading");
                } else {
                    assert!(er > el * 2.0, "order {order} {head:?} az {az}: right energy {er} vs left {el}");
                    assert!(itd_lag < -4, "order {order} {head:?} az {az}: low-frequency lag {itd_lag} is not right-leading");
                }
            }
        }
    }
}

#[test]
fn swapping_sign_of_first_order_channel_breaks_localisation() {
    let lp = fir_lowpass(1_000.0, f64::from(RATE), 129);
    for order in [1u8, 3, 7] {
        let channels = (usize::from(order) + 1).pow(2);
        for head in HEADS {
            let mut b = Binaural::new(SpeakerLayout::Ambisonic(order), head, RATE).unwrap();
            let frames = b.taps() + 8;
            let mut sig = vec![0.0f32; frames];
            sig[0] = 1.0;
            let mut inputs = encoded_source(order, 90.0, 0.0, &sig);
            assert_eq!(inputs.len(), channels);
            // Swap the sign of ACN channel 1 (first-order left/right component).
            for v in &mut inputs[1] {
                *v = -*v;
            }
            let refs: Vec<&[f32]> = inputs.iter().map(Vec::as_slice).collect();
            let mut l = vec![0.0f32; frames];
            let mut r = vec![0.0f32; frames];
            b.reset();
            b.process(&refs, &mut l, &mut r);
            let el = l.iter().map(|&s| f64::from(s) * f64::from(s)).sum::<f64>();
            let er = r.iter().map(|&s| f64::from(s) * f64::from(s)).sum::<f64>();
            let l_lp = causal_fir(&l.iter().map(|&s| f64::from(s)).collect::<Vec<_>>(), &lp);
            let r_lp = causal_fir(&r.iter().map(|&s| f64::from(s)).collect::<Vec<_>>(), &lp);
            let itd_lag = lag(&l_lp, &r_lp);
            assert!(!(el > er * 2.0 && itd_lag > 4), "order {order} {head:?}: sign flip on ACN 1 still passed left localisation (el {el}, er {er}, lag {itd_lag})");
        }
    }
}

fn full_convolve(x: &[f64], h: &[f64]) -> Vec<f64> {
    let mut out = vec![0.0f64; x.len() + h.len() - 1];
    for (i, &xv) in x.iter().enumerate() {
        for (k, &hk) in h.iter().enumerate() {
            out[i + k] += xv * hk;
        }
    }
    out
}

#[test]
fn below_700_hz_ear_signals_match_measured_reference_for_orders_3_and_up() {
    // Reference directions in REF_DIRECTIONS order: [0,1] front, [2,3] left/right side,
    // [4,5] back, [6,7] above. None is a virtual speaker.
    for &(raz, rel) in &REF_DIRECTIONS {
        assert!(!VIRTUAL_MEASURED.contains(&(raz, rel)));
    }

    // For a linear filter chain the ear signals below 700 Hz for any source are the
    // convolution of that source with the low-passed ear impulse responses, so
    // comparing the ear impulse responses from `process` low-passed below 700 Hz
    // proves the ear signals match for every source below 700 Hz.
    // Below 700 Hz MagLS is exact least squares, so the residual is spatial HRTF
    // orders above `order` plus interpolation between the 114 measured directions.
    // Measured worst NRMSE over all these cases is -18.81 dB (residual energy
    // ratio 1.32%) and worst band level difference is 0.761 dB. Thresholds of
    // -14 dB (3.0x worst residual energy allowance) and 1.5 dB (~2x worst level
    // difference) give clear headroom and are also printed on failure.
    const MAX_NRMSE_DB: f64 = -14.0;
    const MAX_LEVEL_DIFF_DB: f64 = 1.5;

    let lp = fir_lowpass(700.0, f64::from(RATE), 129);
    let mut worst_nrmse = f64::NEG_INFINITY;
    let mut worst_lvl = 0.0f64;
    for order in 3..=7u8 {
        for head in HEADS {
            let bytes = bytes_for(head);
            let mut b = Binaural::new(SpeakerLayout::Ambisonic(order), head, RATE).unwrap();
            let frames = b.taps() + 8;
            for (ref_idx, &(az, el)) in REF_DIRECTIONS.iter().enumerate() {
                let mut impulse = vec![0.0f32; frames];
                impulse[0] = 1.0;
                let inputs = encoded_source(order, f64::from(az), f64::from(el), &impulse);
                let refs: Vec<&[f32]> = inputs.iter().map(Vec::as_slice).collect();
                let mut l = vec![0.0f32; frames];
                let mut r = vec![0.0f32; frames];
                b.reset();
                b.process(&refs, &mut l, &mut r);
                let taps = b.taps();
                let gl: Vec<f64> = l[..taps].iter().map(|&s| f64::from(s)).collect();
                let gr: Vec<f64> = r[..taps].iter().map(|&s| f64::from(s)).collect();
                for (ear, got) in [&gl, &gr].iter().enumerate() {
                    let got_lp = full_convolve(got, &lp);
                    let ref_lp = full_convolve(&stored_ref(bytes, ref_idx, ear), &lp);
                    assert_eq!(got_lp.len(), ref_lp.len());
                    let range = 0..got_lp.len();
                    let ref_e = energy64(&ref_lp, range.clone());
                    let got_e = energy64(&got_lp, range.clone());
                    let err_e: f64 = range.map(|i| (got_lp[i] - ref_lp[i]).powi(2)).sum();
                    let nrmse_db = 10.0 * (err_e / ref_e).log10();
                    let lvl_db = 10.0 * (got_e / ref_e).log10();
                    worst_nrmse = worst_nrmse.max(nrmse_db);
                    worst_lvl = worst_lvl.max(lvl_db.abs());
                    assert!(
                        nrmse_db <= MAX_NRMSE_DB,
                        "order {order} {head:?} ref {ref_idx} ({az},{el}) ear {ear}: below-700 Hz NRMSE {nrmse_db:.2} dB > {MAX_NRMSE_DB} dB"
                    );
                    assert!(
                        lvl_db.abs() <= MAX_LEVEL_DIFF_DB,
                        "order {order} {head:?} ref {ref_idx} ({az},{el}) ear {ear}: below-700 Hz level diff {lvl_db:+.3} dB exceeds {MAX_LEVEL_DIFF_DB} dB"
                    );
                }
            }
        }
    }
    eprintln!("below 700 Hz measured worst NRMSE {worst_nrmse:.3} dB, worst |level diff| {worst_lvl:.3} dB");
}

fn render_in_blocks(b: &mut Binaural, inputs: &[Vec<f32>], block: usize) -> (Vec<f32>, Vec<f32>) {
    let frames = inputs[0].len();
    let mut l = vec![0.0f32; frames];
    let mut r = vec![0.0f32; frames];
    let mut start = 0;
    while start < frames {
        let n = block.min(frames - start);
        let refs: Vec<&[f32]> = inputs.iter().map(|c| &c[start..start + n]).collect();
        b.process(&refs, &mut l[start..start + n], &mut r[start..start + n]);
        start += n;
    }
    (l, r)
}

#[test]
fn front_k_weighted_level_matches_fc_speaker_within_half_db() {
    let frames = 8_192usize;
    let skip = 1_024usize;
    let input = noise_f32(frames, 0x1234_5678_9abc_def0);
    for head in HEADS {
        let fc_layout = SpeakerLayout::Surround51;
        let fc_ch = fc_layout.index_of(SURROUND_FC).unwrap();
        let mut fc_inputs = vec![vec![0.0f32; frames]; fc_layout.channels().unwrap() as usize];
        fc_inputs[fc_ch] = input.clone();
        let mut fc_b = Binaural::new(fc_layout, head, RATE).unwrap();
        let (fl, fr) = render_in_blocks(&mut fc_b, &fc_inputs, 64);
        let fc_e = k_energy(&fl, skip, RATE) + k_energy(&fr, skip, RATE);

        for order in 1..=7u8 {
            let mut b = Binaural::new(SpeakerLayout::Ambisonic(order), head, RATE).unwrap();
            let inputs = encoded_source(order, 0.0, 0.0, &input);
            let (l, r) = render_in_blocks(&mut b, &inputs, 64);
            let got_e = k_energy(&l, skip, RATE) + k_energy(&r, skip, RATE);
            let diff = 10.0 * (got_e / fc_e).log10();
            assert!(diff.abs() <= 0.5, "{head:?} order {order}: front K-weighted level {diff:+.3} dB from FC");
        }
    }
}

#[test]
fn level_at_1khz_is_within_0_1_db_at_44_1_48_96_and_192khz() {
    fn level_1k_db(order: u8, head: Head, rate: f32) -> f64 {
        let mut b = Binaural::new(SpeakerLayout::Ambisonic(order), head, rate).unwrap();
        let channels = (usize::from(order) + 1).pow(2);
        let frames = b.taps() + 16;
        let mut inputs = vec![vec![0.0f32; frames]; channels];
        let mut b_enc = vec![0.0f64; channels];
        encode_direction(order, 0.0, 0.0, &mut b_enc);
        for c in 0..channels {
            inputs[c][0] = b_enc[c] as f32;
        }
        let refs: Vec<&[f32]> = inputs.iter().map(Vec::as_slice).collect();
        let mut l = vec![0.0f32; frames];
        let mut r = vec![0.0f32; frames];
        b.process(&refs, &mut l, &mut r);
        let w = 2.0 * PI * 1_000.0 / f64::from(rate);
        let mag2 = |v: &[f32]| -> f64 {
            let (mut re, mut im) = (0.0, 0.0);
            for (n, &s) in v.iter().enumerate() {
                re += f64::from(s) * (w * n as f64).cos();
                im -= f64::from(s) * (w * n as f64).sin();
            }
            re * re + im * im
        };
        10.0 * (mag2(&l) + mag2(&r)).log10()
    }

    for head in HEADS {
        for order in 1..=7u8 {
            let reference = level_1k_db(order, head, 48_000.0);
            for rate in [44_100.0f32, 48_000.0, 96_000.0, 192_000.0] {
                let got = level_1k_db(order, head, rate);
                assert!((got - reference).abs() <= 0.1, "{head:?} order {order} at {rate} Hz: 1 kHz level {got:.4} dB vs {reference:.4} dB at 48 kHz");
            }
        }
    }
}

#[test]
fn impulse_on_every_channel_gives_the_stored_filter_for_every_order() {
    for order in 1..=7u8 {
        let channels = (usize::from(order) + 1).pow(2);
        for head in HEADS {
            let bytes = bytes_for(head);
            let mut b = Binaural::new(SpeakerLayout::Ambisonic(order), head, RATE).unwrap();
            assert_eq!(b.channels(), channels);
            let taps = b.taps();
            assert_eq!(taps, 255);
            let frames = taps + 8;
            for ch in 0..channels {
                let mut inputs = vec![vec![0.0f32; frames]; channels];
                inputs[ch][0] = 1.0;
                let refs: Vec<&[f32]> = inputs.iter().map(Vec::as_slice).collect();
                b.reset();
                let mut l = vec![0.0f32; frames];
                let mut r = vec![0.0f32; frames];
                b.process(&refs, &mut l, &mut r);
                let want_l = stored_filter(bytes, order, ch, 0);
                let want_r = stored_filter(bytes, order, ch, 1);
                for k in 0..taps {
                    assert!((l[k] - want_l[k]).abs() <= 1e-6, "order {order} {head:?} ch {ch} L tap {k}: {} vs {}", l[k], want_l[k]);
                    assert!((r[k] - want_r[k]).abs() <= 1e-6, "order {order} {head:?} ch {ch} R tap {k}: {} vs {}", r[k], want_r[k]);
                }
                assert!(l[taps..].iter().all(|&v| v == 0.0) && r[taps..].iter().all(|&v| v == 0.0), "order {order} {head:?} ch {ch}: tail after taps");
            }
        }
    }
}

#[test]
fn ambisonic_blocks_of_1_7_64_and_1024_agree() {
    let frames = 1_100usize;
    for order in 1..=7u8 {
        let channels = (usize::from(order) + 1).pow(2);
        for head in HEADS {
            let layout = SpeakerLayout::Ambisonic(order);
            let inputs: Vec<Vec<f32>> = (0..channels).map(|c| noise_f32(frames, 0x1234 + (c as u64) * 977 + u64::from(order) * 131)).collect();
            let (ref_l, ref_r) = render_in_blocks(&mut Binaural::new(layout, head, RATE).unwrap(), &inputs, 64);
            for block in [1usize, 7, 64, 1024] {
                let (l, r) = render_in_blocks(&mut Binaural::new(layout, head, RATE).unwrap(), &inputs, block);
                let mut max_diff = 0.0f32;
                for i in 0..frames {
                    max_diff = max_diff.max((l[i] - ref_l[i]).abs()).max((r[i] - ref_r[i]).abs());
                }
                assert!(max_diff <= 1e-6, "{layout:?} {head:?} block {block}: max difference {max_diff}");
            }
        }
    }
}

#[test]
fn ambisonic_head_change_does_not_click() {
    const BLOCK: usize = 64;
    const BEFORE: usize = 20;
    const TOTAL: usize = 20 * BLOCK + 1_200;
    let fade_len = (RATE * 0.020) as usize;
    let sine: Vec<f32> = (0..TOTAL).map(|n| 0.5 * (2.0 * PI as f32 * 4_000.0 * n as f32 / RATE).sin()).collect();

    fn render(order: u8, head: Head, switch_to: Option<Head>, sine: &[f32], total: usize, block: usize, before: usize) -> (Vec<f32>, Vec<f32>) {
        let inputs = encoded_source(order, 41.0, 17.0, sine);
        let mut b = Binaural::new(SpeakerLayout::Ambisonic(order), head, RATE).unwrap();
        let mut out_l = vec![0.0f32; total];
        let mut out_r = vec![0.0f32; total];
        let mut start = 0;
        while start < total {
            if start == before * block {
                if let Some(h) = switch_to {
                    b.set_head(h);
                }
            }
            let n = block.min(total - start);
            let refs: Vec<&[f32]> = inputs.iter().map(|c| &c[start..start + n]).collect();
            b.process(&refs, &mut out_l[start..start + n], &mut out_r[start..start + n]);
            start += n;
        }
        (out_l, out_r)
    }

    fn max_step(v: &[f32], range: std::ops::Range<usize>) -> f32 {
        range.filter(|&i| i > 0).map(|i| (v[i] - v[i - 1]).abs()).fold(0.0f32, f32::max)
    }

    for order in 1..=7u8 {
        for (from, to) in [(Head::Ku100, Head::Kemar), (Head::Kemar, Head::Ku100)] {
            let (a_l, a_r) = render(order, from, None, &sine, TOTAL, BLOCK, BEFORE);
            let (b_l, b_r) = render(order, to, None, &sine, TOTAL, BLOCK, BEFORE);
            let (s_l, s_r) = render(order, from, Some(to), &sine, TOTAL, BLOCK, BEFORE);
            let switch_at = BEFORE * BLOCK;
            let steady = switch_at - 4 * BLOCK..TOTAL;
            let peak_a = a_l[steady.clone()].iter().chain(&a_r[steady.clone()]).map(|s| s.abs()).fold(0.0f32, f32::max);
            let peak_b = b_l[steady.clone()].iter().chain(&b_r[steady.clone()]).map(|s| s.abs()).fold(0.0f32, f32::max);
            let sine_step = max_step(&a_l, steady.clone()).max(max_step(&a_r, steady.clone())).max(max_step(&b_l, steady.clone())).max(max_step(&b_r, steady));
            let margin = (peak_a + peak_b) / fade_len as f32 + 1e-4;
            let fade = switch_at - 1..switch_at + fade_len + 2;
            assert!(max_step(&s_l, fade.clone()) <= sine_step + margin, "order {order} {from:?}->{to:?}: left click");
            assert!(max_step(&s_r, fade) <= sine_step + margin, "order {order} {from:?}->{to:?}: right click");
            let after = switch_at + fade_len + 8;
            for i in after..TOTAL {
                assert!((s_l[i] - b_l[i]).abs() <= 1e-5 && (s_r[i] - b_r[i]).abs() <= 1e-5, "order {order} sample {i} after fade");
            }
        }
    }
}

#[test]
fn ambisonic_orders_accepted_and_0_and_8_refused_and_data_within_budget() {
    for head in HEADS {
        for rate in [44_100.0f32, 48_000.0, 96_000.0] {
            for order in [1u8, 3, 7] {
                let b = Binaural::new(SpeakerLayout::Ambisonic(order), head, rate).unwrap();
                assert_eq!(b.channels(), (usize::from(order) + 1).pow(2));
            }
            for order in [0u8, 8, 9, 255] {
                let layout = SpeakerLayout::Ambisonic(order);
                assert_eq!(Binaural::new(layout, head, rate).err(), Some(Error::UnsupportedLayout(layout)), "{layout:?} at {rate} Hz was not refused");
            }
        }
    }
}

#[test]
fn ambisonic_data_files_are_under_300kb_and_speaker_bins_unchanged() {
    assert_eq!(KU100.len(), 36_728, "speaker ku100.bin size changed");
    assert_eq!(KEMAR.len(), 36_728, "speaker kemar.bin size changed");
    assert_eq!(&KU100[..4], b"OPB1");
    assert_eq!(&KEMAR[..4], b"OPB1");
    for bytes in [KU100_HOA, KEMAR_HOA] {
        assert!(bytes.len() < 300_000, "ambisonic data per head {} bytes >= 300 kB", bytes.len());
        let taps = hoa_taps(bytes);
        assert_eq!(bytes.len(), ref_offset(taps) + REF_COUNT * 2 * taps * 4);
    }
}
