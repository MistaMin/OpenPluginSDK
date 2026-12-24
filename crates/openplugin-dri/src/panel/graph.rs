//! Graphs: a card with a scale, a curve and the live dot of a transfer curve.

use goodlookindri::color::Color;
use goodlookindri::scene::{Point, Rect, Scene};
use goodlookindri::theme::{CAPTION, Theme};
use goodlookindri_shell::text;

use super::{Graph, GraphKind, Values};

/// The radius of the dot.
const DOT: f32 = 4.0;

impl Graph {
    /// The well with the curve, inside the card.
    pub(super) fn plot(card: Rect) -> Rect {
        Rect::new(card.x + 30.0, card.y + 12.0, card.w - 42.0, card.h - 32.0)
    }

    fn x(&self, plot: Rect, v: f32) -> f32 {
        let part = match self.kind {
            GraphKind::Transfer => (v + 60.0) / 60.0,
            GraphKind::Response => (v / 20.0).ln() / 1000.0_f32.ln(),
        };
        plot.x + plot.w * part
    }

    /// The height of `db`; on the edge of the plot when it is out of range.
    fn y(&self, plot: Rect, db: f32) -> f32 {
        let part = match self.kind {
            GraphKind::Transfer => (db + 60.0) / 60.0,
            GraphKind::Response => (db + 18.0) / 36.0,
        };
        plot.bottom() - plot.h * part.clamp(0.0, 1.0)
    }

    /// Card, well, grid and numbers: what never moves.
    pub(super) fn draw_fixed(&self, theme: &Theme, s: &mut Scene, card: Rect) {
        theme.panel(s, card, "");
        let plot = Self::plot(card);
        s.fill_round(plot, 4.0, theme.inset, theme.inset, true);
        // On a plate `line` is made for the plate: on the dark well it would outshine the curve.
        let (line, strong) = if theme.plate.is_empty() {
            (theme.line, theme.panel.mix(theme.edge, 0.55))
        } else {
            let ink = |t| theme.inset.mix(theme.on_inset(), t);
            (ink(0.14), ink(0.35))
        };
        let down = |s: &mut Scene, x: f32, name: &str| {
            let r = Rect::new(x.round() - 0.5, plot.y, 1.0, plot.h);
            s.fill_rect(r, line, line, true);
            let at = Point::new(x, plot.bottom() + 10.0);
            s.text(at, name, theme.dim, CAPTION, true);
        };
        let across = |s: &mut Scene, y: f32, name: &str, ink: Color| {
            let r = Rect::new(plot.x, y.round() - 0.5, plot.w, 1.0);
            s.fill_rect(r, ink, ink, true);
            let at = Point::new(plot.x - 6.0 - text::width(name, CAPTION), y);
            s.text(at, name, theme.dim, CAPTION, false);
        };
        match self.kind {
            GraphKind::Transfer => {
                for db in [-48, -36, -24, -12] {
                    let name = db.to_string();
                    down(s, self.x(plot, db as f32), &name);
                    across(s, self.y(plot, db as f32), &name, line);
                }
                s.clip_round(plot, 4.0);
                let (a, b) = (
                    Point::new(plot.x, plot.bottom()),
                    Point::new(plot.right(), plot.y),
                );
                s.line(a, b, strong, 1.0);
                s.pop_clip();
            }
            GraphKind::Response => {
                for (hz, name) in [(100.0, "100"), (1000.0, "1k"), (10_000.0, "10k")] {
                    down(s, self.x(plot, hz), name);
                }
                for db in [-12, -6, 0, 6, 12] {
                    let (name, ink) = match db {
                        0 => ("0".to_string(), strong),
                        _ => (format!("{db:+}"), line),
                    };
                    across(s, self.y(plot, db as f32), &name, ink);
                }
            }
        }
        s.stroke_round(plot.reduced(0.5, 0.5), 3.5, theme.line, 1.0);
    }

    /// The lines of the curve: one point per 2 points of width, broken where it is no number.
    pub(super) fn lines(&self, plot: Rect, values: &Values) -> Vec<Vec<Point>> {
        let steps = (plot.w * 0.5).ceil().clamp(1.0, 511.0) as usize;
        let mut lines = vec![Vec::new()];
        for i in 0..=steps {
            let part = i as f32 / steps as f32;
            let v = match self.kind {
                GraphKind::Transfer => part * 60.0 - 60.0,
                GraphKind::Response => 20.0 * 1000.0_f32.powf(part),
            };
            let db = (self.curve)(values, v);
            if db.is_finite() {
                let at = Point::new(plot.x + plot.w * part, self.y(plot, db));
                lines.last_mut().expect("never empty").push(at);
            } else {
                lines.push(Vec::new());
            }
        }
        lines.retain(|line| line.len() > 1);
        lines
    }

    pub(super) fn draw_curve(&self, theme: &Theme, s: &mut Scene, plot: Rect, values: &Values) {
        for line in self.lines(plot, values) {
            s.stroke_poly(line, theme.accent, 2.0, false);
        }
    }

    /// Where the dot is for this input level. `None` in silence, and for a graph without one.
    pub(super) fn dot(&self, plot: Rect, values: &Values, input: f32) -> Option<Point> {
        if !matches!(self.kind, GraphKind::Transfer) || input <= -60.0 {
            return None;
        }
        let input = input.min(0.0);
        let db = (self.curve)(values, input);
        db.is_finite()
            .then(|| Point::new(self.x(plot, input), self.y(plot, db)))
    }

    pub(super) fn dot_box(at: Option<Point>) -> Rect {
        at.map_or(Rect::new(0.0, 0.0, 0.0, 0.0), |at| {
            Scene::ellipse_at(at, DOT + 1.0)
        })
    }

    pub(super) fn draw_dot(theme: &Theme, s: &mut Scene, at: Option<Point>) {
        if let Some(at) = at {
            s.fill_ellipse_solid(Scene::ellipse_at(at, DOT), theme.on_inset());
        }
    }
}
