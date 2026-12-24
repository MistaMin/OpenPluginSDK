//! Meters: how a level moves, and the card it stands in.

use goodlookindri::scene::{Point, Rect, Scene};
use goodlookindri::theme::{BODY, CAPTION, KNOB_S, LABEL, Theme};
use goodlookindri_shell::text;
use openplugin_core::MeterFrame;

use super::MeterKind;

/// How fast a level falls, in dB per second.
const FALL: f32 = 24.0;
/// How long a peak stays, in seconds.
const HOLD: f32 = 1.5;
/// Without a new level for this long, in seconds, nothing plays. A host with buffers of 16384
/// frames sends one every 0.37 s.
const LOST: f32 = 0.5;
/// The number changes at most this often, in seconds.
const CALM: f32 = 0.25;

/// A level that rises at once and falls slowly, with a held peak.
#[derive(Clone, Copy)]
pub(super) struct Level {
    /// What silence is: the bottom of the scale.
    rest: f32,
    wanted: f32,
    pub now: f32,
    pub peak: f32,
    hold: f32,
    /// Seconds since `wanted` came.
    age: f32,
}

impl Level {
    pub fn new(rest: f32) -> Self {
        Self {
            rest,
            wanted: rest,
            now: rest,
            peak: rest,
            hold: 0.0,
            age: 0.0,
        }
    }

    pub fn set(&mut self, db: f32) {
        self.wanted = if db.is_finite() {
            db.max(self.rest)
        } else {
            self.rest
        };
        self.age = 0.0;
    }

    /// `dt` seconds later. True when the level or its peak moved.
    pub fn tick(&mut self, dt: f32) -> bool {
        let before = (self.now, self.peak);
        self.step(dt);
        before != (self.now, self.peak)
    }

    fn step(&mut self, dt: f32) {
        self.age += dt;
        if self.age > LOST {
            self.wanted = self.rest;
        }
        self.now = self.wanted.max(self.now - FALL * dt);
        if self.wanted >= self.peak {
            self.peak = self.wanted;
            self.hold = HOLD;
            return;
        }
        // The part of the step after the hold ran out.
        let late = (dt - self.hold).clamp(0.0, dt);
        self.hold = (self.hold - dt).max(0.0);
        self.peak = self.now.max(self.peak - FALL * late);
    }
}

/// The space around the colour of a bar, as the theme draws it.
fn gutter(bar: Rect) -> f32 {
    if bar.w >= 16.0 { 2.0 } else { 1.0 }
}

/// One meter card and its levels.
pub(super) struct Bars {
    pub kind: MeterKind,
    card: Rect,
    /// One bar per level.
    pub levels: Vec<Level>,
    /// The number under the title, and how long it still has to stay.
    pub number: String,
    wait: f32,
    bottom: f32,
}

impl Bars {
    pub fn new(kind: MeterKind, card: Rect, trim: bool) -> Self {
        let levels = match kind {
            MeterKind::Reduction => vec![Level::new(0.0)],
            _ => vec![Level::new(-60.0); 2],
        };
        let trim = if trim { KNOB_S.1 + 4.0 } else { 0.0 };
        let mut bars = Self {
            kind,
            card,
            levels,
            number: String::new(),
            wait: 0.0,
            bottom: card.bottom() - 12.0 - trim,
        };
        bars.number = bars.peak_text();
        bars
    }

    pub fn set(&mut self, frame: &MeterFrame) {
        match self.kind {
            MeterKind::Input => self.set_pair(frame.input_db),
            MeterKind::Output => self.set_pair(frame.output_db),
            MeterKind::Reduction => self.levels[0].set(frame.reduction_db),
        }
    }

    fn set_pair(&mut self, db: [f32; 2]) {
        for (level, db) in self.levels.iter_mut().zip(db) {
            level.set(db);
        }
    }

    /// `dt` seconds later. True when something on the card has to be drawn again.
    pub fn tick(&mut self, dt: f32) -> bool {
        let mut moved = false;
        for level in &mut self.levels {
            moved |= level.tick(dt);
        }
        self.wait -= dt;
        if self.wait <= 0.0 {
            let text = self.peak_text();
            if text != self.number {
                self.number = text;
                self.wait = CALM;
                moved = true;
            }
        }
        moved
    }

    fn peak_text(&self) -> String {
        let peak = self.levels.iter().map(|l| l.peak).fold(-60.0, f32::max);
        match self.kind {
            MeterKind::Reduction => format!("{peak:.1}"),
            _ if peak <= -60.0 => "-inf".to_string(),
            _ if peak >= 0.05 => format!("+{peak:.1}"),
            // Not "-0.0".
            _ => format!("{:.1}", peak.min(-0.0)).replace("-0.0", "0.0"),
        }
    }

    /// The place of bar `i`.
    pub fn bar(&self, i: usize) -> Rect {
        let top = self.card.y + 48.0;
        let (x, w) = match self.kind {
            MeterKind::Reduction => (13.0, 24.0),
            _ => (13.0 + 14.0 * i as f32, 10.0),
        };
        Rect::new(self.card.x + x, top, w, (self.bottom - top).max(8.0))
    }

    /// Bar `i` at `scale` device pixels per point. A level moves in whole pixels.
    pub fn draw(&self, theme: &Theme, s: &mut Scene, i: usize, scale: f32) {
        let r = self.bar(i);
        let range = if matches!(self.kind, MeterKind::Reduction) {
            24.0
        } else {
            60.0
        };
        let steps = ((r.h - 2.0 * gutter(r)) * scale).max(1.0) / range;
        let snap = |db: f32| (db * steps).round() / steps;
        let level = &self.levels[i];
        if matches!(self.kind, MeterKind::Reduction) {
            theme.reduction(s, r, snap(level.now), snap(level.peak));
        } else {
            theme.meter(s, r, snap(level.now), snap(level.peak));
        }
    }

    /// The place of the number.
    pub fn number_box(&self) -> Rect {
        Rect::new(
            self.card.x + 1.0,
            self.card.y + 24.0,
            self.card.w - 2.0,
            20.0,
        )
    }

    pub fn draw_number(&self, theme: &Theme, s: &mut Scene) {
        let at = self.number_box().center();
        s.text(at, self.number.as_str(), theme.text, BODY, true);
    }

    /// Card, title and scale: what never moves.
    pub fn draw_fixed(&self, theme: &Theme, s: &mut Scene) {
        let card = self.card;
        theme.panel(s, card, "");
        // A plate is darker towards its corners, where `dim` would fade.
        let ink = if theme.plate.is_empty() {
            theme.dim
        } else {
            theme.text
        };
        let title = Point::new(card.x + card.w * 0.5, card.y + 16.0);
        s.text(title, self.kind.title(), ink, LABEL, true);
        let r = self.bar(0);
        let marks: &[i32] = match (matches!(self.kind, MeterKind::Reduction), r.h) {
            (_, h) if h < 60.0 => &[],
            (true, h) if h < 132.0 => &[0, 12, 24],
            (true, _) => &[0, 6, 12, 18, 24],
            (false, h) if h < 132.0 => &[0, -24, -48],
            (false, _) => &[0, -12, -24, -36, -48, -60],
        };
        let range = if matches!(self.kind, MeterKind::Reduction) {
            24.0
        } else {
            60.0
        };
        for mark in marks {
            let part = mark.unsigned_abs() as f32 / range;
            let y = r.y + gutter(r) + (r.h - 2.0 * gutter(r)) * part;
            let y = y.clamp(r.y + 5.0, r.bottom() - 5.0);
            let text = mark.to_string();
            let x = card.x + 41.0;
            debug_assert!(x + text::width(&text, CAPTION) <= card.right());
            s.text(Point::new(x, y), text, ink, CAPTION, false);
        }
    }
}
