use openplugin_binaural::{Binaural, Head};
use openplugin_core::layout::SpeakerLayout;

const LAYOUTS: [SpeakerLayout; 12] = [
    SpeakerLayout::Stereo,
    SpeakerLayout::Lcr,
    SpeakerLayout::Quad,
    SpeakerLayout::Surround50,
    SpeakerLayout::Surround51,
    SpeakerLayout::Surround61,
    SpeakerLayout::Surround71,
    SpeakerLayout::Surround714,
    SpeakerLayout::Surround512,
    SpeakerLayout::Surround514,
    SpeakerLayout::Surround712,
    SpeakerLayout::Surround916,
];

fn impulse(b: &mut Binaural, layout: SpeakerLayout, channel: usize) -> (Vec<f32>, Vec<f32>) {
    let channels = layout.channels().unwrap() as usize;
    let frames = b.taps() + 8;
    let mut inputs = vec![vec![0.0f32; frames]; channels];
    inputs[channel][0] = 1.0;
    let refs: Vec<&[f32]> = inputs.iter().map(Vec::as_slice).collect();
    let mut left = vec![0.0f32; frames];
    let mut right = vec![0.0f32; frames];
    b.process(&refs, &mut left, &mut right);
    (left, right)
}

fn energy(v: &[f32]) -> f64 {
    v.iter().map(|&s| f64::from(s) * f64::from(s)).sum()
}

/// Lag in samples that makes the right ear best match the left ear delayed:
/// positive means the left ear leads.
fn lag(left: &[f32], right: &[f32]) -> i32 {
    let max_lag = 80i32;
    let mut best = (-1.0f64, 0i32);
    for d in -max_lag..=max_lag {
        let mut sum = 0.0f64;
        for (n, &l) in left.iter().enumerate() {
            let j = n as i32 + d;
            if j >= 0 && (j as usize) < right.len() {
                sum += f64::from(l) * f64::from(right[j as usize]);
            }
        }
        if sum > best.0 {
            best = (sum, d);
        }
    }
    best.1
}

#[test]
fn left_speakers_are_louder_and_earlier_at_the_left_ear_and_right_speakers_at_the_right() {
    let mut tested = 0usize;
    for layout in LAYOUTS {
        for head in [Head::Ku100, Head::Kemar] {
            let mut b = Binaural::new(layout, head, 48_000.0).unwrap();
            for (left_ch, right_ch) in layout.pairs() {
                let (ll, lr) = impulse(&mut b, layout, left_ch);
                let (el, er) = (energy(&ll), energy(&lr));
                let l = lag(&ll, &lr);
                assert!(el > er * 1.2, "{layout:?} {head:?} left channel {left_ch}: left ear energy {el} vs right {er}");
                assert!(l > 0, "{layout:?} {head:?} left channel {left_ch}: lag {l} is not left-leading");

                let (rl, rr) = impulse(&mut b, layout, right_ch);
                let (el, er) = (energy(&rl), energy(&rr));
                let l = lag(&rl, &rr);
                assert!(er > el * 1.2, "{layout:?} {head:?} right channel {right_ch}: right ear energy {er} vs left {el}");
                assert!(l < 0, "{layout:?} {head:?} right channel {right_ch}: lag {l} is not right-leading");
                tested += 1;
            }
        }
    }
    assert!(tested >= 50, "too few pairs tested: {tested}");
}
