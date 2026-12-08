//! A declicker `Plugin` built from `Declick`, run through
//! `openplugin-testing`'s conformance kit: every sample rate and block size,
//! hostile input, parameter fuzz, reset, state, layouts, the allocation check
//! on the audio path and the reported latency. A second test counts
//! allocations while real clicks and crackle are being repaired, which the
//! kit's noise does not reach.

use openplugin_core::{Category, NotePorts, ParamInfo, Plugin, PluginInfo, Tail, Unit, MAX_AUDIO_CHANNELS};
use openplugin_dsp::{Declick, DeclickConfig, DeclickMode, DeclickParams};
use openplugin_testing::{alloc, conformance, Check, Options, Status};

openplugin_testing::install_allocator!();

static PARAMS: [ParamInfo; 3] = [
    ParamInfo::new("sensitivity", "Sensitivity", 0.0, 1.0, 0.5, Unit::None),
    ParamInfo::new("crackle", "Crackle", 0.0, 1.0, 0.0, Unit::Toggle),
    ParamInfo::new("monitor", "Listen to removed", 0.0, 1.0, 0.0, Unit::Toggle),
];

static INFO: PluginInfo =
    PluginInfo::new("test.declick", "Test Declick", "test", "0", Category::Other, &PARAMS);

struct Declicker {
    declick: Declick,
    values: [f32; 3],
}

impl Default for Declicker {
    fn default() -> Self {
        let mut p = Self { declick: Declick::new(DeclickConfig::new(48_000.0, 2)), values: [0.5, 0.0, 0.0] };
        p.apply();
        p
    }
}

impl Declicker {
    fn apply(&mut self) {
        let [sensitivity, crackle, monitor] = self.values;
        self.declick.set_params(DeclickParams {
            sensitivity,
            mode: if crackle >= 0.5 { DeclickMode::Crackle } else { DeclickMode::Clicks },
            monitor_removed: monitor >= 0.5,
        });
    }
}

impl Plugin for Declicker {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        // Allocates: prepare is not the audio path.
        let channels = channels.clamp(1, MAX_AUDIO_CHANNELS);
        self.declick = Declick::new(DeclickConfig::new(sample_rate, channels));
        self.apply();
    }
    fn reset(&mut self) {
        self.declick.reset();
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
        self.declick.latency()
    }
    fn tail(&self) -> Tail {
        Tail::None
    }
    fn state_is_parameters_only(&self) -> bool {
        true
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        self.declick.process(io, frames);
    }
}

fn options() -> Options {
    let mut o = if cfg!(debug_assertions) { Options::quick() } else { Options::default() };
    o.strict_denormals = true;
    o.strict_hostile_output = true;
    o.verify_latency_by_impulse = true;
    o
}

#[test]
fn declick_plugin_passes_the_conformance_kit() {
    let report = conformance(Declicker::default, options());
    println!("{report}");
    report.assert_pass();
    assert_eq!(report.status(Check::NoAlloc), Status::Pass);
    assert_eq!(report.status(Check::NoDenormals), Status::Pass);
    assert_eq!(report.status(Check::Latency), Status::Pass);
}

#[test]
fn repairing_does_not_allocate() {
    // a tone with a tick every 300 samples, some long events, NaN and infinity
    let mut x: Vec<f32> = (0..32_768).map(|i| 0.2 * (i as f32 * 0.031).sin()).collect();
    for i in (300..x.len()).step_by(300) {
        x[i] += 0.6;
    }
    for v in &mut x[10_000..10_080] {
        *v = -0.9;
    }
    x[20_000] = f32::NAN;
    x[20_500] = f32::INFINITY;
    let mut d = Declick::new(DeclickConfig::new(48_000.0, 2));
    let mut left = x.clone();
    let mut right = x.clone();
    let (_, counts) = alloc::measure(|| {
        for (i, mode) in [DeclickMode::Clicks, DeclickMode::Crackle].into_iter().enumerate() {
            d.set_params(DeclickParams { sensitivity: 1.0, mode, monitor_removed: i == 1 });
            for (l, r) in left.chunks_mut(333).zip(right.chunks_mut(333)) {
                let n = l.len();
                d.process(&mut [l, r], n);
            }
            d.reset();
        }
    });
    assert_eq!((counts.allocs, counts.frees), (0, 0), "the audio path allocated");
    assert!(left.iter().chain(&right).all(|v| v.is_finite()));
    assert!(alloc::is_installed(), "allocator hook is not live");
}
