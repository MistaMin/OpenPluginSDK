//! The page and its editor, without a window.

use std::cell::RefCell;
use std::rc::Rc;

use goodlookindri::scene::Rect;
use openplugin_core::editor::{DamageRect, Gesture, Key, Modifiers};
use openplugin_core::{
    Category, Editor, EditorHost, MeterFrame, ParamFlags, ParamInfo, PluginInfo, Taper, Unit,
};

use super::editor::PanelEditor;
use super::page::{Content, Kind, Page};
use super::*;
use crate::check::FindingKind;
use crate::record;

/// `count` parameters of every kind, and the page's editor for them.
fn table(count: usize) -> &'static PluginInfo {
    let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    let params: Vec<ParamInfo> = (0..count)
        .map(|i| {
            let id = leak(format!("p{i}"));
            let long = &[
                "Soft",
                "Medium long",
                "Hard",
                "Vintage",
                "Modern",
                "Broken",
                "Off",
            ];
            let p = match i % 8 {
                0 => ParamInfo::new(id, "Drive", 0.0, 100.0, 30.0, Unit::Percent),
                1 => ParamInfo::new(id, "Gain", -24.0, 24.0, 0.0, Unit::Db),
                2 => ParamInfo::new(id, "Cutoff frequency", 20.0, 20_000.0, 900.0, Unit::Hz)
                    .with_taper(Taper::Log),
                3 => ParamInfo::new(id, "Air", 0.0, 1.0, 0.0, Unit::Toggle),
                4 => ParamInfo::new(id, "Slope", 0.0, 2.0, 1.0, Unit::Choice)
                    .with_choices(&["12", "24", "48"]),
                5 => ParamInfo::new(id, "Style", 0.0, 6.0, 1.0, Unit::Choice).with_choices(long),
                6 => ParamInfo::new(id, "Reset", 0.0, 1.0, 0.0, Unit::Toggle)
                    .with_flags(ParamFlags::MOMENTARY),
                _ => ParamInfo::new(id, "Tempo", 20.0, 300.0, 120.0, Unit::None)
                    .with_flags(ParamFlags::READ_ONLY),
            };
            if i % 3 == 0 {
                p
            } else {
                p.with_group(["Filter", "Filter/Env", "Tone", "Out"][i % 4])
            }
        })
        .collect();
    let params: &'static [ParamInfo] = Box::leak(params.into_boxed_slice());
    Box::leak(Box::new(PluginInfo::new(
        "com.example.table",
        "Table",
        "Example",
        "1.0.0",
        Category::Other,
        params,
    )))
}

fn laid_out(panel: &Panel) -> Page {
    Page::new(&Content::of(panel))
}

fn share(a: Rect, b: Rect) -> bool {
    a.x < b.right() - 0.01
        && b.x < a.right() - 0.01
        && a.y < b.bottom() - 0.01
        && b.y < a.bottom() - 0.01
}

fn full(panel: Panel) -> Panel {
    panel
        .left([Meter::input().trim("p1")])
        .right([Meter::reduction(), Meter::output()])
        .graph(Graph::transfer(|_, x| x))
}

#[test]
fn no_two_cells_meet_and_every_parameter_has_one() {
    for count in [1, 4, 12, 40, 120] {
        for dressed in [false, true] {
            let info = table(count);
            let mut panel = Panel::new(info);
            if dressed && count > 1 {
                panel = full(panel);
            }
            let page = laid_out(&panel);
            let mut seen: Vec<usize> = page.cells.iter().filter_map(|c| c.param).collect();
            seen.sort_unstable();
            assert_eq!(seen, (0..count).collect::<Vec<_>>(), "{count}");
            let whole = Rect::new(0.0, 0.0, page.w, page.h);
            let blocks = page.graphs.iter().chain(&page.meters);
            let cards: Vec<Rect> = page
                .cards
                .iter()
                .map(|c| c.0)
                .chain(blocks.copied())
                .collect();
            for (i, a) in cards.iter().enumerate() {
                assert!(a.right() <= whole.w - 12.0 + 0.01 && a.bottom() <= whole.h - 12.0 + 0.01);
                assert!(
                    cards[i + 1..].iter().all(|b| !share(*a, *b)),
                    "{count}: {a:?}"
                );
            }
            for (i, a) in page.cells.iter().enumerate() {
                let inside = cards.iter().any(|c| {
                    a.rect.x >= c.x
                        && a.rect.right() <= c.right()
                        && a.rect.y >= c.y
                        && a.rect.bottom() <= c.bottom()
                });
                assert!(inside, "{count}: {a:?}");
                for b in &page.cells[i + 1..] {
                    assert!(!share(a.rect, b.rect), "{count}: {a:?} {b:?}");
                }
            }
        }
    }
}

#[test]
fn the_pages_of_the_design() {
    let size = |panel: &Panel| {
        let page = laid_out(panel);
        (page.w, page.h)
    };
    static GAIN: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db)];
    static INFO: PluginInfo = PluginInfo::new(
        "com.example.gain",
        "Gain",
        "Example",
        "1.0.0",
        Category::Utility,
        &GAIN,
    );
    let gain = Panel::new(&INFO)
        .left([Meter::input()])
        .right([Meter::output()]);
    assert_eq!(size(&gain), (464.0, 284.0));
    let page = laid_out(&gain);
    assert_eq!(
        page.cells[0].rect.h, 120.0,
        "the only section has large knobs"
    );
    assert_eq!(page.cells[0].kind, Kind::Knob { from: 0.5 });
}

static KINDS: [ParamInfo; 9] = [
    ParamInfo::new("tempo", "Tempo", 20.0, 300.0, 120.0, Unit::None)
        .with_flags(ParamFlags::READ_ONLY),
    ParamInfo::new("tap", "Tap", 0.0, 1.0, 0.0, Unit::Toggle).with_flags(ParamFlags::MOMENTARY),
    ParamInfo::new("bypass", "Bypass", 0.0, 1.0, 0.0, Unit::Toggle).with_flags(ParamFlags::BYPASS),
    ParamInfo::new("air", "Air", 0.0, 1.0, 0.0, Unit::Toggle),
    ParamInfo::new("mode", "Mode", 0.0, 1.0, 0.0, Unit::Choice).with_choices(&["Peak", "RMS"]),
    ParamInfo::new("style", "Style", 0.0, 5.0, 0.0, Unit::Choice).with_choices(&[
        "Transparent",
        "Vintage tube",
        "Bucket brigade",
        "Reverse tape",
        "Diffusion",
        "Broken radio",
    ]),
    ParamInfo::new("pan", "Pan", -100.0, 100.0, 0.0, Unit::Percent),
    ParamInfo::new("level", "Level", -60.0, 12.0, 0.0, Unit::Db),
    ParamInfo::new("threshold", "Threshold", -60.0, 0.0, -18.0, Unit::Db),
];
static KINDS_INFO: PluginInfo = PluginInfo::new(
    "com.example.kinds",
    "Kinds",
    "Example",
    "1.0.0",
    Category::Other,
    &KINDS,
);

#[test]
fn each_parameter_gets_the_control_that_fits_it() {
    let page = laid_out(&Panel::new(&KINDS_INFO));
    let kind = |id: &str| {
        let i = KINDS.iter().position(|p| p.id == id);
        let cell = page.cells.iter().find(|c| c.param == i);
        cell.expect("every parameter has a cell").kind.clone()
    };
    assert_eq!(kind("tempo"), Kind::Field { arrows: false });
    assert_eq!(kind("tap"), Kind::Button);
    assert_eq!(kind("bypass"), Kind::Switch);
    assert_eq!(kind("air"), Kind::Switch);
    assert_eq!(
        kind("mode"),
        Kind::Segments(vec!["Peak".into(), "RMS".into()])
    );
    assert_eq!(kind("style"), Kind::Field { arrows: true });
    assert_eq!(kind("pan"), Kind::Knob { from: 0.5 });
    assert_eq!(kind("level"), Kind::Knob { from: 60.0 / 72.0 });
    assert_eq!(kind("threshold"), Kind::Knob { from: 0.0 });
    // The bypass stands in the bar with the plugin's name, not in a card.
    let bypass = page.cells.iter().find(|c| c.param == Some(2));
    assert!(bypass.is_some_and(|c| c.rect.bottom() < 52.0 && c.rect.right() == page.w - 24.0));
}

#[test]
fn wrong_and_double_ids_are_told_and_nothing_is_lost() {
    record::start();
    let panel = Panel::new(&KINDS_INFO)
        .left([Meter::input().trim("pan")])
        .section("Main", &["treshold", "level", "pan", "level"])
        .hide("style");
    let page = laid_out(&panel);
    let tape = record::stop();
    let texts: Vec<&str> = tape.notes.iter().map(|n| n.text.as_str()).collect();
    assert!(tape.notes.iter().all(|n| n.kind == FindingKind::BadId));
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert!(texts[0].starts_with("Section \"Main\" names \"treshold\", but the plugin has no such parameter. Its ids are: tempo, tap,"));
    assert_eq!(
        texts[1],
        "\"level\" is used twice: in section \"Main\" and in section \"Main\". Remove one."
    );
    assert_eq!(
        texts[2],
        "\"pan\" is used twice: in section \"Main\" and under the IN meter. Remove one."
    );
    assert_eq!(tape.hidden, ["style"]);
    assert_eq!(page.missing[0].label, "no parameter \"treshold\"");
    assert_eq!(page.cards.last().map(|c| c.1.as_str()), Some("MORE"));
    assert_eq!(page.cells.len(), KINDS.len() - 1);
}

type Log = Rc<RefCell<Vec<Gesture>>>;

fn open(panel: Panel) -> (Box<dyn Editor>, Log) {
    let log = Log::default();
    let sent = log.clone();
    let host = EditorHost::new(move |g| sent.borrow_mut().push(g));
    (panel.open(host).expect("always an editor"), log)
}

#[test]
fn every_control_answers_where_it_is_seen() {
    let info = table(12);
    let (mut editor, log) = open(full(Panel::new(info)));
    let (w, h) = editor.size();
    for z in [0.75, 1.0, 2.0] {
        editor.resize((w as f32 * z).round() as u32, (h as f32 * z).round() as u32);
        let cells = laid_out(&full(Panel::new(info))).cells;
        for (node, cell) in editor.accessibility_nodes().iter().zip(&cells) {
            log.borrow_mut().clear();
            let r = node.rect;
            let (x, y) = (r.x + r.w * 0.5, r.y + r.h * 0.5);
            editor.mouse_down(x, y, 1);
            editor.mouse_up(x, y);
            let first = log.borrow().first().copied();
            let param = cell.param.expect("known");
            let fixed = info.params[param].flags.contains(ParamFlags::READ_ONLY);
            assert_eq!(
                first,
                (!fixed).then_some(Gesture::Begin(param as u32)),
                "{z} {}",
                node.label
            );
        }
    }
}

#[test]
fn typing_opens_over_the_value_at_the_size_of_the_view() {
    let (mut editor, _) = open(Panel::new(&KINDS_INFO).section("Main", &["threshold"]));
    let (w, h) = editor.size();
    editor.resize(w * 2, h * 2);
    let nodes = editor.accessibility_nodes();
    let node = nodes
        .iter()
        .find(|n| n.label == "Threshold")
        .expect("shown");
    let r = node.rect;
    editor.mouse_down(r.x + 5.0, r.y + 5.0, 2);
    let edit = editor.take_text_edit().expect("a double-click types");
    assert_eq!((edit.rect.x, edit.rect.w), (r.x, r.w));
    assert_eq!(edit.rect.y + edit.rect.h, r.y + r.h);
    assert_eq!(edit.rect.h, 44.0);
    assert!(editor.text_edit_commit("-30"));
}

fn frame(input: f32) -> MeterFrame {
    let mut frame = MeterFrame::SILENT;
    frame.input_db = [input, input - 3.0];
    frame.output_db = [input - 1.0, input - 2.0];
    frame.reduction_db = (input + 60.0) * 0.2;
    frame
}

/// A small page with one of everything that moves.
fn lively(theme: Theme) -> Panel {
    Panel::new(&KINDS_INFO)
        .theme(theme)
        .left([Meter::input().trim("pan")])
        .right([Meter::reduction()])
        .graph(Graph::transfer(|v, x| {
            x.min(v.get("threshold")) + v.get("level") * 0.5
        }))
        .section("Main", &["threshold", "level", "mode"])
}

/// After random inputs the frame equals the same editor painted from nothing. A pixel left behind
/// stays until something paints there, so the pixels are compared after every 8th input; that no
/// stored picture is out of date, after each one.
fn partial_equals_full(theme: Theme) {
    let mut editor = PanelEditor::new(lively(theme), EditorHost::detached());
    let (w, h) = editor.size();
    let mut seed = 0x2545_f491_u32;
    let mut random = move |n: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed % n
    };
    editor.render(0.5);
    let mut kept = 0;
    for step in 0..200 {
        let (x, y) = (random(w) as f32, random(h) as f32);
        let what = random(9);
        match what {
            0 => editor.mouse_down(x, y, 1),
            1 | 2 => editor.mouse_move(x, y),
            3 => editor.mouse_up(x, y),
            4 => editor.wheel(x, y, random(5) as f32 - 2.0),
            5 => {
                let key = [
                    Key::Tab,
                    Key::Up,
                    Key::Down,
                    Key::End,
                    Key::Space,
                    Key::Escape,
                ];
                let key = key[random(6) as usize];
                editor.key_down(key, Modifiers::NONE);
                editor.key_up(key, Modifiers::NONE);
            }
            6 => {
                let i = random(KINDS.len() as u32) as usize;
                let v = KINDS[i].from_normalized(random(101) as f32 / 100.0);
                editor.param_changed(i, v);
            }
            7 => editor.meters_changed(&frame(-(random(70) as f32))),
            _ => editor.tick(1.0 / 30.0),
        }
        if step % 3 == 0 {
            kept += usize::from(editor.damage().is_some());
        }
        let part = editor.render(0.5).pixels.to_vec();
        // A lit knob made again is another picture with the same pixels.
        if theme.plate.is_empty() {
            assert_eq!(editor.outdated(), 0, "step {step}, input {what}");
        }
        if step % 8 == 7 {
            editor.render(0.25);
            let whole = editor.render(0.5).pixels;
            let wrong = part.iter().zip(whole).filter(|(a, b)| a != b).count();
            assert_eq!(wrong, 0, "step {step}, input {what}");
        }
    }
    assert!(kept > 0, "nothing was ever repainted in part");
}

#[test]
fn a_partial_frame_equals_a_full_one_on_dark() {
    partial_equals_full(Theme::dark());
}

#[test]
fn a_partial_frame_equals_a_full_one_on_silver() {
    partial_equals_full(Theme::silver());
}

#[test]
fn an_editor_at_rest_repaints_nothing() {
    let (mut editor, _) = open(lively(Theme::dark()));
    assert!(editor.damage().is_none(), "nothing drawn yet: everything");
    editor.render(2.0);
    for _ in 0..10 {
        editor.tick(1.0 / 30.0);
        editor.param_changed(8, -18.0);
        assert_eq!(editor.damage(), Some(Vec::new()));
        editor.render(2.0);
    }
    // One knob: only the ground around it and the curve.
    editor.param_changed(7, 3.0);
    let rects: Vec<DamageRect> = editor.damage().expect("a part");
    let (w, h) = editor.size();
    let area: f32 = rects.iter().map(|r| r.w * r.h).sum();
    assert!(
        !rects.is_empty() && area < 0.7 * (w * h) as f32,
        "{rects:?}"
    );
}

#[test]
fn a_level_falls_24_db_a_second_at_any_rate() {
    for rate in [30, 60] {
        let mut level = super::meter::Level::new(-60.0);
        level.set(0.0);
        level.tick(1.0 / rate as f32);
        assert_eq!((level.now, level.peak), (0.0, 0.0));
        for tick in 0..rate * 3 {
            level.set(-100.0);
            level.tick(1.0 / rate as f32);
            if tick + 1 == rate {
                assert!((level.now + 24.0).abs() < 1.0, "{rate}: {}", level.now);
                assert_eq!(level.peak, 0.0, "held");
            }
        }
        // 1.5 s held, then 1.5 s of falling.
        assert!((level.peak + 36.0).abs() < 1.0, "{rate}: {}", level.peak);
    }
    // Nothing arrives any more: silence.
    let mut level = super::meter::Level::new(-60.0);
    level.set(-6.0);
    for _ in 0..150 {
        level.tick(1.0 / 30.0);
    }
    assert_eq!((level.now, level.peak), (-60.0, -60.0));
}

#[test]
fn a_straight_transfer_lies_on_the_diagonal_and_a_gap_breaks_the_line() {
    let values = Values {
        info: &KINDS_INFO,
        now: KINDS.iter().map(|p| p.default).collect(),
    };
    let plot = Rect::new(30.0, 40.0, 300.0, 200.0);
    let lines = Graph::transfer(|_, x| x).lines(plot, &values);
    assert_eq!(lines.len(), 1);
    for p in &lines[0] {
        let across = (p.x - plot.x) / plot.w;
        assert!((plot.bottom() - plot.h * across - p.y).abs() < 1.0);
    }
    let gap = |_: &Values, x: f32| if x.abs() < 1.0 { f32::NAN } else { x };
    let lines = Graph::response(move |v, hz| gap(v, (hz / 1000.0).log2())).lines(plot, &values);
    assert_eq!(lines.len(), 2, "broken where it is no number");
    let lines = Graph::response(|_, _| 99.0).lines(plot, &values);
    assert!(lines[0].iter().all(|p| p.y == plot.y), "on the edge");
}

#[test]
fn an_unknown_id_in_a_graph_is_told_once() {
    record::start();
    let values = Values {
        info: &KINDS_INFO,
        now: vec![1.0; KINDS.len()],
    };
    assert_eq!(
        (values.get("pan"), values.get("pam"), values.get("pam")),
        (1.0, 0.0, 0.0)
    );
    let notes = record::stop().notes;
    assert_eq!(notes.len(), 1);
    assert!(notes[0].text.starts_with("The graph asks for \"pam\", but"));
}
