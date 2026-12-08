//! A small pop remover over `Depop`, run through the SDK conformance kit:
//! sample rates, block sizes, hostile input, parameter fuzz, state, layouts,
//! latency, tail and no allocation on the audio path.

use openplugin_core::{
    Category, MAX_AUDIO_CHANNELS, NotePorts, ParamInfo, Plugin, PluginInfo, Tail, Unit,
};
use openplugin_dsp::{Depop, DepopMode, DepopParams, MAX_DEPOP_HIGHPASS_HZ, MIN_DEPOP_HIGHPASS_HZ};
use openplugin_testing::{Check, Options, Status, conformance};

openplugin_testing::install_allocator!();

static PARAMS: [ParamInfo; 4] = [
    ParamInfo::new("mode", "Mode", 0.0, 1.0, 1.0, Unit::None).with_steps(2),
    ParamInfo::new("sensitivity", "Sensitivity", 0.0, 1.0, 0.5, Unit::None),
    ParamInfo::new(
        "highpass",
        "High-pass",
        MIN_DEPOP_HIGHPASS_HZ,
        MAX_DEPOP_HIGHPASS_HZ,
        120.0,
        Unit::Hz,
    ),
    ParamInfo::new("monitor", "Monitor", 0.0, 1.0, 0.0, Unit::None).with_steps(2),
];

static INFO: PluginInfo = PluginInfo::new(
    "test.depop",
    "Test Depop",
    "test",
    "0",
    Category::Other,
    &PARAMS,
);

struct DepopPlugin {
    depop: Depop,
    values: [f32; 4],
}

impl Default for DepopPlugin {
    fn default() -> Self {
        Self {
            depop: Depop::new(48_000.0, 2),
            values: [1.0, 0.5, 120.0, 0.0],
        }
    }
}

impl DepopPlugin {
    fn apply(&mut self) {
        self.depop.set_params(DepopParams {
            mode: if self.values[0] < 0.5 {
                DepopMode::Thump
            } else {
                DepopMode::Plosive
            },
            sensitivity: self.values[1],
            highpass_hz: self.values[2],
            monitor: self.values[3] >= 0.5,
        });
    }
}

impl Plugin for DepopPlugin {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.depop = Depop::new(sample_rate, channels.clamp(1, MAX_AUDIO_CHANNELS));
        self.apply();
        self.depop.reset();
    }

    fn reset(&mut self) {
        self.depop.reset();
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
        self.depop.latency()
    }

    fn tail(&self) -> Tail {
        // The estimate of an event reaches past the last sample by less than
        // the look-ahead.
        Tail::Finite(self.depop.latency() as u32)
    }

    fn state_is_parameters_only(&self) -> bool {
        true
    }

    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        let mut channels: [&mut [f32]; MAX_AUDIO_CHANNELS] =
            std::array::from_fn(|_| &mut [] as &mut [f32]);
        let used = io.len().min(MAX_AUDIO_CHANNELS);
        for (slot, buffer) in channels.iter_mut().zip(io.iter_mut()) {
            let n = frames.min(buffer.len());
            *slot = &mut buffer[..n];
        }
        self.depop.process(&mut channels[..used]);
    }
}

fn options() -> Options {
    // Strict denormals and every rate: the task-30c requirement. The full kit
    // runs in both profiles; the release run is the check.
    Options {
        strict_denormals: true,
        ..Options::default()
    }
}

#[test]
fn depop_plugin_passes_the_conformance_kit() {
    let report = conformance(DepopPlugin::default, options());
    println!("{report}");
    report.assert_pass();
    assert_eq!(report.status(Check::NoAlloc), Status::Pass);
    assert_eq!(report.status(Check::Latency), Status::Pass);
}
