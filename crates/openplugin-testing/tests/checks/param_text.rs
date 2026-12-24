use openplugin::prelude::*;
use openplugin_testing::check_param_text;

#[test]
fn the_units_of_the_sdk_pass() {
    check_param_text(&[
        ParamInfo::new("gain", "Gain", -96.0, 24.0, 0.0, Unit::Db),
        ParamInfo::new("cutoff", "Cutoff", 20.0, 20_000.0, 1_000.0, Unit::Hz).with_taper(Taper::Log),
        ParamInfo::new("attack", "Attack", 1.0, 1_000.0, 10.0, Unit::Ms),
        ParamInfo::new("mix", "Mix", 0.0, 100.0, 100.0, Unit::Percent),
        ParamInfo::new("ratio", "Ratio", 1.0, 20.0, 4.0, Unit::Ratio),
        ParamInfo::new("pitch", "Pitch", -24.0, 24.0, 0.0, Unit::Semitones).with_steps(49),
        ParamInfo::new("fine", "Fine", -100.0, 100.0, 0.0, Unit::Cents),
        ParamInfo::new("decay", "Decay", 0.1, 20.0, 2.0, Unit::Seconds),
        ParamInfo::new("shape", "Shape", 0.0, 1.0, 0.5, Unit::None),
        ParamInfo::new("on", "On", 0.0, 1.0, 1.0, Unit::Toggle),
        ParamInfo::new("mode", "Mode", 0.0, 2.0, 0.0, Unit::Choice).with_choices(&["A", "B", "C"]),
    ])
    .unwrap();
}

#[test]
fn text_that_does_not_read_back_fails() {
    let bad = [
        ParamInfo::new("percent", "0 to 1 as percent", 0.0, 1.0, 0.0, Unit::Percent),
        ParamInfo::new("twice", "Two choices, one name", 0.0, 2.0, 0.0, Unit::Choice).with_choices(&["A", "B", "a"]),
        ParamInfo::new("deaf", "Reads nothing", 0.0, 1.0, 0.0, Unit::None).with_text(|v| format!("{v:.2} units"), |_| None),
        ParamInfo::new("mute", "Prints nothing", 0.0, 1.0, 0.0, Unit::None).with_text(|_| String::new(), |t| t.parse().ok()),
        // Each reading is 1 % too high: near enough once, but a value typed again and again climbs.
        ParamInfo::new("climbs", "Climbs", 0.0, 100.0, 0.0, Unit::None).with_text(|v| v.to_string(), |t| Some(t.parse::<f32>().ok()? + 1.0)),
    ];
    let faults = check_param_text(&bad).unwrap_err();
    assert_eq!(faults.len(), bad.len(), "{faults:?}");
    for (fault, p) in faults.iter().zip(&bad) {
        assert!(fault.starts_with(&format!("parameter {:?}", p.id)), "{fault}");
    }
    assert!(faults[1].contains("reads back as 0"), "{}", faults[1]);
}
