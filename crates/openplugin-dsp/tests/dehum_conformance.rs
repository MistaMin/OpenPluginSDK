//! A small dehum plug-in over `Dehum`, run through the SDK conformance kit:
//! sample rates, block sizes, hostile input, parameter fuzz, state, layouts,
//! zero latency and no allocation on the audio path.

use openplugin_core::{
    Category, MAX_AUDIO_CHANNELS, NotePorts, ParamInfo, Plugin, PluginInfo, Tail, Unit,
};
use openplugin_dsp::{Dehum, DehumParams, MAX_HUM_HARMONICS, Mains};
use openplugin_testing::{Check, Options, Status, conformance};

openplugin_testing::install_allocator!();

static PARAMS: [ParamInfo; 4] = [
    // Default 50 Hz, so that the notches run in every check of the kit.
    ParamInfo::new("mains", "Mains", 0.0, 2.0, 0.0, Unit::None).with_steps(3),
    ParamInfo::new(
        "harmonics",
        "Harmonics",
        1.0,
        MAX_HUM_HARMONICS as f32,
        16.0,
        Unit::None,
    )
    .with_steps(MAX_HUM_HARMONICS as u32),
    ParamInfo::new("width", "Notch width", 0.25, 20.0, 1.0, Unit::Hz),
    ParamInfo::new("depth", "Depth", 0.0, 60.0, 48.0, Unit::Db),
];

static INFO: PluginInfo = PluginInfo::new(
    "test.dehum",
    "Test Dehum",
    "test",
    "0",
    Category::Other,
    &PARAMS,
);

struct DehumPlugin {
    dehum: Dehum,
    values: [f32; 4],
    channels: usize,
}

impl Default for DehumPlugin {
    fn default() -> Self {
        let mut plugin = Self {
            dehum: Dehum::new(48_000.0, 2),
            values: [0.0, 16.0, 1.0, 48.0],
            channels: 2,
        };
        plugin.apply();
        plugin
    }
}

impl DehumPlugin {
    fn apply(&mut self) {
        let mains = match self.values[0].round() as i32 {
            0 => Mains::Hz50,
            1 => Mains::Hz60,
            _ => Mains::Auto,
        };
        self.dehum.set_params(DehumParams {
            mains,
            harmonics: self.values[1].round() as usize,
            width_hz: self.values[2],
            depth_db: self.values[3],
        });
    }
}

impl Plugin for DehumPlugin {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.channels = channels.clamp(1, MAX_AUDIO_CHANNELS);
        self.dehum = Dehum::new(sample_rate, self.channels);
        self.apply();
    }

    fn reset(&mut self) {
        self.dehum.reset();
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        let Some(i) = PARAMS.iter().position(|p| p.id == id) else {
            return false;
        };
        self.values[i] = PARAMS[i].clamp(value);
        self.apply();
        true
    }

    fn param(&self, id: &str) -> Option<f32> {
        PARAMS
            .iter()
            .position(|p| p.id == id)
            .map(|i| self.values[i])
    }

    fn note_ports(&self) -> NotePorts {
        NotePorts {
            input: false,
            output: false,
        }
    }

    fn latency(&self) -> usize {
        0
    }

    fn tail(&self) -> Tail {
        Tail::Infinite
    }

    fn state_is_parameters_only(&self) -> bool {
        true
    }

    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        for (channel, buffer) in io.iter_mut().enumerate().take(self.channels) {
            let n = frames.min(buffer.len());
            self.dehum.process_in_place(channel, &mut buffer[..n]);
        }
    }
}

fn options() -> Options {
    let mut o = if cfg!(debug_assertions) {
        Options::quick()
    } else {
        Options::default()
    };
    o.strict_denormals = true;
    o.strict_hostile_output = true;
    o.verify_latency_by_impulse = true;
    o
}

#[test]
fn dehum_plugin_passes_the_conformance_kit() {
    let report = conformance(DehumPlugin::default, options());
    println!("{report}");
    report.assert_pass();
    assert_eq!(report.status(Check::NoAlloc), Status::Pass);
    assert_eq!(report.status(Check::Latency), Status::Pass);
}
