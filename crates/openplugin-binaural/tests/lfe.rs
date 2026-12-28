use openplugin_binaural::{Binaural, Head};
use openplugin_core::layout::{SpeakerLayout, SURROUND_FC, SURROUND_LFE};

const RATE: f32 = 48_000.0;
const BLOCK: usize = 64;

fn lfe_glide(rate: f32, head: Head) -> (Vec<f32>, Vec<f32>) {
    let layout = SpeakerLayout::Surround51;
    let lfe = layout.index_of(SURROUND_LFE).unwrap();
    let channels = layout.channels().unwrap() as usize;
    let freq = 1_000.0f32;
    let amp = 0.5f32;
    let before = 20 * BLOCK;
    let fade = (rate * 0.020) as usize;
    let gap = 8 * BLOCK;
    let switch_down = before + fade + gap;
    let total = switch_down + fade + gap;
    let mut b = Binaural::new(layout, head, rate).unwrap();
    let mut out_l = vec![0.0f32; total];
    let mut out_r = vec![0.0f32; total];
    let mut start = 0;
    while start < total {
        if start == before {
            b.set_lfe_db(0.0);
        }
        if start == switch_down {
            b.set_lfe_db(-120.0);
        }
        let n = BLOCK.min(total - start);
        let mut inputs = vec![vec![0.0f32; n]; channels];
        for (i, slot) in inputs[lfe].iter_mut().enumerate() {
            *slot = amp * (2.0 * std::f32::consts::PI * freq * (start + i) as f32 / rate).sin();
        }
        let refs: Vec<&[f32]> = inputs.iter().map(Vec::as_slice).collect();
        b.process(&refs, &mut out_l[start..start + n], &mut out_r[start..start + n]);
        start += n;
    }
    (out_l, out_r)
}

fn max_step(v: &[f32], range: std::ops::Range<usize>) -> f32 {
    range.filter(|&i| i > 0).map(|i| (v[i] - v[i - 1]).abs()).fold(0.0f32, f32::max)
}

#[test]
fn lfe_level_glides_over_20ms_without_a_step() {
    let rate = RATE;
    let before = 20 * BLOCK;
    let fade = (rate * 0.020) as usize;
    let gap = 8 * BLOCK;
    let switch_down = before + fade + gap;
    let total = switch_down + fade + gap;
    let sine_step = 0.5 * 2.0 * std::f32::consts::PI * 1_000.0 / rate;
    // Linear gain change of 1/N per sample times a sine of amplitude 0.5
    // adds at most 0.5/N; 1e-4 is float slack.
    let margin = 0.5 / fade as f32 + 1e-4;
    for head in [Head::Ku100, Head::Kemar] {
        let (left, right) = lfe_glide(rate, head);
        assert!(left[..before].iter().all(|&v| v == 0.0), "{head:?}: silent before the fade");
        for range in [before - 1..before + fade + 2, switch_down - 1..switch_down + fade + 2] {
            let step = max_step(&left, range.clone()).max(max_step(&right, range));
            assert!(step <= sine_step + margin, "{head:?} at {rate} Hz: step {step} > {sine_step} + {margin}");
        }
        assert!(left[total - gap..].iter().all(|&v| v == 0.0), "{head:?}: silent after the fade down");
    }
}

fn sine_rms(layout: SpeakerLayout, head: Head, rate: f32, fc_on: bool, lfe_on: bool) -> (f64, f64) {
    let fc = layout.index_of(SURROUND_FC).unwrap();
    let lfe = layout.index_of(SURROUND_LFE).unwrap();
    let channels = layout.channels().unwrap() as usize;
    let total = (rate * 0.05) as usize;
    let skip = (rate * 0.03) as usize;
    let amp = 0.25f32;
    let mut b = Binaural::new(layout, head, rate).unwrap();
    if lfe_on {
        b.set_lfe_db(0.0);
    }
    let mut left = vec![0.0f32; total];
    let mut right = vec![0.0f32; total];
    let mut start = 0;
    while start < total {
        let n = BLOCK.min(total - start);
        let mut inputs = vec![vec![0.0f32; n]; channels];
        for (i, slot) in inputs[fc].iter_mut().enumerate() {
            if fc_on {
                *slot = amp * (2.0 * std::f32::consts::PI * 100.0 * (start + i) as f32 / rate).sin();
            }
        }
        for (i, slot) in inputs[lfe].iter_mut().enumerate() {
            if lfe_on {
                *slot = amp * (2.0 * std::f32::consts::PI * 100.0 * (start + i) as f32 / rate).sin();
            }
        }
        let refs: Vec<&[f32]> = inputs.iter().map(Vec::as_slice).collect();
        b.process(&refs, &mut left[start..start + n], &mut right[start..start + n]);
        start += n;
    }
    let rms = |v: &[f32]| -> f64 {
        let sum: f64 = v[skip..].iter().map(|&s| f64::from(s) * f64::from(s)).sum();
        (sum / (total - skip) as f64).sqrt()
    };
    (rms(&left), rms(&right))
}

#[test]
fn fc_and_lfe_add_coherently_at_100hz_at_44_1_48_and_96khz() {
    let layout = SpeakerLayout::Surround51;
    for head in [Head::Ku100, Head::Kemar] {
        for rate in [44_100.0f32, 48_000.0, 96_000.0] {
            let (fc_l, fc_r) = sine_rms(layout, head, rate, true, false);
            let (lfe_l, lfe_r) = sine_rms(layout, head, rate, false, true);
            let (both_l, both_r) = sine_rms(layout, head, rate, true, true);
            for (name, both, expected) in [("left", both_l, fc_l + lfe_l), ("right", both_r, fc_r + lfe_r)] {
                let db = 20.0 * (both / expected).log10();
                assert!(db.abs() <= 0.3, "{head:?} at {rate} Hz {name} ear: combined {both:.6} vs sum {expected:.6} ({db:+.2} dB)");
            }
        }
    }
}

#[test]
fn lfe_delay_is_76_samples_at_48k_and_the_same_time_at_other_rates() {
    for head in [Head::Ku100, Head::Kemar] {
        for rate in [44_100.0f32, 48_000.0, 96_000.0, 192_000.0] {
            let layout = SpeakerLayout::Surround51;
            let lfe = layout.index_of(SURROUND_LFE).unwrap();
            let channels = layout.channels().unwrap() as usize;
            let mut b = Binaural::new(layout, head, rate).unwrap();
            b.set_lfe_db(0.0);
            b.reset();
            let frames = (rate * 0.01) as usize;
            let mut inputs = vec![vec![0.0f32; frames]; channels];
            inputs[lfe][0] = 1.0;
            let refs: Vec<&[f32]> = inputs.iter().map(Vec::as_slice).collect();
            let mut left = vec![0.0f32; frames];
            let mut right = vec![0.0f32; frames];
            b.process(&refs, &mut left, &mut right);
            let first = left.iter().position(|&v| v != 0.0).unwrap();
            let want = (76.0 * f64::from(rate) / 48_000.0).round() as usize;
            assert_eq!(first, want, "{head:?} at {rate} Hz");
            assert_eq!(first, right.iter().position(|&v| v != 0.0).unwrap());
            assert!((left[first] - 1.0).abs() < 1e-6);
            assert!(left[..first].iter().all(|&v| v == 0.0));
            assert!(left[first + 1..].iter().all(|&v| v == 0.0));
        }
    }
}
