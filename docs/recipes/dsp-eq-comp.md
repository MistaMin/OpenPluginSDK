# Recipe: Stereo EQ and bus compressor

A zero-allocation stereo EQ + linked bus compressor [`Plugin`] chaining [`Svf`], [`Dynamics`], and a latency-aligned [`SoftBypass`] with pre-allocated dry scratch buffers.

See [../modules/dsp-filters.md](../modules/dsp-filters.md), [../modules/dsp-dynamics.md](../modules/dsp-dynamics.md), and [../modules/dsp-base-util.md](../modules/dsp-base-util.md).

```rust
use openplugin::dsp::{effective_rate, Dynamics, DynamicsParams, SoftBypass, Svf, SvfMode};
use openplugin::prelude::*;

static PARAMS: [ParamInfo; 3] = [
    ParamInfo::new("gain_db", "Bell Gain", -12.0, 12.0, 3.0, Unit::Db),
    ParamInfo::new("thresh_db", "Threshold", -40.0, 0.0, -18.0, Unit::Db),
    ParamInfo::new("bypass", "Bypass", 0.0, 1.0, 0.0, Unit::Toggle),
];

static INFO: PluginInfo = PluginInfo::new(
    "com.example.eq-comp",
    "EQ + Comp",
    "Example",
    "1.0.0",
    Category::Dynamics,
    &PARAMS,
);

struct EqComp {
    sample_rate: f32,
    gain_db: f32,
    thresh_db: f32,
    bypassed: bool,
    eq: [Svf; 2],
    comp: Dynamics,
    bypass: SoftBypass,
    dry: [Vec<f32>; 2],
}

impl EqComp {
    fn new() -> Self {
        Self {
            sample_rate: 48_000.0,
            gain_db: 3.0,
            thresh_db: -18.0,
            bypassed: false,
            eq: [Svf::new(), Svf::new()],
            comp: Dynamics::new(48_000.0),
            bypass: SoftBypass::prepare(2, 0, 48_000.0),
            dry: [Vec::new(), Vec::new()],
        }
    }

    fn update_eq(&mut self) {
        for f in &mut self.eq {
            f.configure(SvfMode::Bell, self.sample_rate, 1_000.0, 0.8, self.gain_db);
        }
    }

    fn update_comp(&mut self) {
        self.comp.set_sample_rate(self.sample_rate);
        self.comp.set_params(DynamicsParams {
            threshold_db: self.thresh_db,
            ratio: 4.0,
            attack_ms: 5.0,
            release_ms: 80.0,
            makeup_db: 2.0,
            ..DynamicsParams::default()
        });
    }

    fn gain_reduction_db(&self) -> f32 {
        self.comp.gain_reduction_db()
    }
}

impl Plugin for EqComp {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }

    fn prepare(&mut self, sample_rate: f32, max_block: usize, _channels: usize) {
        self.sample_rate = effective_rate(sample_rate);
        self.update_eq();
        self.update_comp();
        self.bypass = SoftBypass::prepare(2, self.latency(), self.sample_rate);
        self.bypass.set_latency(self.latency());
        self.bypass.set_bypassed(self.bypassed);
        for buf in &mut self.dry {
            buf.resize(max_block, 0.0);
        }
        self.reset();
    }

    fn reset(&mut self) {
        for f in &mut self.eq {
            f.reset();
        }
        self.comp.reset();
        self.bypass.reset();
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        match id {
            "gain_db" => {
                self.gain_db = value.clamp(-12.0, 12.0);
                self.update_eq();
                true
            }
            "thresh_db" => {
                self.thresh_db = value.clamp(-40.0, 0.0);
                self.update_comp();
                true
            }
            "bypass" => {
                self.bypassed = value >= 0.5;
                self.bypass.set_bypassed(self.bypassed);
                true
            }
            _ => false,
        }
    }

    fn param(&self, id: &str) -> Option<f32> {
        match id {
            "gain_db" => Some(self.gain_db),
            "thresh_db" => Some(self.thresh_db),
            "bypass" => Some(if self.bypassed { 1.0 } else { 0.0 }),
            _ => None,
        }
    }

    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        let n = frames.min(self.dry[0].len()).min(io.iter().map(|c| c.len()).min().unwrap_or(0));
        if io.len() < 2 || n == 0 {
            return;
        }
        // Save dry input before in-place processing (no audio-thread allocation).
        self.dry[0][..n].copy_from_slice(&io[0][..n]);
        self.dry[1][..n].copy_from_slice(&io[1][..n]);

        for ch in 0..2 {
            for sample in &mut io[ch][..n] {
                *sample = self.eq[ch].process_sample(*sample);
            }
        }
        let (left, rest) = io.split_at_mut(1);
        let mut bus = [&mut left[0][..n], &mut rest[0][..n]];
        self.comp.process(&mut bus);
        self.bypass.mix(&[&self.dry[0][..n], &self.dry[1][..n]], &mut bus);
    }
}

let mut plugin = EqComp::new();
let rate = 48_000.0;
let frames = 1024;
plugin.prepare(rate, frames, 2);

let mut left: Vec<f32> = (0..frames)
    .map(|i| 0.8 * (2.0 * std::f32::consts::PI * 1_000.0 * i as f32 / rate).sin())
    .collect();
let mut right = left.clone();

plugin.process(&mut [&mut left[..], &mut right[..]], frames);

assert!(left.iter().chain(&right).all(|s| s.is_finite()));
assert!(plugin.gain_reduction_db() > 1.0, "expected GR > 1 dB on loud sine, got {}", plugin.gain_reduction_db());
```

For external sidechain routing, override `Plugin::process_buses` and pass the sidechain buffer to `Dynamics::process_sidechain` (see [../modules/dsp-dynamics.md](../modules/dsp-dynamics.md)). For surround buses (5.1, 7.1.4), wrap the stereo plugin with `SurroundAdapter` (see [../modules/dsp-base-util.md](../modules/dsp-base-util.md)).
