use openplugin::prelude::*;
use openplugin_testing::{check_param_ids, check_param_table, write_param_table};

fn gain() -> ParamInfo {
    ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.1, Unit::Db)
}
fn cutoff() -> ParamInfo {
    ParamInfo::new("cutoff", "Cutoff", 20.0, 20_000.0, 1_000.0, Unit::Hz).with_taper(Taper::Log)
}
fn mix() -> ParamInfo {
    ParamInfo::new("mix", "Mix", 0.0, 100.0, 100.0, Unit::Percent).with_taper(Taper::Skew(Skew::new(0.3))).with_steps(11)
}
fn width() -> ParamInfo {
    ParamInfo::new("width", "Width", 0.0, 2.0, 1.0, Unit::None)
}

fn faults(now: &[ParamInfo]) -> Vec<String> {
    check_param_table(&write_param_table(&[gain(), cutoff(), mix()]), now).unwrap_err()
}

#[test]
fn the_text_is_the_documented_format() {
    let text = write_param_table(&[gain(), mix().with_host_id(70)]);
    let mut lines = text.lines();
    assert!(lines.next().unwrap().starts_with("# openplugin parameter table, format 1: id, name, min,"));
    assert_eq!(lines.next(), Some("gain\tGain\t-24\t24\t0.1\tlinear\t0\t-\t0\t0\t0\tgain"));
    assert_eq!(lines.next(), Some("mix\tMix\t0\t100\t100\tskew 0.3\t11\t-\t70\t70\t70\tmix"));
}

#[test]
fn the_same_table_and_an_appended_parameter_pass() {
    let released = write_param_table(&[gain(), cutoff(), mix()]);
    check_param_table(&released, &[gain(), cutoff(), mix()]).unwrap();
    check_param_table(&released, &[gain(), cutoff(), mix(), width()]).unwrap();
    // As a checkout on Windows may leave it, and with a column of a later SDK.
    let later = released.replace("\tmix\n", "\tmix\tsomething new\n").replace('\n', "\r\n");
    check_param_table(&later, &[gain(), cutoff(), mix()]).unwrap();
}

#[test]
fn a_new_name_passes() {
    let released = write_param_table(&[gain()]);
    check_param_table(&released, &[ParamInfo::new("gain", "Output", -24.0, 24.0, 0.1, Unit::None)]).unwrap();
}

#[test]
fn inserted_removed_and_reordered_fail() {
    let inserted = faults(&[gain(), width(), cutoff(), mix()]);
    assert_eq!(inserted.len(), 2, "{inserted:?}");
    assert!(inserted[0].contains("\"cutoff\" moved from position 1 to 2"), "{inserted:?}");
    let removed = faults(&[gain(), cutoff()]);
    assert!(removed.len() == 1 && removed[0].contains("\"mix\" is gone"), "{removed:?}");
    let reordered = faults(&[cutoff(), gain(), mix()]);
    assert!(reordered[0].contains("\"gain\" moved from position 0 to 1"), "{reordered:?}");
}

#[test]
fn a_changed_meaning_fails() {
    let mut wider = gain();
    wider.max = 48.0;
    assert_eq!(faults(&[wider, cutoff(), mix()]), ["parameter \"gain\": max was 24, now 48"]);
    let mut default = gain();
    default.default = f32::from_bits(0.1f32.to_bits() + 1);
    assert_eq!(faults(&[default, cutoff(), mix()]).len(), 1);
    assert_eq!(faults(&[gain(), cutoff().with_taper(Taper::Linear), mix()]), ["parameter \"cutoff\": taper was log, now linear"]);
    assert_eq!(faults(&[gain(), cutoff(), mix().with_steps(21)]), ["parameter \"mix\": steps was 11, now 21"]);
    let clap = faults(&[gain().with_normalized_in(HostSpace::CLAP), cutoff(), mix()]);
    assert_eq!(clap, ["parameter \"gain\": normalized_in was -, now clap"]);
    let aax = faults(&[gain().with_aax_id("other"), cutoff(), mix()]);
    assert_eq!(aax, ["parameter \"gain\": aax_id was gain, now other"]);
}

#[test]
fn pinned_at_the_released_positions_a_table_may_be_reordered() {
    check_param_table(
        &write_param_table(&[gain(), cutoff(), mix()]),
        &[mix().with_host_id(2), width().with_host_id(3), gain().with_host_id(0), cutoff().with_host_id(1)],
    )
    .unwrap();
    let wrong = faults(&[mix().with_host_id(2), gain().with_host_id(7), cutoff().with_host_id(1)]);
    assert_eq!(wrong.len(), 3, "one per format: {wrong:?}");
    assert!(wrong[0].contains("\"gain\": clap_id was 0, now 7"), "{wrong:?}");
}

#[test]
fn a_table_that_is_not_one_is_refused() {
    assert!(check_param_table("", &[gain()]).is_err());
    let newer = write_param_table(&[gain()]).replace("format 1:", "format 2:");
    assert!(check_param_table(&newer, &[gain()]).is_err());
    let cut = write_param_table(&[gain()]).replace("\tgain\n", "\n");
    assert!(check_param_table(&cut, &[gain()]).unwrap_err()[0].contains("11 columns"));
    let tab = ParamInfo::new("a\tb", "Tab", 0.0, 1.0, 0.0, Unit::None);
    assert!(check_param_table(&write_param_table(&[]), std::slice::from_ref(&tab)).is_err());
    assert!(std::panic::catch_unwind(|| write_param_table(&[tab])).is_err());
}

#[test]
fn ids_are_checked() {
    let named = |id| ParamInfo::new(id, "Some name", 0.0, 1.0, 0.0, Unit::None);
    check_param_ids(&[gain(), cutoff(), named("1234567890123456789012345678901")]).unwrap();
    let long = check_param_ids(&[gain(), named("12345678901234567890123456789012")]).unwrap_err();
    assert!(long.len() == 1 && long[0].contains("12345678901234567890123456789012"), "{long:?}");
    assert!(check_param_ids(&[named("")]).unwrap_err()[0].contains("Some name"));
    assert_eq!(check_param_ids(&[gain(), cutoff(), gain()]).unwrap_err(), ["parameters 0 and 2 both have the id \"gain\""]);
}
