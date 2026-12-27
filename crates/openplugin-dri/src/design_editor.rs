//! An [`openplugin_core::Editor`] built from a GoodLookin design file.
//!
//! A design is a CSV (`id,parameter,label,style,colour,x,y,width,height,font size[,marks]`)
//! that GoodLookin DRI reads with [`goodlookindri::design::read_design`]. [`DesignEditor`]
//! turns each row into a control of the [`crate::hit`] registry, bound to the plugin
//! parameter whose id is in the `parameter` column, placed with
//! [`goodlookindri::host::map_rect`], and drawn with the row's style through GoodLookin DRI.
//!
//! # What a row becomes
//!
//! The kind of control follows the parameter, not the row:
//!
//! | Parameter | Control | Drawn as |
//! |---|---|---|
//! | `Unit::Toggle` | switch (`ControlKind::Toggle`) | a toggle: `Lvr` is a lever, `Mini` and `Tab` are mini, anything else a bat |
//! | `Unit::Choice` | key bank (`ControlKind::KeyBank`) | latching keys named by the choices, in the push style of the row's knob style; vertical when the row is taller than wide |
//! | anything else | knob or fader | the row's knob style; a fader when the row is at least twice as tall (vertical) or as wide (horizontal) as it is the other way |
//!
//! GoodLookin DRI's loader refuses a `style` that is not a knob style, so a fader or a
//! switch cannot be named in the file. The shape of the row picks the fader, and the knob
//! style picks the look of the switch, the keys and the fader cap (console cap for `Brit`,
//! `N`, `A`, `FS` and `Mtl`, oval for the rest). The row's colour is the cap colour of
//! a knob, the lamp of a switch, the colour of the keys and the cap of a fader.
//!
//! The top of a row is the control. Under it sits the text strip: the label, and for
//! knobs and faders the value text. The strip is as high as the row's font size asks.
//!
//! # Keys
//!
//! The editor forwards keyboard input to its [`ControlSet`]: Tab and Shift-Tab walk the
//! controls in file order, arrows and Page keys step the focused one, Home and End go to the
//! ends, Space and Return flip a switch, Delete resets, Escape clears focus. A focus ring is
//! drawn around the focused control while the view holds the keyboard. Keys the set does not
//! use go back to the host.
//!
//! # Repaint
//!
//! [`Editor::damage`] reports the rows whose control changed (value, hover, pressed, focus),
//! so a view repaints only those; see [`crate::render::SceneCanvas::frame_damaged`].
//!
//! # Rows that bind to nothing
//!
//! A row with an empty `parameter` or an id the plugin does not have is not a control. It
//! is not drawn, it is not dropped silently either: [`DesignEditor::issues`] lists it and
//! a warning goes to the log. [`DesignOptions::strict`] turns the same rows into an error.
//!
//! ```ignore
//! static DESIGN: &str = include_str!("../design.csv");
//!
//! fn make_editor(host: EditorHost) -> Option<Box<dyn Editor>> {
//!     DesignEditor::from_csv(DESIGN, &INFO, host).map(|e| Box::new(e) as Box<dyn Editor>)
//! }
//! ```

use std::collections::hash_map::DefaultHasher;
use std::fmt;
use std::hash::{Hash, Hasher};

use goodlookindri::color::Color as GlColor;
use goodlookindri::design::{self, Item};
use goodlookindri::host::map_rect;
use goodlookindri::scene::{Point, Rect, Scene};
use goodlookindri::theme::{self, State, Theme};
use goodlookindri::{meters, switches};
use openplugin_core::editor::{DamageRect, DamageTracker, Key, Modifiers, TextEdit, Tooltip};
use openplugin_core::{Editor, EditorHost, Frame, PluginInfo, Unit};

use crate::canvas::DrawList;
use crate::controls::{draw_faceplate, draw_knob, plate_floor};
use crate::hit::{Area, Control, ControlId, ControlKind, ControlSet};
use crate::render::SceneCanvas;
use crate::styles::Color;

/// Space kept right of and below the furthest row when the size is derived.
const MARGIN: f32 = 12.0;
/// Smallest editor the derived size can be, in points.
const MIN_SIDE: u32 = 64;
/// Line height of the text strip, in font sizes.
const LINE: f32 = 1.2;

/// Why a row has no control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum IssueKind {
    /// The `parameter` column is empty.
    NoParameter,
    /// The `parameter` column names an id the plugin does not have.
    UnknownParameter,
}

/// A row that is bound to no parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowIssue {
    /// The row's `id`.
    pub id: String,
    /// What the row's `parameter` column said (possibly empty).
    pub parameter: String,
    /// Why the row has no control.
    pub kind: IssueKind,
}

impl fmt::Display for RowIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            IssueKind::NoParameter => write!(f, "row `{}` names no parameter", self.id),
            IssueKind::UnknownParameter => {
                write!(f, "row `{}` names unknown parameter `{}`", self.id, self.parameter)
            }
        }
    }
}

/// Why a design editor could not be built.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DesignEditorError {
    /// The CSV is malformed or has an invalid row (GoodLookin DRI's message).
    Design(String),
    /// The faceplate code is not one of GoodLookin DRI's.
    UnknownPlate(String),
    /// An option is out of range (scale, size).
    Options(&'static str),
    /// [`DesignOptions::strict`] was set and these rows are bound to nothing.
    Unbound(Vec<RowIssue>),
}

impl fmt::Display for DesignEditorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Design(m) => write!(f, "bad design: {m}"),
            Self::UnknownPlate(p) => write!(f, "unknown faceplate `{p}`"),
            Self::Options(m) => write!(f, "bad option: {m}"),
            Self::Unbound(rows) => {
                write!(f, "{} design row(s) bound to no parameter:", rows.len())?;
                for r in rows {
                    write!(f, " [{r}]")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for DesignEditorError {}

/// Layout and look choices a design file does not carry. The builder methods store
/// their values unchecked; [`DesignEditor::try_new`] checks them and returns
/// [`DesignEditorError::Options`] or [`DesignEditorError::UnknownPlate`].
///
/// ```
/// use openplugin_dri::DesignOptions;
///
/// let options = DesignOptions::default().plate("Walnut").scale(1.5).origin(8.0, 8.0).strict(true);
/// # let _ = options;
/// ```
#[derive(Clone, Debug)]
pub struct DesignOptions {
    plate: String,
    scale: f32,
    origin: (f32, f32),
    size: Option<(u32, u32)>,
    strict: bool,
}

impl Default for DesignOptions {
    fn default() -> Self {
        Self { plate: "Navy".into(), scale: 1.0, origin: (0.0, 0.0), size: None, strict: false }
    }
}

impl DesignOptions {
    /// The faceplate under the controls, by GoodLookin code (`"Navy"` by default).
    pub fn plate(mut self, code: &str) -> Self {
        self.plate = code.to_string();
        self
    }

    /// The `scale` of [`goodlookindri::host::map_rect`]: design units to points (1 by default).
    pub fn scale(mut self, scale: f32) -> Self {
        self.scale = scale;
        self
    }

    /// The `origin_x`, `origin_y` of [`goodlookindri::host::map_rect`], in points.
    pub fn origin(mut self, x: f32, y: f32) -> Self {
        self.origin = (x, y);
        self
    }

    /// The editor's size in points. By default it is the furthest edge of the rows plus a margin.
    pub fn size(mut self, width: u32, height: u32) -> Self {
        self.size = Some((width, height));
        self
    }

    /// Fail on rows bound to no parameter instead of reporting them.
    pub fn strict(mut self, strict: bool) -> Self {
        self.strict = strict;
        self
    }
}

/// What a bound row is, for tests and tooling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Look {
    /// A rotary knob in the row's style.
    Knob,
    /// A vertical fader: the row is at least twice as tall as wide.
    FaderV,
    /// A horizontal fader: the row is at least twice as wide as tall.
    FaderH,
    /// A switch, for a `Unit::Toggle` parameter.
    Switch,
    /// Latching keys, for a `Unit::Choice` parameter.
    Keys {
        /// The keys run top to bottom (the row is taller than wide).
        vertical: bool,
    },
}

/// A design row bound to a parameter.
#[derive(Clone, Debug)]
pub struct Binding {
    /// The row's `id`.
    pub row: String,
    /// Descriptor index of the parameter, as sent in gestures.
    pub param: usize,
    /// The control in [`DesignEditor::controls`].
    pub control: ControlId,
    /// What the row is drawn as.
    pub look: Look,
}

struct Part {
    item: Item,
    control: ControlId,
    look: Look,
    /// The whole row in points.
    bounds: Rect,
    /// The control's own rectangle (the square of a knob).
    body: Rect,
    colour: GlColor,
    label: String,
    font: f32,
}

/// An editor made from a GoodLookin design. See the [module documentation](self).
///
/// Built and used on the editor (main) thread, like every [`Editor`]. Building it reads
/// the design, lays out the controls and allocates; painting reuses its [`SceneCanvas`].
///
/// ```
/// use openplugin_core::{Category, EditorHost, ParamInfo, PluginInfo, Unit};
/// use openplugin_dri::{DesignEditor, DesignEditorError, DesignOptions};
///
/// static PARAMS: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db)];
/// static INFO: PluginInfo =
///     PluginInfo::new("com.example.gain", "Gain", "Example", "1.0.0", Category::Utility, &PARAMS)
///         .with_editor(true);
///
/// let design = "GoodLookinUI design version 1\n\
///               id,parameter,label,style,colour,x,y,width,height,font size\n\
///               gain,gain,Gain,Brit,#CE9435,10,10,70,76,10\n\
///               spare,,Spare,Brit,#CE9435,100,10,70,76,10\n";
///
/// let editor = DesignEditor::from_csv(design, &INFO, EditorHost::new(|_| {})).unwrap();
/// assert_eq!(editor.bindings().len(), 1);
/// assert_eq!(editor.issues().len(), 1); // `spare` names no parameter
/// assert_eq!(editor.control_for("gain").unwrap().value(), 0.0);
///
/// let strict = DesignOptions::default().strict(true);
/// let refused = DesignEditor::try_new(design, &INFO, EditorHost::new(|_| {}), &strict);
/// assert!(matches!(refused, Err(DesignEditorError::Unbound(_))));
/// ```
pub struct DesignEditor {
    info: &'static PluginInfo,
    controls: ControlSet,
    parts: Vec<Part>,
    bindings: Vec<Binding>,
    issues: Vec<RowIssue>,
    plate: &'static design::Faceplate,
    /// The plate's colours, moved where they do not read on the middle of the plate.
    theme: Theme,
    size: (u32, u32),
    canvas: SceneCanvas,
    layer_key: u64,
    /// The view has keyboard focus (the focus ring is drawn only then).
    keys_active: bool,
    /// What the next frame has to repaint.
    damage: DamageTracker,
}

fn rect_area(r: Rect) -> Area {
    Area::rect(r.x, r.y, r.w, r.h)
}

fn sdk_colour(c: GlColor) -> Color {
    Color::rgb(c.r() as f32 / 255.0, c.g() as f32 / 255.0, c.b() as f32 / 255.0)
}

fn style_code(item: &Item) -> &str {
    design::parse_style(&item.style).1
}

fn push_style(code: &str) -> switches::PushStyle {
    use switches::PushStyle::*;
    match code {
        "Rd" | "Mini" => Round,
        "Dm" => Dome,
        "Cyb" | "Hex" | "Yel" => Chamfer,
        "Neo" | "Glw" | "Grd" | "Seg" | "Vfd" | "Led" => Neon,
        "Key" | "Tl" | "Tab" => Pill,
        "Wh" | "Pie" => Flat,
        _ => Square,
    }
}

fn toggle_style(code: &str) -> switches::ToggleStyle {
    match code {
        "Lvr" => switches::ToggleStyle::Lever,
        "Mini" | "Tab" => switches::ToggleStyle::Mini,
        _ => switches::ToggleStyle::Bat,
    }
}

fn fader_cap(code: &str) -> meters::FaderCap {
    match code {
        "Brit" | "N" | "A" | "FS" | "Mtl" => meters::FaderCap::Console,
        _ => meters::FaderCap::Oval,
    }
}

impl DesignEditor {
    /// Build an editor from design text, for a plugin's editor factory. A bad design is
    /// logged and gives `None`, so the host shows its generic controls. Default options.
    pub fn from_csv(csv: &str, info: &'static PluginInfo, host: EditorHost) -> Option<Self> {
        match Self::try_new(csv, info, host, &DesignOptions::default()) {
            Ok(editor) => Some(editor),
            Err(e) => {
                log::error!("{}: design editor not built: {e}", info.name);
                None
            }
        }
    }

    /// Build an editor from design text, or say why not. A malformed CSV, an invalid row,
    /// a duplicate id, an unknown faceplate or a bad option is an error. A row bound to no
    /// parameter is an error only under [`DesignOptions::strict`]; otherwise it is listed
    /// by [`Self::issues`] and logged.
    pub fn try_new(csv: &str, info: &'static PluginInfo, host: EditorHost, options: &DesignOptions) -> Result<Self, DesignEditorError> {
        let items = design::read_design(csv).map_err(|e| DesignEditorError::Design(e.0))?;
        Self::from_items(items, info, host, options)
    }

    /// [`Self::try_new`] for rows already read (and validated) by GoodLookin DRI.
    pub fn from_items(items: Vec<Item>, info: &'static PluginInfo, host: EditorHost, options: &DesignOptions) -> Result<Self, DesignEditorError> {
        let plate = design::find_faceplate(&options.plate).ok_or_else(|| DesignEditorError::UnknownPlate(options.plate.clone()))?;
        let mut theme = Theme::from_plate(plate.code, "").expect("a plate that was just found");
        let on = [plate_floor(plate)];
        theme.text = theme::readable(GlColor(plate.text), &on, 4.5);
        theme.dim = theme::readable(GlColor(plate.text_mid), &on, 4.5);
        theme.accent = theme::readable(theme.accent, &on, 3.0);
        if !(options.scale.is_finite() && options.scale > 0.0) {
            return Err(DesignEditorError::Options("scale must be positive and finite"));
        }
        if !(options.origin.0.is_finite() && options.origin.1.is_finite()) {
            return Err(DesignEditorError::Options("origin must be finite"));
        }
        if matches!(options.size, Some((w, h)) if w == 0 || h == 0 || w > 16384 || h > 16384) {
            return Err(DesignEditorError::Options("size must be 1 to 16384 points a side"));
        }

        let mut controls = ControlSet::new(host);
        let mut parts = Vec::new();
        let mut bindings = Vec::new();
        let mut issues = Vec::new();
        let (mut right, mut bottom) = (0.0f32, 0.0f32);
        for item in items {
            let bounds = map_rect(&item, options.origin.0, options.origin.1, options.scale);
            right = right.max(bounds.x + bounds.w);
            bottom = bottom.max(bounds.y + bounds.h);
            let index = if item.parameter.is_empty() {
                issues.push(RowIssue { id: item.id.clone(), parameter: String::new(), kind: IssueKind::NoParameter });
                continue;
            } else if let Some(i) = info.params.iter().position(|p| p.id == item.parameter) {
                i
            } else {
                issues.push(RowIssue { id: item.id.clone(), parameter: item.parameter.clone(), kind: IssueKind::UnknownParameter });
                continue;
            };
            let param: &'static openplugin_core::ParamInfo = &info.params[index];

            let font = item.font_size * options.scale;
            let lines = if matches!(param.unit, Unit::Toggle | Unit::Choice) { 1.0 } else { 2.0 };
            let strip = font * LINE * lines;
            let body_h = (bounds.h - strip).max(bounds.h * 0.5);
            let mut body = Rect::new(bounds.x, bounds.y, bounds.w, body_h);

            let (look, control) = match param.unit {
                Unit::Toggle => (Look::Switch, Control::toggle(rect_area(body), index, param)),
                Unit::Choice => {
                    let vertical = body.h > body.w;
                    (Look::Keys { vertical }, Control::key_bank(rect_area(body), index, param, vertical))
                }
                _ if item.height >= 2.0 * item.width => (Look::FaderV, Control::fader_v(rect_area(body), index, param)),
                _ if item.width >= 2.0 * item.height => (Look::FaderH, Control::fader_h(rect_area(body), index, param)),
                _ => {
                    let d = body.w.min(body.h);
                    body = Rect::new(body.x + (body.w - d) * 0.5, body.y, d, d);
                    let c = body.center();
                    (Look::Knob, Control::knob(Area::circle(c.x, c.y, d * 0.5), index, param))
                }
            };
            let control_id = controls.add(control);
            bindings.push(Binding { row: item.id.clone(), param: index, control: control_id, look });
            let label = if item.label.is_empty() { param.name.to_string() } else { item.label.clone() };
            let colour = GlColor::from_hex(&item.colour).unwrap_or(GlColor(0xff697170));
            parts.push(Part { item, control: control_id, look, bounds, body, colour, label, font });
        }

        for issue in &issues {
            log::warn!("{}: {issue}", info.name);
        }
        if options.strict && !issues.is_empty() {
            return Err(DesignEditorError::Unbound(issues));
        }

        let size = options.size.unwrap_or_else(|| {
            let side = |v: f32| (v + MARGIN).ceil().clamp(MIN_SIDE as f32, 16384.0) as u32;
            (side(right), side(bottom))
        });
        let mut hasher = DefaultHasher::new();
        (options.plate.as_str(), size).hash(&mut hasher);
        for p in &parts {
            (p.label.as_str(), p.bounds.x.to_bits(), p.bounds.y.to_bits(), p.font.to_bits()).hash(&mut hasher);
            (p.body.w.to_bits(), p.body.h.to_bits()).hash(&mut hasher);
        }
        Ok(Self {
            info,
            controls,
            parts,
            bindings,
            issues,
            plate,
            theme,
            size,
            canvas: SceneCanvas::new(size.0 as f32, size.1 as f32),
            layer_key: hasher.finish(),
            keys_active: true,
            damage: DamageTracker::new(),
        })
    }

    /// What a double-click on a knob or fader does (see [`crate::hit::DoubleClick`]).
    pub fn set_double_click(&mut self, action: crate::hit::DoubleClick) {
        self.controls.set_double_click(action);
    }

    /// The controls, with their hit areas and current values.
    pub fn controls(&self) -> &ControlSet {
        &self.controls
    }

    /// The bound rows, in file order.
    pub fn bindings(&self) -> &[Binding] {
        &self.bindings
    }

    /// The rows bound to no parameter. They have no control and are not drawn.
    pub fn issues(&self) -> &[RowIssue] {
        &self.issues
    }

    /// The plugin this editor shows.
    pub fn info(&self) -> &'static PluginInfo {
        self.info
    }

    /// Mark the rows whose control changed since the last time.
    fn collect_damage(&mut self) {
        for id in self.controls.take_changed() {
            if let Some(part) = self.parts.iter().find(|p| p.control == id) {
                self.damage.add(part.reach());
            }
        }
    }

    /// The control bound to the first row on parameter `id`.
    pub fn control_for(&self, id: &str) -> Option<&Control> {
        let index = self.info.params.iter().position(|p| p.id == id)?;
        self.controls.for_param(index)
    }
}

/// The focus ring: 4 points out of the control, 2 wide.
const RING_OUT: f32 = 4.0;
const RING_WIDTH: f32 = 2.0;
const RING_COLOUR: GlColor = GlColor(0xff5cc8ff);

impl Part {
    /// Everything this row can change on screen: the row, and the ring around the control
    /// and the light and shadow a lit knob or a fader cap puts past it.
    fn reach(&self) -> DamageRect {
        let side = self.body.w.min(self.body.h);
        let light = match self.look {
            // The soft shadow round a lit key: the key grown by up to 3 points and 0.22 of its
            // short side, blurred by 0.242 of it, which the raster paints out to 3.5 sigma.
            Look::Keys { .. } => 1.07 * side + 10.0,
            _ => side * 0.3,
        };
        let m = (RING_OUT + RING_WIDTH + 2.0).max(light);
        let r = self.bounds;
        DamageRect::new(r.x, r.y, r.w, r.h).union(&DamageRect::new(self.body.x, self.body.y, self.body.w, self.body.h)).expanded(m)
    }

    fn text_y(&self, line: f32) -> f32 {
        self.bounds.y + self.body.h + self.font * LINE * line
    }

    fn paint_static(&self, scene: &mut Scene, theme: &Theme) {
        let x = self.bounds.x + self.bounds.w * 0.5;
        scene.text(Point::new(x, self.text_y(0.85)), self.label.clone(), theme.text, self.font, true);
    }

    fn paint(&self, dl: &mut DrawList, controls: &ControlSet, theme: &Theme) {
        let Some(c) = controls.get(self.control) else { return };
        let code = style_code(&self.item);
        let mut scene = Scene::new();
        match self.look {
            Look::Knob => {
                let m = self.body.center();
                draw_knob(dl, m.x, m.y, self.body.w * 0.5, c.normalized(), "", "", &self.item.style, sdk_colour(self.colour));
            }
            Look::FaderV | Look::FaderH => {
                let panel = GlColor(dl.floor.unwrap_or(theme.panel.0));
                let vertical = self.look == Look::FaderV;
                meters::draw_fader_on(&mut scene, self.body, c.normalized(), fader_cap(code), self.colour, vertical, true, panel);
            }
            Look::Switch => switches::draw_toggle(&mut scene, self.body, c.is_on(), toggle_style(code), self.colour),
            Look::Keys { vertical } => {
                let names: Vec<String> = (0..c.key_count())
                    .map(|i| match c.info.choices.get(i) {
                        Some(name) => (*name).to_string(),
                        None => format!("{}", i + 1),
                    })
                    .collect();
                let names: Vec<&str> = names.iter().map(String::as_str).collect();
                let style = push_style(code);
                if vertical {
                    let n = names.len() as f32;
                    let gap = 4.0;
                    let h = (self.body.h - gap * (n - 1.0)) / n;
                    let cell = |i: usize| Rect::new(self.body.x, self.body.y + i as f32 * (h + gap), self.body.w, h);
                    for lit in [false, true] {
                        for (i, name) in names.iter().enumerate() {
                            if (i == c.selected_key()) == lit {
                                switches::draw_push(&mut scene, cell(i), name, style, self.colour, lit, lit, true);
                            }
                        }
                    }
                } else {
                    switches::draw_key_bank(&mut scene, self.body, &names, c.selected_key() as i32, style, self.colour, true);
                }
            }
        }
        if matches!(self.look, Look::Knob | Look::FaderV | Look::FaderH) {
            let x = self.bounds.x + self.bounds.w * 0.5;
            scene.text(Point::new(x, self.text_y(1.85)), c.info.format(c.value()), theme.dim, self.font * 0.9, true);
        }
        // The focus ring is drawn once for the whole editor, so `focused` stays false here.
        let radius = if self.look == Look::Knob { self.body.w.min(self.body.h) * 0.5 } else { 4.0 };
        theme.over(&mut scene, self.body, radius, State::of(c.hover(), c.pressed(), false));
        dl.append(scene);
    }
}

impl Editor for DesignEditor {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn param_changed(&mut self, index: usize, plain: f32) {
        self.controls.param_changed(index, plain);
    }

    fn damage(&mut self) -> Option<Vec<DamageRect>> {
        self.collect_damage();
        self.damage.pending().map(<[DamageRect]>::to_vec)
    }

    fn render(&mut self, scale: f32) -> Frame<'_> {
        self.collect_damage();
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let (parts, controls, plate, theme) = (&self.parts, &self.controls, self.plate, &self.theme);
        let ring = self.keys_active;
        // The plate and the printed labels never move: one layer, rasterised once per scale.
        let layer = |dl: &mut DrawList| {
            draw_faceplate(dl, w, h, plate.code);
            let mut legend = Scene::new();
            for p in parts {
                p.paint_static(&mut legend, theme);
            }
            dl.append(legend);
        };
        let damage = self.damage.pending();
        let frame = self.canvas.frame_damaged(
            scale,
            self.layer_key,
            layer,
            |dl| {
                for p in parts {
                    p.paint(dl, controls, theme);
                }
                if let Some(c) = controls.focused().and_then(|id| controls.get(id)).filter(|_| ring) {
                    let (x, y, w, h) = c.area.bounds();
                    let outline = Rect::new(x, y, w, h).expanded(RING_OUT);
                    let mut scene = Scene::new();
                    match c.kind {
                        ControlKind::Knob => scene.stroke_ellipse(outline, RING_COLOUR, RING_WIDTH),
                        _ => scene.stroke_round(outline, 6.0, RING_COLOUR, RING_WIDTH),
                    }
                    dl.append(scene);
                }
            },
            damage,
        );
        self.damage.clear();
        frame
    }

    fn modifiers_changed(&mut self, modifiers: Modifiers) {
        self.controls.set_modifiers(modifiers);
    }

    fn accessibility_nodes(&self) -> Vec<openplugin_core::editor::AccessNode> {
        self.controls.accessibility_nodes()
    }

    fn accessibility_action(&mut self, node: usize, action: openplugin_core::editor::AccessAction) -> bool {
        self.controls.accessibility_action(node, action)
    }

    fn accessibility_range(&self, node: usize) -> Option<openplugin_core::editor::AccessRange> {
        self.controls.accessibility_range(node)
    }

    fn accessibility_set_value(&mut self, node: usize, value: f64) -> bool {
        self.controls.accessibility_set_value(node, value)
    }

    fn accessibility_focus(&mut self, node: usize) -> bool {
        self.controls.accessibility_focus(node)
    }

    fn wants_keys(&self) -> bool {
        self.controls.wants_keys()
    }

    fn key_down(&mut self, key: Key, modifiers: Modifiers) -> bool {
        self.controls.key_down(key, modifiers)
    }

    fn key_up(&mut self, key: Key, modifiers: Modifiers) -> bool {
        self.controls.key_up(key, modifiers)
    }

    fn focus_changed(&mut self, focused: bool) {
        self.keys_active = focused;
        // The ring shows only while the view has the keyboard.
        if let Some(rect) = self.controls.focused().and_then(|id| self.parts.iter().find(|p| p.control == id)).map(Part::reach) {
            self.damage.add(rect);
        }
        if !focused {
            self.controls.release_keys();
        }
    }

    fn mouse_down(&mut self, x: f32, y: f32, clicks: u32) {
        self.controls.mouse_down(x, y, clicks);
    }

    fn mouse_move(&mut self, x: f32, y: f32) {
        self.controls.mouse_move(x, y);
    }

    fn mouse_up(&mut self, x: f32, y: f32) {
        self.controls.mouse_up(x, y);
    }

    fn wheel(&mut self, x: f32, y: f32, dy: f32) {
        self.controls.wheel(x, y, dy);
    }

    fn take_text_edit(&mut self) -> Option<TextEdit> {
        self.controls.take_text_edit()
    }

    fn right_mouse_down(&mut self, x: f32, y: f32) -> bool {
        self.controls.context_click(x, y)
    }

    fn take_param_menu(&mut self) -> Option<openplugin_core::editor::ParamMenu> {
        self.controls.take_param_menu()
    }

    fn param_menu_action(&mut self, param: u32, action: openplugin_core::editor::ParamMenuAction) -> Option<String> {
        self.controls.param_menu_action(param, action)
    }

    fn text_edit_commit(&mut self, text: &str) -> bool {
        self.controls.text_edit_commit(text)
    }

    fn text_edit_cancel(&mut self) {
        self.controls.text_edit_cancel();
    }

    fn tooltips(&self) -> Vec<Tooltip> {
        self.controls.tooltips()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use goodlookindri::scene::Cmd;
    use openplugin_core::{Category, ParamInfo};

    static PARAMS: [ParamInfo; 4] = [
        ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db),
        ParamInfo::new("warm", "Warm", 0.0, 1.0, 0.0, Unit::Toggle),
        ParamInfo::new("mode", "Mode", 0.0, 2.0, 0.0, Unit::Choice).with_choices(&["Clean", "Warm", "Hot"]),
        ParamInfo::new("drive", "Drive", 0.0, 100.0, 0.0, Unit::Percent),
    ];

    static INFO: PluginInfo = PluginInfo::new("test.design", "Design Test", "test", "0", Category::Utility, &PARAMS).with_editor(true);

    const HEADER: &str = "GoodLookinUI design version 1\nid,parameter,label,style,colour,x,y,width,height,font size\n";

    fn csv(rows: &[&str]) -> String {
        let mut s = HEADER.to_string();
        for r in rows {
            s.push_str(r);
            s.push('\n');
        }
        s
    }

    fn full() -> String {
        csv(&[
            "gain,gain,Gain,Brit,#CE9435,10,10,70,76,10",
            "warm,warm,Warm,Lvr,#E08030,100,10,40,76,10",
            "mode,mode,Mode,Sq,#4090D0,10,100,120,40,10",
            "drive,drive,,Rd,#80C0A0,150,10,40,150,10",
        ])
    }

    fn rig(text: &str) -> DesignEditor {
        rig_with(text, &DesignOptions::default())
    }

    fn rig_with(text: &str, options: &DesignOptions) -> DesignEditor {
        DesignEditor::try_new(text, &INFO, EditorHost::detached(), options).unwrap()
    }

    fn centre(e: &DesignEditor, id: &str) -> (f32, f32) {
        let b = e.bindings().iter().find(|b| b.row == id).unwrap();
        e.controls().get(b.control).unwrap().area.center()
    }

    type Step = Box<dyn Fn(&mut DesignEditor)>;

    /// Two editors fed the same events: `part` repaints what it reports, `whole` everything.
    fn same_frames(rig: impl Fn() -> DesignEditor, scale: f32, steps: &[(&str, Step)]) -> (usize, usize) {
        let mut part = rig();
        let mut whole = rig();
        let (mut partial, mut idle) = (0, 0);
        part.render(scale);
        whole.render(scale);
        for (what, step) in steps {
            step(&mut part);
            step(&mut whole);
            let damage = part.damage();
            match &damage {
                Some(r) if r.is_empty() => idle += 1,
                Some(_) => partial += 1,
                None => {}
            }
            whole.damage.add_all();
            let expected = whole.render(scale).pixels.to_vec();
            let got = part.render(scale);
            let bad = got.pixels.iter().zip(&expected).filter(|(a, b)| a != b).count();
            assert_eq!(bad, 0, "{what}: {bad} pixels differ from a full repaint at scale {scale} (damage {damage:?})");
        }
        (partial, idle)
    }

    #[test]
    fn damage_only_frames_equal_full_repaints() {
        let drag = |x: f32, _from: f32, to: f32| move |e: &mut DesignEditor| e.mouse_move(x, to);
        let knob = centre(&rig(&full()), "gain");
        let fader = centre(&rig(&full()), "drive");
        let lever = centre(&rig(&full()), "warm");
        let keys = (30.0f32, 110.0f32);
        let steps: Vec<(&str, Step)> = vec![
            ("idle", Box::new(|_| {})),
            ("hover the knob", Box::new(move |e| e.mouse_move(knob.0, knob.1))),
            ("press the knob", Box::new(move |e| e.mouse_down(knob.0, knob.1, 1))),
            ("drag the knob 1", Box::new(drag(knob.0, knob.1, knob.1 - 7.0))),
            ("drag the knob 2", Box::new(drag(knob.0, knob.1, knob.1 - 30.0))),
            ("drag the knob 3", Box::new(drag(knob.0, knob.1, knob.1 + 60.0))),
            ("release the knob", Box::new(move |e| e.mouse_up(knob.0, knob.1 + 60.0))),
            (
                "click the lever",
                Box::new(move |e| {
                    e.mouse_down(lever.0, lever.1, 1);
                    e.mouse_up(lever.0, lever.1);
                }),
            ),
            (
                "a key",
                Box::new(move |e| {
                    e.mouse_down(keys.0 + 60.0, keys.1, 1);
                    e.mouse_up(keys.0 + 60.0, keys.1);
                }),
            ),
            (
                "fader",
                Box::new(move |e| {
                    e.mouse_down(fader.0, fader.1, 1);
                    e.mouse_move(fader.0, fader.1 - 40.0);
                    e.mouse_up(fader.0, fader.1 - 40.0);
                }),
            ),
            ("host value", Box::new(|e| e.param_changed(0, 17.5))),
            ("host value again", Box::new(|e| e.param_changed(0, 17.5))),
            ("host value, tone", Box::new(|e| e.param_changed(3, 1.0))),
            (
                "focus a row",
                Box::new(|e| {
                    e.key_down(Key::Tab, Modifiers::NONE);
                }),
            ),
            (
                "step it",
                Box::new(|e| {
                    e.key_down(Key::PageUp, Modifiers::NONE);
                }),
            ),
            (
                "tab on",
                Box::new(|e| {
                    e.key_down(Key::Tab, Modifiers::NONE);
                    e.key_down(Key::Tab, Modifiers::NONE);
                }),
            ),
            ("lose the keyboard", Box::new(|e| e.focus_changed(false))),
            ("regain the keyboard", Box::new(|e| e.focus_changed(true))),
            (
                "clear focus",
                Box::new(|e| {
                    e.key_down(Key::Escape, Modifiers::NONE);
                }),
            ),
            ("idle again", Box::new(|_| {})),
        ];
        for scale in [2.0, 1.0, 1.5] {
            let (partial, idle) = same_frames(|| rig(&full()), scale, &steps);
            assert!(partial >= 12 && idle >= 2, "scale {scale}: {partial} partial, {idle} idle frames");
        }
    }

    /// A lit key throws light and shadow far past itself: none of it may stay behind.
    #[test]
    fn a_key_bank_leaves_no_light_behind() {
        let steps: Vec<(&str, Step)> = vec![
            ("the last key", Box::new(|e| e.param_changed(2, 2.0))),
            ("the middle key", Box::new(|e| e.param_changed(2, 1.0))),
            ("the first key", Box::new(|e| e.param_changed(2, 0.0))),
        ];
        let across = "mode,mode,Mode,Sq,#4A90D0,84,82,96,34,10";
        for (plate, row) in [
            ("Navy", across),
            ("Silver", across),
            ("Black", across),
            ("Cream", across),
            ("Cream", "mode,mode,Mode,Sq,#4A90D0,84,62,40,90,10"), // top to bottom
            ("Cream", "mode,mode,Mode,Rd,#4A90D0,84,82,96,34,10"), // round keys
        ] {
            let options = DesignOptions::default().plate(plate).size(264, 214);
            let (partial, _) = same_frames(|| rig_with(&csv(&[row]), &options), 2.0, &steps);
            assert_eq!(partial, 3, "{plate}: {row}");
        }
    }

    #[test]
    fn hover_and_press_show_and_go_away() {
        let mut e = rig(&full());
        let shot = |e: &mut DesignEditor| e.render(1.0).pixels.to_vec();
        let differ = |a: &[u32], b: &[u32]| a.iter().zip(b).filter(|(a, b)| a != b).count();
        let idle = shot(&mut e);
        for id in ["gain", "warm", "mode", "drive"] {
            let (x, y) = centre(&e, id);
            e.mouse_move(x, y);
            assert!(differ(&shot(&mut e), &idle) > 40, "{id} shows no hover");
            e.mouse_move(-1.0, -1.0);
            assert_eq!(differ(&shot(&mut e), &idle), 0, "{id} still shows it after the mouse left");
        }
        // Held: more than hover and the focus ring that a press brings.
        let (x, y) = centre(&e, "gain");
        e.mouse_down(x, y, 1);
        let held = shot(&mut e);
        e.mouse_up(x, y);
        assert!(differ(&shot(&mut e), &held) > 40, "a held knob looks like one under the mouse");
        e.mouse_move(-1.0, -1.0);
        e.key_down(Key::Escape, Modifiers::NONE);
        assert_eq!(differ(&shot(&mut e), &idle), 0);
    }

    #[test]
    fn texts_and_the_hover_ring_read_on_every_plate() {
        // It draws outside a frame: without the lock it sets the knob floor under a frame of another test.
        let _paint = crate::render::paint_lock();
        for plate in design::FACEPLATES {
            let e = rig_with(&full(), &DesignOptions::default().plate(plate.code));
            let mut dl = DrawList::new();
            draw_faceplate(&mut dl, 4.0, 4.0, plate.code);
            let floor = GlColor(dl.floor.unwrap());
            let mut scene = Scene::new();
            for p in &e.parts {
                p.paint_static(&mut scene, &e.theme);
                // Names on keys stand on the keys.
                if !matches!(p.look, Look::Keys { .. }) {
                    let mut dl = DrawList::new();
                    dl.floor = Some(floor.0);
                    p.paint(&mut dl, &e.controls, &e.theme);
                    let own = |c: &&Cmd| matches!(c, Cmd::Text { at, .. } if at.y > p.body.bottom());
                    scene.cmds.extend(dl.scene().cmds.iter().filter(own).cloned());
                }
            }
            let inks: Vec<GlColor> = scene
                .cmds
                .iter()
                .filter_map(|c| match c {
                    Cmd::Text { color, text, .. } if !text.is_empty() => Some(*color),
                    _ => None,
                })
                .collect();
            assert_eq!(inks.len(), 6, "four names and two values");
            let ring = theme::contrast(e.theme.accent, floor);
            assert!(ring >= 3.0, "{}: the hover ring has {ring:.2}", plate.code);
            for ink in inks {
                let is = theme::contrast(ink, floor);
                assert!(is >= 4.5, "{}: {ink:?} has {is:.2}", plate.code);
            }
        }
    }
}
