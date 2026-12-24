use openplugin::core::ControlGrid;
use openplugin::prelude::*;
use openplugin_testing::{check_automation_blocks, check_block_invariance, check_reset_after_write, check_reset_is_fresh, DeterminismOptions};

static PARAMS: [ParamInfo; 3] = [
    ParamInfo::new("mode", "Mode", 0.0, 1.0, 0.0, Unit::Toggle),
    ParamInfo::new("gain", "Gain", 0.0, 1.0, 0.25, Unit::None),
    ParamInfo::new("level", "Level", 0.0, 1.0, 0.0, Unit::None).with_flag(ParamFlags::READ_ONLY),
];
static INFO: PluginInfo = PluginInfo::new("test.moves", "Moves", "test", "0", Category::Utility, &PARAMS);

/// When the gain takes its next step to the target.
#[derive(Clone, Copy, PartialEq)]
enum Glide {
    PerBlock,
    /// Every 32 samples, counted from the start of the block.
    FromBlockStart,
    /// Every 32 samples on a `ControlGrid`.
    OnGrid,
    PerSample,
}

/// What `reset` forgets.
#[derive(Clone, Copy, PartialEq)]
enum Forgets {
    Nothing,
    Glide,
    /// The mode changes the latency; it takes effect at the end of the next block.
    Latency,
}

struct Gain {
    glide: Glide,
    forgets: Forgets,
    mode: f32,
    target: f32,
    gain: f32,
    grid: ControlGrid,
    latency: usize,
}

fn gain(glide: Glide, forgets: Forgets) -> impl Fn() -> Gain {
    move || Gain { glide, forgets, mode: 0.0, target: 0.25, gain: 0.25, grid: ControlGrid::new(32), latency: 0 }
}

impl Gain {
    fn step(&mut self, share: f32) {
        self.gain += share * (self.target - self.gain);
    }
    fn wanted_latency(&self) -> usize {
        64 * self.mode as usize
    }
}

impl Plugin for Gain {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {
        self.grid.reset();
        if self.forgets != Forgets::Glide {
            self.gain = self.target;
        }
        if self.forgets != Forgets::Latency {
            self.latency = self.wanted_latency();
        }
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        match id {
            "mode" => self.mode = value,
            "gain" => self.target = value,
            "level" => panic!("a read-only parameter was written"),
            _ => return false,
        }
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        match id {
            "mode" => Some(self.mode),
            "gain" => Some(self.target),
            "level" => Some(0.0),
            _ => None,
        }
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        if self.glide == Glide::PerBlock {
            self.step(0.2);
        }
        let mut left = 0;
        for i in 0..frames {
            match self.glide {
                Glide::PerBlock => {}
                Glide::FromBlockStart if i % 32 == 0 => self.step(0.2),
                Glide::FromBlockStart => {}
                Glide::OnGrid => {
                    if left == 0 {
                        let (len, due) = self.grid.step(frames - i).expect("samples are left");
                        left = len;
                        if due {
                            self.step(0.2);
                        }
                    }
                    left -= 1;
                }
                Glide::PerSample => self.step(0.01),
            }
            io.iter_mut().for_each(|channel| channel[i] *= self.gain);
        }
        self.latency = self.wanted_latency();
    }
    fn latency(&self) -> usize {
        self.latency
    }
}

fn options() -> DeterminismOptions {
    let mut options = DeterminismOptions::default();
    options.frames = 12_000;
    options
}

#[test]
fn a_glide_on_a_grid_or_per_sample_passes_both() {
    for glide in [Glide::OnGrid, Glide::PerSample] {
        check_automation_blocks(gain(glide, Forgets::Nothing), &[], &options()).unwrap();
        check_reset_after_write(gain(glide, Forgets::Nothing), &[], &options()).unwrap();
    }
}

#[test]
fn a_glide_that_follows_the_blocks_fails() {
    // The check without moves sees neither of them.
    for glide in [Glide::PerBlock, Glide::FromBlockStart] {
        let make = gain(glide, Forgets::Nothing);
        check_block_invariance(&make, &options()).unwrap();
        let message = check_automation_blocks(&make, &[], &options()).unwrap_err();
        // The first step of each glide is the same; with blocks of 1 the second comes one sample later.
        assert!(message.contains("\"gain\" jumps to 1 at sample 4000 and to 0 at sample 8000"), "{message}");
        assert!(message.contains("in blocks of 1, channel 0, sample 4001 "), "{message}");
        check_automation_blocks(&make, &["gain"], &options()).unwrap();
        let mut loose = options();
        loose.tolerance = 0.5;
        check_automation_blocks(&make, &[], &loose).unwrap();
    }
}

#[test]
fn a_reset_that_forgets_a_glide_or_the_latency_fails() {
    let make = gain(Glide::PerSample, Forgets::Glide);
    check_reset_is_fresh(&make, &options()).unwrap();
    let message = check_reset_after_write(&make, &[], &options()).unwrap_err();
    assert!(message.starts_with("after `reset`, 1 ms after parameter \"gain\" went to 1, channel 0, sample 0 is "), "{message}");
    check_reset_after_write(&make, &["gain"], &options()).unwrap();

    let make = gain(Glide::PerSample, Forgets::Latency);
    check_reset_is_fresh(&make, &options()).unwrap();
    let message = check_reset_after_write(&make, &[], &options()).unwrap_err();
    assert!(message.contains("\"mode\" went to 1, latency() is 64 instead of the 0 of a new instance"), "{message}");
}

#[test]
fn an_unknown_id_is_an_error() {
    let make = gain(Glide::PerSample, Forgets::Nothing);
    assert!(check_automation_blocks(&make, &["gian"], &options()).unwrap_err().contains("\"gian\""));
    assert!(check_reset_after_write(&make, &["gian"], &options()).unwrap_err().contains("\"gian\""));
}
