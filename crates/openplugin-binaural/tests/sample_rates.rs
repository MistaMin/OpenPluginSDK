use openplugin_binaural::{Binaural, Head};
use openplugin_core::layout::SpeakerLayout;

const RATES: [f32; 4] = [44_100.0, 48_000.0, 96_000.0, 192_000.0];

fn total_rms_db(layout: SpeakerLayout, head: Head, rate: f32) -> f64 {
    let mut b = Binaural::new(layout, head, rate).unwrap();
    let frames = (rate * 0.15) as usize;
    let skip = (rate * 0.05) as usize;
    let channels = layout.channels().unwrap() as usize;
    let mut inputs = vec![vec![0.0f32; 64]; channels];
    let mut left = vec![0.0f32; 64];
    let mut right = vec![0.0f32; 64];
    let mut energy = 0.0f64;
    let mut count = 0usize;
    let mut start = 0;
    while start < frames {
        let n = 64.min(frames - start);
        for (c, input) in inputs.iter_mut().enumerate() {
            for (i, slot) in input.iter_mut().enumerate().take(n) {
                let t = (start + i) as f32 / rate;
                *slot = if c == 0 { 0.25 * (2.0 * std::f32::consts::PI * 1_000.0 * t).sin() } else { 0.0 };
            }
        }
        let refs: Vec<&[f32]> = inputs.iter().map(|c| &c[..n]).collect();
        b.process(&refs, &mut left[..n], &mut right[..n]);
        for (i, (&l, &r)) in left[..n].iter().zip(&right[..n]).enumerate() {
            if start + i >= skip {
                energy += f64::from(l) * f64::from(l) + f64::from(r) * f64::from(r);
                count += 1;
            }
        }
        start += n;
    }
    10.0 * (energy / (2.0 * count as f64)).max(1e-30).log10()
}

fn itd_seconds(head: Head, rate: f32) -> f64 {
    let layout = SpeakerLayout::Stereo;
    let mut b = Binaural::new(layout, head, rate).unwrap();
    let taps = b.taps();
    let frames = taps + 8;
    let mut inputs = vec![vec![0.0f32; frames]; 2];
    inputs[0][0] = 1.0;
    let refs: Vec<&[f32]> = inputs.iter().map(Vec::as_slice).collect();
    let mut left = vec![0.0f32; frames];
    let mut right = vec![0.0f32; frames];
    b.process(&refs, &mut left, &mut right);
    let max_lag = (80.0 * rate / 48_000.0).ceil() as i32;
    let mut best = (-1.0f64, 0i32);
    for d in -max_lag..=max_lag {
        let mut sum = 0.0f64;
        for (n, &l) in left.iter().enumerate() {
            let j = n as i32 + d;
            if j >= 0 && (j as usize) < frames {
                sum += f64::from(l) * f64::from(right[j as usize]);
            }
        }
        if sum > best.0 {
            best = (sum, d);
        }
    }
    f64::from(best.1) / f64::from(rate)
}

#[test]
fn level_at_1khz_and_interaural_delay_match_at_44_1_48_96_and_192khz() {
    for head in [Head::Ku100, Head::Kemar] {
        let reference_db = total_rms_db(SpeakerLayout::Mono, head, 48_000.0);
        let reference_itd = itd_seconds(head, 48_000.0);
        for rate in RATES {
            let db = total_rms_db(SpeakerLayout::Mono, head, rate);
            assert!((db - reference_db).abs() <= 0.1, "{head:?} at {rate} Hz: {db} dB vs {reference_db} dB at 48 kHz");
            let itd = itd_seconds(head, rate);
            assert!((itd - reference_itd).abs() <= 1.0 / 48_000.0, "{head:?} at {rate} Hz: ITD {itd} s vs {reference_itd} s at 48 kHz");
        }
    }
}
