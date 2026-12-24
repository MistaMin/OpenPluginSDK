//! The editor behind a [`Panel`]: it keeps the picture of every part, draws the changed ones
//! again, and reports exactly what differs.

use std::cell::Cell as Shared;
use std::rc::Rc;

use goodlookindri::scene::{Point, Rect, Scene};
use goodlookindri::theme::{TITLE, Theme};
use openplugin_core::MeterFrame;
use openplugin_core::editor::{
    AccessAction, AccessNode, AccessRange, DamageRect, DamageTracker, Editor, EditorHost, Frame,
    Key, Modifiers, ParamMenu, ParamMenuAction, SizeRange, TextEdit, Tooltip,
};

use super::meter::{Bars, Level};
use super::page::{Content, Page};
use super::{Graph, Panel, Values, parts};
use crate::hit::ControlSet;
use crate::render::{SceneCanvas, with_paint};

/// One thing on the page that can change.
#[derive(Clone, Copy, PartialEq)]
enum What {
    /// Index in the page's cells, and the id in the [`ControlSet`].
    Control(usize),
    /// Meter and bar.
    Bar(usize, usize),
    Number(usize),
    Curve(usize),
    Dot(usize),
}

/// The stored picture of one part, clipped to its reach.
struct Part {
    what: What,
    reach: DamageRect,
    scene: Scene,
    /// Something it shows may have changed.
    stale: bool,
}

pub(super) struct PanelEditor {
    theme: Theme,
    page: Page,
    controls: ControlSet,
    /// The keyboard was used last: the control that has it shows a ring. After a click the knob
    /// under the hand needs none.
    keys: bool,
    values: Values,
    meters: Vec<Bars>,
    graphs: Vec<Graph>,
    /// The louder input channel, for the dot of a transfer curve.
    input: Level,
    /// In drawing order.
    parts: Vec<Part>,
    canvas: SceneCanvas,
    damage: DamageTracker,
    /// The size of the view, in points.
    size: (u32, u32),
    /// Points of the view per point of the page. Shared with the host's menu.
    zoom: Rc<Shared<f32>>,
    /// Device pixels per point of the page, and the height drawn, when the parts were made.
    built: (f32, f32),
}

impl PanelEditor {
    pub fn new(panel: Panel, host: EditorHost) -> Self {
        let content = Content::of(&panel);
        let page = Page::new(&content);
        let Panel {
            info,
            theme,
            left,
            right,
            graphs,
            ..
        } = panel;

        // `ControlSet` works in points of the page; the host's menu opens in points of the view.
        let zoom = Rc::new(Shared::new(1.0_f32));
        let (menu, z) = (host.clone(), zoom.clone());
        let host = host.with_context_menu(move |param, x, y| {
            menu.context_menu(param as usize, x as f32 * z.get(), y as f32 * z.get())
        });
        let mut controls = ControlSet::new(host);
        for cell in &page.cells {
            let param = cell.param.expect("only a known parameter has a control");
            controls.add(parts::control(cell, param, &info.params[param]));
        }
        let meters: Vec<Bars> = left
            .into_iter()
            .chain(right)
            .zip(page.meters.iter().zip(&page.trims))
            .map(|(m, (card, trim))| Bars::new(m.kind, *card, *trim))
            .collect();

        let mut whats: Vec<What> = (0..page.cells.len()).map(What::Control).collect();
        for (m, bars) in meters.iter().enumerate() {
            whats.push(What::Number(m));
            whats.extend((0..bars.levels.len()).map(|i| What::Bar(m, i)));
        }
        for g in 0..graphs.len() {
            whats.extend([What::Curve(g), What::Dot(g)]);
        }
        let parts = whats
            .into_iter()
            .map(|what| Part {
                what,
                reach: DamageRect::new(0.0, 0.0, 0.0, 0.0),
                scene: Scene::new(),
                stale: true,
            })
            .collect();
        let mut canvas = SceneCanvas::new(page.w, page.h);
        canvas.set_background(theme.window.0);
        Self {
            values: Values {
                info,
                now: info.params.iter().map(|p| p.clamp(p.default)).collect(),
            },
            theme,
            controls,
            keys: false,
            meters,
            graphs,
            input: Level::new(-60.0),
            parts,
            canvas,
            damage: DamageTracker::new(),
            size: (page.w as u32, page.h as u32),
            zoom,
            built: (0.0, 0.0),
            page,
        }
    }

    fn mark(&mut self, which: impl Fn(What) -> bool) {
        for part in &mut self.parts {
            part.stale |= which(part.what);
        }
    }

    fn show_focus(&mut self, keys: bool) {
        if self.keys != keys {
            self.keys = keys;
            let focused = self.controls.focused();
            self.mark(|w| matches!(w, What::Control(i) if Some(i) == focused));
        }
    }

    /// Draws the parts that may have changed, and marks the ground of those that did.
    fn collect(&mut self) {
        let mut moved = false;
        for id in self.controls.take_changed() {
            self.parts[id].stale = true;
            if let Some(c) = self.controls.get(id) {
                moved |= self.values.now[c.param] != c.value();
                self.values.now[c.param] = c.value();
            }
        }
        if moved {
            self.mark(|w| matches!(w, What::Curve(_) | What::Dot(_)));
        }
        if !self.parts.iter().any(|p| p.stale) {
            return;
        }
        let mut parts = std::mem::take(&mut self.parts);
        with_paint(self.built.0, || {
            for part in parts.iter_mut().filter(|p| p.stale) {
                part.stale = false;
                let (reach, scene) = self.draw(part.what);
                if reach != part.reach || scene.cmds != part.scene.cmds {
                    self.damage.add(part.reach);
                    self.damage.add(reach);
                    part.reach = reach;
                    part.scene = scene;
                }
            }
        });
        self.parts = parts;
    }

    /// The picture of one part, and everything it can touch.
    fn draw(&self, what: What) -> (DamageRect, Scene) {
        let theme = &self.theme;
        let grown = |r: Rect| r.expanded(theme.reach(r.h));
        let mut dot = None;
        let clip = match what {
            What::Control(i) => grown(self.page.cells[i].rect),
            What::Bar(m, i) => grown(self.meters[m].bar(i)),
            What::Number(m) => self.meters[m].number_box(),
            What::Curve(g) => Graph::plot(self.page.graphs[g]),
            What::Dot(g) => {
                let plot = Graph::plot(self.page.graphs[g]);
                dot = self.graphs[g].dot(plot, &self.values, self.input.now);
                Graph::dot_box(dot)
            }
        };
        let mut s = Scene::new();
        s.clip_round(clip, 0.0);
        match what {
            What::Control(i) => {
                if let Some(c) = self.controls.get(i) {
                    parts::draw(theme, &mut s, &self.page.cells[i], c, self.keys);
                }
            }
            What::Bar(m, i) => self.meters[m].draw(theme, &mut s, i, self.built.0),
            What::Number(m) => self.meters[m].draw_number(theme, &mut s),
            What::Curve(g) => self.graphs[g].draw_curve(theme, &mut s, clip, &self.values),
            What::Dot(_) => Graph::draw_dot(theme, &mut s, dot),
        }
        s.pop_clip();
        (parts::damage(clip), s)
    }

    /// How many stored pictures differ from what they would be if they were drawn now.
    #[cfg(test)]
    pub fn outdated(&self) -> usize {
        with_paint(self.built.0, || {
            let old = |p: &&Part| {
                let (reach, scene) = self.draw(p.what);
                reach != p.reach || scene.cmds != p.scene.cmds
            };
            self.parts.iter().filter(old).count()
        })
    }

    /// From points of the view to points of the page.
    fn at(&self, x: f32, y: f32) -> (f32, f32) {
        let z = self.zoom.get();
        (x / z, y / z)
    }

    /// From points of the page to points of the view.
    fn seen(&self, r: DamageRect) -> DamageRect {
        let z = self.zoom.get();
        DamageRect::new(r.x * z, r.y * z, r.w * z, r.h * z)
    }
}

/// Everything that never moves: floor, cards, titles, scales.
fn draw_fixed(
    theme: &Theme,
    page: &Page,
    meters: &[Bars],
    graphs: &[Graph],
    s: &mut Scene,
    h: f32,
) {
    theme.background(s, page.w, h);
    let at = Point::new(24.0, 26.0);
    s.text(at, page.name.as_str(), theme.text, TITLE, false);
    for (card, title) in &page.cards {
        theme.panel(s, *card, title);
    }
    for meter in meters {
        meter.draw_fixed(theme, s);
    }
    for (graph, card) in graphs.iter().zip(&page.graphs) {
        graph.draw_fixed(theme, s, *card);
    }
    for cell in &page.missing {
        parts::draw_missing(theme, s, cell);
    }
}

impl Editor for PanelEditor {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    /// 0.75 to 2 times the design size, in one shape. A hardware theme has one size: at each step
    /// of a resize its plate and every lit knob would have to be made again.
    fn size_range(&self) -> SizeRange {
        let (w, h) = (self.page.w, self.page.h);
        if !self.theme.plate.is_empty() {
            return SizeRange::fixed(w as u32, h as u32);
        }
        let times = |z: f32| ((w * z).round() as u32, (h * z).round() as u32);
        SizeRange::between(times(0.75), times(2.0)).with_aspect(w as u32, h as u32)
    }

    fn resize(&mut self, width: u32, height: u32) {
        let size = self.size_range().clamp(width, height);
        if size != self.size {
            self.size = size;
            self.zoom.set(size.0 as f32 / self.page.w);
            self.damage.add_all();
        }
    }

    fn param_changed(&mut self, index: usize, plain: f32) {
        self.controls.param_changed(index, plain);
        let Some(info) = self.values.info.params.get(index) else {
            return;
        };
        // While the user holds a control, its own value counts.
        let now = match self.controls.for_param(index) {
            Some(c) => c.value(),
            None if plain.is_finite() => info.clamp(plain),
            None => return,
        };
        if self.values.now[index] != now {
            self.values.now[index] = now;
            self.mark(|w| matches!(w, What::Curve(_) | What::Dot(_)));
        }
    }

    fn meters_changed(&mut self, frame: &MeterFrame) {
        for meter in &mut self.meters {
            meter.set(frame);
        }
        self.input.set(frame.input_db[0].max(frame.input_db[1]));
    }

    fn tick(&mut self, dt: f32) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        let moved: Vec<bool> = self.meters.iter_mut().map(|m| m.tick(dt)).collect();
        let dot = self.input.tick(dt);
        self.mark(|w| match w {
            What::Bar(m, _) | What::Number(m) => moved[m],
            What::Dot(_) => dot,
            _ => false,
        });
    }

    fn damage(&mut self) -> Option<Vec<DamageRect>> {
        if self.built.0 > 0.0 {
            self.collect();
        }
        let rects = self.damage.pending()?;
        Some(rects.iter().map(|r| self.seen(*r)).collect())
    }

    fn render(&mut self, scale: f32) -> Frame<'_> {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        // From the pixels the view expects, so that the frame is never one pixel off.
        let s = (self.size.0 as f32 * scale).round().max(1.0) / self.page.w;
        let h = (self.size.1 as f32 * scale).round().max(1.0) / s;
        if self.built != (s, h) {
            self.built = (s, h);
            self.canvas.resize(self.page.w, h);
            self.damage.add_all();
            self.mark(|_| true);
        }
        self.collect();
        let Self {
            theme,
            page,
            meters,
            graphs,
            parts,
            canvas,
            damage,
            ..
        } = self;
        let frame = canvas.frame_parts(
            s,
            0,
            |dl| draw_fixed(theme, page, meters, graphs, &mut dl.scene, h),
            |dl, repaint| {
                for part in parts.iter().filter(|p| repaint.touches(&p.reach)) {
                    dl.scene.cmds.extend(part.scene.cmds.iter().cloned());
                }
            },
            damage.pending(),
        );
        damage.clear();
        frame
    }

    fn modifiers_changed(&mut self, modifiers: Modifiers) {
        self.controls.set_modifiers(modifiers);
    }

    fn wants_keys(&self) -> bool {
        self.controls.wants_keys()
    }

    fn key_down(&mut self, key: Key, modifiers: Modifiers) -> bool {
        let used = self.controls.key_down(key, modifiers);
        if used {
            self.show_focus(true);
        }
        used
    }

    fn key_up(&mut self, key: Key, modifiers: Modifiers) -> bool {
        self.controls.key_up(key, modifiers)
    }

    fn focus_changed(&mut self, focused: bool) {
        if !focused {
            self.controls.release_keys();
        }
    }

    fn mouse_down(&mut self, x: f32, y: f32, clicks: u32) {
        let (x, y) = self.at(x, y);
        self.show_focus(false);
        self.controls.mouse_down(x, y, clicks);
    }

    fn mouse_move(&mut self, x: f32, y: f32) {
        let (x, y) = self.at(x, y);
        self.controls.mouse_move(x, y);
    }

    fn mouse_up(&mut self, x: f32, y: f32) {
        let (x, y) = self.at(x, y);
        self.controls.mouse_up(x, y);
    }

    fn wheel(&mut self, x: f32, y: f32, dy: f32) {
        let (x, y) = self.at(x, y);
        self.controls.wheel(x, y, dy);
    }

    fn accessibility_nodes(&self) -> Vec<AccessNode> {
        let mut nodes = self.controls.accessibility_nodes();
        for node in &mut nodes {
            node.rect = self.seen(node.rect);
        }
        nodes
    }

    fn accessibility_action(&mut self, node: usize, action: AccessAction) -> bool {
        self.controls.accessibility_action(node, action)
    }

    fn accessibility_range(&self, node: usize) -> Option<AccessRange> {
        self.controls.accessibility_range(node)
    }

    fn accessibility_set_value(&mut self, node: usize, value: f64) -> bool {
        self.controls.accessibility_set_value(node, value)
    }

    fn accessibility_focus(&mut self, node: usize) -> bool {
        self.show_focus(true);
        self.controls.accessibility_focus(node)
    }

    fn right_mouse_down(&mut self, x: f32, y: f32) -> bool {
        let (x, y) = self.at(x, y);
        self.controls.context_click(x, y)
    }

    fn take_param_menu(&mut self) -> Option<ParamMenu> {
        let mut menu = self.controls.take_param_menu()?;
        let z = self.zoom.get();
        menu.x *= z;
        menu.y *= z;
        Some(menu)
    }

    fn param_menu_action(&mut self, param: u32, action: ParamMenuAction) -> Option<String> {
        self.controls.param_menu_action(param, action)
    }

    fn take_text_edit(&mut self) -> Option<TextEdit> {
        let mut edit = self.controls.take_text_edit()?;
        if let Some(id) = self.controls.editing() {
            let line = parts::value_line(&self.page.cells[id]);
            edit.rect = self.seen(parts::damage(line));
        }
        Some(edit)
    }

    fn text_edit_commit(&mut self, text: &str) -> bool {
        self.controls.text_edit_commit(text)
    }

    fn text_edit_cancel(&mut self) {
        self.controls.text_edit_cancel();
    }

    fn tooltips(&self) -> Vec<Tooltip> {
        let mut tips = self.controls.tooltips();
        for tip in &mut tips {
            tip.rect = self.seen(tip.rect);
        }
        tips
    }
}
