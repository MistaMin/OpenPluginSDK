use openplugin_binaural::{Binaural, Head};
use openplugin_core::layout::SpeakerLayout;
use openplugin_dsp::KWeighting;

const RATE: f32 = 48_000.0;
const FRAMES: usize = 96_000;
const SKIP: usize = 4_800;

fn noise() -> Vec<f32> {
    let mut state = 0x1234_5678_9abc_def0u64;
    (0..FRAMES)
        .map(|_| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (((state >> 40) as f32) / (1u64 << 24) as f32 * 2.0 - 1.0) * 0.25
        })
        .collect()
}

fn k_energy(signal: &[f32]) -> f64 {
    let mut k = KWeighting::new(RATE);
    let mut energy = 0.0;
    for (i, &s) in signal.iter().enumerate() {
        let y = k.process(s);
        if i >= SKIP {
            energy += y * y;
        }
    }
    energy
}

#[test]
fn fc_noise_matches_both_ears_at_minus_3_db_for_both_heads() {
    let input = noise();
    let reference = k_energy(&input);
    let mut diffs = Vec::new();
    for head in [Head::Ku100, Head::Kemar] {
        let mut b = Binaural::new(SpeakerLayout::Mono, head, RATE).unwrap();
        let mut left = vec![0.0f32; FRAMES];
        let mut right = vec![0.0f32; FRAMES];
        let mut start = 0;
        while start < FRAMES {
            let n = 64.min(FRAMES - start);
            b.process(&[&input[start..start + n]], &mut left[start..start + n], &mut right[start..start + n]);
            start += n;
        }
        let got = k_energy(&left) + k_energy(&right);
        let diff = 10.0 * (got / reference).log10();
        assert!(diff.abs() <= 0.1, "{head:?}: {diff:+.3} dB from the -3 dB reference");
        diffs.push(diff);
    }
    assert!((diffs[0] - diffs[1]).abs() <= 0.1, "heads differ by {:.3} dB from the front", diffs[0] - diffs[1]);
}
