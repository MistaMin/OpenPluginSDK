use openplugin::prelude::*;
use openplugin_testing::{check_presets, PresetOptions};

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", 0.0, 100.0, 1.0, Unit::None)];
static EFFECT: PluginInfo = PluginInfo::new("test.presets", "Presets", "test", "0", Category::Utility, &PARAMS);
static INSTRUMENT: PluginInfo = PluginInfo::new("test.synth", "Synth", "test", "0", Category::Instrument, &PARAMS);

type Bank = &'static [(&'static str, &'static [f32])];

/// A gain, or an instrument that holds a constant level while a note is down.
struct Preset {
    bank: Bank,
    instrument: bool,
    gain: f32,
    gate: bool,
}

fn effect(bank: Bank) -> impl Fn() -> Preset {
    move || Preset { bank, instrument: false, gain: 1.0, gate: false }
}

impl Plugin for Preset {
    fn info(&self) -> &'static PluginInfo {
        if self.instrument { &INSTRUMENT } else { &EFFECT }
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {
        self.gate = false;
    }
    fn set_param(&mut self, _: &str, value: f32) -> bool {
        self.gain = PARAMS[0].clamp(value);
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        Some(self.gain)
    }
    fn note_on(&mut self, _: usize, _: u8, _: u8) {
        self.gate = true;
    }
    fn note_off(&mut self, _: usize, _: u8) {
        self.gate = false;
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        for sample in io.iter_mut().flat_map(|c| &mut c[..frames]) {
            // The instrument adds its voice to its input, as one on a stereo track may.
            *sample = if self.instrument {
                *sample + if self.gate { 0.2 * self.gain } else { 0.0 }
            } else {
                *sample * self.gain
            };
        }
    }
    fn preset_count(&self) -> usize {
        self.bank.len()
    }
    fn preset_name(&self, index: usize) -> &'static str {
        self.bank[index].0
    }
    fn preset_values(&self, index: usize) -> Option<&'static [f32]> {
        Some(self.bank[index].1).filter(|v| *v != [-1.0])
    }
}

fn faults(bank: Bank) -> Vec<String> {
    check_presets(effect(bank), &PresetOptions::default()).unwrap_err()
}

#[test]
fn good_presets_and_none_at_all_pass() {
    check_presets(effect(&[("Soft", &[0.5]), ("Unity", &[1.0]), ("Loud", &[4.0])]), &PresetOptions::default()).unwrap();
    check_presets(effect(&[]), &PresetOptions::default()).unwrap();
    check_presets(example_editor::EditorGain::default, &PresetOptions::default()).unwrap();
}

#[test]
fn each_fault_names_its_preset() {
    let bank: Bank = &[
        ("Good", &[1.0]),
        ("Silent", &[0.0]),
        ("Wild", &[90.0]),
        ("Short", &[]),
        ("Good", &[2.0]),
        ("Range", &[101.0]),
        ("", &[1.0]),
        ("Missing", &[-1.0]),
    ];
    let found = faults(bank);
    let want = [
        "preset 1 \"Silent\": silent",
        "preset 2 \"Wild\": too loud",
        "preset 3 \"Short\": 0 values for 1 parameters",
        "preset 4 \"Good\": an earlier preset",
        "preset 5 \"Range\": \"gain\" is 101, outside 0..100",
        "preset 5 \"Range\": too loud",
        "preset 6 \"\": it has no name",
        "preset 7 \"Missing\": preset_values is None",
    ];
    assert_eq!(found.len(), want.len(), "{found:#?}");
    for (found, want) in found.iter().zip(want) {
        assert!(found.starts_with(want), "{found} is not {want}");
    }
}

#[test]
fn an_instrument_must_sound_with_its_note_alone() {
    let synth = |gain: &'static [(&'static str, &'static [f32])]| move || Preset { instrument: true, ..effect(gain)() };
    check_presets(synth(&[("Lead", &[1.0])]), &PresetOptions::default()).unwrap();
    let silent = check_presets(synth(&[("Broken", &[0.0])]), &PresetOptions::default()).unwrap_err();
    assert!(silent[0].starts_with("preset 0 \"Broken\": silent"), "{silent:?}");
}
