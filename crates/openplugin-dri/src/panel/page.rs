//! Where everything on the page stands: what goes into which card, and the size of the page.
//! All in points at the design size.

use std::ops::Range;

use goodlookindri::scene::Rect;
use goodlookindri::theme::{BODY, KNOB_L, KNOB_M, KNOB_S, LABEL, ROW, TITLE, VALUE};
use goodlookindri_shell::text;
use openplugin_core::{ParamFlags, ParamInfo, Unit};

use super::{GraphKind, MeterKind, Panel};
use crate::check::{Finding, FindingKind};
use crate::record;

/// Around the page.
const MARGIN: f32 = 12.0;
/// Between two cards, and between controls that are not knobs.
const GAP: f32 = 8.0;
/// Inside a card, at the left, right and bottom.
const PAD: f32 = 12.0;
/// Inside a card, above its controls: the title.
const STRIP: f32 = 28.0;
/// The bar with the plugin's name.
const BAR: f32 = 52.0;
/// The space from the page's edge to a title.
const INDENT: f32 = MARGIN + PAD;
const METER_W: f32 = 72.0;
/// A page with a meter is at least this high under its bar: a scale needs the room.
const METER_H: f32 = 220.0;
const TRANSFER_MIN: f32 = 200.0;
/// The widest cell of a knob, and of a row of segments.
const KNOB_MAX: f32 = 144.0;
const CHOICE_MAX: f32 = 288.0;
/// The space above a control for its name.
const NAME: f32 = 16.0;

/// The control that a parameter gets.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Kind {
    /// `from` is where the ring starts, 0 to 1.
    Knob {
        from: f32,
    },
    Switch,
    Button,
    /// The names of the keys.
    Segments(Vec<String>),
    /// `arrows` for a choice; a value that cannot be moved has none.
    Field {
        arrows: bool,
    },
}

/// One control: its parameter, its look and its place.
#[derive(Clone, Debug)]
pub(super) struct Cell {
    /// Index in the table. `None` for an id that the plugin does not have: `label` says so.
    pub param: Option<usize>,
    pub kind: Kind,
    /// The name, cut to the room it has.
    pub label: String,
    pub rect: Rect,
}

impl Cell {
    fn knob_like(&self) -> bool {
        self.param.is_some() && matches!(self.kind, Kind::Knob { .. })
    }

    /// The control without the name above it. The rest of the cell for a control without one.
    pub fn body(&self) -> Rect {
        match self.kind {
            Kind::Segments(_) | Kind::Field { .. } => Rect::new(
                self.rect.x,
                self.rect.y + NAME,
                self.rect.w,
                self.rect.h - NAME,
            ),
            _ => self.rect,
        }
    }
}

fn up4(x: f32) -> f32 {
    (x / 4.0).ceil() * 4.0
}

/// `name` in at most `room` points. A name that had to be cut is reported.
fn fit(name: &str, size: f32, room: f32) -> String {
    let needs = text::width(name, size);
    if needs <= room {
        return name.to_string();
    }
    record::note(Finding {
        kind: FindingKind::TextCut,
        text: format!(
            "\"{name}\" is cut off: it needs {:.0} points and has {room:.0}. Use a shorter name, or give it more room.",
            needs.ceil()
        ),
        at: None,
    });
    text::ellipsize(name, size, room)
}

fn widest(texts: impl IntoIterator<Item = String>, size: f32) -> f32 {
    texts
        .into_iter()
        .map(|t| text::width(&t, size))
        .fold(0.0, f32::max)
}

/// Value texts over the whole range, the default included.
fn samples(info: &ParamInfo) -> Vec<String> {
    (0..=8)
        .map(|i| info.from_normalized(i as f32 / 8.0))
        .chain([info.default])
        .map(|v| info.format(v))
        .collect()
}

fn is_bypass(info: &ParamInfo) -> bool {
    info.unit == Unit::Toggle
        && info.flags.contains(ParamFlags::BYPASS)
        && !info.flags.contains(ParamFlags::READ_ONLY)
        && !info.flags.contains(ParamFlags::MOMENTARY)
}

/// The control for a parameter, at 0, 0. `knob` is the cell a knob gets here.
fn cell(info: &ParamInfo, param: usize, knob: (f32, f32)) -> Cell {
    let made = |kind, label, w: f32, h| Cell {
        param: Some(param),
        kind,
        label,
        rect: Rect::new(0.0, 0.0, w, h),
    };
    let above = |kind, w: f32| {
        let label = fit(info.name, LABEL, CHOICE_MAX);
        let w = up4(w.max(text::width(&label, LABEL)));
        made(kind, label, w, NAME + ROW)
    };
    if info.flags.contains(ParamFlags::READ_ONLY) {
        let w = widest(samples(info), BODY) + 16.0;
        return above(Kind::Field { arrows: false }, w.clamp(96.0, CHOICE_MAX));
    }
    if info.flags.contains(ParamFlags::MOMENTARY) {
        let label = fit(info.name, BODY, KNOB_MAX);
        let w = up4(text::width(&label, BODY) + 24.0).max(56.0);
        return made(Kind::Button, label, w, ROW);
    }
    if info.unit == Unit::Toggle {
        let label = fit(info.name, BODY, KNOB_MAX);
        let w = up4(32.0 + 8.0 + text::width(&label, BODY));
        return made(Kind::Switch, label, w, ROW);
    }
    if info.unit == Unit::Choice {
        let keys = (info.max - info.min).round().max(0.0) as usize + 1;
        // More keys than this never fit in a row.
        let names: Vec<String> = (0..keys.min(64))
            .map(|i| info.format(info.min + i as f32))
            .collect();
        let name = widest(names.iter().cloned(), BODY);
        let row = up4(keys as f32 * (name + 16.0));
        return if row <= CHOICE_MAX {
            above(Kind::Segments(names), row)
        } else {
            above(
                Kind::Field { arrows: true },
                (name + 36.0).clamp(96.0, CHOICE_MAX),
            )
        };
    }
    knob_cell(info, param, knob, KNOB_MAX)
}

fn knob_cell(info: &ParamInfo, param: usize, (w, h): (f32, f32), most: f32) -> Cell {
    let size = if h >= KNOB_L.1 { VALUE } else { BODY };
    let label = fit(info.name, LABEL, most - 8.0);
    let text = text::width(&label, LABEL).max(widest(samples(info), size));
    let from = if info.min < 0.0 && info.max > 0.0 {
        info.to_normalized(0.0)
    } else {
        0.0
    };
    Cell {
        param: Some(param),
        kind: Kind::Knob { from },
        label,
        rect: Rect::new(0.0, 0.0, up4(text + 8.0).clamp(w, most.max(w)), h),
    }
}

/// A place on the page for an id that the plugin does not have.
fn missing(id: &str) -> Cell {
    let label = text::ellipsize(&format!("no parameter \"{id}\""), LABEL, CHOICE_MAX - 16.0);
    Cell {
        param: None,
        kind: Kind::Switch,
        rect: Rect::new(0.0, 0.0, up4(text::width(&label, LABEL) + 16.0), ROW),
        label,
    }
}

/// What the author asked for, with every id looked up and every parameter in one place.
pub(super) struct Content {
    name: &'static str,
    params: &'static [ParamInfo],
    /// Switches in the bar with the plugin's name.
    bar: Vec<usize>,
    /// `Err` holds an id that the plugin does not have.
    sections: Vec<(String, Vec<Result<usize, String>>)>,
    left: Vec<Option<usize>>,
    right: Vec<Option<usize>>,
    /// True for a transfer curve.
    graphs: Vec<bool>,
}

/// Says to the log and to the checker that nothing has this id.
pub(super) fn unknown(who: &str, id: &str, params: &[ParamInfo]) -> Finding {
    let ids: Vec<&str> = params.iter().map(|p| p.id).collect();
    Finding {
        kind: FindingKind::BadId,
        text: format!(
            "{who} \"{id}\", but the plugin has no such parameter. Its ids are: {}.",
            ids.join(", ")
        ),
        at: None,
    }
}

impl Content {
    pub fn of(panel: &Panel) -> Self {
        let params = panel.info.params;
        // Each parameter that has a place, and where that is.
        let mut used: Vec<(usize, String)> = Vec::new();
        let find = |id: &str, who: &str| {
            let at = params.iter().position(|p| p.id == id);
            if at.is_none() {
                let finding = unknown(who, id, params);
                log::warn!("{}", finding.text);
                record::note(finding);
            }
            at
        };
        let mut place = |at: usize, place: String| {
            if let Some((_, first)) = used.iter().find(|(i, _)| *i == at) {
                let id = params[at].id;
                let text = format!("\"{id}\" is used twice: {first} and {place}. Remove one.");
                log::warn!("{text}");
                record::note(Finding {
                    kind: FindingKind::BadId,
                    text,
                    at: None,
                });
                return false;
            }
            used.push((at, place));
            true
        };

        let hidden: Vec<usize> = panel
            .hidden
            .iter()
            .filter_map(|id| find(id, "Panel::hide names"))
            .collect();
        for &i in &hidden {
            record::hidden(params[i].id);
        }
        let mut bar = Vec::new();
        let mut sections = Vec::new();
        for (title, ids) in &panel.sections {
            let mut cells = Vec::new();
            for id in ids {
                match find(id, &format!("Section \"{title}\" names")) {
                    None => cells.push(Err(id.clone())),
                    Some(i) if hidden.contains(&i) => {}
                    Some(i) => {
                        if place(i, format!("in section \"{title}\"")) {
                            if is_bypass(&params[i]) {
                                bar.push(i);
                            } else {
                                cells.push(Ok(i));
                            }
                        }
                    }
                }
            }
            sections.push((title.clone(), cells));
        }
        let mut trims = |meters: &[super::Meter]| -> Vec<Option<usize>> {
            meters
                .iter()
                .map(|m| {
                    let title = m.kind.title();
                    let id = m.trim.as_deref()?;
                    let i = find(id, &format!("The {title} meter names"))?;
                    let free = !hidden.contains(&i) && place(i, format!("under the {title} meter"));
                    free.then_some(i)
                })
                .collect()
        };
        let (left, right) = (trims(&panel.left), trims(&panel.right));

        // What nobody named. It is never lost.
        let named = !panel.sections.is_empty();
        let mut loose: Vec<(String, Vec<Result<usize, String>>)> = Vec::new();
        for (i, p) in params.iter().enumerate() {
            let out = hidden.contains(&i) || p.flags.contains(ParamFlags::HIDDEN);
            if out || used.iter().any(|(u, _)| *u == i) {
                continue;
            }
            if is_bypass(p) {
                bar.push(i);
                continue;
            }
            let group = p.host_group().split('/').next().unwrap_or("");
            let title = match (named, group) {
                (true, _) => "More",
                (_, "") => "Controls",
                (_, group) => group,
            };
            match loose.iter_mut().find(|(t, _)| t == title) {
                Some((_, cells)) => cells.push(Ok(i)),
                None if title == "Controls" => loose.insert(0, (title.into(), vec![Ok(i)])),
                None => loose.push((title.into(), vec![Ok(i)])),
            }
        }
        sections.append(&mut loose);
        sections.retain(|(_, cells)| !cells.is_empty());
        Self {
            name: panel.info.name,
            params,
            bar,
            sections,
            left,
            right,
            graphs: panel
                .graphs
                .iter()
                .map(|g| matches!(g.kind, GraphKind::Transfer))
                .collect(),
        }
    }
}

impl MeterKind {
    pub fn title(&self) -> &'static str {
        match self {
            MeterKind::Input => "IN",
            MeterKind::Output => "OUT",
            MeterKind::Reduction => "GR",
        }
    }
}

/// The cells of one card in rows of `cols.len()`.
struct Grid {
    cols: Vec<f32>,
    /// Before each column but the first.
    gaps: Vec<f32>,
    rows: Vec<f32>,
    /// The size of the card around it.
    w: f32,
    h: f32,
}

impl Grid {
    fn new(title: &str, cells: &[Cell], rows: usize) -> Self {
        let n = cells.len().div_ceil(rows.max(1)).max(1);
        let fold = |cells: &mut dyn Iterator<Item = f32>| cells.fold(0.0, f32::max);
        let cols: Vec<f32> = (0..n)
            .map(|c| fold(&mut cells.iter().skip(c).step_by(n).map(|x| x.rect.w)))
            .collect();
        let knobs = cells.iter().all(Cell::knob_like);
        let gaps: Vec<f32> = (1..n)
            .map(|i| {
                let pair = cells[i - 1].knob_like() && cells[i].knob_like();
                if knobs || (n == cells.len() && pair) {
                    0.0
                } else {
                    GAP
                }
            })
            .collect();
        let rows: Vec<f32> = cells
            .chunks(n)
            .map(|row| fold(&mut row.iter().map(|x| x.rect.h)))
            .collect();
        let inner = cols.iter().sum::<f32>() + gaps.iter().sum::<f32>();
        Self {
            w: inner.max(up4(text::width(title, LABEL))) + 2.0 * PAD,
            h: STRIP + rows.iter().sum::<f32>() + GAP * (rows.len() - 1) as f32 + PAD,
            cols,
            gaps,
            rows,
        }
    }

    /// One row if it fits, else the fewest rows that do. `None` when a single column is too wide.
    fn fit(title: &str, cells: &[Cell], width: f32) -> Option<Self> {
        (1..=cells.len())
            .map(|rows| Self::new(title, cells, rows))
            .find(|grid| grid.w <= width)
    }

    /// Puts the cells into the card `r`: columns share the extra width, a control stands in the
    /// middle of its place, a short last row in the middle of the card.
    fn place(&self, r: Rect, cells: &mut [Cell]) {
        let n = self.cols.len();
        let inner = r.w - 2.0 * PAD;
        let natural = self.cols.iter().sum::<f32>() + self.gaps.iter().sum::<f32>();
        let grow = ((inner - natural) / n as f32).max(0.0).floor();
        let high = self.rows.iter().sum::<f32>() + GAP * (self.rows.len() - 1) as f32;
        let mut y = r.y + STRIP + ((r.h - STRIP - PAD - high) * 0.5).max(0.0).floor();
        for (row, &h) in cells.chunks_mut(n).zip(&self.rows) {
            let k = row.len();
            let w = self.cols[..k].iter().sum::<f32>()
                + self.gaps[..k - 1].iter().sum::<f32>()
                + grow * k as f32;
            let mut x = r.x + PAD + (inner - w) * 0.5;
            for (i, cell) in row.iter_mut().enumerate() {
                let col = self.cols[i] + grow;
                cell.rect.x = (x + (col - cell.rect.w) * 0.5).round();
                cell.rect.y = (y + (h - cell.rect.h) * 0.5).round();
                x += col + self.gaps.get(i).copied().unwrap_or(0.0);
            }
            y += h + GAP;
        }
    }
}

/// Cards of these widths in rows no wider than `width`: as few rows as possible, and the widest of
/// them as narrow as it can be.
fn flow(widths: &[f32], width: f32) -> Vec<Range<usize>> {
    // From the back, so that the first card gets the most room.
    let fill = |limit: f32| {
        let mut rows = Vec::new();
        let mut end = widths.len();
        while end > 0 {
            let mut start = end - 1;
            let mut w = widths[start];
            while start > 0 && w + GAP + widths[start - 1] <= limit {
                start -= 1;
                w += GAP + widths[start];
            }
            rows.push(start..end);
            end = start;
        }
        rows.reverse();
        rows
    };
    let rows = fill(width).len();
    let (mut low, mut high) = (0.0, width);
    for _ in 0..20 {
        let mid = (low + high) * 0.5;
        if fill(mid).len() == rows {
            high = mid;
        } else {
            low = mid;
        }
    }
    fill(high)
}

/// The finished page.
pub(super) struct Page {
    pub w: f32,
    pub h: f32,
    pub name: String,
    /// Titled cards.
    pub cards: Vec<(Rect, String)>,
    /// The cards of the meters, left ones first.
    pub meters: Vec<Rect>,
    /// Whether that meter has a knob under it.
    pub trims: Vec<bool>,
    /// The cards of the graphs.
    pub graphs: Vec<Rect>,
    /// The controls, in reading order.
    pub cells: Vec<Cell>,
    /// Ids that the plugin does not have.
    pub missing: Vec<Cell>,
}

/// One try at a centre width.
struct Try {
    score: f32,
    width: f32,
    /// Height of the centre column.
    high: f32,
    /// The first section beside a square graph with this side.
    lead: Option<(Grid, f32)>,
    /// Height of the graphs above the sections, 0 without.
    strip: f32,
    grids: Vec<Grid>,
    rows: Vec<Range<usize>>,
}

type Section = (String, Vec<Cell>);

impl Try {
    /// `None` when the content does not fit `width`. `beside` puts the graph left of the first
    /// section, whose cells then stand in that many rows.
    fn new(
        content: &Content,
        sections: &[Section],
        width: f32,
        beside: Option<usize>,
        bar: f32,
    ) -> Option<Self> {
        let meters = content.left.len() + content.right.len();
        let page = 2.0 * MARGIN + (METER_W + GAP) * meters as f32 + width;
        let least = if meters > 0 { METER_H } else { 0.0 };
        if page < bar && width < 1040.0 {
            return None;
        }
        let lead = match beside {
            None => None,
            Some(rows) => {
                let (title, cells) = &sections[0];
                let grid = Grid::new(title, cells, rows);
                let alone = if sections.len() == 1 { least } else { 0.0 };
                let side = grid.h.max(TRANSFER_MIN).max(alone);
                if grid.w + side + GAP > width {
                    return None;
                }
                Some((grid, side))
            }
        };
        let rest = &sections[usize::from(lead.is_some())..];
        let grids: Vec<Grid> = rest
            .iter()
            .map(|(title, cells)| Grid::fit(title, cells, width))
            .collect::<Option<_>>()?;
        let rows = flow(&grids.iter().map(|g| g.w).collect::<Vec<_>>(), width);
        let mut strip = 0.0;
        if lead.is_none() && !content.graphs.is_empty() {
            strip = (0.42 * width).round().clamp(160.0, 320.0);
            if rows.is_empty() {
                strip = strip.max(least);
            }
        }
        let mut high = 0.0;
        let top = lead.as_ref().map_or(strip, |l| l.1);
        for h in std::iter::once(top).chain(rows.iter().map(|r| row_height(&grids, r))) {
            if h > 0.0 {
                high += h + GAP;
            }
        }
        let high = (high - GAP).max(least);
        let shape = page / (BAR + high + MARGIN);
        Some(Self {
            score: (shape / 1.5).ln().abs(),
            width,
            high,
            lead,
            strip,
            grids,
            rows,
        })
    }
}

fn row_height(grids: &[Grid], row: &Range<usize>) -> f32 {
    grids[row.clone()].iter().map(|g| g.h).fold(0.0, f32::max)
}

/// Whether section `i` gets large knobs: only the one that leads the page.
fn leads(sections: &[(String, Vec<Result<usize, String>>)], params: &[ParamInfo]) -> bool {
    let knobs = |cells: &[Result<usize, String>]| {
        cells
            .iter()
            .flatten()
            .filter(|&&i| cell(&params[i], i, KNOB_M).knob_like())
            .count()
    };
    let Some(((_, first), rest)) = sections.split_first() else {
        return false;
    };
    let first = knobs(first);
    first <= 8 && rest.iter().all(|(_, cells)| first >= 2 * knobs(cells))
}

impl Page {
    pub fn new(content: &Content) -> Self {
        let params = content.params;
        let lead = leads(&content.sections, params);
        let sections: Vec<Section> = content
            .sections
            .iter()
            .enumerate()
            .map(|(i, (title, cells))| {
                let knob = if lead && i == 0 { KNOB_L } else { KNOB_M };
                let title = fit(&title.to_uppercase(), LABEL, CHOICE_MAX);
                let cells = cells.iter().map(|c| match c {
                    Ok(i) => cell(&params[*i], *i, knob),
                    Err(id) => missing(id),
                });
                (title, cells.collect())
            })
            .collect();

        let mut switches: Vec<Cell> = content
            .bar
            .iter()
            .map(|&i| cell(&params[i], i, KNOB_M))
            .collect();
        let bar = 2.0 * INDENT
            + text::width(content.name, TITLE)
            + switches.iter().map(|c| c.rect.w + 2.0 * GAP).sum::<f32>();

        // The shape nearest to 3:2; of two equal ones the narrower.
        let best = |beside: Option<usize>| {
            (7..=26)
                .filter_map(|i| Try::new(content, &sections, i as f32 * 40.0, beside, bar))
                .reduce(|a, b| if b.score < a.score - 1e-6 { b } else { a })
        };
        let square = content.graphs == [true] && !sections.is_empty();
        let tries = square.then(|| {
            let rows = if sections[0].1.len() <= 4 { 1 } else { 2 };
            (rows..rows + 3).find_map(|rows| best(Some(rows)))
        });
        let t = tries
            .flatten()
            .or_else(|| best(None))
            .expect("every cell fits the widest centre");

        let left = MARGIN + (METER_W + GAP) * content.left.len() as f32;
        let meters = content.left.len() + content.right.len();
        let w = 2.0 * MARGIN + (METER_W + GAP) * meters as f32 + t.width;
        let mut page = Self {
            w,
            h: BAR + t.high + MARGIN,
            name: String::new(),
            cards: Vec::new(),
            meters: Vec::new(),
            trims: Vec::new(),
            graphs: Vec::new(),
            cells: Vec::new(),
            missing: Vec::new(),
        };

        let mut x = w - INDENT;
        for cell in &mut switches {
            x -= cell.rect.w;
            cell.rect.x = x;
            cell.rect.y = BAR * 0.5 - ROW * 0.5;
            x -= 2.0 * GAP;
        }
        page.name = fit(content.name, TITLE, (x - INDENT).max(0.0));
        page.cells.append(&mut switches);

        page.rail(MARGIN, t.high, params, &content.left);
        page.centre(left, &t, sections, &content.graphs);
        page.rail(left + t.width + GAP, t.high, params, &content.right);
        page
    }

    /// Meter cards side by side from `x`.
    fn rail(&mut self, x: f32, high: f32, params: &[ParamInfo], trims: &[Option<usize>]) {
        for (i, trim) in trims.iter().enumerate() {
            let card = Rect::new(x + i as f32 * (METER_W + GAP), BAR, METER_W, high);
            self.meters.push(card);
            self.trims.push(trim.is_some());
            if let Some(i) = *trim {
                let mut cell = knob_cell(&params[i], i, KNOB_S, METER_W);
                cell.rect.w = KNOB_S.0;
                cell.rect.x = card.x + (METER_W - KNOB_S.0) * 0.5;
                cell.rect.y = card.bottom() - PAD - KNOB_S.1;
                self.cells.push(cell);
            }
        }
    }

    /// Graphs and sections.
    fn centre(&mut self, x: f32, t: &Try, sections: Vec<Section>, graphs: &[bool]) {
        let mut y = BAR;
        let mut sections = sections.into_iter();
        if let Some((grid, side)) = &t.lead {
            self.graphs.push(Rect::new(x, y, *side, *side));
            let r = Rect::new(x + side + GAP, y, t.width - side - GAP, *side);
            if let Some(section) = sections.next() {
                self.card(r, grid, section);
            }
            y += side + GAP;
        } else if t.strip > 0.0 {
            let high = if t.rows.is_empty() { t.high } else { t.strip };
            // A transfer curve keeps its square when another graph can take the rest.
            let squares = graphs.iter().filter(|g| **g).count();
            let others = graphs.len() - squares;
            let room = t.width - GAP * (graphs.len() - 1) as f32;
            let shared = squares > 0 && others > 0 && squares as f32 * high < room * 0.7;
            let mut at = x;
            for &square in graphs {
                let w = match (shared, square) {
                    (true, true) => high,
                    (true, false) => (room - squares as f32 * high) / others as f32,
                    (false, _) => room / graphs.len() as f32,
                };
                self.graphs.push(Rect::new(at, y, w.floor(), high));
                at += w.floor() + GAP;
            }
            y += high + GAP;
        }
        let natural: f32 = t.rows.iter().map(|r| row_height(&t.grids, r) + GAP).sum();
        // What a page with a meter is higher than its sections need.
        let spare = (BAR + t.high - y - natural + GAP).max(0.0);
        for (i, row) in t.rows.iter().enumerate() {
            let last = i + 1 == t.rows.len();
            let h = row_height(&t.grids, row) + (spare / t.rows.len() as f32).floor();
            let h = if last { BAR + t.high - y } else { h };
            let grids = &t.grids[row.clone()];
            let columns: usize = grids.iter().map(|g| g.cols.len()).sum();
            let natural = grids.iter().map(|g| g.w).sum::<f32>() + GAP * (grids.len() - 1) as f32;
            let grow = ((t.width - natural) / columns as f32).max(0.0);
            let mut at = x;
            for (k, grid) in grids.iter().enumerate() {
                let mut w = (grid.w + grow * grid.cols.len() as f32).round();
                if k + 1 == grids.len() {
                    w = x + t.width - at;
                }
                if let Some(section) = sections.next() {
                    self.card(Rect::new(at, y, w, h), grid, section);
                }
                at += w + GAP;
            }
            y += h + GAP;
        }
    }

    fn card(&mut self, r: Rect, grid: &Grid, (title, mut cells): Section) {
        grid.place(r, &mut cells);
        self.cards.push((r, title));
        for cell in cells {
            if cell.param.is_some() {
                self.cells.push(cell);
            } else {
                self.missing.push(cell);
            }
        }
    }
}
