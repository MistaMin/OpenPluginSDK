# Recipe: Add an editor

Attach a GoodLookin DRI `Editor` using `ControlSet`, `SceneCanvas::frame_layered`, and a `Seqlock<MeterFrame>` shared from `Plugin::editor_state`.

See [../modules/core-editor.md](../modules/core-editor.md), [../modules/dri.md](../modules/dri.md), and [../modules/dri-scene.md](../modules/dri-scene.md).

## Shared state, `GainEditor`, and CLAP export

The default `dri` feature enables `openplugin::dri` and editor hosting in `export_clap!`, `export_lv2!`, and `export_shell!`.

```rust
use std::sync::Arc;
use openplugin::core::Seqlock;
use openplugin::dri::{
    draw_faceplate, draw_knob, draw_vu_meter, Area, Color, Control, ControlId, ControlSet,
    DrawList, MeterStyle, SceneCanvas,
};
use openplugin::prelude::*;

const WIDTH: u32 = 200;
const HEIGHT: u32 = 120;
const PLATE_KEY: u64 = 1;

static PARAMS: [ParamInfo; 1] = [
    ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db).with_taper(Taper::Linear),
];
static INFO: PluginInfo =
    PluginInfo::new("com.example.gain-gui", "Gain GUI", "Example", "1.0.0", Category::Utility, &PARAMS);

pub struct EditorStateInner {
    pub meters: Seqlock<MeterFrame>,
}

pub struct GainPlugin {
    gain_db: f32,
    linear: f32,
    shared: Arc<EditorStateInner>,
}

impl Default for GainPlugin {
    fn default() -> Self {
        Self {
            gain_db: 0.0,
            linear: 1.0,
            shared: Arc::new(EditorStateInner { meters: Seqlock::new(MeterFrame::SILENT) }),
        }
    }
}

impl Plugin for GainPlugin {
    fn info(&self) -> &'static PluginInfo { &INFO }
    fn state_is_parameters_only(&self) -> bool { true }
    fn note_ports(&self) -> NotePorts { NotePorts { input: false, output: false } }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn param(&self, id: &str) -> Option<f32> { (id == "gain").then_some(self.gain_db) }
    fn editor_state(&self) -> Option<EditorState> { Some(Arc::clone(&self.shared) as EditorState) }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id != "gain" { return false; }
        self.gain_db = PARAMS[0].clamp(value);
        self.linear = 10.0_f32.powf(self.gain_db / 20.0);
        true
    }

    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        let mut peak = 0.0_f32;
        for ch in io.iter_mut() {
            for s in &mut ch[..frames] {
                *s *= self.linear;
                peak = peak.max(s.abs());
            }
        }
        let db = if peak > 1e-5 { 20.0 * peak.log10() } else { -100.0 };
        let mut m = MeterFrame::SILENT;
        m.output_db = [db, db];
        self.shared.meters.publish(m);
    }
}

pub struct GainEditor {
    canvas: SceneCanvas,
    controls: ControlSet,
    gain_id: ControlId,
    shared: Option<Arc<EditorStateInner>>,
}

impl GainEditor {
    fn new(host: EditorHost) -> Self {
        let mut controls = ControlSet::new(host);
        let gain_id = controls.add(Control::knob(Area::circle(56.0, 56.0, 26.0), 0, &PARAMS[0]));
        Self { canvas: SceneCanvas::new(WIDTH as f32, HEIGHT as f32), controls, gain_id, shared: None }
    }
}

impl Editor for GainEditor {
    fn size(&self) -> (u32, u32) { (WIDTH, HEIGHT) }

    fn bind(&mut self, state: Option<EditorState>) {
        self.shared = state.and_then(|s| s.downcast::<EditorStateInner>().ok());
    }

    fn param_changed(&mut self, index: usize, plain: f32) {
        self.controls.param_changed(index, plain);
    }

    fn render(&mut self, scale: f32) -> Frame<'_> {
        let (norm, label) = self
            .controls
            .get(self.gain_id)
            .map_or((0.5, PARAMS[0].format(0.0)), |c| (c.normalized(), PARAMS[0].format(c.value())));
        let level_db = self
            .shared
            .as_ref()
            .map_or(-100.0, |s| { let m = s.meters.read(); m.output_db[0].max(m.output_db[1]) });

        self.canvas.frame_layered(
            scale,
            PLATE_KEY,
            |dl: &mut DrawList| draw_faceplate(dl, WIDTH as f32, HEIGHT as f32, "Navy"),
            |dl: &mut DrawList| {
                draw_knob(dl, 56.0, 56.0, 26.0, norm, "GAIN", &label, "Brit", Color::RED);
                draw_vu_meter(dl, 108.0, 24.0, 74.0, 68.0, level_db, MeterStyle::LedLadder);
            },
        )
    }

    fn mouse_down(&mut self, x: f32, y: f32, clicks: u32) { self.controls.mouse_down(x, y, clicks); }
    fn mouse_move(&mut self, x: f32, y: f32) { self.controls.mouse_move(x, y); }
    fn mouse_up(&mut self, x: f32, y: f32) { self.controls.mouse_up(x, y); }
}

pub fn make_editor(host: EditorHost) -> Option<Box<dyn Editor>> {
    Some(Box::new(GainEditor::new(host)))
}

export_clap!(GainPlugin, editor = make_editor);

fn main() {
    let mut plugin = GainPlugin::default();
    let mut buf = vec![vec![0.5_f32; 32], vec![0.5_f32; 32]];
    plugin.process(&mut ChannelsMut::new(&mut buf), 32);

    let mut editor = make_editor(EditorHost::new(|_| {})).expect("editor");
    editor.bind(plugin.editor_state());
    editor.param_changed(0, 3.0);
    editor.mouse_down(56.0, 56.0, 1);
    editor.mouse_move(56.0, 36.0);
    editor.mouse_up(56.0, 36.0);

    let frame = editor.render(1.0);
    assert_eq!((frame.width, frame.height), (WIDTH as usize, HEIGHT as usize));
    assert!(frame.pixels.iter().any(|&px| px != 0));
    assert!(clap_entry.init.is_some());
}
```

## Notes

- **Layer caching:** Bump `PLATE_KEY` when theme, plate code, or static legends change.
- **No direct engine writes:** `ControlSet` sends paired `Begin`/`Perform`/`End` gestures via `EditorHost`.
- **Other formats:** `export_lv2!(GainPlugin, editor = make_editor);` and `export_shell!(GainPlugin, editor = make_editor);`.
