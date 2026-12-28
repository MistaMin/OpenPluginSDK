include!("../src/directions.rs");

use openplugin_binaural::{Binaural, Error, Head};
use openplugin_core::layout::{
    SpeakerLayout, SURROUND_BC, SURROUND_BL, SURROUND_BR, SURROUND_FC, SURROUND_FL, SURROUND_FLW, SURROUND_FR, SURROUND_FRW, SURROUND_LFE, SURROUND_SL, SURROUND_SR,
    SURROUND_TBL, SURROUND_TBR, SURROUND_TFL, SURROUND_TFR, SURROUND_TSL, SURROUND_TSR,
};

const KU100: &[u8] = include_bytes!("../data/ku100.bin");
const KEMAR: &[u8] = include_bytes!("../data/kemar.bin");
const HEADER: usize = 8;

const LAYOUTS: [SpeakerLayout; 13] = [
    SpeakerLayout::Mono,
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

fn header(bytes: &[u8]) -> (usize, usize) {
    assert_eq!(&bytes[..4], b"OPB1");
    let taps = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    let dirs = u16::from_le_bytes([bytes[6], bytes[7]]) as usize;
    assert_eq!(bytes.len(), HEADER + dirs * 2 * taps * 4);
    (taps, dirs)
}

fn stored(bytes: &[u8], taps: usize, dir: usize, ear: usize) -> Vec<f32> {
    let base = HEADER + ((dir * 2 + ear) * taps) * 4;
    (0..taps).map(|k| f32::from_le_bytes(bytes[base + k * 4..base + k * 4 + 4].try_into().unwrap())).collect()
}

/// The direction each role uses, written independently from the spec table.
fn spec_direction(layout: SpeakerLayout, role: u8) -> (i32, i32) {
    let has_sides = layout.index_of(SURROUND_SL).is_some() && layout.index_of(SURROUND_SR).is_some();
    match role {
        SURROUND_FC => (0, 0),
        SURROUND_FL => (30, 0),
        SURROUND_FR => (330, 0),
        SURROUND_FLW => (60, 0),
        SURROUND_FRW => (300, 0),
        SURROUND_SL => (90, 0),
        SURROUND_SR => (270, 0),
        SURROUND_BL => {
            if has_sides {
                (135, 0)
            } else {
                (110, 0)
            }
        }
        SURROUND_BR => {
            if has_sides {
                (225, 0)
            } else {
                (250, 0)
            }
        }
        SURROUND_BC => (180, 0),
        SURROUND_TFL => (45, 45),
        SURROUND_TFR => (315, 45),
        SURROUND_TSL => (90, 45),
        SURROUND_TSR => (270, 45),
        SURROUND_TBL => (135, 45),
        SURROUND_TBR => (225, 45),
        other => panic!("unexpected role {other}"),
    }
}

fn direction_index(azimuth: i32, elevation: i32) -> usize {
    DIRECTIONS.iter().position(|&d| d == (azimuth, elevation)).unwrap_or_else(|| panic!("missing direction {azimuth},{elevation}"))
}

#[test]
fn every_layout_speaker_and_head_gives_the_stored_response() {
    let (taps, dirs) = header(KU100);
    let (kemar_taps, kemar_dirs) = header(KEMAR);
    assert_eq!((taps, dirs), (kemar_taps, kemar_dirs));
    assert_eq!(dirs, DIRECTIONS.len());
    assert_eq!(taps, 255);
    let frames = taps + 8;
    for layout in LAYOUTS {
        let channels = layout.channels().unwrap() as usize;
        for head in [Head::Ku100, Head::Kemar] {
            let bytes = if head == Head::Ku100 { KU100 } else { KEMAR };
            let mut b = Binaural::new(layout, head, 48_000.0).unwrap();
            assert_eq!(b.channels(), channels);
            assert_eq!(b.taps(), taps);
            for ch in 0..channels {
                if layout.is_lfe(ch) {
                    continue;
                }
                let role = if layout == SpeakerLayout::Mono { SURROUND_FC } else { layout.role_at(ch).unwrap() };
                let (az, el) = spec_direction(layout, role);
                let dir = direction_index(az, el);
                let mut inputs = vec![vec![0.0f32; frames]; channels];
                inputs[ch][0] = 1.0;
                let refs: Vec<&[f32]> = inputs.iter().map(Vec::as_slice).collect();
                let mut left = vec![0.0f32; frames];
                let mut right = vec![0.0f32; frames];
                b.process(&refs, &mut left, &mut right);
                let want_l = stored(bytes, taps, dir, 0);
                let want_r = stored(bytes, taps, dir, 1);
                for k in 0..taps {
                    assert!((left[k] - want_l[k]).abs() <= 1e-6, "{layout:?} {head:?} ch {ch} left tap {k}: {} vs {}", left[k], want_l[k]);
                    assert!((right[k] - want_r[k]).abs() <= 1e-6, "{layout:?} {head:?} ch {ch} right tap {k}: {} vs {}", right[k], want_r[k]);
                }
                assert!(left[taps..].iter().all(|&v| v == 0.0));
                assert!(right[taps..].iter().all(|&v| v == 0.0));
            }
        }
    }
}

#[test]
fn lfe_is_silent_by_default_and_delayed_unfiltered_at_zero_db() {
    const DELAY: usize = 76;
    for layout in [SpeakerLayout::Surround51, SpeakerLayout::Surround71, SpeakerLayout::Surround916] {
        let lfe = layout.index_of(SURROUND_LFE).unwrap();
        let channels = layout.channels().unwrap() as usize;
        for head in [Head::Ku100, Head::Kemar] {
            let mut b = Binaural::new(layout, head, 48_000.0).unwrap();
            let mut inputs = vec![vec![0.0f32; 128]; channels];
            inputs[lfe][0] = 1.0;
            let refs: Vec<&[f32]> = inputs.iter().map(Vec::as_slice).collect();
            let mut left = [9.0f32; 128];
            let mut right = [9.0f32; 128];
            b.process(&refs, &mut left, &mut right);
            assert!(left.iter().all(|&v| v == 0.0) && right.iter().all(|&v| v == 0.0));
            b.set_lfe_db(0.0);
            b.reset(); // ends the 20 ms glide at once
            b.process(&refs, &mut left, &mut right);
            assert_eq!((left[DELAY], right[DELAY]), (1.0, 1.0));
            assert!(left[..DELAY].iter().all(|&v| v == 0.0) && left[DELAY + 1..].iter().all(|&v| v == 0.0));
            assert_eq!(left, right);
            b.set_lfe_db(-6.0);
            b.reset();
            b.process(&refs, &mut left, &mut right);
            let want = 10f32.powf(-6.0 / 20.0);
            assert!((left[DELAY] - want).abs() < 1e-6);
            assert_eq!(left[DELAY], right[DELAY]);
        }
    }
}

#[test]
fn unsupported_layouts_are_refused() {
    for layout in [
        SpeakerLayout::Absent,
        SpeakerLayout::Ambisonic(1),
        SpeakerLayout::Ambisonic(3),
        SpeakerLayout::Discrete(2),
        SpeakerLayout::Discrete(0),
    ] {
        assert_eq!(Binaural::new(layout, Head::Ku100, 48_000.0).err(), Some(Error::UnsupportedLayout(layout)));
    }
}
