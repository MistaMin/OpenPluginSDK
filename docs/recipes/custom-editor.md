# Recipe: Draw an editor by hand

For a page that `Panel` ([add-editor.md](add-editor.md)) cannot make: a picture of your own hardware, a control that is not a knob, a switch or a list. You place every part and say what each one repaints. `ControlSet` does the input, `SceneCanvas` the pixels.

See [../modules/core-editor.md](../modules/core-editor.md), [../modules/dri.md](../modules/dri.md), and [../modules/dri-scene.md](../modules/dri-scene.md).

## One knob and one meter

```rust
use openplugin::core::editor::{AccessNode, TextEdit};
use openplugin::core::Levels;
use openplugin::dri::{
    draw_faceplate, draw_knob, draw_vu_meter, Area, Color, Control, ControlSet, DamageRect,
    MeterStyle, SceneCanvas,
};
use openplugin::prelude::*;

const WIDTH: f32 = 200.0;
const HEIGHT: f32 = 120.0;
/// Change the key when the plate or its printed words change.
const PLATE_KEY: u64 = 1;
/// Everything each part paints: shadows, glows, name and value included.
const KNOB_REACH: DamageRect = DamageRect::new(0.0, 0.0, 104.0, HEIGHT);
const METER_REACH: DamageRect = DamageRect::new(128.0, 6.0, 44.0, 108.0);

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db)];
static INFO: PluginInfo =
    PluginInfo::new("com.example.gain-gui", "Gain GUI", "Example", "1.0.0", Category::Utility, &PARAMS)
        .with_editor(true);

#[derive(Default)]
pub struct GainPlugin {
    gain_db: f32,
    levels: Levels,
}

impl Plugin for GainPlugin {
    fn info(&self) -> &'static PluginInfo { &INFO }
    fn state_is_parameters_only(&self) -> bool { true }
    fn note_ports(&self) -> NotePorts { NotePorts { input: false, output: false } }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn param(&self, id: &str) -> Option<f32> { (id == "gain").then_some(self.gain_db) }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id != "gain" { return false; }
        self.gain_db = PARAMS[0].clamp(value);
        true
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        self.levels.input(io, frames);
        let gain = 10.0_f32.powf(self.gain_db / 20.0);
        for s in io.iter_mut().flat_map(|channel| &mut channel[..frames]) {
            *s *= gain;
        }
        self.levels.output(io, frames);
    }
    fn meters(&self) -> MeterFrame { self.levels.frame() }
}

pub struct GainEditor {
    canvas: SceneCanvas,
    controls: ControlSet,
    level_db: f32,
    shown_db: f32,
    pending: Vec<DamageRect>,
}

impl Editor for GainEditor {
    fn size(&self) -> (u32, u32) { (WIDTH as u32, HEIGHT as u32) }
    fn param_changed(&mut self, index: usize, plain: f32) { self.controls.param_changed(index, plain); }

    // Levels come before a tick. The meter rises at once and falls 24 dB a second.
    fn meters_changed(&mut self, frame: &MeterFrame) {
        self.level_db = self.level_db.max(frame.output_db[0].max(frame.output_db[1]));
    }
    fn tick(&mut self, dt: f32) { self.level_db = (self.level_db - 24.0 * dt).max(-100.0); }

    fn damage(&mut self) -> Option<Vec<DamageRect>> {
        if !self.controls.take_changed().is_empty() {
            self.pending.push(KNOB_REACH);
        }
        let level = self.level_db.max(-60.0);
        if level != self.shown_db {
            self.shown_db = level;
            self.pending.push(METER_REACH);
        }
        Some(self.pending.clone())
    }

    fn render(&mut self, scale: f32) -> Frame<'_> {
        self.damage();
        let damage = std::mem::take(&mut self.pending);
        let (controls, level) = (&self.controls, self.shown_db);
        self.canvas.frame_parts(
            scale,
            PLATE_KEY,
            |dl| draw_faceplate(dl, WIDTH, HEIGHT, "Navy"),
            // Ask `repaint`, not `damage`: the frame may repaint more than you reported.
            |dl, repaint| {
                if repaint.touches(&KNOB_REACH) {
                    for c in controls.iter() {
                        let (x, y) = c.area.center();
                        let value = c.info.format(c.value());
                        draw_knob(dl, x, y, c.area.radius(), c.normalized(), c.info.name, &value, "Brit", Color::RED);
                    }
                }
                if repaint.touches(&METER_REACH) {
                    draw_vu_meter(dl, 140.0, 18.0, 20.0, 84.0, level, MeterStyle::LedLadder);
                }
            },
            Some(&damage),
        )
    }

    fn mouse_down(&mut self, x: f32, y: f32, clicks: u32) { self.controls.mouse_down(x, y, clicks); }
    fn mouse_move(&mut self, x: f32, y: f32) { self.controls.mouse_move(x, y); }
    fn mouse_up(&mut self, x: f32, y: f32) { self.controls.mouse_up(x, y); }
    fn wheel(&mut self, x: f32, y: f32, dy: f32) { self.controls.wheel(x, y, dy); }
    fn take_text_edit(&mut self) -> Option<TextEdit> { self.controls.take_text_edit() }
    fn text_edit_commit(&mut self, text: &str) -> bool { self.controls.text_edit_commit(text) }
    fn text_edit_cancel(&mut self) { self.controls.text_edit_cancel(); }
    fn accessibility_nodes(&self) -> Vec<AccessNode> { self.controls.accessibility_nodes() }
}

pub fn make_editor(host: EditorHost) -> Option<Box<dyn Editor>> {
    let knob = Control::knob(Area::circle(52.0, 50.0, 26.0), 0, &PARAMS[0]);
    Some(Box::new(GainEditor {
        canvas: SceneCanvas::new(WIDTH, HEIGHT),
        controls: ControlSet::new(host).with(knob),
        level_db: -100.0,
        shown_db: -60.0,
        pending: Vec::new(),
    }))
}

export_clap!(GainPlugin, editor = make_editor);

fn main() {
    let mut plugin = GainPlugin::default();
    let mut buf = vec![vec![0.5_f32; 32], vec![0.5_f32; 32]];
    plugin.process(&mut ChannelsMut::new(&mut buf), 32);

    let mut editor = make_editor(EditorHost::new(|_| {})).expect("editor");
    editor.param_changed(0, 3.0);
    editor.meters_changed(&plugin.meters());
    let before = editor.render(1.0).pixels.to_vec();
    editor.mouse_down(52.0, 50.0, 1);
    editor.mouse_move(52.0, 30.0);
    editor.mouse_up(52.0, 30.0);
    let frame = editor.render(1.0);
    assert_eq!((frame.width, frame.height), (WIDTH as usize, HEIGHT as usize));
    assert!(frame.pixels != &before[..], "the knob moved");
}
```

## Notes

- **Test it:** `openplugin::dri::check::assert_gui::<GainPlugin>(make_editor)` works for any editor. It needs `accessibility_nodes`, to find the controls.
- **A reach that is too small leaves old pixels.** The checker finds them (`StalePixels`).
- **The editor never writes to the engine:** `ControlSet` sends paired `Begin`/`Perform`/`End` gestures through `EditorHost`.
- **State that is not a parameter or a level** (a waveform, a spectrum): publish it in `Plugin::editor_state` and take it in `Editor::bind`.
- **Other formats:** `export_lv2!(GainPlugin, editor = make_editor);` and `export_shell!(GainPlugin, editor = make_editor);`.
