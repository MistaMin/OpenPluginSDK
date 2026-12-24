use openplugin::prelude::*;
use openplugin_testing::{check_block_invariance, check_reset_is_fresh, DeterminismOptions};

static INFO: PluginInfo = PluginInfo::new("test.determinism", "Determinism", "test", "0", Category::Utility, &[]);

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    /// Fades in with one step per block.
    StepsPerBlock,
    /// `reset` leaves the filter state of the right channel.
    ForgetsRight,
    /// Puts out a NaN at frame 100 of every run.
    Nan,
}

/// A one-pole low-pass with a fade-in.
struct Filter {
    fault: Fault,
    fade: f32,
    state: [f32; 2],
    played: usize,
}

fn filter(fault: Fault) -> Filter {
    Filter { fault, fade: 0.0, state: [0.0; 2], played: 0 }
}

impl Plugin for Filter {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {
        self.fade = 0.0;
        self.played = 0;
        self.state[0] = 0.0;
        if self.fault != Fault::ForgetsRight {
            self.state[1] = 0.0;
        }
    }
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        if self.fault == Fault::StepsPerBlock {
            self.fade += 0.1 * (1.0 - self.fade);
        }
        for i in 0..frames {
            if self.fault != Fault::StepsPerBlock {
                self.fade += 0.1 * (1.0 - self.fade);
            }
            for (channel, state) in io.iter_mut().zip(&mut self.state) {
                *state += 0.2 * (channel[i] - *state);
                channel[i] = if self.fault == Fault::Nan && self.played == 100 { f32::NAN } else { *state * self.fade };
            }
            self.played += 1;
        }
    }
}

fn options() -> DeterminismOptions {
    let mut options = DeterminismOptions::default();
    options.frames = 4096;
    options
}

#[test]
fn a_correct_plugin_passes_both() {
    check_block_invariance(|| filter(Fault::None), &options()).unwrap();
    check_reset_is_fresh(|| filter(Fault::None), &options()).unwrap();
    check_block_invariance(example_editor::EditorGain::default, &options()).unwrap();
}

#[test]
fn a_step_per_block_fails_block_invariance() {
    let m = check_block_invariance(|| filter(Fault::StepsPerBlock), &options()).unwrap_err();
    // Frame 0 has had one step in both renders, frame 1 has not.
    assert_eq!((m.case.as_str(), m.channel, m.frame), ("blocks of 1", 0, 1));
    let mut loose = options();
    loose.tolerance = 1.0;
    check_block_invariance(|| filter(Fault::StepsPerBlock), &loose).unwrap();
}

#[test]
fn a_forgotten_filter_state_fails_reset() {
    let m = check_reset_is_fresh(|| filter(Fault::ForgetsRight), &options()).unwrap_err();
    assert_eq!((m.case.as_str(), m.channel, m.frame), ("after reset", 1, 0));
}

#[test]
fn nan_never_counts_as_equal() {
    let m = check_block_invariance(|| filter(Fault::Nan), &options()).unwrap_err();
    assert_eq!((m.channel, m.frame), (0, 100));
    assert!(m.expected.is_nan() && m.got.is_nan());
}
