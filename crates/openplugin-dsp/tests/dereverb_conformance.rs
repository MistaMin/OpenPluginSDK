//! A tiny dereverb `Plugin` built from `Dereverb`, run through
//! `openplugin-testing`'s conformance kit: every sample rate and block size,
//! hostile input, parameter fuzz, state, layouts, the allocation check on the
//! audio path, and the latency check by impulse against `Plugin::latency`.

use openplugin_core::{Category, NotePorts, ParamInfo, Plugin, PluginInfo, Tail, Unit, MAX_AUDIO_CHANNELS};
use openplugin_dsp::{Dereverb, DereverbParams};
use openplugin_testing::{conformance, Check, Options, Status};

openplugin_testing::install_allocator!();

static PARAMS: [ParamInfo; 3] = [
    ParamInfo::new("t60", "Reverb time", 0.2, 5.0, 1.0, Unit::Seconds),
    ParamInfo::new("amount", "Amount", 0.0, 2.0, 1.0, Unit::None),
    ParamInfo::new("floor", "Floor", -60.0, 0.0, -18.0, Unit::Db),
];

static INFO: PluginInfo = PluginInfo::new(
    "test.dereverb",
    "Test Dereverb",
    "test",
    "0",
    Category::Other,
    &PARAMS,
);

struct Plug {
    dereverb: Dereverb,
    values: [f32; 3],
}

impl Default for Plug {
    fn default() -> Self {
        Self { dereverb: Dereverb::new(48_000.0, 2).unwrap(), values: [1.0, 1.0, -18.0] }
    }
}

impl Plug {
    fn apply(&mut self) {
        let [t60_s, amount, floor_db] = self.values;
        self.dereverb.set_params(DereverbParams { t60_s, amount, floor_db });
    }
}

impl Plugin for Plug {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        // Allocates: prepare is not the audio path.
        self.dereverb = Dereverb::new(sample_rate, channels.clamp(1, MAX_AUDIO_CHANNELS)).unwrap();
        self.apply();
    }
    fn reset(&mut self) {
        self.dereverb.reset();
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        let Some(i) = PARAMS.iter().position(|p| p.id == id) else { return false };
        self.values[i] = PARAMS[i].clamp(value);
        self.apply();
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        PARAMS.iter().position(|p| p.id == id).map(|i| self.values[i])
    }
    fn note_ports(&self) -> NotePorts {
        NotePorts { input: false, output: false }
    }
    fn latency(&self) -> usize {
        self.dereverb.latency()
    }
    fn tail(&self) -> Tail {
        // The input sits in the frame for one frame, and leaves over another.
        Tail::Finite((2 * self.dereverb.latency() + 256) as u32)
    }
    fn state_is_parameters_only(&self) -> bool {
        true
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        for (ch, buf) in io.iter_mut().enumerate().take(self.dereverb.channels()) {
            let n = frames.min(buf.len());
            self.dereverb.process_in_place(ch, &mut buf[..n]);
        }
    }
}

fn options() -> Options {
    if cfg!(debug_assertions) { Options::quick() } else { Options::default() }
}

#[test]
fn dereverb_plugin_passes_the_conformance_kit() {
    let report = conformance(Plug::default, options());
    println!("{report}");
    report.assert_pass();
    assert_eq!(report.status(Check::NoAlloc), Status::Pass);
    assert_eq!(report.status(Check::Latency), Status::Pass);
}
