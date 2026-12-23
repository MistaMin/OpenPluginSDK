//! Integration tests for [`openplugin_dri::design_editor`].

use openplugin_core::editor::{Key, Modifiers};
use openplugin_core::{Category, Editor, EditorHost, Gesture, ParamInfo, PluginInfo, Unit};
use openplugin_dri::design_editor::{
    DesignEditor, DesignEditorError, DesignOptions, IssueKind, Look, RowIssue,
};
use openplugin_dri::hit::{Area, ControlKind};
use std::cell::RefCell;
use std::rc::Rc;

static PARAMS: [ParamInfo; 4] = [
    ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db),
    ParamInfo::new("warm", "Warm", 0.0, 1.0, 0.0, Unit::Toggle),
    ParamInfo::new("mode", "Mode", 0.0, 2.0, 0.0, Unit::Choice).with_choices(&["Clean", "Warm", "Hot"]),
    ParamInfo::new("drive", "Drive", 0.0, 100.0, 0.0, Unit::Percent),
];

static INFO: PluginInfo = PluginInfo::new(
    "test.design",
    "Design Test",
    "test",
    "0",
    Category::Utility,
    &PARAMS,
)
.with_editor(true);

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

type Log = Rc<RefCell<Vec<Gesture>>>;

fn rig(text: &str) -> (DesignEditor, Log) {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let sink = log.clone();
    let host = EditorHost::new(move |g| sink.borrow_mut().push(g));
    let editor = DesignEditor::try_new(text, &INFO, host, &DesignOptions::default()).unwrap();
    (editor, log)
}

fn take(log: &Log) -> Vec<Gesture> {
    std::mem::take(&mut *log.borrow_mut())
}

fn centre(e: &DesignEditor, id: &str) -> (f32, f32) {
    let b = e.bindings().iter().find(|b| b.row == id).unwrap();
    e.controls().get(b.control).unwrap().area.center()
}

#[test]
fn rows_bind_to_parameters_and_the_kind_follows_the_parameter() {
    let (e, _) = rig(&full());
    assert!(e.issues().is_empty());
    let got: Vec<(&str, usize, Look)> = e.bindings().iter().map(|b| (b.row.as_str(), b.param, b.look)).collect();
    assert_eq!(
        got,
        vec![
            ("gain", 0, Look::Knob),
            ("warm", 1, Look::Switch),
            ("mode", 2, Look::Keys { vertical: false }),
            ("drive", 3, Look::FaderV),
        ]
    );
    let kinds: Vec<ControlKind> = e.controls().iter().map(|c| c.kind).collect();
    assert_eq!(
        kinds,
        vec![ControlKind::Knob, ControlKind::Toggle, ControlKind::KeyBank { vertical: false }, ControlKind::FaderV]
    );
    // A continuous parameter on a wide row is a horizontal fader.
    let (e, _) = rig(&csv(&["d,drive,Drive,Brit,#CE9435,0,0,160,40,10"]));
    assert_eq!(e.bindings()[0].look, Look::FaderH);
    // A choice on a tall row is a vertical key bank.
    let (e, _) = rig(&csv(&["m,mode,Mode,Sq,#CE9435,0,0,40,120,10"]));
    assert_eq!(e.bindings()[0].look, Look::Keys { vertical: true });
}

#[test]
fn hit_areas_follow_map_rect_and_the_text_strip_is_left_out() {
    let (e, _) = rig(&full());
    // Knob row 70 x 76 at (10, 10), font 10: strip 24, so a 52-point body, square, centred.
    let knob = e.controls().get(0).unwrap().area;
    assert_eq!(knob, Area::circle(45.0, 36.0, 26.0));
    assert!(knob.contains(45.0, 36.0) && !knob.contains(45.0, 70.0), "the label strip is not the knob");
    let keys = e.controls().get(2).unwrap().area;
    assert_eq!(keys, Area::rect(10.0, 100.0, 120.0, 28.0));
    // The size is the furthest edge plus the margin.
    assert_eq!(e.size(), (202, 172));
    // Scale and origin go through map_rect.
    let log = EditorHost::detached();
    let items = goodlookindri::design::read_design(&full()).unwrap();
    let scaled = DesignEditor::from_items(items, &INFO, log, &DesignOptions::default().scale(2.0).origin(5.0, 0.0)).unwrap();
    let Area::Circle { cx, .. } = scaled.controls().get(0).unwrap().area else { panic!() };
    assert_eq!(cx, 5.0 + 2.0 * 45.0);
}

#[test]
fn a_click_and_a_drag_become_the_right_gestures() {
    let (mut e, log) = rig(&full());
    // Knob: a quarter of 200 points up is a quarter of 48 dB.
    let (x, y) = centre(&e, "gain");
    e.mouse_down(x, y, 1);
    e.mouse_move(x, y - 50.0);
    e.mouse_up(x, y - 50.0);
    assert_eq!(take(&log), vec![Gesture::Begin(0), Gesture::Perform(0, 12.0), Gesture::End(0)]);
    assert_eq!(e.control_for("gain").unwrap().value(), 12.0);
    // Switch: one click is a full gesture.
    let (x, y) = centre(&e, "warm");
    e.mouse_down(x, y, 1);
    e.mouse_up(x, y);
    assert_eq!(take(&log), vec![Gesture::Begin(1), Gesture::Perform(1, 1.0), Gesture::End(1)]);
    // Key bank: the last key, then glide to the first.
    e.mouse_down(125.0, 110.0, 1);
    e.mouse_move(11.0, 110.0);
    e.mouse_up(11.0, 110.0);
    assert_eq!(
        take(&log),
        vec![Gesture::Begin(2), Gesture::Perform(2, 2.0), Gesture::Perform(2, 0.0), Gesture::End(2)]
    );
    // Fader: 1:1 with its own height, so a quarter of it up is a quarter of the range.
    let h = e.controls().get(3).unwrap().area.bounds().3;
    let (x, y) = centre(&e, "drive");
    e.mouse_down(x, y, 1);
    e.mouse_move(x, y - h * 0.25);
    e.mouse_up(x, y - h * 0.25);
    let g = take(&log);
    assert_eq!((g[0], g[2]), (Gesture::Begin(3), Gesture::End(3)));
    let Gesture::Perform(3, v) = g[1] else { panic!("{g:?}") };
    assert!((v - 25.0).abs() < 1e-3, "{v}");
    // Outside every control: nothing. On the text strip: nothing.
    e.mouse_down(190.0, 165.0, 1);
    e.mouse_up(190.0, 165.0);
    e.mouse_down(45.0, 80.0, 1);
    e.mouse_up(45.0, 80.0);
    assert!(take(&log).is_empty());
    // The host's value reaches the control without a gesture.
    e.param_changed(0, -6.0);
    assert_eq!(e.control_for("gain").unwrap().value(), -6.0);
    assert!(take(&log).is_empty());
    // Double-click opens the text field; typing commits through parse.
    let (x, y) = centre(&e, "gain");
    e.mouse_down(x, y, 2);
    e.mouse_up(x, y);
    assert!(take(&log).is_empty());
    let edit = e.take_text_edit().expect("text field request");
    assert_eq!((edit.text.as_str(), edit.label.as_str()), ("-6.0 dB", "Gain"));
    assert!(!e.text_edit_commit("nonsense"));
    assert!(e.text_edit_commit("3 dB"));
    assert_eq!(take(&log), vec![Gesture::Begin(0), Gesture::Perform(0, 3.0), Gesture::End(0)]);
    assert_eq!(e.tooltips().len(), e.controls().len());
    assert_eq!(e.tooltips()[0].text, "Gain: 3.0 dB");
    // Option-double-click resets.
    e.modifiers_changed(Modifiers { alt: true, ..Modifiers::NONE });
    e.mouse_down(x, y, 2);
    e.mouse_up(x, y);
    assert_eq!(take(&log), vec![Gesture::Begin(0), Gesture::Perform(0, 0.0), Gesture::End(0)]);
}

#[test]
fn rows_bound_to_nothing_are_reported_and_not_controls() {
    let text = csv(&[
        "gain,gain,Gain,Brit,#CE9435,10,10,70,76,10",
        "ghost,nope,Ghost,Brit,#CE9435,100,10,70,76,10",
        "label,,Title,Brit,#CE9435,10,100,70,76,10",
    ]);
    let (e, _) = rig(&text);
    assert_eq!(e.controls().len(), 1);
    assert_eq!(e.bindings().len(), 1);
    assert_eq!(
        e.issues(),
        &[
            RowIssue { id: "ghost".into(), parameter: "nope".into(), kind: IssueKind::UnknownParameter },
            RowIssue { id: "label".into(), parameter: String::new(), kind: IssueKind::NoParameter },
        ]
    );
    assert!(e.issues()[0].to_string().contains("nope"));
    // The reported rows still count for the size, so a design lays out as drawn.
    assert_eq!(e.size().0, 182);
    // Strict mode turns them into an error.
    let err = DesignEditor::try_new(&text, &INFO, EditorHost::detached(), &DesignOptions::default().strict(true))
        .err()
        .unwrap();
    let DesignEditorError::Unbound(rows) = &err else { panic!("{err}") };
    assert_eq!(rows.len(), 2);
    assert!(err.to_string().contains("ghost"));
}

#[test]
fn malformed_designs_and_options_are_refused() {
    let build = |text: &str| DesignEditor::try_new(text, &INFO, EditorHost::detached(), &DesignOptions::default()).err();
    let bad = [
        String::new(),
        "not a design\n".to_string(),
        "GoodLookinUI design version 1\nid,wrong\n".to_string(),
        csv(&["gain,gain,Gain,Brit,#CE9435,10,10,70"]),
        csv(&["gain,gain,Gain,Brit,#CE9435,10,10,70,76,x"]),
        csv(&["gain,gain,Gain,NoSuchStyle,#CE9435,10,10,70,76,10"]),
        csv(&["gain,gain,Gain,Brit,red,10,10,70,76,10"]),
        csv(&["gain,gain,Gain,Brit,#CE9435,10,10,5,5,10"]),
        csv(&["gain,gain,\"Gain,Brit,#CE9435,10,10,70,76,10"]),
        csv(&["a,gain,Gain,Brit,#CE9435,10,10,70,76,10", "a,warm,Warm,Brit,#CE9435,10,10,70,76,10"]),
    ];
    for text in &bad {
        assert!(matches!(build(text), Some(DesignEditorError::Design(_))), "{text:?}");
        assert!(DesignEditor::from_csv(text, &INFO, EditorHost::detached()).is_none());
    }
    let err = build(&bad[1]).unwrap();
    assert!(err.to_string().starts_with("bad design"));
    let ok = full();
    let with = |o: DesignOptions| DesignEditor::try_new(&ok, &INFO, EditorHost::detached(), &o).err();
    assert!(matches!(with(DesignOptions::default().plate("Nope")), Some(DesignEditorError::UnknownPlate(_))));
    assert!(matches!(with(DesignOptions::default().scale(0.0)), Some(DesignEditorError::Options(_))));
    assert!(matches!(with(DesignOptions::default().scale(f32::NAN)), Some(DesignEditorError::Options(_))));
    assert!(matches!(with(DesignOptions::default().size(0, 10)), Some(DesignEditorError::Options(_))));
    assert!(DesignEditor::from_csv(&ok, &INFO, EditorHost::detached()).is_some());
}

#[test]
fn crlf_and_the_marks_column_load() {
    let text = "GoodLookinUI design version 1\r\nid,parameter,label,style,colour,x,y,width,height,font size,marks\r\n\
                gain,gain,Gain,Brit,#CE9435,10,10,70,76,10,dark\r\n";
    let (e, _) = rig(text);
    assert_eq!(e.bindings().len(), 1);
}

#[test]
fn the_frame_has_the_size_and_is_not_blank() {
    let (mut e, _) = rig(&full());
    let (w, h) = e.size();
    let first = {
        let f = e.render(2.0);
        assert_eq!((f.width, f.height), (w as usize * 2, h as usize * 2));
        assert_eq!(f.pixels.len(), f.width * f.height);
        f.pixels.to_vec()
    };
    let mut distinct: Vec<u32> = first.clone();
    distinct.sort_unstable();
    distinct.dedup();
    assert!(distinct.len() > 200, "only {} colours", distinct.len());
    // The plate is cached: a second frame is the same pixels.
    assert!(e.render(2.0).pixels == first.as_slice());
    // A control paints over it where it sits, and only there.
    e.param_changed(0, 20.0);
    let moved = e.render(2.0).pixels.to_vec();
    assert_ne!(moved, first);
    let at = |px: &[u32], x: usize, y: usize| px[y * w as usize * 2 + x];
    assert_eq!(at(&moved, 2, h as usize * 2 - 2), at(&first, 2, h as usize * 2 - 2));
    // Another scale is another frame size.
    let f = e.render(1.0);
    assert_eq!((f.width, f.height), (w as usize, h as usize));
}

#[test]
fn every_look_and_every_plate_renders() {
    let rows = csv(&[
        "a,gain,Gain,Chk,#CE9435,0,0,70,76,10",
        "b,warm,Warm,Mini,#E08030,80,0,40,76,10",
        "c,mode,Mode,Cyb,#4090D0,130,0,40,120,10",
        "d,drive,Drive,Brit,#80C0A0,180,0,160,40,10",
        "e,drive,Drive,lit_Brit,#80C0A0,0,100,40,120,10",
    ]);
    for plate in ["Navy", "Walnut", "Cream"] {
        let items = goodlookindri::design::read_design(&rows).unwrap();
        let mut e = DesignEditor::from_items(items, &INFO, EditorHost::detached(), &DesignOptions::default().plate(plate)).unwrap();
        let f = e.render(1.0);
        assert!(f.pixels.iter().any(|p| *p != f.pixels[0]));
    }
}

fn key(e: &mut DesignEditor, k: Key) -> bool {
    let down = e.key_down(k, Modifiers::NONE);
    e.key_up(k, Modifiers::NONE);
    down
}

#[test]
fn keys_reach_the_controls_and_a_focus_ring_is_drawn() {
    let (mut e, log) = rig(&full());
    assert!(e.wants_keys());
    let plain = e.render(2.0).pixels.to_vec();
    // Nothing is focused: arrows and Escape belong to the host.
    assert!(!key(&mut e, Key::Up) && !key(&mut e, Key::Escape) && !key(&mut e, Key::Char('a')));
    assert!(take(&log).is_empty());
    // Tab walks the rows in file order: gain, warm, mode, drive; then leaves.
    let mut order = Vec::new();
    for _ in 0..4 {
        assert!(key(&mut e, Key::Tab));
        order.push(e.controls().focused());
    }
    assert_eq!(order, vec![Some(0), Some(1), Some(2), Some(3)]);
    assert!(!key(&mut e, Key::Tab) && e.controls().focused().is_none(), "past the last row Tab goes to the host");
    // The ring appears on the focused control, and goes with focus.
    assert!(key(&mut e, Key::Tab));
    let ringed = e.render(2.0).pixels.to_vec();
    assert_ne!(ringed, plain, "a ring is drawn");
    e.focus_changed(false);
    assert!(e.render(2.0).pixels == plain.as_slice(), "no ring while the view lacks the keyboard");
    e.focus_changed(true);
    assert!(e.render(2.0).pixels == ringed.as_slice());
    // Up steps the focused knob by a hundredth of its range, as a whole gesture.
    assert!(key(&mut e, Key::Up));
    let g = take(&log);
    assert_eq!(g.len(), 3, "{g:?}");
    let Gesture::Perform(0, v) = g[1] else { panic!("{g:?}") };
    assert!((v - 0.48).abs() < 1e-3, "{v}");
    // Space flips the switch, Delete resets the knob, Escape clears focus.
    assert!(key(&mut e, Key::Tab));
    assert!(key(&mut e, Key::Space));
    assert_eq!(take(&log), vec![Gesture::Begin(1), Gesture::Perform(1, 1.0), Gesture::End(1)]);
    e.mouse_down(45.0, 36.0, 1);
    e.mouse_up(45.0, 36.0);
    take(&log);
    assert!(key(&mut e, Key::Delete));
    assert_eq!(take(&log), vec![Gesture::Begin(0), Gesture::Perform(0, 0.0), Gesture::End(0)]);
    assert!(key(&mut e, Key::Escape) && e.controls().focused().is_none());
    // A key up of a key the editor did not take is the host's.
    assert!(!e.key_up(Key::Char('x'), Modifiers::NONE));
    // A design with nothing to control wants no keys.
    let (empty, _) = rig(&csv(&["ghost,nope,Ghost,Brit,#CE9435,10,10,70,76,10"]));
    assert!(!empty.wants_keys());
}

