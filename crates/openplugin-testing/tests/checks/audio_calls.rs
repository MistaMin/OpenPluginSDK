use openplugin::core::{Expression, ExpressionSet, NoteRef};
use openplugin::prelude::*;
use openplugin_testing::{check_audio_calls, conformance, Options};

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", 0.0, 2.0, 1.0, Unit::None).with_flag(ParamFlags::MODULATABLE)];
static INFO: PluginInfo = PluginInfo::new("test.calls", "Calls", "test", "0", Category::Utility, &PARAMS);

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    MetersAllocate,
    ExpressionPanics,
    TailAllocates,
    ModulationAllocates,
    F64Allocates,
    NotesNeverEnd,
}

struct Gain {
    fault: Fault,
    notes: bool,
    gain: f32,
}

fn gain(fault: Fault) -> impl Fn() -> Gain {
    move || Gain { fault, notes: true, gain: 1.0 }
}

impl Gain {
    fn allocate_if(&self, fault: Fault) {
        if self.fault == fault {
            drop(std::hint::black_box(Box::new([0u8; 64])));
        }
    }
}

impl Plugin for Gain {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id == "gain" {
            self.gain = PARAMS[0].clamp(value);
        }
        id == "gain"
    }
    fn param(&self, id: &str) -> Option<f32> {
        (id == "gain").then_some(self.gain)
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        io.iter_mut().flat_map(|c| &mut c[..frames]).for_each(|s| *s *= self.gain);
    }
    fn supports_f64(&self) -> bool {
        self.fault == Fault::F64Allocates
    }
    fn process_f64(&mut self, _: &mut [&mut [f64]], _: usize) {
        self.allocate_if(Fault::F64Allocates);
    }
    fn note_ports(&self) -> NotePorts {
        NotePorts { input: self.notes, output: false }
    }
    fn note_expressions(&self) -> ExpressionSet {
        ExpressionSet::NONE.with(Expression::Tuning)
    }
    fn note_expression(&mut self, _: usize, _: NoteRef, expression: Expression, _: f32) {
        assert!(expression == Expression::Tuning, "the plugin does not list {expression:?}");
        assert!(self.fault != Fault::ExpressionPanics, "no voice");
    }
    fn param_modulation(&mut self, _: usize, _: usize, _: NoteRef, _: f32) {
        self.allocate_if(Fault::ModulationAllocates);
    }
    fn pull_note_end(&mut self) -> Option<NoteRef> {
        (self.fault == Fault::NotesNeverEnd).then_some(NoteRef::ALL)
    }
    fn meters(&self) -> MeterFrame {
        self.allocate_if(Fault::MetersAllocate);
        MeterFrame::SILENT
    }
    fn tail(&self) -> Tail {
        self.allocate_if(Fault::TailAllocates);
        Tail::None
    }
}

#[test]
fn a_plain_gain_passes() {
    check_audio_calls(gain(Fault::None)).unwrap();
    check_audio_calls(example_editor::EditorGain::default).unwrap();
}

#[test]
fn each_faulty_call_is_named_alone() {
    for (fault, want) in [
        (Fault::MetersAllocate, "meters made 1 allocations and 1 frees in one call"),
        (Fault::ExpressionPanics, "note_expression panicked: no voice"),
        (Fault::TailAllocates, "tail made 1 allocations"),
        (Fault::ModulationAllocates, "param_modulation made 1 allocations"),
        (Fault::NotesNeverEnd, "pull_note_end never returned None"),
    ] {
        let faults = check_audio_calls(gain(fault)).unwrap_err();
        assert!(faults.len() == 1 && faults[0].starts_with(want), "{faults:?} is not {want}");
    }
    // The default `process_buses_f64` calls `process_f64`.
    let faults = check_audio_calls(gain(Fault::F64Allocates)).unwrap_err();
    assert!(faults.len() == 2 && faults[0].starts_with("process_f64 made"), "{faults:?}");
}

#[test]
fn a_plugin_without_a_note_input_gets_no_expression() {
    check_audio_calls(|| Gain { notes: false, ..gain(Fault::ExpressionPanics)() }).unwrap();
}

/// Why the check exists: the suite never makes these calls.
#[test]
fn conformance_does_not_see_these_faults() {
    let options = Options { sample_rates: vec![48_000.0], block_sizes: vec![64], ..Options::quick() };
    conformance(gain(Fault::MetersAllocate), options.clone()).assert_pass();
    conformance(gain(Fault::ExpressionPanics), options).assert_pass();
}
