use openplugin_binaural::{Binaural, Head};
use openplugin_core::layout::SpeakerLayout;

const RATE: f32 = 48_000.0;
const FREQ: f32 = 4_000.0;
const AMP: f32 = 0.5;
const BLOCK: usize = 64;
const BEFORE: usize = 20;
const TOTAL: usize = 20 * BLOCK + 1_200;

fn sine_input(frames: usize) -> Vec<Vec<f32>> {
    let mut left = vec![0.0f32; frames];
    for (n, s) in left.iter_mut().enumerate() {
        *s = AMP * (2.0 * std::f32::consts::PI * FREQ * n as f32 / RATE).sin();
    }
    let right = vec![0.0f32; frames];
    vec![left, right]
}

fn render(head: Head, switch_to: Option<Head>) -> (Vec<f32>, Vec<f32>) {
    let input = sine_input(TOTAL);
    let refs: Vec<&[f32]> = input.iter().map(Vec::as_slice).collect();
    let mut b = Binaural::new(SpeakerLayout::Stereo, head, RATE).unwrap();
    let mut out_l = vec![0.0f32; TOTAL];
    let mut out_r = vec![0.0f32; TOTAL];
    let mut start = 0;
    let switch_at = BEFORE * BLOCK;
    while start < TOTAL {
        if start == switch_at {
            if let Some(head) = switch_to {
                b.set_head(head);
            }
        }
        let n = BLOCK.min(TOTAL - start);
        b.process(&[&refs[0][start..start + n], &refs[1][start..start + n]], &mut out_l[start..start + n], &mut out_r[start..start + n]);
        start += n;
    }
    (out_l, out_r)
}

fn max_step(v: &[f32], range: std::ops::Range<usize>) -> f32 {
    range.filter(|&i| i > 0).map(|i| (v[i] - v[i - 1]).abs()).fold(0.0f32, f32::max)
}

#[test]
fn head_change_crossfade_has_no_step_beyond_the_sine_plus_its_bound() {
    let fade_len = (RATE * 0.020) as usize;
    for (from, to) in [(Head::Ku100, Head::Kemar), (Head::Kemar, Head::Ku100)] {
        let (a_l, a_r) = render(from, None);
        let (b_l, b_r) = render(to, None);
        let (s_l, s_r) = render(from, Some(to));
        let switch_at = BEFORE * BLOCK;
        let steady = switch_at - 4 * BLOCK..TOTAL;
        let peak_a = a_l[steady.clone()].iter().chain(&a_r[steady.clone()]).map(|s| s.abs()).fold(0.0f32, f32::max);
        let peak_b = b_l[steady.clone()].iter().chain(&b_r[steady.clone()]).map(|s| s.abs()).fold(0.0f32, f32::max);
        let sine_step = max_step(&a_l, steady.clone()).max(max_step(&a_r, steady.clone())).max(max_step(&b_l, steady.clone())).max(max_step(&b_r, steady));
        // Linear crossfade over N samples changes the weight by 1/N per sample,
        // so the extra step is at most (peak_a + peak_b) / N. 1e-4 is float slack.
        let margin = (peak_a + peak_b) / fade_len as f32 + 1e-4;
        let fade = switch_at - 1..switch_at + fade_len + 2;
        let step_l = max_step(&s_l, fade.clone());
        let step_r = max_step(&s_r, fade);
        assert!(step_l <= sine_step + margin, "{from:?}->{to:?}: left step {step_l} > {sine_step} + {margin}");
        assert!(step_r <= sine_step + margin, "{from:?}->{to:?}: right step {step_r} > {sine_step} + {margin}");
        // After the fade the output is the new head's.
        let after = switch_at + fade_len + 8;
        for i in after..TOTAL {
            assert!((s_l[i] - b_l[i]).abs() <= 1e-5, "left sample {i} after fade: {} vs {}", s_l[i], b_l[i]);
            assert!((s_r[i] - b_r[i]).abs() <= 1e-5, "right sample {i} after fade: {} vs {}", s_r[i], b_r[i]);
        }
    }
}
