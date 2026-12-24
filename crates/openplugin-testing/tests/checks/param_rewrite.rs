use openplugin::prelude::*;
use openplugin_testing::{check_param_rewrite, DeterminismOptions};

static PARAMS: [ParamInfo; 3] = [
    ParamInfo::new("gain", "Gain", 0.0, 2.0, 1.0, Unit::None),
    ParamInfo::new("tone", "Tone", 0.0, 1.0, 0.5, Unit::None),
    // `param` gives NaN here: writing it back would be the test's fault.
    ParamInfo::new("level", "Level", 0.0, 1.0, 0.0, Unit::None).with_flag(ParamFlags::READ_ONLY),
];
static INFO: PluginInfo = PluginInfo::new("test.rewrite", "Rewrite", "test", "0", Category::Utility, &PARAMS);

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    ClearsFilter,
    RestartsSmoother,
}

struct Tone {
    fault: Fault,
    gain: f32,
    smooth: f32,
    tone: f32,
    state: [f32; 2],
}

fn tone(fault: Fault) -> impl Fn() -> Tone {
    move || Tone { fault, gain: 1.0, smooth: 1.0, tone: 0.5, state: [0.0; 2] }
}

impl Plugin for Tone {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {
        (self.smooth, self.state) = (self.gain, [0.0; 2]);
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        match id {
            "gain" => {
                self.gain = PARAMS[0].clamp(value);
                if self.fault == Fault::RestartsSmoother {
                    self.smooth = 0.0;
                }
            }
            "tone" => {
                self.tone = PARAMS[1].clamp(value);
                if self.fault == Fault::ClearsFilter {
                    self.state = [0.0; 2];
                }
            }
            "level" => panic!("a read-only parameter was written"),
            _ => return false,
        }
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        match id {
            "gain" => Some(self.gain),
            "tone" => Some(self.tone),
            "level" => Some(f32::NAN),
            _ => None,
        }
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        for i in 0..frames {
            self.smooth += 0.01 * (self.gain - self.smooth);
            for (channel, state) in io.iter_mut().zip(&mut self.state) {
                *state += self.tone * (channel[i] - *state);
                channel[i] = *state * self.smooth;
            }
        }
    }
}

fn check(fault: Fault, except: &[&str]) -> Result<(), String> {
    let mut options = DeterminismOptions::default();
    options.frames = 4096;
    check_param_rewrite(tone(fault), except, &options)
}

#[test]
fn a_correct_plugin_passes() {
    check(Fault::None, &[]).unwrap();
}

#[test]
fn a_cleared_filter_fails_unless_it_is_left_out() {
    // The filter is empty before the first block, so the first sample that differs is in the second.
    let message = check(Fault::ClearsFilter, &[]).unwrap_err();
    assert!(message.contains("\"tone\"") && message.contains("channel 0, sample 512"), "{message}");
    check(Fault::ClearsFilter, &["tone"]).unwrap();
}

#[test]
fn a_restarted_smoother_fails() {
    let message = check(Fault::RestartsSmoother, &[]).unwrap_err();
    assert!(message.contains("\"gain\"") && message.contains("sample 0 "), "{message}");
}

#[test]
fn an_unknown_id_is_an_error() {
    assert!(check(Fault::None, &["tune"]).unwrap_err().contains("\"tune\""));
}
