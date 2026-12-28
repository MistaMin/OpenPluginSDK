//! The port reads the old echo's state out of every container a shell offers, all or nothing.
//! The native shells run the same states through their own code: `native/vst3/foreign_host.cpp`,
//! `native/au/foreign_host.cpp` and `native/aax/host_foreign.cpp`.

use example_foreign_state::{PortedEcho, OLD_AAX_ID, OLD_AU_KEY, PARAMS};
use openplugin::core::foreign_state::ForeignStateKind as Kind;
use openplugin::prelude::*;
use openplugin_testing::{conformance, Options};

openplugin_testing::install_allocator!();

const XML: &str =
    r#"<?xml version="1.0" encoding="UTF-8"?> <Echo><PARAM id="delayTime" value="0.25"/><PARAM id="feedback" value="60.0"/><PARAM id="mix" value="45.0"/></Echo>"#;
/// What the port holds after the state above: 0.25 s is 250 ms.
const LOADED: [f32; 3] = [250.0, 60.0, 45.0];
/// Values that are neither the defaults nor the loaded ones.
const BEFORE: [f32; 3] = [777.0, 12.0, 88.0];

/// A state as the old plugin saved it: the magic number, the length of the XML, the XML, a zero byte.
fn old(xml: &str) -> Vec<u8> {
    let mut out = b"VC2!".to_vec();
    out.extend_from_slice(&(xml.len() as u32).to_le_bytes());
    out.extend_from_slice(xml.as_bytes());
    out.push(0);
    out
}

/// The old state as each shell offers it. The Audio Unit dictionary is an XML property list
/// here; the shell hands over a binary one, which the same reader takes.
fn wrap(kind: Kind, old: &[u8]) -> Vec<u8> {
    match kind {
        Kind::Vst3Component | Kind::Vst3Controller => old.to_vec(),
        Kind::AaxChunk => [OLD_AAX_ID.as_slice(), old].concat(),
        Kind::AuClassInfo => {
            const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut text = String::new();
            for group in old.chunks(3) {
                let bits = group.iter().fold(0u32, |all, byte| all << 8 | u32::from(*byte)) << (8 * (3 - group.len()));
                for digit in 0..4 {
                    text.push(if digit <= group.len() { DIGITS[(bits >> (18 - 6 * digit)) as usize & 63] as char } else { '=' });
                }
            }
            format!(r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>name</key><string>Old</string><key>{OLD_AU_KEY}</key><data>{text}</data></dict></plist>"#)
                .into_bytes()
        }
    }
}

fn values(plugin: &PortedEcho) -> [f32; 3] {
    [0, 1, 2].map(|index| plugin.param(PARAMS[index].id).unwrap())
}

fn changed() -> PortedEcho {
    let mut plugin = PortedEcho::default();
    for (info, value) in PARAMS.iter().zip(BEFORE) {
        assert!(plugin.set_param(info.id, value));
    }
    plugin
}

const KINDS: [Kind; 4] = [Kind::Vst3Component, Kind::Vst3Controller, Kind::AuClassInfo, Kind::AaxChunk];

#[test]
fn lists_every_kind_and_each_sets_the_mapped_parameters() {
    assert_eq!(PortedEcho::default().foreign_state_kinds(), KINDS);
    for kind in KINDS {
        let mut plugin = changed();
        assert!(plugin.load_foreign_state(kind, &wrap(kind, &old(XML))), "{kind:?}");
        assert_eq!(values(&plugin), LOADED, "{kind:?}");
    }
    // A CLAP host hands the old bytes to `load_state`.
    let mut plugin = changed();
    assert!(plugin.load_state(&old(XML)));
    assert_eq!(values(&plugin), LOADED);
}

#[test]
fn a_damaged_or_unknown_state_changes_nothing() {
    let good = old(XML);
    let mut bad: Vec<(String, Vec<u8>)> = Vec::new();
    // Every cut but one. The reader needs the document, not the zero byte after it, so the state
    // without its last byte is still whole; that cut is checked below.
    for length in 0..good.len() - 1 {
        bad.push((format!("cut to {length} bytes"), good[..length].to_vec()));
    }
    for (what, xml) in [
        ("a value that is not a number", XML.replace("60.0", "6x.0")),
        ("NaN", XML.replace("60.0", "NaN")),
        ("infinity", XML.replace("0.25", "inf")),
        ("a missing PARAM", XML.replace(r#"<PARAM id="mix" value="45.0"/>"#, "")),
        ("an unknown PARAM", XML.replace("feedback", "width")),
        ("a PARAM too many", XML.replace("<Echo>", r#"<Echo><PARAM id="width" value="1"/>"#)),
        ("one PARAM twice in place of another", XML.replace(r#"id="mix""#, r#"id="feedback""#)),
        (
            "another plugin's document",
            r#"<?xml version="1.0"?><Chorus><PARAM id="rate" value="2"/><PARAM id="depth" value="3"/><PARAM id="blend" value="4"/></Chorus>"#.into(),
        ),
        ("an unclosed element", XML.replace("</Echo>", "")),
    ] {
        bad.push((what.into(), old(&xml)));
    }
    let with = |at: usize, byte: u8| {
        let mut bytes = good.clone();
        bytes[at] = byte;
        bytes
    };
    assert_eq!(good[4..8], [153, 0, 0, 0]);
    bad.push(("another magic number".into(), with(3, b'?')));
    bad.push(("a length one too short".into(), with(4, 152)));
    bad.push(("a length past the zero byte".into(), with(4, 155)));
    bad.push(("a length of 4 GiB".into(), [b"VC2!".as_slice(), &[0xFF; 4], XML.as_bytes()].concat()));
    bad.push(("the document without its header".into(), good[8..].to_vec()));
    bad.push(("the document far from the front".into(), [[0u8; 32].as_slice(), &good].concat()));
    bad.push(("bytes of no format".into(), (0..300u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect()));
    for kind in KINDS {
        for (what, bytes) in &bad {
            let mut plugin = changed();
            assert!(!plugin.load_foreign_state(kind, &wrap(kind, bytes)), "{kind:?}: {what} was accepted");
            assert_eq!(values(&plugin), BEFORE, "{kind:?}: {what} changed a value");
        }
        // The container without the old state in it.
        let mut plugin = changed();
        assert!(!plugin.load_foreign_state(kind, &[]));
        assert_eq!(values(&plugin), BEFORE);
        // The legal cut, and bytes after the zero byte, as a VST3 state of the old plugin has them.
        assert!(plugin.load_foreign_state(kind, &wrap(kind, &good[..good.len() - 1])), "{kind:?}");
        assert_eq!(values(&plugin), LOADED);
        let mut plugin = changed();
        assert!(plugin.load_foreign_state(kind, &wrap(kind, &[good.as_slice(), b"\0\0Private\0\x01"].concat())), "{kind:?}");
        assert_eq!(values(&plugin), LOADED);
    }
    // Another plug-in's chunk id, and a dictionary without the old key.
    let mut plugin = changed();
    assert!(!plugin.load_foreign_state(Kind::AaxChunk, &[b"elck".as_slice(), &good].concat()));
    let other_key = String::from_utf8(wrap(Kind::AuClassInfo, &good)).unwrap().replace(OLD_AU_KEY, "otherState");
    assert!(!plugin.load_foreign_state(Kind::AuClassInfo, other_key.as_bytes()));
    assert_eq!(values(&plugin), BEFORE);
}

#[test]
fn out_of_range_values_are_clamped_to_the_port_s_ranges() {
    let mut plugin = changed();
    assert!(plugin.load_foreign_state(Kind::Vst3Component, &old(&XML.replace("0.25", "7").replace("45.0", "-3"))));
    assert_eq!(values(&plugin), [1_000.0, 60.0, 0.0]);
}

#[test]
fn the_port_s_own_state_is_not_an_old_state() {
    let mut plugin = changed();
    let own = plugin.save_state().unwrap();
    let mut fresh = PortedEcho::default();
    for kind in KINDS {
        assert!(!fresh.load_foreign_state(kind, &wrap(kind, &own)), "{kind:?}");
    }
    assert!(fresh.load_state(&own));
    assert_eq!(values(&fresh), BEFORE);
    assert!(!fresh.load_state(&own[..own.len() - 1]));
    assert_eq!(values(&fresh), BEFORE);
}

#[test]
fn conformance_kit() {
    conformance(PortedEcho::default, Options::quick()).assert_pass();
}
