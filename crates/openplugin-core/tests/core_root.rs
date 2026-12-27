//! Tests for root-level `openplugin-core` types: parameters, tapers, groups, and AAX IDs.

use openplugin_core::*;

#[test]
fn skew_taper_follows_proportion_to_the_power() {
    let q = ParamInfo::new("q", "Q", 0.1, 10.0, 0.707, Unit::None).with_taper(Taper::Skew(Skew::new(0.5)));
    let v = 2.5f32;
    assert!((q.to_normalized(v) - ((v - 0.1) / 9.9).sqrt()).abs() < 1e-6);
    for k in 0..=20 {
        let t = k as f32 / 20.0;
        assert!((q.to_normalized(q.from_normalized(t)) - t).abs() < 1e-5);
    }
    assert_eq!(q.to_normalized(0.1), 0.0);
    assert_eq!(q.from_normalized(1.0), 10.0);
    // an unusable skew is linear travel
    let bad = ParamInfo::new("b", "B", 0.0, 1.0, 0.0, Unit::None).with_taper(Taper::Skew(Skew::new(0.0)));
    assert_eq!(bad.to_normalized(0.25), 0.25);
}

#[test]
fn host_space_is_plain_unless_asked() {
    let p = ParamInfo::new("f", "F", 20.0, 1000.0, 100.0, Unit::Hz).with_taper(Taper::Log);
    assert_eq!(p.host_range(HostSpace::CLAP), (20.0, 1000.0, 100.0));
    assert_eq!(p.to_host(HostSpace::SHELLS, 500.0), 500.0);
    let n = p.clone().with_normalized_in(HostSpace::CLAP);
    assert_eq!(n.host_range(HostSpace::SHELLS), (20.0, 1000.0, 100.0), "only the formats named");
    let (lo, hi, def) = n.host_range(HostSpace::CLAP);
    assert_eq!((lo, hi), (0.0, 1.0));
    assert!((def - n.to_normalized(100.0)).abs() < 1e-7);
    assert!((n.from_host(HostSpace::CLAP, n.to_host(HostSpace::CLAP, 333.0)) - 333.0).abs() < 1e-2);
    let both = p.with_normalized_in(HostSpace::CLAP.union(HostSpace::SHELLS));
    assert!(both.normalized_in.contains(HostSpace::SHELLS) && both.normalized_in.contains(HostSpace::CLAP));
    assert!(!HostSpace::PLAIN.contains(HostSpace::PLAIN));
}

fn pct_text(v: f32) -> String {
    format!("{} %", (v * 100.0).round())
}
fn pct_parse(t: &str) -> Option<f32> {
    t.trim_end_matches('%').trim().parse::<f32>().ok().map(|v| v / 100.0)
}

#[test]
fn own_text_prints_and_reads_clamped_values() {
    let p = ParamInfo::new("h", "H", 0.0, 1.0, 0.0, Unit::None).with_text(pct_text, pct_parse);
    assert_eq!(p.format(0.4), "40 %");
    assert_eq!(p.format(7.0), "100 %", "printed after clamping");
    assert_eq!(p.parse("40 %"), Some(0.4));
    assert_eq!(p.parse("250 %"), Some(1.0), "read values are clamped");
    assert_eq!(p.parse("loud"), None);
    assert_eq!(p.clone(), p, "comparable");
}

#[test]
fn parse_reads_what_format_prints() {
    static MODES: [&str; 3] = ["Room", "Hall", "Plate"];
    let mode = ParamInfo::new("mode", "Mode", 0.0, 2.0, 0.0, Unit::None).with_choices(&MODES);
    let toggle = ParamInfo::new("freeze", "Freeze", 0.0, 1.0, 0.0, Unit::Toggle);
    let freq = ParamInfo::new("freq", "Freq", 20.0, 20_000.0, 1_000.0, Unit::Hz);
    let time = ParamInfo::new("time", "Time", 0.0, 10.0, 1.0, Unit::Seconds);
    let delay = ParamInfo::new("delay", "Delay", 0.0, 2_000.0, 10.0, Unit::Ms);
    let gain = ParamInfo::new("gain", "Gain", -96.0, 24.0, 0.0, Unit::Db);
    for p in [&mode, &toggle, &freq, &time, &delay, &gain] {
        for v in [p.min, p.default, p.max, 0.5 * (p.min + p.max)] {
            let text = p.format(v);
            let back = p.parse(&text).unwrap_or_else(|| panic!("{} did not read {text:?}", p.id));
            let tolerance = (p.max - p.min) * 0.001;
            assert!((back - p.clamp(v)).abs() <= tolerance, "{} {text:?} gave {back}", p.id);
        }
    }
    assert_eq!(mode.parse("plate"), Some(2.0));
    assert_eq!(mode.parse("1"), Some(1.0));
    assert_eq!(toggle.parse("ON"), Some(1.0));
    assert_eq!(freq.parse("1.5 kHz"), Some(1500.0));
    assert_eq!(time.parse("250 ms"), Some(0.25));
    assert_eq!(delay.parse("1.2 s"), Some(1200.0));
    assert_eq!(gain.parse("-inf dB"), Some(-96.0));
    assert_eq!(gain.parse("+3dB"), Some(3.0));
    assert_eq!(gain.parse("1e1"), Some(10.0));
    assert_eq!(gain.parse("loud"), None);
    assert_eq!(gain.parse("3 parsecs"), None);
    assert_eq!(gain.parse(""), None);
}

#[test]
fn a_value_that_prints_as_zero_has_no_minus_sign() {
    let text = |unit, v: f32| ParamInfo::new("p", "P", -100.0, 100.0, 0.0, unit).format(v);
    let printed = [
        text(Unit::Db, -0.04),
        text(Unit::Db, -0.0),
        text(Unit::Db, -0.06),
        text(Unit::Percent, -0.4),
        text(Unit::Semitones, -0.4),
        text(Unit::Cents, -0.4),
        text(Unit::None, -0.004),
        text(Unit::Hz, -0.04),
        text(Unit::Seconds, -0.004),
        text(Unit::Ms, -0.004),
        text(Unit::Semitones, -12.0),
        text(Unit::None, -0.01),
    ];
    assert_eq!(printed, ["0.0 dB", "0.0 dB", "-0.1 dB", "0%", "0 st", "0 ct", "0.00", "0.0 Hz", "0.00 s", "0.00 ms", "-12 st", "-0.01"]);
}

#[test]
fn times_below_a_millisecond_print_two_decimals_and_read_back() {
    let p = ParamInfo::new("offset", "Offset", -100.0, 100.0, 1.0, Unit::Ms);
    let printed = [0.04, 0.5, -0.25, 1.0, 5.0, -5.0].map(|v| p.format(v));
    assert_eq!(printed, ["0.04 ms", "0.50 ms", "-0.25 ms", "1.0 ms", "5.0 ms", "-5.0 ms"]);
    assert_eq!(p.parse("0.04 ms"), Some(0.04));
}

#[test]
fn the_documented_skew_puts_a_value_in_the_middle_of_the_travel() {
    let (min, max, middle) = (20.0f32, 20_000.0f32, 1_000.0f32);
    let skew = 0.5f32.ln() / ((middle - min) / (max - min)).ln();
    let p = ParamInfo::new("f", "F", min, max, middle, Unit::Hz).with_taper(Taper::Skew(Skew::new(skew)));
    assert!((p.to_normalized(middle) - 0.5).abs() < 1e-6, "{skew} {}", p.to_normalized(middle));
}

#[test]
fn group_paths_are_checked() {
    assert_eq!(check_group(""), Ok(()));
    assert_eq!(check_group("Filter"), Ok(()));
    assert_eq!(check_group("Filter/Envelope"), Ok(()));
    assert_eq!(check_group("Osc 1/Pitch Env"), Ok(()));
    assert_eq!(check_group("Fülle/Hüllkurve"), Ok(()));
    for bad in ["/", "/Filter", "Filter/", "Filter//Envelope"] {
        assert_eq!(check_group(bad), Err(GroupError::EmptyName), "{bad:?}");
    }
    for bad in [" Filter", "Filter ", "Filter / Envelope", " "] {
        assert_eq!(check_group(bad), Err(GroupError::UntrimmedName), "{bad:?}");
    }
    for bad in ["Fil\nter", "Filter\0", "Tab\there", "Del\x7f"] {
        assert_eq!(check_group(bad), Err(GroupError::ControlCharacter), "{bad:?}");
    }
    let long = "a".repeat(GROUP_MAX_BYTES);
    assert_eq!(check_group(&long), Ok(()));
    assert_eq!(check_group(&format!("{long}a")), Err(GroupError::TooLong));
}

#[test]
fn a_parameter_without_a_group_is_top_level_and_an_invalid_group_shows_as_top_level() {
    let plain = ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db);
    assert_eq!(plain.group, "");
    assert_eq!(plain.host_group(), "");
    assert_eq!(plain.group_names().count(), 0);
    let nested = plain.clone().with_group("Filter/Envelope");
    assert_eq!(nested.host_group(), "Filter/Envelope");
    assert_eq!(nested.group_names().collect::<Vec<_>>(), ["Filter", "Envelope"]);
    let bad = plain.clone().with_group("Filter//Envelope");
    assert_eq!(bad.group, "Filter//Envelope");
    assert_eq!(bad.host_group(), "");
    assert_eq!(bad.group_names().count(), 0);
    assert!(groups_valid(&[plain.clone(), nested.clone()]));
    assert!(!groups_valid(&[plain, bad]));
}

#[test]
fn group_paths_list_parents_first_in_declared_order() {
    let p = |group| ParamInfo::new("p", "P", 0.0, 1.0, 0.0, Unit::None).with_group(group);
    let params = [p("Osc/Pitch/Env"), p(""), p("Filter"), p("Osc"), p("Osc/Amp"), p("Bad//Path"), p("Filter/Env")];
    assert_eq!(group_paths(&params), ["Osc", "Osc/Pitch", "Osc/Pitch/Env", "Filter", "Osc/Amp", "Filter/Env"]);
    assert!(group_paths(&[p(""), p("x//y")]).is_empty());
    assert_eq!(group_parent("Osc/Pitch/Env"), "Osc/Pitch");
    assert_eq!(group_parent("Osc"), "");
    assert_eq!(group_name("Osc/Pitch/Env"), "Env");
    assert_eq!(group_name("Osc"), "Osc");
}

#[test]
fn an_ungrouped_parameter_serializes_as_before() {
    let plain = ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db);
    let text = serde_json::to_string(&plain).unwrap();
    assert!(!text.contains("group"), "{text}");
    let grouped = serde_json::to_string(&plain.with_group("Out")).unwrap();
    assert!(grouped.contains("\"group\":\"Out\""), "{grouped}");
}

#[test]
fn aax_ids_must_be_printable_and_distinct() {
    let ok = AaxIds { manufacturer: *b"OpGd", product: *b"Sp9v", mono: *b"Sp9M", stereo: *b"Sp9S" };
    assert!(ok.is_valid());
    assert!(!AaxIds { stereo: *b"Sp9M", ..ok }.is_valid());
    assert!(!AaxIds { product: [0, 1, 2, 3], ..ok }.is_valid());
}

#[test]
fn discrete_steps_snap_and_continuous_values_do_not() {
    let stepped = ParamInfo::new("mode", "Mode", 0.0, 4.0, 0.0, Unit::None).with_steps(5);
    assert_eq!(stepped.clamp(1.2), 1.0);
    assert_eq!(stepped.clamp(1.6), 2.0);
    let smooth = ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db);
    assert!((smooth.clamp(1.2) - 1.2).abs() < 1e-6);
}
