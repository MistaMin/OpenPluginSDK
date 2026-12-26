# Review of graph-dri.json (Fable, high effort)

## Whole-file checks

- JSON parses: yes
- Nodes 395, edges 1185; `stats` matches the real counts: yes
- Edge endpoints that are not a node id: 0
- Duplicate node ids: 0; duplicate edges: 0; self loops: 0
- Node kinds: const 17, crate 3, enum 43, fn 142, module 68, static 2, struct 102, trait 3, type 15
- Edge relations: defines 392, depends_on 3, implements 2, reexports 63, uses 725

## Method

Sample: 20 nodes and 20 edges drawn with Python `random.Random(20261226).sample` (nodes first, then edges), so the sample can be drawn again. For each node I opened the file at the given line. For each edge I opened both ends and looked for the relation in the source.

How I judged `uses`: correct when the source item's own body (or, for a type, its own `impl` blocks) names the target or works on a value of it. A use that exists only through another function is an error.

## Nodes (20)

| # | id | kind | file:line | source line | verdict |
|---|---|---|---|---|---|
| N01 | `openplugin-dri::cocoa::FieldKey` | enum | crates/openplugin-dri/src/cocoa.rs:1073 | `pub enum FieldKey {` | ok |
| N02 | `goodlookindri::retro::draw_scope` | fn | crates/goodlookindri/src/retro.rs:663 | `pub fn draw_scope(scene: &mut Scene, r: Rect, hist: &[f32], clip: bool, lit: Color, t: f32, glow: bool) {` | ok |
| N03 | `goodlookindri::knob3d::cache::ANGLE_STEPS` | const | crates/goodlookindri/src/knob3d/cache.rs:14 | `pub const ANGLE_STEPS: u32 = 1024;` | ok |
| N04 | `goodlookindri::switches` | module | crates/goodlookindri/src/lib.rs:38 | `pub mod switches;` | ok |
| N05 | `goodlookindri-shell::core::Event` | enum | crates/goodlookindri/shell/src/core.rs:14 | `pub enum Event {` | ok |
| N06 | `goodlookindri::knob3d::bake::KnobBake` | struct | crates/goodlookindri/src/knob3d/bake.rs:199 | `pub struct KnobBake {` | ok |
| N07 | `openplugin-dri::panel::parts::draw_missing` | fn | crates/openplugin-dri/src/panel/parts.rs:107 | `pub(super) fn draw_missing(theme: &Theme, s: &mut Scene, cell: &Cell) {` | ok |
| N08 | `goodlookindri::retro::draw_lcd_panel` | fn | crates/goodlookindri/src/retro.rs:446 | `pub fn draw_lcd_panel(scene: &mut Scene, r: Rect, a: &str, a_label: &str, b: &str, b_label: &str, lit: Color, ` | ok |
| N09 | `goodlookindri::spectrum::SpectrogramHistory` | struct | crates/goodlookindri/src/spectrum.rs:283 | `pub struct SpectrogramHistory { cols: usize, nrows: usize, head: usize, count: usize, data: Vec<u8> }` | ok |
| N10 | `goodlookindri::color` | module | crates/goodlookindri/src/lib.rs:8 | `pub mod color;` | ok |
| N11 | `openplugin-dri::panel::Graph` | struct | crates/openplugin-dri/src/panel/mod.rs:130 | `pub struct Graph {` | ok |
| N12 | `goodlookindri::water` | module | crates/goodlookindri/src/lib.rs:19 | `pub mod water;` | ok |
| N13 | `goodlookindri::scene::Rect` | struct | crates/goodlookindri/src/scene.rs:40 | `pub struct Rect { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }` | ok |
| N14 | `goodlookindri::meters::vu_position` | fn | crates/goodlookindri/src/meters.rs:77 | `pub fn vu_position(amplitude_over_reference: f32) -> f32 {` | ok |
| N15 | `openplugin-dri::win32::uia` | module | crates/openplugin-dri/src/win32.rs:61 | `mod uia;` | ok. `#[path = "win32_uia.rs"]` on line 60. |
| N16 | `goodlookindri::hardware::FINISH_COUNT` | const | crates/goodlookindri/src/hardware.rs:42 | `pub const FINISH_COUNT: i32 = 12;` | ok |
| N17 | `openplugin-dri::controls::knob_angle` | fn | crates/openplugin-dri/src/controls.rs:62 | `pub fn knob_angle(normalized: f32) -> f32 {` | ok |
| N18 | `goodlookindri::spectrum_draw::SpectrumPalette` | enum | crates/goodlookindri/src/spectrum_draw.rs:34 | `pub enum SpectrumPalette {` | ok |
| N19 | `goodlookindri::knob3d::styles::STYLE_CODES` | const | crates/goodlookindri/src/knob3d/styles.rs:13 | `pub const STYLE_CODES: [&str; 35] = [` | ok |
| N20 | `goodlookindri-shell::text::Glyph` | struct | crates/goodlookindri/shell/src/text.rs:198 | `pub struct Glyph {` | ok |

## Edges (20)

| # | from | rel | to | evidence | verdict |
|---|---|---|---|---|---|
| E01 | `openplugin-dri::win32` | defines | `openplugin-dri::win32::uia` | crates/openplugin-dri/src/win32.rs:61 is inside the module file of the source (crates/openplugin-dri/src/win32.rs) | ok |
| E02 | `goodlookindri::hardware::draw_key` | uses | `goodlookindri::scene::Blend` | crates/goodlookindri/src/hardware.rs:740 (item body): `}, 0.0, Blend::Screen);` | ok |
| E03 | `goodlookindri-shell::text::width` | uses | `goodlookindri-shell::text::width_in` | crates/goodlookindri/shell/src/text.rs:115 (item body): `width_in(FontId::DEFAULT, text, size)` | ok |
| E04 | `goodlookindri::theme` | defines | `goodlookindri::theme::Theme` | crates/goodlookindri/src/theme.rs:57 is inside the module file of the source (crates/goodlookindri/src/theme.rs) | ok |
| E05 | `goodlookindri::knob3d::model` | defines | `goodlookindri::knob3d::model::Material` | crates/goodlookindri/src/knob3d/model.rs:8 is inside the module file of the source (crates/goodlookindri/src/knob3d/model.rs) | ok |
| E06 | `goodlookindri::water::panel` | uses | `goodlookindri::design::Faceplate` | crates/goodlookindri/src/water.rs:69 (item body): `pub fn panel(out: &mut Vec<WaterCmd>, bounds: Rect, plate: &crate::design::Faceplate) -> WaterResult {` | ok |
| E07 | `goodlookindri::spectrum_draw` | defines | `goodlookindri::spectrum_draw::level_curve` | crates/goodlookindri/src/spectrum_draw.rs:223 is inside the module file of the source (crates/goodlookindri/src/spectrum_draw.rs) | ok |
| E08 | `goodlookindri::knobs_flat` | defines | `goodlookindri::knobs_flat::KnobCtx` | crates/goodlookindri/src/knobs_flat.rs:6 is inside the module file of the source (crates/goodlookindri/src/knobs_flat.rs) | ok |
| E09 | `goodlookindri::retro::draw_scope` | uses | `goodlookindri::retro::glow_dot` | crates/goodlookindri/src/retro.rs:702 (item body): `glow_dot(scene, Point::new(ex, cy - hist[hist.len() - 1] * amp), 2.0, lit, glow);` | ok |
| E10 | `goodlookindri::gallery::paint_page_mode` | uses | `goodlookindri::scene::Rect` | crates/goodlookindri/src/gallery.rs:45 (item body): `let r = Rect::new(16.0 + col * 156.0, 16.0 + row * 110.0, 148.0, 96.0);` | ok |
| E11 | `goodlookindri::host` | defines | `goodlookindri::host::map_rect` | crates/goodlookindri/src/host.rs:34 is inside the module file of the source (crates/goodlookindri/src/host.rs) | ok |
| E12 | `goodlookindri::gallery::paint_page_mode` | uses | `goodlookindri::color::Color` | crates/goodlookindri/src/gallery.rs:26 (item body): `knob_named_mode(scene, s.code, c, 36.0, 0.4, Color(0xffc96f4a), false, mode);` | ok |
| E13 | `goodlookindri::knob3d::render::render` | uses | `goodlookindri::knob3d::model::Rig` | crates/goodlookindri/src/knob3d/render.rs:237 (item body): `pub fn render(model: &KnobModel, rig: &Rig, radius_px: f32, angle: f32, accent: Color) -> Sprite {` | ok |
| E14 | `goodlookindri::gallery::paint_page_mode` | uses | `goodlookindri::design::KNOB_STYLES` | crates/goodlookindri/src/gallery.rs:22 (item body): `for (i, s) in KNOB_STYLES.iter().enumerate() {` | ok |
| E15 | `goodlookindri::knob3d::render::render` | uses | `goodlookindri::color::Color` | crates/goodlookindri/src/knob3d/render.rs:237 (item body): `pub fn render(model: &KnobModel, rig: &Rig, radius_px: f32, angle: f32, accent: Color) -> Sprite {` | ok |
| E16 | `goodlookindri::design` | defines | `goodlookindri::design::FACEPLATES` | crates/goodlookindri/src/design.rs:104 is inside the module file of the source (crates/goodlookindri/src/design.rs) | ok |
| E17 | `openplugin-dri::controls` | defines | `openplugin-dri::controls::draw_knob` | crates/openplugin-dri/src/controls.rs:100 is inside the module file of the source (crates/openplugin-dri/src/controls.rs) | ok |
| E18 | `goodlookindri-shell::text` | reexports | `goodlookindri-shell::sysfont::system` | crates/goodlookindri/shell/src/text.rs:20 (module file): `pub use crate::sysfont::system;` | ok |
| E19 | `goodlookindri::meters` | defines | `goodlookindri::meters::draw_stereo_ladder` | crates/goodlookindri/src/meters.rs:487 is inside the module file of the source (crates/goodlookindri/src/meters.rs) | ok |
| E20 | `goodlookindri::knob3d::field` | defines | `goodlookindri::knob3d::field::Mat` | crates/goodlookindri/src/knob3d/field.rs:22 is inside the module file of the source (crates/goodlookindri/src/knob3d/field.rs) | ok |

## Errors

None in the sample.

## Counts

- Nodes checked 20, nodes correct 20
- Edges checked 20, edges correct 20

## Notes outside the sample (not counted in precision)

- A check of all 395 nodes by script: every file exists and every node's name is on its line.
- Two nodes have kind `static`, which is not in the spec's list of kinds (`crate|module|struct|enum|trait|fn|macro|const|type`): `goodlookindri::design::KNOB_STYLES` and `goodlookindri::design::FACEPLATES`. The kind is true to the source, but it breaks the format.
- Crate nodes point at the `name` line of each `Cargo.toml`, not at `src/lib.rs:1` as in the core graph.

precision nodes 20/20, edges 20/20, parse ok, dangling endpoints 0
