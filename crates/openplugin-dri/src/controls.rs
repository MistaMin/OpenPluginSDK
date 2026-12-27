//! Hardware controls. Geometry is drawn by GoodLookin DRI: [`draw_knob`] and
//! [`draw_faceplate`] take the code of any GoodLookin style (the 47 knobs and 40 plates of
//! `goodlookindri::design::KNOB_STYLES` and `FACEPLATES`).
//!
//! Knobs are drawn in [`DrawList::knob_tier`]: the lit tier of GoodLookin DRI 0.2 unless
//! the editor chooses the classic or flat one. A faceplate records its colour as the floor
//! the lit knobs reflect.

use goodlookindri::color::Color as GlColor;
use goodlookindri::draw::{self as gl_draw, KnobMode};
use goodlookindri::scene::{Point, Rect, Scene};
use goodlookindri::{design, hardware, meters, theme};
use goodlookindri_shell::text;

use crate::canvas::DrawList;
use crate::styles::{Color, MeterStyle};

fn gl_color(color: Color) -> GlColor {
    GlColor::rgba(
        (color.r.clamp(0.0, 1.0) * 255.0).round() as u32,
        (color.g.clamp(0.0, 1.0) * 255.0).round() as u32,
        (color.b.clamp(0.0, 1.0) * 255.0).round() as u32,
        (color.a.clamp(0.0, 1.0) * 255.0).round() as u32,
    )
}

fn commit(dl: &mut DrawList, scene: Scene) {
    dl.append(scene);
}

/// The ink of names, and of values, where it reads.
const NAME_INK: GlColor = GlColor(0xffffffff);
const VALUE_INK: GlColor = GlColor(0xffb3cccc);

/// The colour in the middle of a plate: what lit knobs reflect and text has to read on.
pub(crate) fn plate_floor(plate: &design::Faceplate) -> GlColor {
    GlColor(plate.bg_top).mix(GlColor(plate.bg_bottom), 0.5)
}

/// `ink`, moved only when it does not read on the plate in `dl`. With no plate the floor is not
/// known, and the ink stays.
fn on_floor(dl: &DrawList, ink: GlColor) -> GlColor {
    dl.floor.map_or(ink, |floor| theme::readable(ink, &[GlColor(floor)], 4.5))
}

/// The plate in `dl` is so pale that dark scale marks read better on it than light ones.
fn wants_dark_marks(dl: &DrawList) -> bool {
    let (white, black) = (GlColor(0xffffffff), GlColor(0xff000000));
    dl.floor.is_some_and(|f| theme::contrast(black, GlColor(f)) > theme::contrast(white, GlColor(f)))
}

/// Pointer angle for a rotary control, in radians from straight up: GoodLookin's sweep of
/// ±0.8π, the one design files use. 0 is the start, 0.5 points up, 1 is the end.
/// `normalized` is clamped to 0..=1; NaN counts as 0. Pure; any thread.
///
/// ```
/// use std::f32::consts::PI;
/// assert_eq!(openplugin_dri::knob_angle(0.5), 0.0);
/// assert!((openplugin_dri::knob_angle(1.0) - 0.8 * PI).abs() < 1e-6);
/// assert_eq!(openplugin_dri::knob_angle(f32::NAN), openplugin_dri::knob_angle(0.0));
/// ```
pub fn knob_angle(normalized: f32) -> f32 {
    let t = if normalized.is_nan() { 0.0 } else { normalized.clamp(0.0, 1.0) };
    (t * 1.6 - 0.8) * std::f32::consts::PI
}

/// Draws one of the 40 GoodLookin faceplates by its code (`"Navy"`, `"Walnut"`, `"Cyber"`,
/// `"Silver"`, `"Stealth"`, `"Slate"`, ...). An unknown code draws nothing.
///
/// The plate fills `0, 0, w, h` (points). Its middle colour becomes the floor the lit
/// knobs drawn after it reflect, in `dl` and in GoodLookin DRI's process-wide knob floor.
/// Editor (main) thread; allocates the plate's scene.
pub fn draw_faceplate(dl: &mut DrawList, w: f32, h: f32, code: &str) {
    let Some(plate) = design::find_faceplate(code) else { return };
    // The lit knobs reflect the plate they sit on: its middle colour.
    let floor = plate_floor(plate);
    dl.floor = Some(floor.0);
    gl_draw::set_knob_floor(floor);
    let mut scene = Scene::new();
    hardware::draw_panel(&mut scene, Rect::new(0.0, 0.0, w, h), GlColor(plate.bg_top), GlColor(plate.bg_bottom), plate.finish);
    commit(dl, scene);
}

/// Draws any GoodLookin knob by style code (`"Brit"`, `"N"`, `"A"`, `"Bk"`, `"Mtl"`, `"Chr"`,
/// `"Wd"`, `"Neo"`, `"Seg"`, `"Chk"`, `"Rck"`, ...). A `lit_` or `flat_` prefix picks the tier
/// for this knob. The codes are listed in `goodlookindri::design::KNOB_STYLES`.
///
/// `cx`, `cy` and `radius` are in points; `normalized` is the value 0..=1 (clamped, NaN
/// is 0) turned into an angle by [`knob_angle`]. `label` is drawn 14 points below the
/// knob and `value_text` 12 points under it. `cap_color` is the accent. On a plate from
/// [`draw_faceplate`] the texts and scale marks turn dark or light where they would not read.
/// Editor (main) thread; allocates the knob's scenes.
#[allow(clippy::too_many_arguments)] // public drawing API; grouping would break callers
pub fn draw_knob(dl: &mut DrawList, cx: f32, cy: f32, radius: f32, normalized: f32, label: &str, value_text: &str, style_code: &str, cap_color: Color) {
    let tier = dl.knob_tier;
    let angle = knob_angle(normalized);
    let accent = gl_color(cap_color);
    let center = Point::new(cx, cy);
    let dark_marks = wants_dark_marks(dl);
    let mut scene = Scene::new();
    match dl.floor {
        // The plate of this list, handed over: the process-wide floor may be another thread's by the time it is read.
        Some(floor) => {
            gl_draw::set_knob_floor(GlColor(floor));
            gl_draw::knob_named_on(&mut scene, style_code, center, radius, angle, accent, dark_marks, tier, GlColor(floor));
        }
        None => gl_draw::knob_named_mode(&mut scene, style_code, center, radius, angle, accent, dark_marks, tier),
    }
    let label_y = cy + radius + 14.0;
    let mut legend = Scene::new();
    legend.text(Point::new(cx, label_y), label, on_floor(dl, NAME_INK), 11.0, true);
    legend.text(Point::new(cx, label_y + 12.0), value_text, on_floor(dl, VALUE_INK), 10.0, true);
    // A host without images gets the classic drawing in `commands`.
    let mut basic = Scene::new();
    if tier == KnobMode::Lit || style_code.starts_with("lit_") {
        let code = style_code.trim_start_matches("lit_");
        gl_draw::knob_named_mode(&mut basic, code, center, radius, angle, accent, dark_marks, KnobMode::Classic);
    } else {
        basic = scene.clone();
    }
    dl.append_with_basic(scene, &basic);
    dl.append(legend);
}

/// Draws a level meter in the rectangle `x, y, w, h` (points), showing `level_db` (dBFS
/// for the PPM, LED and retro styles; dB VU for [`MeterStyle::AnalogVu`]). The PPM scale
/// runs -60..=0 dB and the retro bar -48..=0 dB; levels outside pin to the ends.
/// Editor (main) thread; allocates the meter's scene.
pub fn draw_vu_meter(dl: &mut DrawList, x: f32, y: f32, w: f32, h: f32, level_db: f32, style: MeterStyle) {
    let mut scene = Scene::new();
    let rect = Rect::new(x, y, w, h);
    match style {
        MeterStyle::AnalogVu => {
            meters::draw_vu_meter(&mut scene, rect, meters::vu_position_for_db(level_db), meters::VuFace::Cream);
        }
        MeterStyle::Ppm => {
            meters::draw_ppm(&mut scene, rect, meters::db_position(level_db, -60.0, 0.0));
        }
        MeterStyle::LedLadder => {
            meters::draw_led_ladder(&mut scene, rect, false, level_db, level_db, 12);
        }
        MeterStyle::RetroBar => {
            meters::draw_segment_arc(&mut scene, rect, meters::db_position(level_db, -48.0, 0.0), GlColor(0xffff9a1f));
        }
    }
    commit(dl, scene);
}

/// Fader taper: a position 0..=1 to dB, -144..=+12. The top three quarters are linear,
/// -24 to +12 dB; the bottom quarter falls on a 1.5 power curve to -144 dB, which position
/// 0 returns. Positions outside 0..=1 are clamped; NaN is 0. Pure; any thread.
///
/// ```
/// use openplugin_dri::{fader_db_to_pos, fader_pos_to_db};
/// assert_eq!(fader_pos_to_db(1.0), 12.0);
/// assert_eq!(fader_pos_to_db(0.25), -24.0);
/// assert_eq!(fader_pos_to_db(0.0), -144.0);
/// assert!((fader_pos_to_db(fader_db_to_pos(-6.0)) + 6.0).abs() < 0.01);
/// ```
pub fn fader_pos_to_db(pos: f32) -> f32 {
    let p = if pos.is_nan() { 0.0 } else { pos.clamp(0.0, 1.0) };
    if p <= 0.0 {
        return -144.0;
    }
    if p >= 0.25 {
        -24.0 + (p - 0.25) / 0.75 * 36.0
    } else {
        -24.0 - (1.0 - p / 0.25).powf(1.5) * 120.0
    }
}

/// Fader taper: dB to a position 0..=1, the inverse of [`fader_pos_to_db`]. Levels at or
/// below -144 dB (and NaN) give 0; levels above +12 dB give 1. Pure; any thread.
pub fn fader_db_to_pos(db: f32) -> f32 {
    let db = if db.is_nan() { -144.0 } else { db };
    if db <= -144.0 {
        return 0.0;
    }
    if db >= -24.0 {
        (0.25 + (db.min(12.0) + 24.0) / 36.0 * 0.75).min(1.0)
    } else {
        let x = ((-24.0 - db) / 120.0).clamp(0.0, 1.0).powf(1.0 / 1.5);
        ((1.0 - x) * 0.25).max(0.0)
    }
}

/// Draws a console fader at `db` (through [`fader_db_to_pos`]) with its label and a
/// readout (`-inf dB` at -90 dB and below, else one decimal).
///
/// The fader is drawn horizontally: `height` (at least 36 points) is the track length
/// across, centred on `cx`, and the track is 40 points tall from `y`. The label sits at
/// `y + 52` and the readout at `y + 66`. Editor (main) thread; allocates.
pub fn draw_fader(dl: &mut DrawList, cx: f32, y: f32, height: f32, db: f32, label: &str) {
    let mut scene = Scene::new();
    let travel = height.max(36.0);
    let r = Rect::new(cx - travel * 0.5, y, travel, 40.0);
    let panel = GlColor(dl.floor.unwrap_or(0xff14181b));
    meters::draw_fader_on(&mut scene, r, fader_db_to_pos(db), meters::FaderCap::Console, GlColor(0xffb8bcc0), r.h > r.w, true, panel);
    scene.text(Point::new(cx, y + 52.0), label, on_floor(dl, NAME_INK), 10.0, true);
    let readout = if db <= -90.0 { "-inf dB".to_string() } else { format!("{db:.1} dB") };
    scene.text(Point::new(cx, y + 66.0), readout, on_floor(dl, VALUE_INK), 10.0, true);
    commit(dl, scene);
}

/// Draws a horizontal slider at `normalized` (0..=1) in a track `w` points wide and 28
/// tall from `x, y`, with `label` above its left end and `value_text` ending above its
/// right end (both 10 points above `y`). Editor (main) thread; allocates.
pub fn draw_slider(dl: &mut DrawList, x: f32, y: f32, w: f32, normalized: f32, label: &str, value_text: &str) {
    let mut scene = Scene::new();
    let r = Rect::new(x, y, w, 28.0);
    let panel = GlColor(dl.floor.unwrap_or(0xff14181b));
    meters::draw_fader_on(&mut scene, r, normalized, meters::FaderCap::Oval, GlColor(0xffe6eaee), r.h > r.w, true, panel);
    scene.text(Point::new(x, y - 10.0), label, on_floor(dl, NAME_INK), 10.0, false);
    let value_x = x + w - text::width(value_text, 10.0);
    scene.text(Point::new(value_x, y - 10.0), value_text, on_floor(dl, VALUE_INK), 10.0, false);
    commit(dl, scene);
}

/// Draws a pan knob (the `"Ptr"` style, grey cap) at `pan`, -1 (left) to +1 (right),
/// clamped, with a readout of `< C >`, `< L50` or `R50 >`. Otherwise as [`draw_knob`].
pub fn draw_pan_knob(dl: &mut DrawList, cx: f32, cy: f32, radius: f32, pan: f32, label: &str) {
    let p = pan.clamp(-1.0, 1.0);
    draw_knob(dl, cx, cy, radius, p * 0.5 + 0.5, label, &format_pan(p), "Ptr", Color::rgb(0.75, 0.77, 0.80));
}

fn format_pan(p: f32) -> String {
    let percent = (p * 100.0).round() as i32;
    match percent {
        0 => "< C >".to_string(),
        ..0 => format!("< L{}", -percent),
        _ => format!("R{} >", percent),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use goodlookindri::scene::Cmd;
    use goodlookindri::theme::contrast;

    #[test]
    fn test_fader_taper_roundtrip() {
        let _paint = crate::render::paint_lock();
        for db in [12.0, 6.0, 0.0, -6.0, -12.0, -24.0, -48.0, -96.0] {
            let pos = fader_db_to_pos(db);
            let recovered = fader_pos_to_db(pos);
            assert!((recovered - db).abs() < 0.1, "Mismatch at {db} dB: recovered {recovered}");
        }
        assert_eq!(fader_pos_to_db(0.0), -144.0);
        assert_eq!(fader_db_to_pos(f32::NAN), 0.0);
    }

    #[test]
    fn brit_knob_uses_goodlookin_geometry() {
        let _paint = crate::render::paint_lock();
        let mut dl = DrawList::new();
        dl.set_knob_tier(KnobMode::Classic);
        draw_knob(&mut dl, 80.0, 80.0, 32.0, 0.5, "GAIN", "0.0 dB", "Brit", Color::RED);
        assert!(dl.scene().cmds.len() > 20, "Brit drawer produced {} commands", dl.scene().cmds.len());
        assert!(dl.commands().len() > 10);
    }

    #[test]
    fn catalog_is_the_goodlookin_set() {
        let _paint = crate::render::paint_lock();
        assert_eq!(design::KNOB_STYLES.len(), 47);
        assert_eq!(design::FACEPLATES.len(), 40);
        let mut dl = DrawList::new();
        draw_faceplate(&mut dl, 200.0, 80.0, "Navy");
        draw_knob(&mut dl, 40.0, 40.0, 16.0, 0.2, "Q", "1.2", "Chk", Color::WHITE);
        assert!(!dl.scene().cmds.is_empty());
    }

    #[test]
    fn knobs_are_lit_by_default_and_the_old_tiers_remain() {
        let _paint = crate::render::paint_lock();
        use goodlookindri::scene::Cmd;
        let images = |dl: &DrawList| dl.scene().cmds.iter().filter(|c| matches!(c, Cmd::Image { .. })).count();
        let mut dl = DrawList::new();
        draw_knob(&mut dl, 40.0, 40.0, 20.0, 0.3, "A", "1", "Mtl", Color::WHITE);
        assert_eq!(images(&dl), 1, "lit sprite");
        assert!(dl.commands().len() > 5, "basic hosts get the classic drawing");
        for tier in [KnobMode::Classic, KnobMode::Flat] {
            let mut dl = DrawList::new();
            dl.set_knob_tier(tier);
            draw_knob(&mut dl, 40.0, 40.0, 20.0, 0.3, "A", "1", "Mtl", Color::WHITE);
            assert_eq!(images(&dl), 0, "{tier:?}");
            assert!(!dl.scene().cmds.is_empty());
        }
        // A prefix picks a tier for one knob.
        let mut dl = DrawList::new();
        dl.set_knob_tier(KnobMode::Classic);
        draw_knob(&mut dl, 40.0, 40.0, 20.0, 0.3, "A", "1", "lit_Chk", Color::WHITE);
        assert_eq!(images(&dl), 1);
        assert!((knob_angle(0.5)).abs() < 1e-6);
        assert!((knob_angle(1.0) - 0.8 * std::f32::consts::PI).abs() < 1e-6);
    }

    /// What `draw` adds after the faceplate `code` (after no plate for `None`).
    fn on_plate(code: Option<&str>, draw: impl FnOnce(&mut DrawList)) -> (Option<GlColor>, Vec<Cmd>) {
        let mut dl = DrawList::new();
        if let Some(code) = code {
            draw_faceplate(&mut dl, 300.0, 200.0, code);
        }
        let plate = dl.scene().cmds.len();
        draw(&mut dl);
        (dl.floor.map(GlColor), dl.scene().cmds[plate..].to_vec())
    }

    fn texts(cmds: &[Cmd]) -> Vec<(String, GlColor, f32, Point)> {
        cmds.iter()
            .filter_map(|c| match c {
                Cmd::Text { text, color, size, at, .. } => Some((text.clone(), *color, *size, *at)),
                _ => None,
            })
            .collect()
    }

    fn three_controls(dl: &mut DrawList) {
        dl.set_knob_tier(KnobMode::Flat);
        draw_knob(dl, 50.0, 60.0, 24.0, 0.3, "GAIN", "1.5 dB", "Brit", Color::WHITE);
        draw_fader(dl, 170.0, 20.0, 100.0, 0.0, "MASTER");
        draw_slider(dl, 20.0, 150.0, 100.0, 0.4, "DRIVE", "40 %");
    }

    #[test]
    fn names_and_values_read_on_every_plate() {
        let _paint = crate::render::paint_lock();
        let written = ["GAIN", "1.5 dB", "MASTER", "0.0 dB", "DRIVE", "40 %"];
        for plate in design::FACEPLATES {
            let (floor, cmds) = on_plate(Some(plate.code), three_controls);
            let inks: Vec<_> = texts(&cmds).into_iter().filter(|t| written.contains(&t.0.as_str())).collect();
            assert_eq!(inks.len(), written.len());
            for (text, ink, size, _) in inks {
                let is = contrast(ink, floor.unwrap());
                assert!(is >= 4.5, "{}: {text} has {is:.2}", plate.code);
                assert!(size >= 10.0, "{text} is {size} points");
            }
        }
    }

    #[test]
    fn inks_stay_where_they_read_and_without_a_plate() {
        let _paint = crate::render::paint_lock();
        let inks = |code| texts(&on_plate(code, three_controls).1).into_iter().map(|t| t.1.0).collect::<Vec<_>>();
        for code in [Some("Navy"), None] {
            let got = inks(code);
            for ink in [0xffffffff, 0xffb3cccc] {
                assert_eq!(got.iter().filter(|&&i| i == ink).count(), 3, "{code:?}: {got:08x?}");
            }
        }
    }

    #[test]
    fn scale_marks_are_dark_on_a_pale_plate_only() {
        let _paint = crate::render::paint_lock();
        let marks = |code| {
            let knob = |dl: &mut DrawList| draw_knob(dl, 50.0, 60.0, 24.0, 0.3, "", "", "Chk", Color::WHITE);
            let (floor, cmds) = on_plate(code, knob);
            let ink = cmds.iter().find_map(|c| match c {
                Cmd::Line { color, .. } => Some(*color),
                Cmd::FillEllipse { top, .. } => Some(*top),
                _ => None,
            });
            (floor, ink.expect("a scale"))
        };
        for code in ["Silver", "Cream"] {
            let (floor, ink) = marks(Some(code));
            assert!(contrast(ink, floor.unwrap()) >= 4.5, "{code}: {ink:?}");
        }
        assert_eq!(marks(Some("Navy")).1, marks(None).1);
    }

    #[test]
    fn a_slider_value_ends_where_the_track_ends() {
        let _paint = crate::render::paint_lock();
        for value in ["40 %", "-12.5 dB"] {
            let (_, cmds) = on_plate(None, |dl| draw_slider(dl, 20.0, 50.0, 100.0, 0.4, "DRIVE", value));
            let (_, _, size, at) = texts(&cmds).into_iter().find(|t| t.0 == value).unwrap();
            assert!((at.x + text::width(value, size) - 120.0).abs() < 0.01, "{value} starts at {}", at.x);
        }
    }

    #[test]
    fn test_draw_fader_and_slider() {
        let _paint = crate::render::paint_lock();
        let mut dl = DrawList::new();
        draw_fader(&mut dl, 50.0, 10.0, 140.0, 0.0, "MASTER");
        draw_slider(&mut dl, 100.0, 50.0, 120.0, 0.75, "DRIVE", "75%");
        draw_pan_knob(&mut dl, 250.0, 70.0, 24.0, -0.5, "PAN");
        assert!(dl.commands().len() > 10);
    }
}
