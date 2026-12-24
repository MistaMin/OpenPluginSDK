//! One control of the page, drawn with the theme.

use goodlookindri::scene::{Point, Rect, Scene};
use goodlookindri::theme::{BODY, LABEL, State, Theme, VALUE};
use goodlookindri_shell::text;
use openplugin_core::editor::DamageRect;

use super::page::{Cell, Kind};
use crate::hit::{Area, Control};

pub(super) fn damage(r: Rect) -> DamageRect {
    DamageRect::new(r.x, r.y, r.w, r.h)
}

/// The control that answers for a cell.
pub(super) fn control(
    cell: &Cell,
    param: usize,
    info: &'static openplugin_core::ParamInfo,
) -> Control {
    // A press on the name of a row of keys must not choose one: only the keys answer there.
    let r = match cell.kind {
        Kind::Segments(_) => cell.body(),
        _ => cell.rect,
    };
    let area = Area::rect(r.x, r.y, r.w, r.h);
    match cell.kind {
        Kind::Knob { .. } | Kind::Field { .. } => Control::knob(area, param, info),
        Kind::Switch => Control::toggle(area, param, info),
        Kind::Button => Control::button(area, param, info),
        Kind::Segments(_) => Control::key_bank(area, param, info, false),
    }
}

/// Where the text box opens: over the value.
pub(super) fn value_line(cell: &Cell) -> Rect {
    match cell.kind {
        Kind::Knob { .. } => Rect::new(cell.rect.x, cell.rect.bottom() - 22.0, cell.rect.w, 22.0),
        _ => cell.body(),
    }
}

/// `keys` shows which control has the keyboard.
pub(super) fn draw(theme: &Theme, s: &mut Scene, cell: &Cell, c: &Control, keys: bool) {
    let st = State::of(c.hover(), c.pressed(), c.focused() && keys);
    let value = c.info.format(c.value());
    let r = cell.body();
    match &cell.kind {
        Kind::Knob { from } => {
            let size = if r.h >= 112.0 { VALUE } else { BODY };
            let value = text::ellipsize(&value, size, r.w + 8.0);
            theme.knob(s, r, &cell.label, &value, c.normalized(), *from, st);
        }
        Kind::Switch => theme.switch(s, r, &cell.label, c.is_on(), st),
        Kind::Button => theme.button(s, r, &cell.label, c.is_on(), st),
        Kind::Segments(names) => {
            name_above(theme, s, cell);
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            theme.segments(s, r, &names, c.selected_key(), st);
        }
        Kind::Field { arrows } => {
            name_above(theme, s, cell);
            let room = r.w - if *arrows { 36.0 } else { 16.0 };
            let value = text::ellipsize(&value, BODY, room);
            if !*arrows {
                theme.field(s, r, &value, false, st);
            } else {
                // From the left: in the middle a long name would touch the arrows.
                theme.field(s, r, "", false, st);
                let at = Point::new(r.x + 10.0, r.center().y);
                s.text(at, value, theme.on_inset(), BODY, false);
                // One up, one down: the value is dragged, scrolled or typed. No list opens.
                let ink = if theme.plate.is_empty() {
                    theme.dim
                } else {
                    theme.on_inset().with_alpha(0.6)
                };
                let m = Point::new(r.right() - 12.0, r.center().y);
                for up in [-1.0, 1.0] {
                    let tip = m.y + up * 6.0;
                    let foot = m.y + up * 2.5;
                    let arrow = vec![
                        Point::new(m.x - 3.5, foot),
                        Point::new(m.x, tip),
                        Point::new(m.x + 3.5, foot),
                    ];
                    s.stroke_poly(arrow, ink, 1.5, false);
                }
            }
        }
    }
}

fn name_above(theme: &Theme, s: &mut Scene, cell: &Cell) {
    let ink = if theme.plate.is_empty() {
        theme.dim
    } else {
        theme.text
    };
    // Hardware keys stand in a frame that is higher than the keys.
    let framed = !theme.plate.is_empty() && matches!(cell.kind, Kind::Segments(_));
    let at = Point::new(cell.rect.x, cell.rect.y + if framed { 4.0 } else { 8.0 });
    s.text(at, cell.label.as_str(), ink, LABEL, false);
}

/// The place of a parameter that the plugin does not have.
pub(super) fn draw_missing(theme: &Theme, s: &mut Scene, cell: &Cell) {
    let r = cell.rect;
    s.fill_round(r, 6.0, theme.inset, theme.inset, true);
    s.stroke_round(r.reduced(0.5, 0.5), 5.5, theme.hot, 1.0);
    s.text(
        r.center(),
        cell.label.as_str(),
        theme.on_inset(),
        LABEL,
        true,
    );
}
