use openplugin_binaural::{Binaural, Head};
use openplugin_core::layout::SpeakerLayout;

fn noise(seed: u64, frames: usize) -> Vec<f32> {
    let mut state = seed;
    (0..frames)
        .map(|_| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (((state >> 40) as f32) / (1u64 << 24) as f32 * 2.0 - 1.0) * 0.25
        })
        .collect()
}

fn render(block: usize, layout: SpeakerLayout, head: Head, inputs: &[Vec<f32>], lfe_db: f32) -> (Vec<f32>, Vec<f32>) {
    let frames = inputs[0].len();
    let mut b = Binaural::new(layout, head, 48_000.0).unwrap();
    b.set_lfe_db(lfe_db);
    let mut left = vec![0.0f32; frames];
    let mut right = vec![0.0f32; frames];
    let mut start = 0;
    while start < frames {
        let n = block.min(frames - start);
        let refs: Vec<&[f32]> = inputs.iter().map(|c| &c[start..start + n]).collect();
        b.process(&refs, &mut left[start..start + n], &mut right[start..start + n]);
        start += n;
    }
    (left, right)
}

#[test]
fn blocks_of_1_7_64_and_1024_agree() {
    let layout = SpeakerLayout::Surround51;
    let frames = 2_048;
    let inputs: Vec<Vec<f32>> = (0..6).map(|c| noise(0x1234 + c as u64, frames)).collect();
    let (ref_l, ref_r) = render(64, layout, Head::Kemar, &inputs, -6.0);
    for block in [1, 7, 64, 1024] {
        let (l, r) = render(block, layout, Head::Kemar, &inputs, -6.0);
        let mut max = 0.0f32;
        for i in 0..frames {
            max = max.max((l[i] - ref_l[i]).abs()).max((r[i] - ref_r[i]).abs());
        }
        // Float rounding: the FIR sums the same taps in the same order for
        // every output sample, so block size changes only grouping.
        assert!(max <= 1e-6, "block {block}: max difference {max}");
    }
}

#[test]
fn block_size_zero_and_bad_input_do_not_panic() {
    let layout = SpeakerLayout::Stereo;
    let mut b = Binaural::new(layout, Head::Ku100, 48_000.0).unwrap();
    let input = [0.5f32; 16];
    let mut left = [1.0f32; 16];
    let mut right = [1.0f32; 16];
    b.process(&[&input, &input], &mut [], &mut []);
    b.process(&[], &mut left, &mut right);
    assert!(left.iter().all(|&v| v == 0.0) && right.iter().all(|&v| v == 0.0), "missing channels are silence");

    // Wrong number of channels: missing channels are silence.
    b.process(&[&input], &mut left, &mut right);
    assert!(left.iter().all(|v| v.is_finite()) && right.iter().all(|v| v.is_finite()));
    b.process(&[&input, &input, &input], &mut left, &mut right);

    // Short buffers and short input slices.
    let short = [0.25f32; 3];
    let mut l = [7.0f32; 10];
    let mut r = [7.0f32; 5];
    b.process(&[&short, &short], &mut l, &mut r);
    assert_eq!(l[5], 7.0, "only min(left, right) frames written");
    assert!(l[..5].iter().all(|v| v.is_finite()) && r.iter().all(|v| v.is_finite()));

    // NaN and infinity do not panic and leave finite output.
    let bad = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.5];
    b.process(&[&bad, &bad], &mut l, &mut r);
    assert!(l.iter().all(|v| v.is_finite()) && r.iter().all(|v| v.is_finite()));

    // reset clears the history: a new impulse plays like a fresh instance.
    b.reset();
    let impulse = [1.0f32];
    let mut l1 = [0.0f32; 1];
    let mut r1 = [0.0f32; 1];
    let mut fresh = Binaural::new(layout, Head::Ku100, 48_000.0).unwrap();
    let mut l2 = [0.0f32; 1];
    let mut r2 = [0.0f32; 1];
    b.process(&[&impulse, &[0.0]], &mut l1, &mut r1);
    fresh.process(&[&impulse, &[0.0]], &mut l2, &mut r2);
    assert_eq!(l1, l2);
    assert_eq!(r1, r2);
}
