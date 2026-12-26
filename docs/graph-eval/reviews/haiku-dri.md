# Haiku review: graph-dri.json

Repo: /Volumes/Developer 2/Dependencies/OpenPluginSDK (read only). Graph: 395 nodes, 1185 edges.

## Method

- Parse: json.load succeeded. Node ids are unique. Every edge endpoint is a node id (0 dangling).
- Sample: Python `random.Random("haiku-review-dri-2026-12-26")`, 20 of 395 nodes and 20 of 1185 edges, drawn without replacement.
- Node check: opened the cited file and checked that the line declares the named item with the claimed kind. `const` and `static` are separate kinds. An attribute or doc line directly above the declaration is accepted.
- Crate nodes point at `Cargo.toml` line 2. Checked the `name` line. The crate root is `src/lib.rs`.
- Edge check: checked both endpoints as nodes, then the relation in source.
  - `defines`: the container declares the item. For a file-based module, the item must be in the module's own file, resolved through `#[path]` or the standard `name.rs` / `name/mod.rs` layout.
  - `uses`: the name appears as code in the from-item's body. For a struct or enum, the body or an `impl` block for that type in the same file also counts. Qualified paths (`meters::`, `text::`, `spectrum::`) were resolved through the file's `use` lines and the crate's Cargo dependencies.
  - `reexports`: a `pub use` in the crate root or module.
  - `depends_on`: not sampled in this slice.
- Strict rule: an edge counts as correct only when both endpoints resolve (file, line, kind) and the relation holds.

## Nodes (20 sampled)

| # | kind | id | cited | result |
|---|---|---|---|---|
| N01 | struct | goodlookindri::looks::LookTable | looks.rs:24 | OK |
| N02 | fn | goodlookindri::theme::readable | theme.rs:149 | OK |
| N03 | enum | goodlookindri::scene::WaterCmd | scene.rs:373 | OK |
| N04 | struct | goodlookindri::knob3d::field::Field | knob3d/field.rs:269 | OK |
| N05 | struct | openplugin-dri::design_editor::Binding | design_editor.rs:224 | OK |
| N06 | fn | goodlookindri::retro::draw_mountains | retro.rs:404 | OK |
| N07 | fn | openplugin-dri::check::check_gui | check.rs:37 | OK |
| N08 | module | goodlookindri::editor | lib.rs:10 | OK |
| N09 | const | goodlookindri::knob3d::cache::ANGLE_STEPS | knob3d/cache.rs:14 | OK |
| N10 | fn | goodlookindri::hardware::draw_key | hardware.rs:724 | OK |
| N11 | fn | openplugin-dri::win32::run_window | win32.rs:2474 | OK |
| N12 | fn | goodlookindri::meters::draw_jewel | meters.rs:740 | OK |
| N13 | fn | goodlookindri::hardware::draw_screw | hardware.rs:636 | OK |
| N14 | fn | goodlookindri::retro::glow_dot | retro.rs:241 | OK |
| N15 | enum | goodlookindri::design::KnobStyle | design.rs:20 | OK |
| N16 | enum | goodlookindri::hardware::ScaleMarks | hardware.rs:971 | OK |
| N17 | fn | openplugin-dri::cocoa::run_window | cocoa.rs:2142 | OK |
| N18 | fn | goodlookindri::knobs::draw_style | knobs.rs:913 | OK |
| N19 | fn | openplugin-dri::x11::display_scale | x11/mod.rs:392 | OK |
| N20 | fn | goodlookindri::knob3d::vec::cross | knob3d/vec.rs:44 | OK |

## Edges (20 sampled)

| # | relation | from -> to | result |
|---|---|---|---|
| E01 | defines | openplugin-dri -> openplugin-dri::x11 | OK (lib.rs:43) |
| E02 | uses | goodlookindri::hardware::draw_panel -> goodlookindri::hardware::draw_panel_with | OK (hardware.rs:326 call) |
| E03 | uses | goodlookindri::hardware::draw_screw -> goodlookindri::hardware::ScrewHead | OK (hardware.rs:637 `ScrewHead::Slot`) |
| E04 | uses | openplugin-dri::design_editor::DesignEditor -> openplugin-dri::render::SceneCanvas | OK (design_editor.rs:286 field; import at line 71) |
| E05 | uses | goodlookindri::gallery::paint_page_mode -> goodlookindri::meters::draw_lamp | OK (gallery.rs:63 `meters::draw_lamp`; `meters` imported at gallery.rs:7) |
| E06 | uses | openplugin-dri::controls::draw_vu_meter -> goodlookindri::meters::draw_led_ladder | OK (controls.rs:152; `meters` imported at controls.rs:12 from goodlookindri) |
| E07 | uses | goodlookindri::retro::glow_dot -> goodlookindri::scene::Blend | OK (retro.rs:243 `Blend::Add`; import at line 12) |
| E08 | uses | goodlookindri::design::write_design -> goodlookindri::design::DesignError | OK (design.rs:243 return type, design.rs:251 constructor) |
| E09 | uses | goodlookindri::gallery::paint_page_mode -> goodlookindri::meters::draw_led_ladder | OK (gallery.rs:67; `meters` imported at gallery.rs:7) |
| E10 | defines | openplugin-dri::x11 -> openplugin-dri::x11::Poll | OK (own file x11/mod.rs:154) |
| E11 | uses | goodlookindri::spectrum_draw::SpectrumView -> goodlookindri::spectrum::smooth_columns | OK at type level: the calls at spectrum_draw.rs:327 and 330 sit in `impl SpectrumView` (line 259 on). `spectrum` is imported at line 15. The struct body (247-258) does not name it. |
| E12 | uses | openplugin-dri::x11::EditorView -> openplugin-dri::x11::menu::Menu | OK (x11/mod.rs:492 field; `mod menu;` at x11/mod.rs:516) |
| E13 | defines | goodlookindri::spectrum -> goodlookindri::spectrum::RANGES | OK (own file spectrum.rs:330) |
| E14 | uses | openplugin-dri::controls::draw_slider -> goodlookindri-shell::text::width | OK (controls.rs:226 `text::width`; `use goodlookindri_shell::text;` at line 13; crate is a dependency at Cargo.toml line 19) |
| E15 | uses | goodlookindri::looks::valid_look -> goodlookindri::design::find_faceplate | OK (looks.rs:18-19; import at line 2) |
| E16 | uses | goodlookindri::meters::draw_jewel -> goodlookindri::scene::Shape | OK (meters.rs:752 `Shape::Ellipse`; import at line 13) |
| E17 | uses | goodlookindri::knob3d::model::Part -> goodlookindri::knob3d::model::Angular | OK (model.rs:291 field in struct body) |
| E18 | uses | openplugin-dri::design_editor::DesignEditor -> openplugin-dri::design_editor::Look | OK at type level: `Look::` is used in `impl DesignEditor` (design_editor.rs:334 on, e.g. lines 416-427). The struct body (276-292) does not name it. |
| E19 | uses | goodlookindri::retro::draw_scope -> goodlookindri::scene::Rect | OK (retro.rs:671 `Rect::new`; import at line 12) |
| E20 | defines | goodlookindri::scene -> goodlookindri::scene::Point | OK (own file scene.rs:31) |

## Errors

None in the sample. E11 and E18 hold at the type level, not in the struct body. The same applies to E04 in the dsp review.

precision nodes 20/20, edges 20/20, parse ok, dangling endpoints 0
