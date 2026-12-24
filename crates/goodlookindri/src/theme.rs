//! Six finished looks for a plugin page: colours, text sizes and the controls drawn with them.
//!
//! A [`Theme`] is plain data. Its text can be read on every surface it is drawn on, and
//! [`Theme::with_accent`] puts your own colour in without losing that. The three flat themes
//! ([`Theme::dark`], [`Theme::graphite`], [`Theme::light`]) are cheap to draw; the three hardware
//! ones ([`Theme::studio`], [`Theme::silver`], [`Theme::cream`]) stand on a faceplate with lit knobs.
//! All sizes are in points.

use crate::color::Color;
use crate::design;
use crate::draw::{self, KnobMode};
use crate::hardware::{self, Legend, ScaleRing};
use crate::knob3d;
use crate::light::LightRig;
use crate::meters;
use crate::scene::{Point, Rect, Scene, Shape};
use crate::switches::{self, PushStyle};
use std::f32::consts::PI;

const fn c(rgb: u32) -> Color {
    Color(0xff00_0000 | rgb)
}

/// The smallest text: scale marks and numbers on a graph.
pub const CAPTION: f32 = 10.0;
/// Names of controls and titles of sections.
pub const LABEL: f32 = 11.0;
/// Text inside a control, and the value of a small or medium knob.
pub const BODY: f32 = 12.0;
/// The value of a large knob.
pub const VALUE: f32 = 14.0;
/// The name of the plugin.
pub const TITLE: f32 = 20.0;
/// Spacing: every gap is a multiple of this.
pub const GRID: f32 = 4.0;
/// Height of a button, field, segment row, switch row and slider.
pub const ROW: f32 = 24.0;
/// Cell of a small knob, width and height. The knob is 32 points across.
pub const KNOB_S: (f32, f32) = (56.0, 76.0);
/// Cell of a medium knob, width and height. The knob is 48 points across.
pub const KNOB_M: (f32, f32) = (72.0, 92.0);
/// Cell of a large knob, width and height. The knob is 72 points across.
pub const KNOB_L: (f32, f32) = (96.0, 120.0);

/// The colours and materials of a page, and the controls drawn with them.
///
/// Start from one of the six constructors and change a field when you need to. More fields may
/// come, so outside this crate a theme cannot be written as a struct literal:
///
/// ```
/// use goodlookindri::{color::Color, theme::Theme};
/// let mut theme = Theme::dark().with_accent(0xff9a3c);
/// theme.warm = Color(0xffffd000);
/// ```
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    /// The name of the look, such as `"dark"`.
    pub name: &'static str,
    /// Behind the cards.
    pub window: Color,
    /// A card. On a faceplate, the colour of its middle.
    pub panel: Color,
    /// Sunk parts: wells of meters, fields and graphs. Always dark on a faceplate, so ink on it
    /// comes from [`Theme::on_inset`].
    pub inset: Color,
    /// Raised parts: the cap of a knob, a button.
    pub raised: Color,
    /// Hairlines: the outline of a card, the grid of a graph.
    pub line: Color,
    /// The outline of a control.
    pub edge: Color,
    /// Values and other text that is read first.
    pub text: Color,
    /// Names and titles.
    pub dim: Color,
    /// The one strong colour: the value ring, a control that is on, hover.
    pub accent: Color,
    /// Ink on `accent`.
    pub on_accent: Color,
    /// A level with room above it.
    pub ok: Color,
    /// A level above -12 dB, and gain reduction.
    pub warm: Color,
    /// A level above -3 dB.
    pub hot: Color,
    /// Faceplate code, `""` for flat panels.
    pub plate: &'static str,
    /// Knob style code, `""` for the knob with a value ring.
    pub knob: &'static str,
}

/// What a control is doing right now. Build it with [`State::of`], or from `State::default()`.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    /// The pointer is over it.
    pub hover: bool,
    /// It is held.
    pub pressed: bool,
    /// It has the keyboard.
    pub focused: bool,
    /// It cannot be used.
    pub disabled: bool,
    /// The host is moving it.
    pub automated: bool,
}

impl State {
    /// A control that is neither disabled nor moved by the host.
    pub const fn of(hover: bool, pressed: bool, focused: bool) -> State {
        State {
            hover,
            pressed,
            focused,
            disabled: false,
            automated: false,
        }
    }
}

/// A control's value: 0 to 1, and 0 for one that is not a number.
fn unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// WCAG 2 contrast, 1 to 21.
pub fn contrast(a: Color, b: Color) -> f32 {
    let linear = |v: u8| {
        let v = v as f32 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let luminance =
        |c: Color| 0.2126 * linear(c.r()) + 0.7152 * linear(c.g()) + 0.0722 * linear(c.b());
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// `ink`, moved toward white or black until it has `ratio` on every one of `on`. Ink that already
/// has it comes back unchanged. When no ink can have it, the better one of white and black.
pub fn readable(ink: Color, on: &[Color], ratio: f32) -> Color {
    let worst = |i: Color| on.iter().map(|&b| contrast(i, b)).fold(21.0, f32::min);
    let (white, black) = (c(0xffffff), c(0x000000));
    for step in 0..=20 {
        for to in [white, black] {
            let moved = ink.mix(to, step as f32 * 0.05);
            if worst(moved) >= ratio {
                return moved;
            }
        }
    }
    if worst(white) >= worst(black) {
        white
    } else {
        black
    }
}

impl Theme {
    /// Near black with a blue accent. What a page has when you choose nothing.
    pub fn dark() -> Theme {
        Theme {
            name: "dark",
            window: c(0x0b0d10),
            panel: c(0x15181d),
            inset: c(0x0d0f12),
            raised: c(0x262b33),
            line: c(0x272c34),
            edge: c(0x626b78),
            text: c(0xedeff2),
            dim: c(0x9aa3af),
            accent: c(0x4c9dff),
            on_accent: c(0x07111d),
            ok: c(0x35c979),
            warm: c(0xffb224),
            hot: c(0xff6464),
            plate: "",
            knob: "",
        }
    }

    /// Mid grey with a green accent.
    pub fn graphite() -> Theme {
        Theme {
            name: "graphite",
            window: c(0x1c1e22),
            panel: c(0x26292e),
            inset: c(0x17191c),
            raised: c(0x393e46),
            line: c(0x3a3f47),
            edge: c(0x7c8592),
            text: c(0xe9ecef),
            dim: c(0xb0b7c0),
            accent: c(0x2fcfae),
            on_accent: c(0x05170f),
            ok: c(0x5bd68c),
            warm: c(0xffbe45),
            hot: c(0xff8a80),
            plate: "",
            knob: "",
        }
    }

    /// White cards on light grey with a red accent.
    pub fn light() -> Theme {
        Theme {
            name: "light",
            window: c(0xecedee),
            panel: c(0xffffff),
            inset: c(0xf1f2f3),
            raised: c(0xffffff),
            line: c(0xd8dbde),
            edge: c(0x82888f),
            text: c(0x17191c),
            dim: c(0x565c64),
            accent: c(0xc91f27),
            on_accent: c(0xffffff),
            ok: c(0x1f9150),
            warm: c(0xb86e00),
            hot: c(0xd92d20),
            plate: "",
            knob: "",
        }
    }

    /// Hardware: a marine blue faceplate with ivory knobs.
    pub fn studio() -> Theme {
        Theme {
            name: "studio",
            ..Theme::from_plate("Marine", "Ivr").expect("Marine is a faceplate")
        }
    }

    /// Hardware: a silver faceplate with dark knurled knobs.
    pub fn silver() -> Theme {
        Theme {
            name: "silver",
            ..Theme::from_plate("Silver", "Knl").expect("Silver is a faceplate")
        }
    }

    /// Hardware: a cream faceplate with black bakelite knobs.
    pub fn cream() -> Theme {
        Theme {
            name: "cream",
            ..Theme::from_plate("Cream", "Bk").expect("Cream is a faceplate")
        }
    }

    /// All six, for tests and for a theme list in a plugin.
    ///
    /// ```
    /// use goodlookindri::theme::Theme;
    /// let saved = "graphite";
    /// let theme = Theme::all().into_iter().find(|t| t.name == saved).unwrap_or_else(Theme::dark);
    /// assert_eq!(theme, Theme::graphite());
    /// ```
    pub fn all() -> Vec<Theme> {
        vec![
            Theme::dark(),
            Theme::graphite(),
            Theme::light(),
            Theme::studio(),
            Theme::silver(),
            Theme::cream(),
        ]
    }

    /// Any of the 40 faceplates, with text that can be read on it. `None` for an unknown code.
    /// Not promised: only the six named themes have been looked at as a whole page.
    #[doc(hidden)]
    pub fn from_plate(plate: &str, knob: &'static str) -> Option<Theme> {
        let p = design::find_faceplate(plate)?;
        // A plate is a gradient: ink has to read at both ends of it.
        let on = [Color(p.panel_top), Color(p.panel_bottom)];
        let mid = on[0].mix(on[1], 0.5);
        // A plate is drawn up to 28 % darker to the lower right than its colours say. Text on a
        // pale plate has to read there too; where not even black can, the two ends have to do.
        let black = c(0x000000);
        let shade = Color(p.bg_bottom).mix(black, 0.28);
        let shaded = [on[0], on[1], shade];
        let pale = contrast(black, shade) >= 4.5;
        let under_text = if pale { &shaded[..] } else { &on[..] };
        let text = readable(Color(p.text), under_text, 4.5);
        let accent = readable(Color(p.accent), &on, 3.0);
        Some(Theme {
            name: p.code,
            window: Color(p.bg_bottom),
            panel: mid,
            inset: c(0x0c0e10),
            raised: mid.mix(text, 0.08),
            line: mid.mix(text, 0.35),
            edge: readable(mid.mix(text, 0.5), &on, 3.0),
            text,
            dim: readable(Color(p.text_mid), under_text, 4.5),
            accent,
            on_accent: readable(c(0x07111d), &[accent], 4.5),
            ok: c(0x35c979),
            warm: c(0xffb224),
            hot: c(0xff6464),
            plate: p.code,
            knob,
        })
    }

    /// The same theme in your colour, moved only as far as reading needs. `rgb` is `0xRRGGBB`; a
    /// byte above that is ignored.
    pub fn with_accent(mut self, rgb: u32) -> Theme {
        let ratio = if self.plate.is_empty() { 4.5 } else { 3.0 };
        self.accent = readable(
            c(rgb & 0x00ff_ffff),
            &[self.window, self.panel, self.inset],
            ratio,
        );
        let ink = if contrast(self.accent, c(0xffffff)) >= 4.5 {
            c(0xffffff)
        } else {
            c(0x07111d)
        };
        self.on_accent = readable(ink, &[self.accent], 4.5);
        self
    }

    /// Ink that reads on `inset`: `text` on the flat themes, a fixed pale ink on a plate, where
    /// `inset` is always dark.
    pub fn on_inset(&self) -> Color {
        if self.plate.is_empty() {
            self.text
        } else {
            c(0xedeff2)
        }
    }

    /// How far a control `h` points high can paint past its box, in points. Repaint the box grown
    /// by this much.
    pub fn reach(&self, h: f32) -> f32 {
        if self.plate.is_empty() {
            10.0
        } else {
            // The shadow round a lit key: a visible trace 29 points past a row of `ROW`.
            h.min(ROW) + 6.0
        }
    }

    fn pale(&self) -> bool {
        contrast(self.panel, c(0x000000)) > contrast(self.panel, c(0xffffff))
    }

    fn ink(&self, ink: Color, st: State) -> Color {
        if st.disabled {
            self.panel.mix(ink, 0.4)
        } else {
            ink
        }
    }

    fn face(&self, st: State) -> Color {
        let face = if st.pressed {
            self.raised.mix(self.inset, 0.6)
        } else if st.hover {
            self.raised
                .mix(self.text, if self.pale() { 0.05 } else { 0.10 })
        } else {
            self.raised
        };
        self.ink(face, st)
    }

    /// The floor of a sunk control. It takes a little of the accent while held.
    fn well(&self, st: State) -> Color {
        self.ink(
            if st.pressed {
                self.inset.mix(self.accent, 0.12)
            } else {
                self.inset
            },
            st,
        )
    }

    fn outline(&self, st: State) -> (Color, f32) {
        if st.disabled {
            (self.ink(self.edge, st), 1.0)
        } else if st.pressed || st.hover {
            (self.accent, 1.5)
        } else {
            (self.edge, 1.0)
        }
    }

    fn cast(&self, s: &mut Scene, shape: Shape, height: f32) {
        let rig = LightRig::studio();
        let strength = if self.pale() { 0.22 } else { 0.55 };
        s.shadow(
            shape.translated(rig.shadow_offset(height)),
            rig.shadow_sigma(height).max(1.0),
            c(0x000000).with_alpha(strength),
        );
    }

    /// Where a hardware key is drawn in its row: 2 points higher and lower. The label of a key is
    /// 0.42 of its face, which is under 10 points in a key of [`ROW`].
    fn key(r: Rect) -> Rect {
        r.reduced(0.0, -2.0)
    }

    fn legend(&self, s: &mut Scene, at: Point, text: &str, ink: Color, size: f32, center: bool) {
        if self.plate.is_empty() {
            s.text(at, text, ink, size, center);
        } else {
            hardware::legend_text(s, Legend::Silk(ink), at, text, size, center);
        }
    }

    /// The host is moving this control: a dot, so that it does not depend on colour alone.
    fn mark(&self, s: &mut Scene, at: Point, st: State) {
        if st.automated && !st.disabled {
            s.fill_ellipse_solid(Scene::ellipse_at(at, 4.0), self.text);
            s.fill_ellipse_solid(Scene::ellipse_at(at, 3.0), self.warm);
        }
    }

    fn focus_ring(&self, s: &mut Scene, shape: Shape) {
        match shape {
            Shape::Ellipse(r) => s.stroke_ellipse(r.expanded(3.0), self.accent, 2.0),
            Shape::Round(r, radius) => {
                s.stroke_round(r.expanded(3.0), radius + 3.0, self.accent, 2.0)
            }
        }
    }

    /// The floor of a page of `w` by `h` points: the window colour, or the faceplate.
    pub fn background(&self, s: &mut Scene, w: f32, h: f32) {
        let r = Rect::new(0.0, 0.0, w, h);
        draw::set_knob_floor(self.panel);
        match design::find_faceplate(self.plate) {
            Some(p) => {
                hardware::draw_panel(s, r, Color(p.panel_top), Color(p.panel_bottom), p.finish)
            }
            None => s.fill_rect(r, self.window, self.window, true),
        }
    }

    /// A titled card; no title strip for `""`. Returns the space left inside.
    pub fn panel(&self, s: &mut Scene, r: Rect, title: &str) -> Rect {
        if self.plate.is_empty() {
            s.fill_round(r, 8.0, self.panel, self.panel, true);
            s.stroke_round(r.reduced(0.5, 0.5), 7.5, self.line, 1.0);
            if !title.is_empty() {
                s.text(
                    Point::new(r.x + 12.0, r.y + 16.0),
                    title,
                    self.dim,
                    LABEL,
                    false,
                );
            }
        } else if !title.is_empty() {
            hardware::draw_legend_line(
                s,
                self.text,
                r.x + 8.0,
                r.right() - 8.0,
                r.y + 16.0,
                title,
                LABEL,
            );
        }
        let top = if title.is_empty() { 12.0 } else { 28.0 };
        Rect::new(r.x + 12.0, r.y + top, r.w - 24.0, r.h - top - 12.0)
    }

    /// Name, knob and value in `cell` ([`KNOB_S`], [`KNOB_M`] or [`KNOB_L`]). `v` is the value,
    /// 0 to 1, and `from` is where its ring starts: 0, or 0.5 for a range with zero in the middle.
    #[allow(clippy::too_many_arguments)] // public drawing API, one call per control
    pub fn knob(
        &self,
        s: &mut Scene,
        cell: Rect,
        label: &str,
        value: &str,
        v: f32,
        from: f32,
        st: State,
    ) {
        let v = unit(v);
        let big = cell.h >= 112.0;
        let d = (cell.h - if big { 48.0 } else { 44.0 }).min(cell.w - 8.0);
        let m = Point::new(cell.x + cell.w * 0.5, cell.y + 20.0 + d * 0.5);
        let r = d * 0.5;
        let name = if self.plate.is_empty() {
            self.dim
        } else {
            self.text
        };
        self.legend(
            s,
            Point::new(m.x, cell.y + 8.0),
            label,
            self.ink(name, st),
            LABEL,
            true,
        );
        let angle = |t: f32| (t * 1.6 - 0.8) * PI;
        if self.knob.is_empty() {
            let w = (d * 0.0625).clamp(2.5, 4.0);
            let arc = |s: &mut Scene, a: f32, b: f32, ink: Color| {
                s.stroke_arc(
                    m,
                    r - w * 0.5,
                    angle(a) - PI * 0.5,
                    angle(b) - PI * 0.5,
                    ink,
                    w,
                );
            };
            arc(s, 0.0, 1.0, self.ink(self.panel.mix(self.edge, 0.55), st));
            let (a, b) = (from.min(v), from.max(v));
            if b - a > 0.002 {
                arc(s, a, b, self.ink(self.accent, st));
            }
            let cap = Scene::ellipse_at(m, r - w - 3.0);
            if !st.disabled {
                self.cast(s, Shape::Ellipse(cap), if st.pressed { 2.0 } else { 5.0 });
            }
            let face = self.face(st);
            let (lit, shaded) = if self.pale() {
                (0.0, 0.07)
            } else {
                (0.07, 0.16)
            };
            s.fill_ellipse(
                cap,
                face.mix(c(0xffffff), lit),
                face.mix(c(0x000000), shaded),
            );
            let (ink, width) = self.outline(st);
            s.stroke_ellipse(cap.reduced(0.5, 0.5), ink, width);
            let k = cap.w * 0.5;
            let at = |q: f32| Point::new(m.x + angle(v).sin() * q, m.y - angle(v).cos() * q);
            s.line(
                at(k * 0.40),
                at(k * 0.84),
                self.ink(self.text, st),
                (d * 0.045).clamp(1.5, 3.0),
            );
        } else {
            let k = r * 0.80;
            let (lift, reach) = knob3d::style_model(self.knob)
                .map_or((0.0, 1.0), |x| x.visual_frame(&knob3d::Rig::studio()));
            let hub = Point::new(m.x, m.y - lift * k);
            let mut ring = ScaleRing::new(hub, k * reach.max(1.0) + 3.5, 11, 0, &[]);
            ring.legend = Legend::Silk(self.ink(self.text, st));
            ring.tick = (r * 0.12).clamp(2.5, 5.0);
            hardware::draw_scale_ring_with(s, &ring);
            // The floor is one colour for the whole process, read when the knob's picture is made.
            // Set here, a knob drawn before its background still reflects the right one.
            draw::set_knob_floor(self.panel);
            draw::knob_named_mode(
                s,
                self.knob,
                m,
                k,
                angle(v),
                self.accent,
                self.pale(),
                KnobMode::Lit,
            );
            let halo = Scene::ellipse_at(hub, k * reach.max(1.0) + 1.0);
            if st.disabled {
                s.fill_ellipse_solid(halo, self.panel.with_alpha(0.6));
            } else if st.hover || st.pressed {
                s.stroke_ellipse(halo, self.accent, if st.pressed { 2.5 } else { 1.5 });
            }
        }
        self.mark(s, Point::new(m.x + r * 0.86, m.y - r * 0.86), st);
        if st.focused {
            self.focus_ring(s, Shape::Ellipse(Scene::ellipse_at(m, r)));
        }
        let (up, size) = if big { (12.0, VALUE) } else { (8.0, BODY) };
        self.legend(
            s,
            Point::new(m.x, cell.bottom() - up),
            value,
            self.ink(self.text, st),
            size,
            true,
        );
    }

    /// Horizontal track with a thumb, filled from `from` to `v`, both 0 to 1.
    pub fn slider(&self, s: &mut Scene, r: Rect, v: f32, from: f32, st: State) {
        let v = unit(v);
        if !self.plate.is_empty() {
            meters::draw_fader_on(
                s,
                r,
                v,
                meters::FaderCap::Oval,
                c(0xd6dade),
                false,
                false,
                self.panel,
            );
            self.over(s, r, 6.0, st);
            self.mark(s, Point::new(r.right(), r.y), st);
            return;
        }
        let y = r.center().y;
        let x = |t: f32| r.x + 8.0 + (r.w - 16.0) * t;
        let track = self.ink(self.panel.mix(self.edge, 0.55), st);
        s.fill_round(Rect::new(r.x, y - 2.0, r.w, 4.0), 2.0, track, track, true);
        let (a, b) = (
            if from == 0.0 { r.x } else { x(from.min(v)) },
            x(from.max(v)),
        );
        let fill = self.ink(self.accent, st);
        s.fill_round(Rect::new(a, y - 2.0, b - a, 4.0), 2.0, fill, fill, true);
        let thumb = Scene::ellipse_at(Point::new(x(v), y), 8.0);
        if !st.disabled {
            self.cast(s, Shape::Ellipse(thumb), if st.pressed { 1.0 } else { 3.0 });
        }
        let face = self.face(st);
        s.fill_ellipse(thumb, face, face);
        let (ink, width) = self.outline(st);
        s.stroke_ellipse(thumb.reduced(0.5, 0.5), ink, width);
        self.mark(s, Point::new(thumb.right() - 1.0, thumb.y + 1.0), st);
        if st.focused {
            self.focus_ring(s, Shape::Ellipse(thumb));
        }
    }

    /// A key with its name on it, lit while `on`.
    pub fn button(&self, s: &mut Scene, r: Rect, label: &str, on: bool, st: State) {
        let mark = Point::new(r.right() - 1.0, r.y + 1.0);
        if !self.plate.is_empty() {
            let r = Theme::key(r);
            switches::draw_push(
                s,
                r,
                label,
                PushStyle::Square,
                self.accent,
                on,
                st.pressed,
                true,
            );
            self.over(s, r, 4.0, st);
            self.mark(s, mark, st);
            return;
        }
        let face = if !on {
            self.face(st)
        } else if st.pressed {
            self.ink(self.accent.mix(self.inset, 0.2), st)
        } else if st.hover {
            self.ink(self.accent.mix(self.text, 0.12), st)
        } else {
            self.ink(self.accent, st)
        };
        if !st.disabled && !st.pressed {
            self.cast(s, Shape::Round(r, 6.0), 2.0);
        }
        s.fill_round(r, 6.0, face, face, true);
        let (ink, width) = self.outline(st);
        if !on || st.hover || st.pressed {
            s.stroke_round(
                r.reduced(0.5, 0.5),
                5.5,
                if on { self.text } else { ink },
                width,
            );
        }
        s.text(
            r.center(),
            label,
            self.ink(if on { self.on_accent } else { self.text }, st),
            BODY,
            true,
        );
        self.mark(s, mark, st);
        if st.focused {
            self.focus_ring(s, Shape::Round(r, 6.0));
        }
    }

    /// On or off, with its name to the right.
    pub fn switch(&self, s: &mut Scene, r: Rect, label: &str, on: bool, st: State) {
        let t = Rect::new(r.x, r.center().y - 9.0, 32.0, 18.0);
        let name = Point::new(t.right() + 8.0, r.center().y);
        if !self.plate.is_empty() {
            hardware::draw_led_key(s, t.reduced(1.6, 1.6), self.accent, on, st.pressed);
            self.over(s, t, 3.0, st);
            self.legend(s, name, label, self.ink(self.text, st), BODY, false);
            self.mark(s, Point::new(t.right(), t.y), st);
            return;
        }
        let fill = self.ink(if on { self.accent } else { self.inset }, st);
        s.fill_round(t, 9.0, fill, fill, true);
        let (ink, width) = self.outline(st);
        let ink = match (on, st.hover) {
            (true, true) => self.text,
            (true, false) => fill,
            (false, _) => ink,
        };
        s.stroke_round(t.reduced(0.5, 0.5), 8.5, ink, width);
        let thumb = Point::new(if on { t.right() - 9.0 } else { t.x + 9.0 }, t.y + 9.0);
        let ink = self.ink(if on { self.on_accent } else { self.dim }, st);
        s.fill_ellipse_solid(
            Scene::ellipse_at(thumb, if st.pressed { 7.0 } else { 6.0 }),
            ink,
        );
        self.legend(s, name, label, self.ink(self.text, st), BODY, false);
        self.mark(s, Point::new(t.right() - 1.0, t.y + 1.0), st);
        if st.focused {
            self.focus_ring(s, Shape::Round(t, 9.0));
        }
    }

    /// One choice out of a few, all of them visible.
    pub fn segments(&self, s: &mut Scene, r: Rect, names: &[&str], selected: usize, st: State) {
        let mark = Point::new(r.right() - 1.0, r.y + 1.0);
        if !self.plate.is_empty() {
            let r = Theme::key(r);
            switches::draw_key_bank(
                s,
                r,
                names,
                selected as i32,
                PushStyle::Square,
                self.accent,
                true,
            );
            self.over(s, r, 4.0, st);
            self.mark(s, mark, st);
            return;
        }
        let well = self.well(st);
        s.fill_round(r, 6.0, well, well, true);
        let w = r.w / names.len().max(1) as f32;
        for (i, name) in names.iter().enumerate() {
            let q = Rect::new(r.x + i as f32 * w, r.y, w, r.h);
            let mut ink = self.dim;
            if i == selected {
                let lit = self.ink(self.accent, st);
                s.fill_round(q.reduced(2.0, 2.0), 4.0, lit, lit, true);
                ink = self.on_accent;
            }
            s.text(q.center(), *name, self.ink(ink, st), BODY, true);
        }
        let (ink, width) = self.outline(st);
        s.stroke_round(r.reduced(0.5, 0.5), 5.5, ink, width);
        self.mark(s, mark, st);
        if st.focused {
            self.focus_ring(s, Shape::Round(r, 6.0));
        }
    }

    /// A box with a value in it. `menu` adds the arrow of a list.
    pub fn field(&self, s: &mut Scene, r: Rect, value: &str, menu: bool, st: State) {
        let well = self.well(st);
        s.fill_round(r, 6.0, well, well, true);
        let (ink, width) = self.outline(st);
        s.stroke_round(r.reduced(0.5, 0.5), 5.5, ink, width);
        let ink = self.ink(self.on_inset(), st);
        if menu {
            s.text(Point::new(r.x + 8.0, r.center().y), value, ink, BODY, false);
            let m = Point::new(r.right() - 12.0, r.center().y);
            let arrow =
                [(-3.5, -1.8), (0.0, 1.8), (3.5, -1.8)].map(|(x, y)| Point::new(m.x + x, m.y + y));
            s.stroke_poly(arrow.to_vec(), ink, 1.5, false);
        } else {
            s.text(r.center(), value, ink, BODY, true);
        }
        self.mark(s, Point::new(r.right() - 1.0, r.y + 1.0), st);
        if st.focused {
            self.focus_ring(s, Shape::Round(r, 6.0));
        }
    }

    /// Level bar, -60 to 0 dB, with a held peak line: `ok`, `warm` above -12 dB, `hot` above -3 dB.
    pub fn meter(&self, s: &mut Scene, r: Rect, db: f32, peak: f32) {
        if !self.plate.is_empty() {
            return meters::led_ladder(s, r, false, db, peak, 20, -60.0);
        }
        let q = self.bar(s, r);
        let y = |d: f32| q.bottom() - q.h * ((d + 60.0) / 60.0).clamp(0.0, 1.0);
        for (low, high, ink) in [
            (-60.0, -12.0, self.ok),
            (-12.0, -3.0, self.warm),
            (-3.0, 0.0, self.hot),
        ] {
            if db > low {
                let top = y(db.min(high));
                let gap = if low > -60.0 { 1.0 } else { 0.0 };
                s.fill_rect(Rect::new(q.x, top, q.w, y(low) - top - gap), ink, ink, true);
            }
        }
        if peak > -60.0 {
            let ink = if peak > -3.0 { self.hot } else { self.text };
            s.fill_rect(Rect::new(q.x, y(peak), q.w, 1.5), ink, ink, true);
        }
        s.stroke_round(r.reduced(0.5, 0.5), 2.5, self.line, 1.0);
    }

    /// Gain reduction bar, 0 to 24 dB, hanging from the top, with a held line.
    pub fn reduction(&self, s: &mut Scene, r: Rect, db: f32, peak: f32) {
        let q = self.bar(s, r);
        let y = |d: f32| q.y + q.h * (d / 24.0).clamp(0.0, 1.0);
        if db > 0.0 {
            let bar = Rect::new(q.x, q.y, q.w, y(db) - q.y);
            s.fill_rect(bar, self.warm, self.warm, true);
        }
        if peak > 0.0 {
            // The line ends where the bar ended.
            let line = Rect::new(q.x, (y(peak) - 1.5).max(q.y), q.w, 1.5);
            s.fill_rect(line, self.on_inset(), self.on_inset(), true);
        }
        s.stroke_round(r.reduced(0.5, 0.5), 2.5, self.line, 1.0);
    }

    /// The well of a bar. Returns the space for its colour: a thin bar has a thin gutter.
    fn bar(&self, s: &mut Scene, r: Rect) -> Rect {
        s.fill_round(r, 3.0, self.inset, self.inset, true);
        let gutter = if r.w >= 16.0 { 2.0 } else { 1.0 };
        r.reduced(gutter, gutter)
    }

    /// Hover, pressed, focused and disabled over a part that something else drew. `radius` is the
    /// corner radius of the part.
    pub fn over(&self, s: &mut Scene, r: Rect, radius: f32, st: State) {
        if st.disabled {
            let veil = self.panel.with_alpha(0.6);
            s.fill_round(r.expanded(1.0), radius + 1.0, veil, veil, true);
        } else if st.hover || st.pressed {
            s.stroke_round(
                r.expanded(0.5),
                radius,
                self.accent,
                if st.pressed { 2.5 } else { 1.5 },
            );
        }
        if st.focused {
            self.focus_ring(s, Shape::Round(r, radius));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn six_themes_with_names_of_their_own() {
        let names: Vec<&str> = Theme::all().iter().map(|t| t.name).collect();
        assert_eq!(
            names,
            ["dark", "graphite", "light", "studio", "silver", "cream"]
        );
        assert!(Theme::from_plate("no such plate", "").is_none());
    }

    #[test]
    fn an_accent_ignores_the_byte_above_the_colour() {
        for theme in Theme::all() {
            assert_eq!(theme.with_accent(0xffff_9a3c), theme.with_accent(0xff9a3c));
            assert_eq!(theme.with_accent(0x00ff_9a3c).accent.a(), 0xff);
        }
        // Readable as typed: it stays as typed.
        assert_eq!(
            Theme::dark().with_accent(0xff9a3c).accent,
            Color(0xffff_9a3c)
        );
    }

    #[test]
    fn ink_on_the_inset_reads_in_every_theme() {
        for t in Theme::all() {
            let ratio = contrast(t.on_inset(), t.inset);
            assert!(ratio >= 4.5, "{}: {ratio}", t.name);
        }
    }

    /// `ink` has `ratio` on every one of `on`.
    fn reads(theme: &Theme, name: &str, ink: Color, on: &[Color], ratio: f32) {
        for &floor in on {
            let is = contrast(ink, floor);
            assert!(is >= ratio, "{} {name} on {floor:?}: {is:.2}", theme.name);
        }
    }

    fn flat_theme_reads(t: &Theme) {
        for (name, ink) in [("text", t.text), ("dim", t.dim)] {
            reads(t, name, ink, &[t.window, t.panel, t.inset, t.raised], 4.5);
        }
        reads(t, "on_accent", t.on_accent, &[t.accent], 4.5);
        for (name, ink) in [
            ("accent", t.accent),
            ("ok", t.ok),
            ("warm", t.warm),
            ("hot", t.hot),
            ("edge", t.edge),
        ] {
            reads(t, name, ink, &[t.window, t.panel, t.inset], 3.0);
        }
    }

    #[test]
    fn flat_themes_read_in_every_accent() {
        for theme in [Theme::dark(), Theme::graphite(), Theme::light()] {
            flat_theme_reads(&theme);
            for hue in 0..12 {
                // The twelve full colours of the wheel, 30 degrees apart.
                let part = |shift: f32| {
                    let d = (hue as f32 / 2.0 + shift).rem_euclid(6.0);
                    (((d - 3.0).abs() - 1.0).clamp(0.0, 1.0) * 255.0) as u32
                };
                let rgb = part(0.0) << 16 | part(4.0) << 8 | part(2.0);
                flat_theme_reads(&theme.with_accent(rgb));
            }
        }
    }

    #[test]
    fn hardware_themes_read_where_they_are_drawn() {
        for t in [Theme::studio(), Theme::silver(), Theme::cream()] {
            let p = design::find_faceplate(t.plate).unwrap();
            let panel = [Color(p.panel_top), Color(p.panel_bottom)];
            reads(&t, "text", t.text, &panel, 4.5);
            reads(&t, "dim", t.dim, &panel, 4.5);
            reads(&t, "accent", t.accent, &panel, 3.0);
            reads(&t, "edge", t.edge, &panel, 3.0);
            let window = [Color(p.bg_top), Color(p.bg_bottom)];
            reads(&t, "text", t.text, &window, 4.5);
            reads(&t, "on_accent", t.on_accent, &[t.accent], 4.5);
            reads(&t, "on_inset", t.on_inset(), &[t.inset], 4.5);
            for (name, ink) in [
                ("accent", t.accent),
                ("ok", t.ok),
                ("warm", t.warm),
                ("hot", t.hot),
            ] {
                reads(&t, name, ink, &[t.inset], 3.0);
            }
        }
    }

    #[test]
    fn every_plate_reads_at_both_ends() {
        for p in design::FACEPLATES {
            let t = Theme::from_plate(p.code, "").unwrap();
            // No ink has 4.5 at both ends of these two.
            let ratio = match p.code {
                "Teal" => 4.1,
                "Azure" => 4.4,
                _ => 4.5,
            };
            for (name, ink) in [("text", t.text), ("dim", t.dim)] {
                let on = [Color(p.panel_top), Color(p.panel_bottom)];
                reads(&t, name, ink, &on, ratio);
            }
        }
    }

    /// The coloured rectangles of a bar, without its well.
    fn bars(draw: impl FnOnce(&mut Scene)) -> Vec<(Rect, Color)> {
        let mut s = Scene::new();
        draw(&mut s);
        let bar = |c: &crate::scene::Cmd| match c {
            crate::scene::Cmd::FillRect { rect, top, .. } => Some((*rect, *top)),
            _ => None,
        };
        s.cmds.iter().filter_map(bar).collect()
    }

    #[test]
    fn reduction_hangs_from_the_top_and_holds_a_line() {
        let r = Rect::new(10.0, 20.0, 24.0, 100.0);
        for t in Theme::all() {
            let at = |db: f32, peak: f32| bars(|s| t.reduction(s, r, db, peak));
            // 6 of 24 dB: a quarter of the 96 points inside the well.
            let got = at(6.0, 12.0);
            assert_eq!(
                got,
                [
                    (Rect::new(12.0, 22.0, 20.0, 24.0), t.warm),
                    (Rect::new(12.0, 68.5, 20.0, 1.5), t.on_inset())
                ],
                "{}",
                t.name
            );
            assert!(at(0.0, 0.0).is_empty() && at(f32::NAN, f32::NAN).is_empty());
            for (rect, _) in at(90.0, f32::INFINITY).into_iter().chain(at(0.01, 0.01)) {
                assert!(rect.y >= 22.0 && rect.bottom() <= 118.0, "{rect:?}");
            }
        }
    }

    #[test]
    fn the_leds_of_a_plate_follow_the_60_db_scale() {
        let t = Theme::silver();
        let count = |db: f32| {
            let mut s = Scene::new();
            t.meter(&mut s, Rect::new(0.0, 0.0, 10.0, 290.0), db, -60.0);
            s.cmds.len()
        };
        let one = (count(0.0) - count(-60.0)) / 19; // the lowest LED is always lit
        for (db, lit) in [(-48.0, 4), (-36.0, 8), (-24.0, 12), (-12.0, 16), (0.0, 20)] {
            assert_eq!((count(db) - count(-60.0)) / one + 1, lit, "{db} dB");
        }
    }

    #[test]
    fn a_thin_meter_keeps_most_of_its_width() {
        let width = |w: f32| {
            let r = Rect::new(0.0, 0.0, w, 100.0);
            bars(|s| Theme::dark().meter(s, r, -20.0, -60.0))[0].0.w
        };
        assert_eq!((width(10.0), width(16.0)), (8.0, 12.0));
    }

    #[test]
    fn a_slider_without_a_number_is_at_zero() {
        for t in Theme::all() {
            let at = |v: f32| {
                let mut s = Scene::new();
                let r = Rect::new(0.0, 0.0, 100.0, ROW);
                t.slider(&mut s, r, v, 0.0, State::default());
                s.cmds
            };
            assert!(at(f32::NAN) == at(0.0), "{}", t.name);
        }
    }

    #[test]
    fn labels_on_hardware_keys_are_at_least_ten_points() {
        let r = Rect::new(0.0, 0.0, 120.0, ROW);
        let mut s = Scene::new();
        let t = Theme::silver();
        t.button(&mut s, r, "Solo", true, State::default());
        t.segments(&mut s, r, &["Low", "Mid"], 0, State::default());
        let sizes: Vec<f32> = s
            .cmds
            .iter()
            .filter_map(|c| match c {
                crate::scene::Cmd::Text { size, .. } => Some(*size),
                _ => None,
            })
            .collect();
        assert!(
            sizes.len() >= 3 && sizes.iter().all(|&v| v >= CAPTION),
            "{sizes:?}"
        );
    }

    #[test]
    fn readable_keeps_good_ink_and_moves_bad_ink() {
        let (white, black) = (Color(0xffff_ffff), Color(0xff00_0000));
        assert!((contrast(white, black) - 21.0).abs() < 0.01);
        assert_eq!(readable(white, &[black], 4.5), white);
        let moved = readable(Color(0xff20_2020), &[black], 4.5);
        assert!(contrast(moved, black) >= 4.5, "{moved:?}");
        // Nothing reads at 21 to 1 on mid grey: the better of white and black.
        assert_eq!(
            readable(Color(0xff80_8080), &[Color(0xff80_8080)], 21.0),
            black
        );
    }

    #[test]
    fn a_hardware_knob_stands_on_its_own_plate_whatever_was_drawn_before() {
        // No other test of this crate sets the floor, so the two scenes can only differ by it.
        let theme = Theme::silver();
        let knob = |floor: u32| {
            draw::set_knob_floor(Color(floor));
            let mut s = Scene::new();
            let cell = Rect::new(0.0, 0.0, KNOB_M.0, KNOB_M.1);
            theme.knob(&mut s, cell, "GAIN", "0 dB", 0.5, 0.0, State::default());
            s.cmds
        };
        assert!(
            knob(0xffff_0000) == knob(0xff00_00ff),
            "the picture depends on the floor of another page"
        );
    }

    #[test]
    fn over_draws_every_state_and_nothing_at_rest() {
        let draw = |st: State| {
            let mut s = Scene::new();
            Theme::dark().over(&mut s, Rect::new(10.0, 10.0, 60.0, 24.0), 4.0, st);
            s.cmds
        };
        assert!(draw(State::default()).is_empty());
        let disabled = State {
            disabled: true,
            ..State::default()
        };
        let states = [
            State::of(true, false, false),
            State::of(false, true, false),
            State::of(false, false, true),
            disabled,
        ];
        for (i, a) in states.iter().enumerate() {
            assert!(!draw(*a).is_empty(), "{a:?}");
            assert!(
                states[i + 1..].iter().all(|b| draw(*a) != draw(*b)),
                "{a:?} looks like another state"
            );
        }
    }
}
