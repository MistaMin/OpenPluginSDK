//! One test that looks at a finished editor: it works every control, checks the page, saves a
//! picture and says in plain words what is wrong.
//!
//! ```ignore
//! #[test]
//! fn gui() {
//!     openplugin::dri::check::assert_gui::<MyPlugin>(make_editor);
//! }
//! ```
//!
//! The picture is `target/gui/<plugin id>.png`, or in the folder that `OP_GUI_DIR` names. It is
//! drawn at two pixels per point, with the levels that a 1 kHz tone at -12 dBFS gives.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use goodlookindri::color::Color;
use goodlookindri::scene::{Cmd, FontId, Rect, Scene};
use goodlookindri::theme;
use goodlookindri_shell::{Framebuffer, text};
use openplugin_core::editor::{AccessNode, DamageRect, Gesture};
use openplugin_core::{Editor, EditorFactory, EditorHost, MeterFrame, NoteRef, ParamFlags, ParamInfo, Plugin};

use crate::record::{self, Tape};

/// Opens the editor, works every control, checks the page, saves a picture.
/// Panics with the list of findings.
pub fn assert_gui<P: Plugin + Default>(make: EditorFactory) {
    let report = check_gui::<P>(make);
    if !report.findings.is_empty() {
        panic!("{}", message(P::default().info().id, &report));
    }
}

/// [`assert_gui`] without the panic, for an editor that breaks a rule on purpose: filter the list.
pub fn check_gui<P: Plugin + Default>(make: EditorFactory) -> GuiReport {
    let mut plugin = P::default();
    let info = plugin.info();
    let levels = play(&mut plugin);

    record::start();
    let gestures = Rc::new(RefCell::new(Vec::new()));
    let heard = Rc::clone(&gestures);
    let Some(editor) = make(EditorHost::new(move |g| heard.borrow_mut().push(g))) else {
        let mut findings = record::stop().notes;
        findings.push(Finding {
            kind: FindingKind::NoEditor,
            text: "The editor function returned None. End it with Panel::new(&INFO).open(host).".into(),
            at: None,
        });
        return GuiReport { findings, png: None };
    };
    let mut bench =
        Bench { editor, params: info.params, gestures, findings: Vec::new(), hidden: Vec::new(), when: "" };
    bench.editor.bind(plugin.editor_state());
    bench.set_all(|p| p.default);
    bench.editor.meters_changed(&levels);
    let picture = bench.shot(2.0);
    bench.words();

    bench.settle();
    bench.choices();
    let nodes = bench.editor.accessibility_nodes();
    let moved = bench.work(&nodes);
    bench.controls(&nodes, &moved);
    bench.frozen(&moved);
    bench.meters(&levels);

    bench.when = " (with every parameter at its minimum)";
    bench.set_all(|p| p.min);
    bench.words();
    bench.when = " (with every parameter at its maximum)";
    bench.set_all(|p| p.max);
    bench.words();

    record::stop();
    let mut findings = bench.findings;
    findings.sort_by_key(|f| f.kind as u8);
    let png = match save(info.id, &picture) {
        Ok(path) => {
            println!("picture: {}", path.display());
            Some(path)
        }
        Err(why) => {
            println!("the picture was not saved: {why}");
            None
        }
    };
    GuiReport { findings, png }
}

/// What [`check_gui`] found.
#[non_exhaustive]
#[derive(Clone, Debug)]
pub struct GuiReport {
    /// One entry per problem; empty for a page without one.
    pub findings: Vec<Finding>,
    /// Where the picture is, or `None` when it could not be written.
    pub png: Option<PathBuf>,
}

/// One problem of a page.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    /// The rule that was broken.
    pub kind: FindingKind,
    /// A sentence that names the culprit and says what to change.
    pub text: String,
    /// Where on the page, in points, when the problem has a place.
    pub at: Option<DamageRect>,
}

/// The rules of the checker. More may come.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FindingKind {
    /// The editor function returned `None`.
    NoEditor,
    /// The page names a parameter that the plugin does not have, or names one twice.
    BadId,
    /// A parameter has more or fewer names than values.
    BadChoices,
    /// No control moves this parameter.
    NoControl,
    /// The parameter changes nothing you can see.
    Frozen,
    /// A meter stays at rest while audio plays.
    DeadMeter,
    /// Two controls share space.
    Overlap,
    /// A control reaches past the window.
    Outside,
    /// A control smaller than 24 by 24 points.
    SmallTarget,
    /// A text that is cut off.
    TextCut,
    /// Two texts on top of each other.
    TextOverlap,
    /// Text under 10 points.
    TextSmall,
    /// Text too close in colour to what is under it.
    LowContrast,
    /// A partial repaint that differs from a full one.
    StalePixels,
    /// A character that the font of the text does not have. With a font of the computer
    /// (`text::system`) the answer depends on the computer.
    NoGlyph,
}

fn message(id: &str, report: &GuiReport) -> String {
    let count = report.findings.len();
    let mut out = format!("GUI of {id}: {count} problem{}\n", if count == 1 { "" } else { "s" });
    match &report.png {
        Some(path) => out += &format!("picture: {}\n", path.display()),
        None => out += "picture: none\n",
    }
    for (i, finding) in report.findings.iter().enumerate() {
        out += &format!("{:2}. {}\n", i + 1, finding.text);
    }
    out
}

/// Half a second of a 1 kHz tone at -12 dBFS, and the levels the plugin showed last. Of a sound
/// that fades it is the last clear level, so a meter that works is not called dead.
fn play(plugin: &mut impl Plugin) -> MeterFrame {
    const RATE: f32 = 48_000.0;
    const BLOCK: usize = 480;
    let mut channels = 2;
    if let Some(&layout) = plugin.supported_layouts().first() {
        plugin.set_layout(layout);
        plugin.prepare_layout(RATE, BLOCK, layout);
        channels = layout.main_channels().max(1);
    } else {
        plugin.prepare(RATE, BLOCK, channels);
    }
    plugin.reset();
    if plugin.note_ports().input {
        plugin.note_on_ref(0, NoteRef::midi(0, 60), 100);
    }
    let mut shown = MeterFrame::SILENT;
    let keep = |held: &mut f32, now: f32, clear: f32| {
        if now > clear || now > *held {
            *held = now;
        }
    };
    for block in 0..50 {
        let tone = |n: usize| 0.2512 * (((block * BLOCK + n) % 48) as f32 / 48.0 * std::f32::consts::TAU).sin();
        let mut audio = vec![(0..BLOCK).map(tone).collect::<Vec<f32>>(); channels];
        let mut io: Vec<&mut [f32]> = audio.iter_mut().map(Vec::as_mut_slice).collect();
        plugin.process_buses(&mut io, None, BLOCK);
        let now = plugin.meters();
        for side in 0..2 {
            keep(&mut shown.input_db[side], now.input_db[side], -40.0);
            keep(&mut shown.output_db[side], now.output_db[side], -40.0);
        }
        keep(&mut shown.reduction_db, now.reduction_db, 0.5);
    }
    shown
}

/// The pixels of one frame.
#[derive(PartialEq)]
struct Shot {
    width: usize,
    height: usize,
    pixels: Vec<u32>,
}

/// The editor under test, and what is known about it so far.
struct Bench {
    editor: Box<dyn Editor>,
    params: &'static [ParamInfo],
    gestures: Rc<RefCell<Vec<Gesture>>>,
    findings: Vec<Finding>,
    /// Ids that the author left out on purpose.
    hidden: Vec<String>,
    /// Added to a sentence that is only true for some values.
    when: &'static str,
}

impl Bench {
    /// One finding per kind and place: the same value is judged at three settings.
    fn add(&mut self, kind: FindingKind, text: String, at: Option<DamageRect>) {
        let known = self.findings.iter().any(|f| {
            f.kind == kind
                && match (f.at, at) {
                    (Some(a), Some(b)) => same_place(&a, &b),
                    _ => f.text == text,
                }
        });
        if !known {
            self.findings.push(Finding { kind, text: text + self.when, at });
        }
    }

    /// What the editor said since the last call.
    fn hear(&mut self) -> Tape {
        let mut tape = record::stop();
        record::start();
        for note in tape.notes.drain(..) {
            if !self.findings.contains(&note) {
                self.findings.push(note);
            }
        }
        self.hidden.append(&mut tape.hidden);
        tape
    }

    fn set_all(&mut self, value: impl Fn(&ParamInfo) -> f32) {
        for (index, param) in self.params.iter().enumerate() {
            self.editor.param_changed(index, value(param));
        }
    }

    /// One turn of a view: tick, ask for the damage, paint.
    fn shot(&mut self, scale: f32) -> Shot {
        self.editor.tick(1.0 / 30.0);
        self.paint(scale)
    }

    fn paint(&mut self, scale: f32) -> Shot {
        self.editor.damage();
        let frame = self.editor.render(scale);
        Shot { width: frame.width, height: frame.height, pixels: frame.pixels.to_vec() }
    }

    /// A frame that is painted from nothing: a new scale repaints everything.
    fn full(&mut self) -> Shot {
        self.paint(0.5);
        self.paint(1.0)
    }

    /// Ten seconds of silence, so that every meter is at rest.
    fn settle(&mut self) {
        for _ in 0..100 {
            self.editor.meters_changed(&MeterFrame::SILENT);
            self.editor.tick(0.1);
        }
    }

    /// Whether the rules about controls leave this parameter alone.
    fn skipped(&self, index: usize) -> bool {
        let param = &self.params[index];
        param.flags.contains(ParamFlags::HIDDEN) || self.hidden.iter().any(|id| id == param.id)
    }

    /// `BadChoices`.
    fn choices(&mut self) {
        for (index, param) in self.params.iter().enumerate() {
            let (names, values) = (param.choices.len() as i64, (param.max - param.min).round() as i64 + 1);
            if names == 0 || names == values || self.skipped(index) {
                continue;
            }
            let wrong = match names - values {
                1 => "1 name can never be chosen".to_string(),
                over if over > 0 => format!("{over} names can never be chosen"),
                -1 => "1 value has no name".to_string(),
                under => format!("{} values have no name", -under),
            };
            let text = format!(
                "Parameter \"{}\" has {names} names but its range is {} to {}, so {wrong}. Give it the range {} to {}.",
                param.id, param.min, param.max, param.min, param.min + (names - 1) as f32
            );
            self.add(FindingKind::BadChoices, text, None);
        }
    }

    /// Press, drag up and release in the middle of every control. Gives the parameter each one
    /// moved, and compares the partial repaint after the press with a full one (`StalePixels`).
    fn work(&mut self, nodes: &[AccessNode]) -> Vec<Option<usize>> {
        let mut moved = Vec::new();
        self.full();
        for node in nodes {
            if !node.enabled {
                moved.push(None);
                continue;
            }
            let (x, y) = (node.rect.x + node.rect.w * 0.5, node.rect.y + node.rect.h * 0.5);
            self.gestures.borrow_mut().clear();
            self.editor.mouse_move(x, y);
            self.editor.mouse_down(x, y, 1);
            self.editor.mouse_move(x, y - 20.0);
            let begun = self.gestures.borrow().iter().find_map(|g| match g {
                Gesture::Begin(index) => Some(*index as usize),
                _ => None,
            });
            moved.push(begun.filter(|&index| index < self.params.len()));
            let part = self.shot(1.0);
            let whole = self.full();
            self.stale(&self.name(node, begun), &part, &whole);
            self.editor.mouse_up(x, y - 20.0);
            let sent = self.gestures.take();
            for gesture in sent {
                let Gesture::Perform(index, _) = gesture else { continue };
                if let Some(param) = self.params.get(index as usize) {
                    self.editor.param_changed(index as usize, param.default);
                }
            }
        }
        self.editor.mouse_move(-1.0, -1.0);
        self.hear();
        moved
    }

    fn stale(&mut self, name: &str, part: &Shot, whole: &Shot) {
        if part == whole || (part.width, part.height) != (whole.width, whole.height) {
            return;
        }
        let wrong: Vec<(usize, usize)> = (0..part.pixels.len())
            .filter(|&i| part.pixels[i] != whole.pixels[i])
            .map(|i| (i % part.width, i / part.width))
            .collect();
        let (x0, x1) = (wrong.iter().map(|p| p.0).min().unwrap_or(0), wrong.iter().map(|p| p.0).max().unwrap_or(0));
        let (y0, y1) = (wrong[0].1, wrong[wrong.len() - 1].1);
        let text = format!(
            "After a click on \"{name}\", {} pixels near x {}, y {} differ from a full repaint. The part paints \
             outside the rectangle that damage() reports: make that rectangle larger, or draw with frame_parts.",
            thousands(wrong.len()),
            (x0 + x1) / 2,
            (y0 + y1) / 2
        );
        let at = DamageRect::new(x0 as f32, y0 as f32, (x1 - x0 + 1) as f32, (y1 - y0 + 1) as f32);
        self.add(FindingKind::StalePixels, text, Some(at));
    }

    /// The parameter id of a control, or its label when no parameter fits.
    fn name(&self, node: &AccessNode, moved: Option<usize>) -> String {
        let pressed = moved.and_then(|index| self.params.get(index));
        pressed
            .filter(|p| p.name == node.label)
            .or_else(|| self.params.iter().find(|p| p.name == node.label))
            .or(pressed)
            .map_or_else(|| node.label.clone(), |p| p.id.to_string())
    }

    /// `NoControl`, `Overlap`, `Outside` and `SmallTarget`.
    fn controls(&mut self, nodes: &[AccessNode], moved: &[Option<usize>]) {
        for (index, param) in self.params.iter().enumerate() {
            if moved.contains(&Some(index)) || param.flags.contains(ParamFlags::READ_ONLY) || self.skipped(index) {
                continue;
            }
            let id = param.id;
            let text = format!(
                "Parameter \"{id}\" has no control. With Panel, add \"{id}\" to a section or call .hide(\"{id}\"). \
                 In your own editor, add a Control for it."
            );
            self.add(FindingKind::NoControl, text, None);
        }

        let names: Vec<String> = nodes.iter().zip(moved).map(|(node, m)| self.name(node, *m)).collect();
        let (width, height) = self.editor.size();
        for (i, node) in nodes.iter().enumerate() {
            let (name, r) = (&names[i], &node.rect);
            for (other, below) in nodes.iter().zip(&names).skip(i + 1) {
                let o = &other.rect;
                let (x, y) = (r.x.max(o.x), r.y.max(o.y));
                let (w, h) = ((r.x + r.w).min(o.x + o.w) - x, (r.y + r.h).min(o.y + o.h) - y);
                if w > 0.5 && h > 0.5 {
                    let text = format!(
                        "The controls for \"{name}\" and \"{below}\" overlap by {w:.0} x {h:.0} points at \
                         x {x:.0}, y {y:.0}. Move one, or make it smaller."
                    );
                    self.add(FindingKind::Overlap, text, Some(DamageRect::new(x, y, w, h)));
                }
            }
            let edges = [
                (r.x + r.w - width as f32, "right", ", or make the window wider"),
                (r.y + r.h - height as f32, "bottom", ", or make the window higher"),
                (-r.x, "left", ""),
                (-r.y, "top", ""),
            ];
            for (past, edge, or) in edges {
                if past > 0.5 {
                    let text = format!(
                        "The control for \"{name}\" reaches {past:.0} points past the {edge} edge of the \
                         {width} x {height} window. Move it in{or}."
                    );
                    self.add(FindingKind::Outside, text, Some(*r));
                }
            }
            if node.enabled && (r.w < 23.99 || r.h < 23.99) {
                let text = format!(
                    "The control for \"{name}\" is {:.0} x {:.0} points. Make its Area at least 24 x 24.",
                    r.w, r.h
                );
                self.add(FindingKind::SmallTarget, text, Some(*r));
            }
        }
    }

    /// `Frozen`: the lowest and the highest value give the same picture.
    fn frozen(&mut self, moved: &[Option<usize>]) {
        for (index, param) in self.params.iter().enumerate() {
            // A momentary button is only ever up for the host.
            if !moved.contains(&Some(index)) || param.min == param.max || param.flags.contains(ParamFlags::MOMENTARY) {
                continue;
            }
            self.editor.param_changed(index, param.min);
            let low = self.shot(1.0);
            self.editor.param_changed(index, param.max);
            let high = self.shot(1.0);
            self.editor.param_changed(index, param.default);
            if low == high {
                let text = format!(
                    "Parameter \"{}\" changes nothing you can see: the picture is the same at {} and at {}. \
                     Draw its value, and pass param_changed on to your ControlSet.",
                    param.id,
                    param.format(param.min),
                    param.format(param.max)
                );
                self.add(FindingKind::Frozen, text, None);
            }
        }
    }

    /// `DeadMeter`: the picture answers to a level that the plugin never sends.
    fn meters(&mut self, levels: &MeterFrame) {
        let silent = |db: [f32; 2]| db[0].max(db[1]) <= -60.0;
        for (side, dead) in [("input", silent(levels.input_db)), ("output", silent(levels.output_db))] {
            if !dead {
                continue;
            }
            self.settle();
            let rest = self.shot(1.0);
            if self.shot(1.0) != rest {
                continue; // something moves by itself, so a change proves nothing
            }
            let mut loud = MeterFrame::SILENT;
            *(if side == "input" { &mut loud.input_db } else { &mut loud.output_db }) = [-3.0, -3.0];
            self.editor.meters_changed(&loud);
            if self.shot(1.0) != rest {
                let text = format!(
                    "The {side} level shows nothing while audio plays. In process, call self.levels.input(io, frames) \
                     first and self.levels.output(io, frames) last, and return self.levels.frame() from Plugin::meters()."
                );
                self.add(FindingKind::DeadMeter, text, None);
            }
        }
    }

    /// `TextCut`, `TextSmall`, `LowContrast`, `NoGlyph` and `TextOverlap`.
    fn words(&mut self) {
        self.hear();
        self.shot(1.0);
        let shot = self.full();
        let tape = self.hear();
        let page = Rect::new(0.0, 0.0, shot.width as f32, shot.height as f32);

        // The page without its words.
        // shortcut: a colour set with `set_background` is not known here, only matters for words on bare canvas
        let mut plain = Framebuffer::new(shot.width, shot.height);
        plain.clear(Color(0xff10_1214));
        let mut words = Vec::new();
        for scene in [&tape.layer, &tape.parts] {
            let mut rest = Scene::new();
            rest.cmds.extend(scene.cmds.iter().filter(|c| !matches!(c, Cmd::Text { .. })).cloned());
            plain.replay(&rest, 1.0);
            collect(scene, &mut words);
        }

        // Engraved words are drawn up to three times: the strongest copy is the one people read.
        let mut texts: Vec<(Words, f32)> = Vec::new();
        for word in words {
            let ratio = contrast_on(&plain, &word, page);
            let copy = texts.iter_mut().find(|(t, _)| t.text == word.text && same_place(&t.place, &word.place));
            match copy {
                Some(known) if known.1 >= ratio => {}
                Some(known) => *known = (word, ratio),
                None => texts.push((word, ratio)),
            }
        }

        for (i, (word, ratio)) in texts.iter().enumerate() {
            let (name, place) = (&word.text, word.place);
            let seen = common(&word.seen, &DamageRect::new(page.x, page.y, page.w, page.h));
            let cut = if seen.w < place.w - 0.5 {
                Some(("", place.w, seen.w))
            } else if seen.h < place.h - 0.5 {
                Some((" of height", place.h, seen.h))
            } else {
                None
            };
            if let Some((way, needs, has)) = cut {
                let text = format!(
                    "\"{name}\" is cut off: it needs {:.0} points{way} and has {has:.0}. Use a shorter name, or give it more room.",
                    needs.ceil()
                );
                self.add(FindingKind::TextCut, text, Some(place));
            }
            if word.size < 9.99 {
                let text = format!(
                    "\"{name}\" is written at {} points. Use at least 10 (theme::CAPTION). Text on a key and numbers \
                     around a knob grow with the part: a key needs 27 points of height, a knob 67 of width.",
                    (word.size * 10.0).round() / 10.0
                );
                self.add(FindingKind::TextSmall, text, Some(place));
            }
            let needed = if word.size >= 18.0 { 3.0 } else { 4.5 };
            if *ratio < needed {
                let text = format!(
                    "\"{name}\" is hard to read: contrast {ratio:.1} to 1, it needs {needed} to 1. \
                     Write it in the theme's text or dim colour."
                );
                self.add(FindingKind::LowContrast, text, Some(place));
            }
            if !word.missing.is_empty() {
                let list: Vec<String> = word.missing.iter().map(|&c| format!("{c} (U+{:04X})", c as u32)).collect();
                let what = if list.len() == 1 { "a character" } else { "characters" };
                let text = format!(
                    "\"{name}\" has {what} that its font does not have: {}. Write it another way, or use a font that has it.",
                    list.join(", ")
                );
                self.add(FindingKind::NoGlyph, text, Some(place));
            }
            for (other, _) in &texts[i + 1..] {
                let both = common(&seen, &other.seen);
                if both.w > 1.0 && both.h > 1.0 {
                    let text = format!(
                        "The texts \"{name}\" and \"{}\" overlap at x {:.0}, y {:.0}. Move one, or shorten it.",
                        other.text, both.x, both.y
                    );
                    self.add(FindingKind::TextOverlap, text, Some(both));
                }
            }
        }
    }
}

/// One text of a page. Boxes hold the letters: the measured width by 0.72 of the size.
struct Words {
    text: String,
    size: f32,
    ink: Color,
    place: DamageRect,
    /// What the clips leave of `place`.
    seen: DamageRect,
    /// The characters that the font does not have, each once.
    missing: Vec<char>,
}

fn collect(scene: &Scene, out: &mut Vec<Words>) {
    let mut clips: Vec<Rect> = Vec::new();
    let mut font = FontId::DEFAULT;
    for cmd in &scene.cmds {
        match cmd {
            Cmd::ClipRound { rect, .. } => clips.push(*rect),
            Cmd::PopClip => {
                clips.pop();
            }
            Cmd::Font(id) => font = *id,
            Cmd::Text { at, text, color, size, center } if !text.trim().is_empty() && color.a() > 0 => {
                let w = text::width_in(font, text, *size);
                let x = if *center { at.x - w * 0.5 } else { at.x };
                let place = DamageRect::new(x, at.y - 0.36 * size, w, 0.72 * size);
                let seen = clips.iter().fold(place, |r, c| common(&r, &DamageRect::new(c.x, c.y, c.w, c.h)));
                // Clipped away as a whole: not on this page.
                if seen.w > 0.0 && seen.h > 0.0 {
                    let face = text::face_of(font);
                    let mut missing = Vec::new();
                    for c in text.chars().filter(|c| !c.is_whitespace() && !c.is_control()) {
                        if face.lookup_glyph_index(c) == 0 && !missing.contains(&c) {
                            missing.push(c);
                        }
                    }
                    out.push(Words { text: text.trim().to_string(), size: *size, ink: *color, place, seen, missing });
                }
            }
            _ => {}
        }
    }
}

/// The contrast of a text against the average of the pixels under it.
fn contrast_on(plain: &Framebuffer, word: &Words, page: Rect) -> f32 {
    let r = common(&word.seen, &DamageRect::new(page.x, page.y, page.w, page.h));
    let (mut sum, mut count) = ([0u32; 3], 0);
    for y in r.y.floor() as usize..((r.y + r.h).ceil() as usize).min(plain.height) {
        for x in r.x.floor() as usize..((r.x + r.w).ceil() as usize).min(plain.width) {
            let pixel = plain.pixels[y * plain.width + x];
            for (total, shift) in sum.iter_mut().zip([16, 8, 0]) {
                *total += (pixel >> shift) & 0xff;
            }
            count += 1;
        }
    }
    if count == 0 {
        return f32::INFINITY; // outside the window: `TextCut` says so
    }
    let [r, g, b] = sum.map(|total| (total + count / 2) / count);
    let under = Color(0xff00_0000 | (r << 16) | (g << 8) | b);
    let ink = under.mix(Color(0xff00_0000 | (word.ink.0 & 0x00ff_ffff)), word.ink.alpha_f());
    theme::contrast(ink, under)
}

/// What two boxes share. A width or height of zero when they do not meet.
fn common(a: &DamageRect, b: &DamageRect) -> DamageRect {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    let (w, h) = ((a.x + a.w).min(b.x + b.w) - x, (a.y + a.h).min(b.y + b.h) - y);
    DamageRect::new(x, y, w.max(0.0), h.max(0.0))
}

/// The middles, or the left edges, within 2 points: a value keeps its place when its text changes.
fn same_place(a: &DamageRect, b: &DamageRect) -> bool {
    let near = |a: f32, b: f32| (a - b).abs() <= 2.0;
    near(a.y + a.h * 0.5, b.y + b.h * 0.5) && (near(a.x + a.w * 0.5, b.x + b.w * 0.5) || near(a.x, b.x))
}

fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// `$OP_GUI_DIR`, or `gui/` in cargo's target folder, or `gui/` in the temp folder.
fn save(id: &str, picture: &Shot) -> std::io::Result<PathBuf> {
    let folder = match std::env::var_os("OP_GUI_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => {
            let exe = std::env::current_exe().unwrap_or_default();
            // Cargo marks its target folder with this file.
            let target = exe.ancestors().find(|dir| dir.join("CACHEDIR.TAG").is_file());
            target.map_or_else(std::env::temp_dir, PathBuf::from).join("gui")
        }
    };
    std::fs::create_dir_all(&folder)?;
    let safe = |c: char| if c.is_ascii_alphanumeric() || ".-_".contains(c) { c } else { '_' };
    let path = std::path::absolute(folder)?.join(format!("{}.png", id.chars().map(safe).collect::<String>()));
    std::fs::write(&path, crate::png::encode(&picture.pixels, picture.width, picture.height))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use openplugin_core::{Category, Frame, NotePorts, PluginInfo, Unit};

    use super::*;
    use crate::hit::{Area, Control, ControlKind, ControlSet};
    use crate::{SceneCanvas, theme::State};
    use goodlookindri::scene::Point;

    // The plugins: a good one, one with a wrong range, one that sends no levels.
    const GOOD: u8 = 0;
    const RANGE: u8 = 1;
    const SILENT: u8 = 2;

    const GAIN: ParamInfo = ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db);
    const MIX: ParamInfo = ParamInfo::new("mix", "Mix", 0.0, 100.0, 50.0, Unit::Percent);
    static PARAMS: [ParamInfo; 3] = [
        GAIN,
        MIX,
        ParamInfo::new("mode", "Mode", 0.0, 2.0, 0.0, Unit::Choice).with_choices(&["A", "B", "C"]),
    ];
    static WRONG: [ParamInfo; 3] = [
        GAIN,
        MIX,
        ParamInfo::new("mode", "Mode", 0.0, 1.0, 0.0, Unit::Choice).with_choices(&["A", "B", "C"]),
    ];
    static INFO: PluginInfo = PluginInfo::new("test.check.toy", "Toy", "Test", "1", Category::Utility, &PARAMS);
    static WRONG_INFO: PluginInfo =
        PluginInfo::new("test.check.wrong", "Toy", "Test", "1", Category::Utility, &WRONG);

    struct Toy<const KIND: u8> {
        values: [f32; 3],
        level: f32,
    }

    impl<const KIND: u8> Default for Toy<KIND> {
        fn default() -> Self {
            Self { values: [0.0, 50.0, 0.0], level: -100.0 }
        }
    }

    impl<const KIND: u8> Plugin for Toy<KIND> {
        fn info(&self) -> &'static PluginInfo {
            if KIND == RANGE { &WRONG_INFO } else { &INFO }
        }
        fn note_ports(&self) -> NotePorts {
            NotePorts { input: false, output: false }
        }
        fn prepare(&mut self, _: f32, _: usize, _: usize) {}
        fn reset(&mut self) {}
        fn param(&self, id: &str) -> Option<f32> {
            PARAMS.iter().position(|p| p.id == id).map(|i| self.values[i])
        }
        fn set_param(&mut self, id: &str, value: f32) -> bool {
            let Some(i) = PARAMS.iter().position(|p| p.id == id) else { return false };
            self.values[i] = value;
            true
        }
        fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
            let peak = io.iter().flat_map(|c| &c[..frames]).fold(0.0f32, |m, s| m.max(s.abs()));
            self.level = 20.0 * peak.max(1e-5).log10();
        }
        fn meters(&self) -> MeterFrame {
            let mut frame = MeterFrame::SILENT;
            if KIND != SILENT {
                frame.output_db = [self.level; 2];
            }
            frame
        }
    }

    // What is wrong with the editor.
    const NOTHING: u8 = 0;
    const NOTE: u8 = 1;
    const MISSING: u8 = 2;
    const DEAF: u8 = 3;
    const OVERLAP: u8 = 4;
    const OUTSIDE: u8 = 5;
    const SMALL: u8 = 6;
    const CUT: u8 = 7;
    const TWO_TEXTS: u8 = 8;
    const TINY_TEXT: u8 = 9;
    const PALE: u8 = 10;
    const STALE: u8 = 11;
    const HIDDEN: u8 = 12;
    const ENGRAVED: u8 = 13;
    const PRIVATE: u8 = 14;
    const LCD: u8 = 15;
    const PRESENT: u8 = 16;

    const SIZE: (f32, f32) = (320.0, 160.0);
    const METER: Rect = Rect { x: 296.0, y: 12.0, w: 12.0, h: 120.0 };

    /// Two knobs, a key bank and a meter, drawn by hand.
    struct Hand<const FAULT: u8> {
        canvas: SceneCanvas,
        controls: ControlSet,
        level: f32,
        damage: Vec<DamageRect>,
    }

    fn make<const FAULT: u8>(host: EditorHost) -> Option<Box<dyn Editor>> {
        let mix = match FAULT {
            OVERLAP => Area::rect(76.0, 40.0, 72.0, 92.0),
            OUTSIDE => Area::rect(256.0, 40.0, 72.0, 92.0),
            _ => Area::rect(96.0, 40.0, 72.0, 92.0),
        };
        let keys = if FAULT == SMALL { 20.0 } else { 24.0 };
        let mut controls = ControlSet::new(host)
            .with(Control::knob(Area::rect(16.0, 40.0, 72.0, 92.0), 0, &PARAMS[0]))
            .with(Control::key_bank(Area::rect(176.0, 12.0, 108.0, keys), 2, &PARAMS[2], false));
        match FAULT {
            MISSING => {}
            HIDDEN => record::hidden("mix"),
            _ => {
                controls.add(Control::knob(mix, 1, &PARAMS[1]));
            }
        }
        if FAULT == NOTE {
            for _ in 0..3 {
                record::note(Finding { kind: FindingKind::BadId, text: "no \"mxi\"".into(), at: None });
            }
        }
        let canvas = SceneCanvas::new(SIZE.0, SIZE.1);
        Some(Box::new(Hand::<FAULT> { canvas, controls, level: -100.0, damage: Vec::new() }))
    }

    impl<const FAULT: u8> Editor for Hand<FAULT> {
        fn size(&self) -> (u32, u32) {
            (SIZE.0 as u32, SIZE.1 as u32)
        }
        fn param_changed(&mut self, index: usize, plain: f32) {
            if FAULT != DEAF || index != 1 {
                self.controls.param_changed(index, plain);
            }
        }
        fn meters_changed(&mut self, frame: &MeterFrame) {
            self.level = frame.output_db[0];
            self.damage.push(DamageRect::new(METER.x, METER.y, METER.w, METER.h).expanded(2.0));
        }
        fn damage(&mut self) -> Option<Vec<DamageRect>> {
            for id in self.controls.take_changed() {
                let (x, y, w, h) = self.controls.get(id).expect("listed").area.bounds();
                let reach = if FAULT == STALE && id == 0 { h * 0.5 } else { h };
                self.damage.push(DamageRect::new(x, y, w, reach).expanded(12.0));
            }
            Some(self.damage.clone())
        }
        fn render(&mut self, scale: f32) -> Frame<'_> {
            let look = theme::Theme::dark();
            let damage = std::mem::take(&mut self.damage);
            let (controls, level) = (&self.controls, self.level);
            let layer = |dl: &mut crate::DrawList| {
                let mut s = Scene::new();
                look.background(&mut s, SIZE.0, SIZE.1);
                let at = Point::new(16.0, 20.0);
                match FAULT {
                    CUT => {
                        s.clip_round(Rect::new(16.0, 0.0, 40.0, 40.0), 0.0);
                        s.text(at, "Sidechain low cut", look.text, 11.0, false);
                        s.pop_clip();
                    }
                    TWO_TEXTS => {
                        s.text(at, "Make-up", look.text, 11.0, false);
                        s.text(Point::new(30.0, 20.0), "Release", look.text, 11.0, false);
                    }
                    TINY_TEXT => s.text(at, "ATTACK", look.text, 8.0, false),
                    PALE => s.text(at, "ATTACK", look.line, 11.0, false),
                    ENGRAVED => {
                        s.text(Point::new(at.x, at.y + 1.0), "ATTACK", look.text.with_alpha(0.16), 11.0, false);
                        s.text(at, "ATTACK", look.text, 11.0, false);
                    }
                    // Inter has U+E000, the default font has not.
                    PRIVATE => s.text(at, "Drive \u{E000}\u{E000}", look.text, 11.0, false),
                    LCD => {
                        s.font(text::register(text::bundled::DSEG7_CLASSIC_REGULAR).expect("a font"));
                        s.text(at, "12 +%", look.text, 11.0, false);
                        s.font(FontId::DEFAULT);
                    }
                    PRESENT => {
                        s.text(at, "+12 % − ∞ µs", look.text, 11.0, false);
                        s.clip_round(Rect::new(0.0, 0.0, 4.0, 4.0), 0.0);
                        s.text(at, "\u{E000}", look.text, 11.0, false);
                        s.pop_clip();
                    }
                    _ => {}
                }
                dl.append(s);
            };
            let paint = |dl: &mut crate::DrawList, repaint: &crate::Repaint| {
                let mut s = Scene::new();
                for c in controls.iter() {
                    let (x, y, w, h) = c.area.bounds();
                    if !repaint.touches(&DamageRect::new(x, y, w, h).expanded(12.0)) {
                        continue;
                    }
                    let state = State::of(c.hover(), c.pressed(), false);
                    if let ControlKind::KeyBank { .. } = c.kind {
                        let r = Rect::new(x, y, w, 24.0);
                        look.segments(&mut s, r, c.info.choices, c.selected_key(), state);
                    } else {
                        let value = c.info.format(c.value());
                        look.knob(&mut s, Rect::new(x, y, w, h), c.info.name, &value, c.normalized(), 0.0, state);
                    }
                }
                look.meter(&mut s, METER, level, level);
                dl.append(s);
            };
            self.canvas.frame_parts(scale, 0, layer, paint, Some(&damage))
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
        fn accessibility_nodes(&self) -> Vec<AccessNode> {
            self.controls.accessibility_nodes()
        }
    }

    /// The editor gives findings of this kind and of no other, and the first sentence is this one.
    fn only(kind: FindingKind, sentence: &str, report: GuiReport) {
        let kinds: Vec<FindingKind> = report.findings.iter().map(|f| f.kind).collect();
        assert!(!kinds.is_empty() && kinds.iter().all(|k| *k == kind), "wanted {kind:?}: {:#?}", report.findings);
        assert!(report.findings[0].text.starts_with(sentence), "{:#?}", report.findings);
    }

    #[test]
    fn a_good_editor_has_no_findings_and_a_picture() {
        let report = check_gui::<Toy<GOOD>>(make::<NOTHING>);
        assert!(report.findings.is_empty(), "{:#?}", report.findings);
        let path = report.png.expect("a picture");
        assert!(path.ends_with("gui/test.check.toy.png") && path.is_absolute(), "{}", path.display());
        assert!(path.is_file());
        assert_gui::<Toy<GOOD>>(make::<NOTHING>);
    }

    #[test]
    fn no_editor() {
        let report = check_gui::<Toy<GOOD>>(|_| None);
        assert!(report.png.is_none());
        only(FindingKind::NoEditor, "The editor function returned None. End it with Panel::new", report);
    }

    #[test]
    fn a_bad_id_is_told_once() {
        let report = check_gui::<Toy<GOOD>>(make::<NOTE>);
        assert_eq!(report.findings.len(), 1);
        only(FindingKind::BadId, "no \"mxi\"", report);
    }

    #[test]
    fn bad_choices() {
        let sentence = "Parameter \"mode\" has 3 names but its range is 0 to 1, so 1 name can never be chosen. \
                        Give it the range 0 to 2.";
        only(FindingKind::BadChoices, sentence, check_gui::<Toy<RANGE>>(make::<NOTHING>));
    }

    #[test]
    fn no_control_unless_it_was_left_out_on_purpose() {
        only(FindingKind::NoControl, "Parameter \"mix\" has no control.", check_gui::<Toy<GOOD>>(make::<MISSING>));
        let report = check_gui::<Toy<GOOD>>(make::<HIDDEN>);
        assert!(report.findings.is_empty(), "{:#?}", report.findings);
    }

    #[test]
    fn frozen() {
        let sentence = "Parameter \"mix\" changes nothing you can see: the picture is the same at ";
        only(FindingKind::Frozen, sentence, check_gui::<Toy<GOOD>>(make::<DEAF>));
    }

    #[test]
    fn dead_meter() {
        let sentence = "The output level shows nothing while audio plays. In process, call self.levels.input";
        only(FindingKind::DeadMeter, sentence, check_gui::<Toy<SILENT>>(make::<NOTHING>));
    }

    #[test]
    fn overlap_outside_and_small_target() {
        let sentence = "The controls for \"gain\" and \"mix\" overlap by 12 x 92 points at x 76, y 40.";
        only(FindingKind::Overlap, sentence, check_gui::<Toy<GOOD>>(make::<OVERLAP>));
        let sentence = "The control for \"mix\" reaches 8 points past the right edge of the 320 x 160 window.";
        only(FindingKind::Outside, sentence, check_gui::<Toy<GOOD>>(make::<OUTSIDE>));
        let sentence = "The control for \"mode\" is 108 x 20 points.";
        only(FindingKind::SmallTarget, sentence, check_gui::<Toy<GOOD>>(make::<SMALL>));
    }

    #[test]
    fn text_cut_and_text_overlap() {
        only(FindingKind::TextCut, "\"Sidechain low cut\" is cut off: it needs ", check_gui::<Toy<GOOD>>(make::<CUT>));
        let sentence = "The texts \"Make-up\" and \"Release\" overlap at x 30, y 16.";
        only(FindingKind::TextOverlap, sentence, check_gui::<Toy<GOOD>>(make::<TWO_TEXTS>));
    }

    #[test]
    fn small_and_pale_text_but_not_an_engraved_copy() {
        only(FindingKind::TextSmall, "\"ATTACK\" is written at 8 points.", check_gui::<Toy<GOOD>>(make::<TINY_TEXT>));
        only(FindingKind::LowContrast, "\"ATTACK\" is hard to read: contrast 1.", check_gui::<Toy<GOOD>>(make::<PALE>));
        let report = check_gui::<Toy<GOOD>>(make::<ENGRAVED>);
        assert!(report.findings.is_empty(), "{:#?}", report.findings);
    }

    #[test]
    fn a_character_that_the_font_does_not_have() {
        let one = check_gui::<Toy<GOOD>>(make::<PRIVATE>);
        assert_eq!(one.findings.len(), 1, "{:#?}", one.findings);
        only(FindingKind::NoGlyph, "\"Drive \u{E000}\u{E000}\" has a character that its font does not have: \u{E000} (U+E000).", one);
        let sentence = "\"12 +%\" has characters that its font does not have: + (U+002B), % (U+0025).";
        only(FindingKind::NoGlyph, sentence, check_gui::<Toy<GOOD>>(make::<LCD>));
        let report = check_gui::<Toy<GOOD>>(make::<PRESENT>);
        assert!(report.findings.is_empty(), "{:#?}", report.findings);
    }

    #[test]
    fn stale_pixels() {
        only(FindingKind::StalePixels, "After a click on \"gain\", ", check_gui::<Toy<GOOD>>(make::<STALE>));
    }

    #[test]
    fn the_message_counts_and_numbers_the_problems() {
        let finding = |text: &str| Finding { kind: FindingKind::BadId, text: text.into(), at: None };
        let mut report = GuiReport { findings: vec![finding("One.")], png: Some("/t/gui/a.png".into()) };
        assert_eq!(message("a", &report), "GUI of a: 1 problem\npicture: /t/gui/a.png\n 1. One.\n");
        report.findings.push(finding("Two."));
        assert!(message("a", &report).starts_with("GUI of a: 2 problems\n"));
        assert_eq!((thousands(6021), thousands(21), thousands(1_234_567)), ("6,021".into(), "21".into(), "1,234,567".into()));
    }
}
