# GoodLookin DRI Scene & Text API

Hand-curated reference for `openplugin::dri::goodlookindri` and `openplugin::dri::text`. No generated block (`crates/goodlookindri/` is a git subtree). UI/main thread only.

> **Two `Color` types:**
> - `openplugin::dri::goodlookindri::color::Color(pub u32)` — straight-alpha sRGB `0xAARRGGBB` (used by `Scene`, `hardware`, `meters`, `switches`, `draw`).
> - `openplugin::dri::Color { r, g, b, a: f32 }` — straight-alpha float `0..=1` (used by `DrawList`).

## Access Paths

- Scene API: `openplugin::dri::goodlookindri::*` (`scene`, `color`, `design`, `draw`, `hardware`, `meters`, `switches`).
- Fonts & metrics: `openplugin::dri::text::*` — use this instead of adding a direct `goodlookindri-shell` dependency in new plugins.
- Replay: `openplugin::dri::DrawList::append(&mut self, scene: Scene)` appends full commands to `scene()` and `Scene::lower_basic()` to `commands()`.

## `scene`

- **`Point { pub x, y: f32 }`**: `new(x, y)`, `add(o)`, `sub(o)`, `mul(s)`.
- **`Rect { pub x, y, w, h: f32 }`**: `new(x, y, w, h)`, `right()`, `bottom()`, `center() -> Point`, `contains(Point) -> bool`, `translated(dx, dy)`, `reduced(dx, dy)`, `expanded(d)`.
- **`FontId(pub u16)`**: `FontId::DEFAULT` (`0`).
- **`Stops`** (max `MAX_STOPS = 6`, sorted/clamped 0..1): `new(&[(f32, Color)])`, `two(a, b)`, `even(&[Color])`, `len()`, `get(i)`, `first()`, `last()`, `at(t)`.
- **`Shape`**: `Ellipse(Rect)` | `Round(Rect, f32)` (`rect()`, `translated(Point)`, `expanded(f32)`).
- **`Paint`**: `Solid(Color)` | `Linear { stops, angle }` (`0` = L→R, `π/2` = T→B) | `Radial { stops, center, rx, ry, focus }` | `Conic { stops, center, start }`.
- **`Blend`**: `Over` (default) | `Add` | `Screen`.
- **`Image { pub id: u64, pub w, h: u32, pub px: Arc<[u32]> }`**: premultiplied `0xAARRGGBB`; `new(w, h, px)`, `from_straight(w, h, px)`. Equality by `id`.
- **`Scene`** (`pub cmds: Vec<Cmd>`, `new()`, `clear()`, `lower_basic()`, `Scene::ellipse_at(c, r) -> Rect`):
  - **Fills/strokes**: `fill_rect(r, top, bottom, vertical)`, `fill_round(r, rad, top, bottom, vertical)`, `stroke_round(r, rad, color, w)`, `fill_ellipse(r, top, bottom)`, `fill_ellipse_solid(r, color)`, `stroke_ellipse(r, color, w)`.
  - **Lines/polys/arcs**: `line(a, b, color, w)`, `fill_poly(pts, top, bottom)`, `stroke_poly(pts, color, w, closed)`, `stroke_arc(c, r, from, to, color, w)` (radians, 0 = 3 o'clock, CW).
  - **Gradients**: `fill_shape(shape, paint, feather, blend)`, `fill_ellipse_linear(r, stops, angle)`, `fill_round_linear(r, rad, stops, angle)`, `fill_ellipse_radial(r, stops, focus)`, `fill_round_radial(r, rad, stops, focus)`, `fill_ellipse_conic(r, stops, start)`.
  - **Glow/shadow/image**: `glow_ellipse(r, color, feather, blend)`, `glow_round(r, rad, color, feather, blend)`, `shadow(shape, sigma, color)`, `shadow_ellipse(r, sigma, color)`, `shadow_round(r, rad, sigma, color)`, `inner_shadow(shape, offset, sigma, color)`, `image(&Arc<Image>, dest, opacity)`.
  - **Text/font/clip**: `font(FontId)`, `text(at, impl Into<String>, color, size, center)`, `clip_round(r, rad)`, `pop_clip()`.

## `color`

`Color(pub u32)` (`0xAARRGGBB` straight alpha):

- `rgba(r, g, b, a)` (const `u32`), `a()`, `r()`, `g()`, `b() -> u8`, `alpha_f() -> f32`.
- `with_alpha(f32)`, `brighter(f32)`, `darker(f32)`, `mix(Color, f32)`.
- `from_hex("#RRGGBB") -> Option<Self>`, `to_hex() -> String`, `from_hsv(h, s, v)`, `to_hsv()`.
- `perceived_brightness() -> f32` (0..1).

## `design` & `draw`

- **`KNOB_STYLES: &[StyleInfo]`** (47 styles), **`find_style(name) -> Option<&'static StyleInfo>`** (handles `flat_`/`lit_` prefixes & legacy names).
- **`FACEPLATES: &[Faceplate]`** (40 plates), **`find_faceplate(code) -> Option<&'static Faceplate>`**.
- **`KnobMode`**: `Flat` | `Classic` | `Lit` (re-exported as `openplugin::dri::KnobTier`).
- **`knob_named_mode(scene, style, c: Point, r: f32, angle: f32, accent: Color, dark_marks: bool, mode: KnobMode)`**.
- **`knob_named_on(..., mode, floor: Color)`**: the same on a panel of colour `floor`; `knob_named_mode` reads the process-wide `set_knob_floor`, which any thread can set.

## `theme`

`openplugin::dri::theme::Theme` draws whole controls in one look; `openplugin::dri::panel::Panel` is built on it. Six looks: flat `dark()`, `graphite()`, `light()`; hardware `studio()`, `silver()`, `cream()`. `with_accent(0xRRGGBB)` puts your colour in and keeps text readable.

- **Draw**: `background`, `panel` (returns the space inside), `knob`, `slider`, `button`, `switch`, `segments`, `field`, `meter` (dB), `reduction` (dB, hangs from the top). `over` adds hover, pressed and focus to a part you drew yourself.
- **`State::of(hover, pressed, focused)`** is the last argument of each control. Repaint a control's box grown by `reach(height)`.
- Ink on `inset` is `on_inset()`, not `text`. `contrast(a, b)` and `readable(ink, &[floor], 4.5)` check and repair colours of your own.

## `hardware`

- **`draw_panel(scene, r, top, bottom, finish: i32)`** (`FINISH_FLAT=0`, `FINISH_BRUSHED=1`, `FINISH_WOOD=2`, `FINISH_SCANLINES=3`, `FINISH_HAZARD=4`, `FINISH_GRID=5`, `FINISH_NEON_EDGE=6`, `FINISH_HORIZON=7`, `FINISH_ANODISED=8`, `FINISH_POWDER=9`, `FINISH_HAMMERTONE=10`, `FINISH_SATIN_BLACK=11`).
- **`draw_brushed_panel(scene, r, top, bottom, seed: u32)`**.
- **`ScrewHead`**: `Slot` | `Cross` | `Hex`; **`draw_corner_screws(scene, plate, head)`**.
- **`draw_rack_ear(scene, r, left_side: bool)`**; **`draw_led_key(scene, r, led, lit, down)`**.
- **`Legend`**: `Silk(Color)` | `Engraved(Color)`; **`legend_text(scene, legend, at, text, size, center)`** (also `legend_text_on`, `legend_line`, `legend_dot`, `draw_scale_ring`).

## `meters`

- **`VuFace`**: `Cream` | `Black`; **`FaderCap`**: `Oval` | `Console`; **`LampBezel`**: `Chrome` | `Black` | `Flush`.
- **Dials**: `draw_vu_meter(scene, r, needle, face)`, `draw_vu_meter_lit(scene, r, needle, face, backlight)`, `draw_ppm(scene, r, level01)`, `draw_ppm_lit(scene, r, level01, backlight)`.
- **LEDs/bars**: `draw_led(scene, s, colour, brightness)`, `draw_led_bloom(scene, s, colour, brightness)`, `draw_led_ladder(scene, r, horizontal, level_db, peak_db, segments)`, `draw_stereo_ladder(scene, r, db_l, db_r, peak_db)`, `draw_segment_arc(scene, r, level01, lit)`.
- **Lamps/faders**: `draw_lamp(scene, c, radius, colour, on)`, `draw_jewel(scene, c, radius, colour, brightness, bezel)`, `draw_fader_on(scene, r, prop01, cap, cap_colour, vertical, scale, panel)`.
- **Helpers**: `vu_position_for_db(vu: f32) -> f32`, `db_position(db, floor_db, ceil_db) -> f32`.

## `switches`

- **`ToggleStyle`**: `Bat` | `Lever` | `Mini`; **`draw_toggle(scene, r, on, style, accent)`**.
- **`PushStyle`**: `Square` | `Round` | `Dome` | `Chamfer` | `Neon` | `Flat` | `Arcade` | `Pill`; **`draw_push(scene, r, text, style, colour, lit, down, glow)`**.
- **`draw_key_bank(scene, r, names: &[&str], selected: i32, style, colour, glow)`**.

## `openplugin::dri::text`

- Default face: Source Sans Pro Semibold (SIL OFL 1.1). `MIDDLE: f32 = 0.35` (visual vertical centering offset).
- **`register(bytes: &'static [u8]) -> Option<FontId>`**, **`system(name: &str) -> Option<FontId>`** (OS font lookup, cached).
- **`bundled::*`** (SIL OFL 1.1; linker drops unused faces — ship each used font's OFL license):
  - `INTER_{REGULAR,SEMIBOLD,BOLD}`
  - `SOURCE_SANS_3_{REGULAR,SEMIBOLD,BOLD}`
  - `JETBRAINS_MONO_{REGULAR,BOLD}`
  - `BARLOW_CONDENSED_{REGULAR,SEMIBOLD}`
  - `DSEG7_CLASSIC_{REGULAR,BOLD}`, `DSEG14_CLASSIC_REGULAR`
- **Metrics** (scene units; `*_in` takes `FontId`): `width`/`width_in`, `line_height`/`line_height_in`, `wrap`/`wrap_in`, `ellipsize`/`ellipsize_in`.

## Example

```rust
use openplugin::dri::{
    goodlookindri::{
        color::Color,
        hardware::{draw_panel, legend_text, Legend, FINISH_BRUSHED},
        meters::{draw_led, draw_led_bloom, draw_vu_meter_lit, vu_position_for_db, VuFace},
        scene::{Point, Rect, Scene},
    },
    text, DrawList,
};

fn build(list: &mut DrawList, gr_db: f32, peak: bool) {
    let mut s = Scene::new();
    draw_panel(&mut s, Rect::new(0.0, 0.0, 260.0, 120.0), Color(0xff394247), Color(0xff242c31), FINISH_BRUSHED);
    let title = text::ellipsize("LIMITER GR", 12.0, 180.0);
    if let Some(mono) = text::register(text::bundled::JETBRAINS_MONO_BOLD) { s.font(mono); }
    legend_text(&mut s, Legend::Silk(Color(0xffdde1d5)), Point::new(130.0, 16.0), &title, 12.0, true);
    draw_vu_meter_lit(&mut s, Rect::new(20.0, 30.0, 190.0, 76.0), vu_position_for_db(gr_db), VuFace::Cream, 1.0);
    let (led, k) = (Rect::new(224.0, 62.0, 14.0, 10.0), if peak { 1.0 } else { 0.0 });
    draw_led(&mut s, led, Color(0xffe5382a), k);
    draw_led_bloom(&mut s, led, Color(0xffe5382a), k);
    list.append(s);
}
```

See also [../DRI_GUIDE.md](../DRI_GUIDE.md) and [dri.md](dri.md).
