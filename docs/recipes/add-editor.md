# Recipe: Add an editor

List your parameters under a few titles. `Panel` places and draws the controls, meters and graphs. You write no coordinates. The shortest editor is `Panel::new(&INFO).open(host)`: one section per parameter group.

## A complete plugin

To add an editor to a plugin that exists, copy the first two `use` lines, the four `METERS` lines and everything from `make_editor` down. Then put your own parameter ids in. Without the `METERS` lines every meter stays dark. Leave out `.graph(…)` when your plugin has no curve.

```rust,test_harness
use openplugin::core::Levels;
use openplugin::dri::panel::{Graph, Meter, Panel, Theme, Values};
use openplugin::prelude::*;

static PARAMS: [ParamInfo; 4] = [
    ParamInfo::new("drive", "Drive", 0.0, 36.0, 12.0, Unit::Db),
    ParamInfo::new("shape", "Shape", 0.0, 1.0, 0.0, Unit::Choice).with_choices(&["Soft", "Hard"]),
    ParamInfo::new("mix", "Mix", 0.0, 100.0, 100.0, Unit::Percent),
    ParamInfo::new("output", "Output", -24.0, 24.0, 0.0, Unit::Db),
];
static INFO: PluginInfo =
    PluginInfo::new("com.example.drive", "Drive", "Example", "1.0.0", Category::Harmonic, &PARAMS)
        .with_editor(true);

/// One sample. The audio and the graph both call it, so the graph is true.
fn shape(x: f32, drive_db: f32, hard: bool, mix: f32) -> f32 {
    let hot = x * 10f32.powf(drive_db / 20.0);
    let wet = if hard { hot.clamp(-1.0, 1.0) } else { hot.tanh() };
    x + (wet - x) * mix / 100.0
}

pub struct Drive {
    values: [f32; 4],
    levels: Levels, // METERS 1: this field
}

impl Default for Drive {
    fn default() -> Self {
        Self { values: PARAMS.each_ref().map(|p| p.default), levels: Levels::default() }
    }
}

impl Plugin for Drive {
    fn info(&self) -> &'static PluginInfo { &INFO }
    fn note_ports(&self) -> NotePorts { NotePorts { input: false, output: false } }
    fn state_is_parameters_only(&self) -> bool { true }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn param(&self, id: &str) -> Option<f32> {
        PARAMS.iter().position(|p| p.id == id).map(|i| self.values[i])
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        let Some(i) = PARAMS.iter().position(|p| p.id == id) else { return false };
        self.values[i] = PARAMS[i].clamp(value);
        true
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        self.levels.input(io, frames); // METERS 2: first in process
        let [drive, hard, mix, output] = self.values;
        let gain = 10f32.powf(output / 20.0);
        for s in io.iter_mut().flat_map(|channel| &mut channel[..frames]) {
            *s = shape(*s, drive, hard >= 0.5, mix) * gain;
        }
        self.levels.output(io, frames); // METERS 3: last in process
    }
    fn meters(&self) -> MeterFrame { self.levels.frame() } // METERS 4
}

/// Output dB for an input in dB.
fn curve(v: &Values, input_db: f32) -> f32 {
    let x = 10f32.powf(input_db / 20.0);
    20.0 * shape(x, v.get("drive"), v.get("shape") >= 0.5, v.get("mix")).max(1e-6).log10()
}

pub fn make_editor(host: EditorHost) -> Option<Box<dyn Editor>> {
    Panel::new(&INFO)
        .theme(Theme::dark().with_accent(0xff9a3c))
        .left([Meter::input()])
        .right([Meter::output().trim("output")])
        .graph(Graph::transfer(curve))
        .section("Tone", &["drive", "shape", "mix"])
        .open(host)
}

export_clap!(Drive, editor = make_editor);
export_lv2!(Drive, editor = make_editor);
export_shell!(Drive, editor = make_editor);

#[test]
fn gui() {
    openplugin::dri::check::assert_gui::<Drive>(make_editor);
}
```

## Rules

- Put `editor = make_editor` in **every** `export_*!` line. The test cannot see a missing one.
- Use each id once: in a section, or as a `.trim("id")` under a meter. `.hide("id")` leaves one out.
- Put the main controls in the first section.
- `Meter::reduction()` also needs `self.levels.reduction(db)` in `process`, `db` being 0 or more.
- A choice with 6 names has the range 0 to 5.
- Meters show nothing in an LV2 host that runs the editor in a process of its own.
- Themes: `Theme::dark()`, `graphite()`, `light()`; `.with_accent(0xRRGGBB)` sets your colour. `studio()`, `silver()` and `cream()` look like hardware, but open slower and keep one size.

| Parameter | Control |
|---|---|
| `Unit::Toggle` | switch; with the `BYPASS` flag in the title bar |
| `Unit::Choice` | a row of buttons; a field to drag or type in when the names are too wide |
| `MOMENTARY` flag | button |
| `READ_ONLY` flag | a value nobody can move |
| any other | knob |

## The curve of an EQ

`Graph::response` takes the gain in dB at a frequency in Hz. Do not write filter maths:

```rust
use openplugin::dri::panel::{Graph, Values};
use openplugin::dsp::{MatchedBiquad, MatchedKind};

fn curve(v: &Values, hz: f32) -> f32 {
    let mut f = MatchedBiquad::new();
    f.configure(MatchedKind::Peaking, 48_000.0, v.get("freq"), v.get("q"), v.get("gain"));
    20.0 * (f.magnitude_at(48_000.0, hz) as f32).log10() // more bands: add their dB
}
let graph = Graph::response(curve);
```

## Test

Run `cargo test gui`. It works every control, then prints one sentence per problem. Each says what to change. Repeat until it passes. An editor that breaks a rule on purpose calls `check_gui` and filters its `findings`. Then look at the picture, `target/gui/<plugin id>.png`: are the meters lit, is the page clear?

To draw an editor by hand: [custom-editor.md](custom-editor.md).
