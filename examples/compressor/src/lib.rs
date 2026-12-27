//! A compressor whose editor is a list of its parameters.
//!
//! `make_editor` at the end is the whole page: two meters with a trim, the gain reduction, the
//! curve with a live dot, and two sections. The audio and the graph use the same `compress`
//! function, so the picture cannot lie. `cargo test -p example-compressor gui` checks the page and
//! saves its picture as `target/gui/com.example.compressor.png`.

use openplugin::core::Levels;
use openplugin::dri::panel::{Graph, Meter, Panel, Theme, Values};
use openplugin::prelude::*;

static PARAMS: [ParamInfo; 12] = [
    ParamInfo::new("threshold", "Threshold", -60.0, 0.0, -18.0, Unit::Db),
    ParamInfo::new("ratio", "Ratio", 1.0, 20.0, 4.0, Unit::Ratio).with_taper(Taper::Log),
    ParamInfo::new("knee", "Knee", 0.0, 24.0, 6.0, Unit::Db),
    ParamInfo::new("attack", "Attack", 0.1, 100.0, 10.0, Unit::Ms).with_taper(Taper::Log),
    ParamInfo::new("release", "Release", 10.0, 2000.0, 120.0, Unit::Ms).with_taper(Taper::Log),
    ParamInfo::new("makeup", "Make-up", 0.0, 24.0, 0.0, Unit::Db),
    ParamInfo::new("detector", "Detector", 0.0, 1.0, 0.0, Unit::Choice).with_choices(&["Peak", "RMS"]),
    ParamInfo::new("sc_hpf", "Low cut", 20.0, 500.0, 80.0, Unit::Hz).with_taper(Taper::Log),
    ParamInfo::new("auto_gain", "Auto gain", 0.0, 1.0, 0.0, Unit::Toggle),
    ParamInfo::new("mix", "Mix", 0.0, 100.0, 100.0, Unit::Percent),
    ParamInfo::new("input", "Input", -24.0, 24.0, 0.0, Unit::Db),
    ParamInfo::new("output", "Output", -24.0, 24.0, 0.0, Unit::Db),
];
static INFO: PluginInfo = PluginInfo::new("com.example.compressor", "Compressor", "Example", "1.0.0", Category::Dynamics, &PARAMS).with_editor(true);

fn index(id: &str) -> Option<usize> {
    PARAMS.iter().position(|p| p.id == id)
}
fn gain(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

/// Output level in dB for an input level in dB.
fn compress(level: f32, threshold: f32, ratio: f32, knee: f32) -> f32 {
    let (over, knee) = (level - threshold, knee.max(0.01));
    let bent = if over <= -knee / 2.0 {
        0.0
    } else if over >= knee / 2.0 {
        over
    } else {
        (over + knee / 2.0).powi(2) / (2.0 * knee)
    };
    level - bent * (1.0 - 1.0 / ratio)
}

pub struct Compressor {
    values: [f32; 12],
    rate: f32,
    low: [f32; 2],
    power: f32,
    reduction: f32,
    levels: Levels,
}

impl Default for Compressor {
    fn default() -> Self {
        Self {
            values: std::array::from_fn(|i| PARAMS[i].default),
            rate: 48_000.0,
            low: [0.0; 2],
            power: 0.0,
            reduction: 0.0,
            levels: Levels::default(),
        }
    }
}

impl Plugin for Compressor {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn note_ports(&self) -> NotePorts {
        NotePorts { input: false, output: false }
    }
    fn state_is_parameters_only(&self) -> bool {
        true
    }
    fn prepare(&mut self, sample_rate: f32, _: usize, _: usize) {
        self.rate = sample_rate;
    }
    fn reset(&mut self) {
        self.low = [0.0; 2];
        self.power = 0.0;
        self.reduction = 0.0;
        self.levels = Levels::default();
    }
    fn param(&self, id: &str) -> Option<f32> {
        index(id).map(|i| self.values[i])
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        let Some(i) = index(id) else { return false };
        self.values[i] = PARAMS[i].clamp(value);
        true
    }

    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        let [threshold, ratio, knee, attack, release, makeup, detector, sc_hpf, auto_gain, mix, input, output] = self.values;
        let rate = self.rate;
        let smooth = |ms: f32| (-1000.0 / (ms * rate)).exp();
        let (attack, release) = (smooth(attack), smooth(release));
        let rms = if detector >= 0.5 { smooth(10.0) } else { 0.0 };
        let cut = 1.0 - (-std::f32::consts::TAU * sc_hpf / rate).exp();
        let auto = if auto_gain >= 0.5 { -0.5 * compress(0.0, threshold, ratio, knee) } else { 0.0 };
        let (input, output, wet) = (gain(input), gain(output), mix / 100.0);

        for channel in io.iter_mut() {
            for s in &mut channel[..frames] {
                // Without the limit, the square of one huge sample is infinite and `power` stays NaN.
                *s = if s.is_finite() { s.clamp(-1e15, 1e15) * input } else { 0.0 };
            }
        }
        self.levels.input(io, frames);
        let mut most = 0.0_f32;
        for n in 0..frames {
            let mut power = 0.0_f32;
            for (channel, low) in io.iter().zip(&mut self.low) {
                *low += cut * (channel[n] - *low);
                power = power.max((channel[n] - *low).powi(2));
            }
            self.power = power + rms * (self.power - power);
            let level = 10.0 * self.power.max(1e-10).log10();
            let wanted = level - compress(level, threshold, ratio, knee);
            let speed = if wanted > self.reduction { attack } else { release };
            self.reduction = wanted + speed * (self.reduction - wanted);
            most = most.max(self.reduction);
            let g = (1.0 - wet + wet * gain(makeup + auto - self.reduction)) * output;
            for channel in io.iter_mut() {
                channel[n] *= g;
            }
        }
        self.levels.output(io, frames);
        self.levels.reduction(most);
    }

    fn meters(&self) -> MeterFrame {
        self.levels.frame()
    }
}

// The editor starts here: 14 lines.
fn curve(v: &Values, input: f32) -> f32 {
    compress(input, v.get("threshold"), v.get("ratio"), v.get("knee")) + v.get("makeup")
}

pub fn make_editor(host: EditorHost) -> Option<Box<dyn Editor>> {
    Panel::new(&INFO)
        .theme(Theme::dark().with_accent(0xff9a3c))
        .left([Meter::input().trim("input")])
        .right([Meter::reduction(), Meter::output().trim("output")])
        .graph(Graph::transfer(curve))
        .section("Compressor", &["threshold", "ratio", "knee", "attack", "release", "makeup"])
        .section("Sidechain", &["detector", "sc_hpf"])
        .section("Blend", &["auto_gain", "mix"])
        .open(host)
}

export_clap!(Compressor, editor = make_editor);
export_lv2!(Compressor, editor = make_editor);
export_shell!(Compressor, editor = make_editor);

#[test]
fn gui() {
    openplugin::dri::check::assert_gui::<Compressor>(make_editor);
}

#[test]
fn one_huge_sample_does_not_stop_the_compressor() {
    // The gain reduction two seconds after one sample of a sine was replaced.
    let after = |detector: f32, sample: f32| {
        let mut plugin = Compressor::default();
        plugin.prepare(48_000.0, 480, 2);
        plugin.set_param("detector", detector);
        plugin.set_param("input", 24.0);
        for block in 0..250 {
            let mut left: Vec<f32> = (0..480).map(|n| 0.5 * (std::f32::consts::TAU * n as f32 / 48.0).sin()).collect();
            if block == 49 {
                left[479] = sample;
            }
            let mut right = left.clone();
            plugin.process(&mut [&mut left, &mut right], 480);
            assert!(left.iter().chain(&right).all(|s| s.is_finite()), "sample {sample}, block {block}");
        }
        plugin.reduction
    };
    for detector in [0.0, 1.0] {
        let clean = after(detector, 0.0);
        assert!(clean > 3.0, "the sine is over the threshold: {clean} dB");
        for huge in [1e20, f32::MAX, f32::INFINITY, f32::NAN] {
            let hit = after(detector, huge);
            assert!((hit - clean).abs() < 0.1, "detector {detector}, sample {huge}: {hit} dB, not {clean} dB");
        }
    }
}
