//! Integration tests for [`openplugin_dri::hit`].

use openplugin_core::editor::{AccessAction, AccessRole, DamageRect, ParamMenuAction};
use openplugin_core::Gesture::{self, Begin, End, Perform};
use openplugin_core::{EditorHost, ParamFlags, ParamInfo, Unit};
use openplugin_dri::hit::{Area, Control, ControlId, ControlSet, DoubleClick, Key, Modifiers};
use std::cell::RefCell;
use std::rc::Rc;

static GAIN: ParamInfo = ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db);
static WARM: ParamInfo = ParamInfo::new("warm", "Warm", 0.0, 1.0, 0.0, Unit::Toggle);
static MODE: ParamInfo =
    ParamInfo::new("mode", "Mode", 0.0, 3.0, 1.0, Unit::Choice).with_choices(&["A", "B", "C", "D"]);
static STEPS: ParamInfo = ParamInfo::new("steps", "Steps", 0.0, 10.0, 0.0, Unit::None).with_steps(6);
static LOCKED: ParamInfo =
    ParamInfo::new("lock", "Lock", 0.0, 1.0, 0.0, Unit::None).with_flag(ParamFlags::READ_ONLY);

type Log = Rc<RefCell<Vec<Gesture>>>;

fn rig() -> (ControlSet, Log) {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let sink = log.clone();
    let set = ControlSet::new(EditorHost::new(move |g| sink.borrow_mut().push(g)));
    (set, log)
}

fn take(log: &Log) -> Vec<Gesture> {
    std::mem::take(&mut *log.borrow_mut())
}

fn knob_rig() -> (ControlSet, Log) {
    let (mut set, log) = rig();
    set.add(Control::knob(Area::rect(0.0, 0.0, 60.0, 60.0), 0, &GAIN));
    (set, log)
}

#[test]
fn knob_drag_is_begin_performs_end() {
    let (mut set, log) = knob_rig();
    set.mouse_down(30.0, 30.0, 1);
    assert_eq!(take(&log), vec![Begin(0)]);
    // 50 points up of 200 is a quarter of the 48 dB range: +12 dB.
    set.mouse_move(30.0, -20.0);
    set.mouse_up(30.0, -20.0);
    assert_eq!(take(&log), vec![Perform(0, 12.0), End(0)]);
    assert_eq!(set.get(0).unwrap().value(), 12.0);
}

#[test]
fn drag_far_outside_clamps_and_reversal_responds_at_once() {
    let (mut set, log) = knob_rig();
    set.mouse_down(30.0, 30.0, 1);
    set.mouse_move(30.0, -5000.0);
    set.mouse_move(30.0, -9000.0);
    set.mouse_up(30.0, -9000.0);
    assert_eq!(take(&log), vec![Begin(0), Perform(0, 24.0), End(0)]);
    set.mouse_down(30.0, 30.0, 1);
    set.mouse_move(30.0, -9000.0);
    set.mouse_move(30.0, -9000.0 + 50.0);
    assert_eq!(take(&log).last(), Some(&Perform(0, 12.0)));
}

#[test]
fn fine_drag_is_a_tenth() {
    let (mut set, log) = knob_rig();
    set.set_modifiers(Modifiers { shift: true, ..Modifiers::NONE });
    set.mouse_down(30.0, 30.0, 1);
    set.mouse_move(30.0, -20.0);
    // 50 points * 0.1 / 200 * 48 dB = 1.2 dB
    let g = take(&log);
    let Perform(0, v) = g[1] else { panic!("{g:?}") };
    assert!((v - 1.2).abs() < 1e-4, "{v}");
    // Releasing the modifier mid-drag continues from here without a jump.
    set.set_modifiers(Modifiers::NONE);
    set.mouse_move(30.0, -20.0);
    assert!(take(&log).is_empty());
    set.mouse_move(30.0, -70.0);
    let g = take(&log);
    let Perform(0, v2) = g[0] else { panic!("{g:?}") };
    assert!((v2 - 13.2).abs() < 1e-3, "{v2}");
}

#[test]
fn double_click_resets_to_default() {
    let (mut set, log) = knob_rig();
    set.set_double_click(DoubleClick::Reset);
    set.param_changed(0, 10.0);
    set.mouse_down(30.0, 30.0, 2);
    set.mouse_up(30.0, 30.0);
    assert_eq!(take(&log), vec![Begin(0), Perform(0, 0.0), End(0)]);
    assert_eq!(set.get(0).unwrap().value(), 0.0);
}

#[test]
fn click_without_move_sends_no_value() {
    let (mut set, log) = knob_rig();
    set.mouse_down(30.0, 30.0, 1);
    set.mouse_up(30.0, 30.0);
    assert_eq!(take(&log), vec![Begin(0), End(0)]);
}

#[test]
fn wheel_steps_and_fine_wheel_steps_less() {
    let (mut set, log) = knob_rig();
    set.wheel(30.0, 30.0, 1.0);
    // 0.02 of 48 dB
    let g = take(&log);
    let Perform(0, v) = g[1] else { panic!("{g:?}") };
    assert!((v - 0.96).abs() < 1e-4);
    assert_eq!((g[0], g[2]), (Begin(0), End(0)));
    set.param_changed(0, 0.0);
    set.set_modifiers(Modifiers { command: true, ..Modifiers::NONE });
    set.wheel(30.0, 30.0, -1.0);
    let g = take(&log);
    let Perform(0, v) = g[1] else { panic!("{g:?}") };
    assert!((v + 0.096).abs() < 1e-4);
    set.wheel(300.0, 30.0, 1.0);
    assert!(take(&log).is_empty(), "outside any control");
}

#[test]
fn wheel_at_the_end_sends_nothing() {
    let (mut set, log) = knob_rig();
    set.param_changed(0, 24.0);
    set.wheel(30.0, 30.0, 5.0);
    assert!(take(&log).is_empty());
}

#[test]
fn toggle_flips_on_click() {
    let (mut set, log) = rig();
    set.add(Control::toggle(Area::rect(10.0, 10.0, 30.0, 50.0), 1, &WARM));
    set.mouse_down(20.0, 20.0, 1);
    assert!(set.get(0).unwrap().pressed());
    set.mouse_up(20.0, 20.0);
    assert!(!set.get(0).unwrap().pressed());
    set.mouse_down(20.0, 20.0, 1);
    set.mouse_up(20.0, 20.0);
    assert_eq!(
        take(&log),
        vec![Begin(1), Perform(1, 1.0), End(1), Begin(1), Perform(1, 0.0), End(1)]
    );
    set.wheel(20.0, 20.0, 3.0);
    assert!(take(&log).is_empty(), "the wheel does not touch a toggle");
}

#[test]
fn button_sends_one_while_held_and_zero_after() {
    let (mut set, log) = rig();
    set.add(Control::button(Area::circle(50.0, 50.0, 10.0), 1, &WARM));
    set.mouse_down(50.0, 50.0, 1);
    assert_eq!(take(&log), vec![Begin(1), Perform(1, 1.0)]);
    assert!(set.get(0).unwrap().is_on());
    // Released far away: the button still lets go.
    set.mouse_up(400.0, 400.0);
    assert_eq!(take(&log), vec![Perform(1, 0.0), End(1)]);
    assert!(!set.get(0).unwrap().is_on());
    // The corner of a circle's bounding box misses.
    set.mouse_down(59.0, 59.0, 1);
    assert!(take(&log).is_empty());
}

#[test]
fn stepped_parameter_snaps_on_drag_and_wheel() {
    let (mut set, log) = rig();
    set.add(Control::knob(Area::rect(0.0, 0.0, 60.0, 60.0), 2, &STEPS).drag_range(100.0));
    set.mouse_down(30.0, 30.0, 1);
    // 30 points of 100 is 3.0 of 10; the positions are 0,2,4,6,8,10, so it snaps to 4.
    set.mouse_move(30.0, 0.0);
    set.mouse_move(30.0, -1.0);
    set.mouse_up(30.0, -1.0);
    assert_eq!(take(&log), vec![Begin(2), Perform(2, 4.0), End(2)]);
    set.wheel(30.0, 30.0, 1.0);
    assert_eq!(take(&log), vec![Begin(2), Perform(2, 6.0), End(2)]);
    // Half a unit of scroll is not a step; two halves are.
    set.wheel(30.0, 30.0, 0.5);
    assert!(take(&log).is_empty());
    set.wheel(30.0, 30.0, 0.5);
    assert_eq!(take(&log), vec![Begin(2), Perform(2, 8.0), End(2)]);
}

#[test]
fn key_bank_selects_and_glides() {
    let (mut set, log) = rig();
    set.add(Control::key_bank(Area::rect(0.0, 0.0, 100.0, 20.0), 3, &MODE, false));
    assert_eq!(set.get(0).unwrap().key_count(), 4);
    assert_eq!(set.get(0).unwrap().selected_key(), 1);
    set.mouse_down(80.0, 10.0, 1);
    set.mouse_move(60.0, 10.0);
    set.mouse_move(-50.0, 10.0);
    set.mouse_up(-50.0, 10.0);
    assert_eq!(
        take(&log),
        vec![Begin(3), Perform(3, 3.0), Perform(3, 2.0), Perform(3, 0.0), End(3)]
    );
    set.wheel(10.0, 10.0, -1.0);
    assert!(take(&log).is_empty(), "already at the first key");
    set.wheel(10.0, 10.0, 1.0);
    assert_eq!(take(&log), vec![Begin(3), Perform(3, 1.0), End(3)]);
}

#[test]
fn faders_follow_the_pointer_one_to_one() {
    let (mut set, log) = rig();
    set.add(Control::fader_v(Area::rect(0.0, 0.0, 20.0, 100.0), 0, &GAIN));
    set.add(Control::fader_h(Area::rect(50.0, 0.0, 100.0, 20.0), 1, &WARM));
    set.mouse_down(10.0, 50.0, 1);
    set.mouse_move(10.0, 25.0);
    set.mouse_up(10.0, 25.0);
    // 25 of 100 points up: a quarter of 48 dB.
    assert_eq!(take(&log), vec![Begin(0), Perform(0, 12.0), End(0)]);
    set.mouse_down(60.0, 10.0, 1);
    set.mouse_move(110.0, 10.0);
    set.mouse_up(110.0, 10.0);
    assert_eq!(take(&log), vec![Begin(1), Perform(1, 1.0), End(1)]);
}

#[test]
fn host_value_updates_without_a_gesture() {
    let (mut set, log) = knob_rig();
    set.param_changed(0, 6.0);
    assert_eq!(set.get(0).unwrap().value(), 6.0);
    set.param_changed(0, 1000.0);
    assert_eq!(set.get(0).unwrap().value(), 24.0);
    set.param_changed(0, f32::NAN);
    set.param_changed(0, f32::INFINITY);
    assert_eq!(set.get(0).unwrap().value(), 24.0);
    set.param_changed(9, 1.0);
    assert!(take(&log).is_empty());
    // While held, an echo does not move the control; after the release it does.
    set.mouse_down(30.0, 30.0, 1);
    set.param_changed(0, -3.0);
    assert_eq!(set.get(0).unwrap().value(), 24.0);
    set.mouse_up(30.0, 30.0);
    set.param_changed(0, -3.0);
    assert_eq!(set.get(0).unwrap().value(), -3.0);
    assert_eq!(take(&log), vec![Begin(0), End(0)]);
}

#[test]
fn nothing_out_of_range_or_non_finite_reaches_the_host() {
    let (mut set, log) = knob_rig();
    set.mouse_down(30.0, 30.0, 1);
    for y in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1e30, 1e30] {
        set.mouse_move(30.0, y);
    }
    set.mouse_move(f32::NAN, 30.0);
    set.mouse_up(30.0, 30.0);
    set.wheel(30.0, 30.0, f32::NAN);
    set.wheel(30.0, 30.0, f32::INFINITY);
    let mut performs = 0;
    for g in take(&log) {
        if let Perform(_, v) = g {
            performs += 1;
            assert!((-24.0..=24.0).contains(&v), "{v}");
        }
    }
    assert!(performs > 0);
}

#[test]
fn hover_and_pressed_state() {
    let (mut set, _log) = rig();
    set.add(Control::knob(Area::rect(0.0, 0.0, 60.0, 60.0), 0, &GAIN));
    set.add(Control::toggle(Area::rect(100.0, 0.0, 30.0, 30.0), 1, &WARM));
    set.mouse_move(10.0, 10.0);
    assert_eq!(set.hovered(), Some(0));
    assert!(set.get(0).unwrap().hover() && !set.get(1).unwrap().hover());
    set.mouse_move(110.0, 10.0);
    assert!(!set.get(0).unwrap().hover() && set.get(1).unwrap().hover());
    set.mouse_down(10.0, 10.0, 1);
    assert_eq!(set.pressed(), Some(0));
    assert!(set.get(0).unwrap().pressed());
    set.mouse_up(500.0, 500.0);
    assert_eq!(set.pressed(), None);
    assert_eq!(set.hovered(), None);
    set.mouse_move(10.0, 10.0);
    set.mouse_exit();
    assert_eq!(set.hovered(), None);
    assert_eq!(set.iter().count(), 2);
}

#[test]
fn read_only_ignores_input_and_a_lost_release_closes_the_gesture() {
    let (mut set, log) = rig();
    set.add(Control::knob(Area::rect(0.0, 0.0, 60.0, 60.0), 0, &GAIN));
    set.add(Control::knob(Area::rect(100.0, 0.0, 60.0, 60.0), 4, &LOCKED));
    set.mouse_down(110.0, 10.0, 1);
    set.wheel(110.0, 10.0, 1.0);
    assert!(take(&log).is_empty());
    set.mouse_down(10.0, 10.0, 1);
    set.mouse_down(10.0, 10.0, 1);
    assert_eq!(take(&log), vec![Begin(0), End(0), Begin(0)]);
}

// ---- keyboard focus and keys ----

const NO: Modifiers = Modifiers::NONE;
const SHIFT: Modifiers = Modifiers { shift: true, ..Modifiers::NONE };
const CMD: Modifiers = Modifiers { command: true, ..Modifiers::NONE };
const CTRL: Modifiers = Modifiers { ctrl: true, ..Modifiers::NONE };
const ALT: Modifiers = Modifiers { alt: true, ..Modifiers::NONE };

/// Knob 0 (gain), toggle 1, read-only knob 2, key bank 3 (horizontal),
/// stepped knob 4, button 5, vertical key bank 6; the control ids are the
/// positions in that order.
fn key_rig() -> (ControlSet, Log) {
    let (mut set, log) = rig();
    set.add(Control::knob(Area::rect(0.0, 0.0, 60.0, 60.0), 0, &GAIN));
    set.add(Control::toggle(Area::rect(100.0, 0.0, 30.0, 30.0), 1, &WARM));
    set.add(Control::knob(Area::rect(200.0, 0.0, 60.0, 60.0), 9, &LOCKED));
    set.add(Control::key_bank(Area::rect(0.0, 100.0, 100.0, 20.0), 3, &MODE, false));
    set.add(Control::knob(Area::rect(300.0, 0.0, 60.0, 60.0), 2, &STEPS));
    set.add(Control::button(Area::circle(450.0, 50.0, 10.0), 7, &WARM));
    set.add(Control::key_bank(Area::rect(500.0, 0.0, 20.0, 100.0), 8, &MODE, true));
    (set, log)
}

fn focus(set: &mut ControlSet, id: ControlId) {
    set.set_focus(Some(id));
    assert_eq!(set.focused(), Some(id));
}

fn near(g: Gesture, param: u32, want: f32) {
    let Perform(p, v) = g else { panic!("{g:?}") };
    assert_eq!(p, param);
    assert!((v - want).abs() < 1e-3, "{v} != {want}");
}

#[test]
fn tab_walks_the_interactive_controls_and_leaves_at_the_ends() {
    let (mut set, log) = key_rig();
    assert!(set.wants_keys());
    assert_eq!(set.focused(), None);
    let mut order = Vec::new();
    for _ in 0..6 {
        assert!(set.key_down(Key::Tab, NO));
        order.push(set.focused().unwrap());
        assert!(set.get(*order.last().unwrap()).unwrap().focused());
    }
    // The read-only knob (2) is skipped.
    assert_eq!(order, vec![0, 1, 3, 4, 5, 6]);
    // Past the last control: not handled, focus cleared.
    assert!(!set.key_down(Key::Tab, NO));
    assert_eq!(set.focused(), None);
    assert!(set.iter().all(|c| !c.focused()));
    // Shift-Tab from nothing goes to the last control, then back.
    assert!(set.key_down(Key::Tab, SHIFT));
    assert_eq!(set.focused(), Some(6));
    assert!(set.key_down(Key::Tab, SHIFT));
    assert_eq!(set.focused(), Some(5));
    focus(&mut set, 0);
    assert!(!set.key_down(Key::Tab, SHIFT), "before the first control");
    assert_eq!(set.focused(), None);
    // Control-Tab belongs to the host.
    focus(&mut set, 1);
    assert!(!set.key_down(Key::Tab, CTRL));
    assert_eq!(set.focused(), Some(1));
    assert!(take(&log).is_empty(), "moving focus sends no gesture");
}

#[test]
fn a_set_with_nothing_to_key_does_not_want_keys() {
    let (mut set, _log) = rig();
    assert!(!set.wants_keys());
    assert!(!set.key_down(Key::Tab, NO));
    set.add(Control::knob(Area::rect(0.0, 0.0, 10.0, 10.0), 0, &LOCKED));
    assert!(!set.wants_keys());
    assert!(!set.key_down(Key::Tab, NO));
    set.set_focus(Some(0));
    assert_eq!(set.focused(), None, "a read-only control takes no focus");
    set.set_focus(Some(99));
    assert_eq!(set.focused(), None);
}

#[test]
fn a_click_focuses_the_control_and_a_click_on_the_plate_clears_it() {
    let (mut set, _log) = key_rig();
    set.mouse_down(310.0, 10.0, 1);
    set.mouse_up(310.0, 10.0);
    assert_eq!(set.focused(), Some(4));
    assert!(set.get(4).unwrap().focused());
    set.mouse_down(110.0, 10.0, 1);
    set.mouse_up(110.0, 10.0);
    assert_eq!(set.focused(), Some(1));
    assert!(!set.get(4).unwrap().focused());
    // A double-click reset focuses too.
    set.mouse_down(30.0, 30.0, 2);
    set.mouse_up(30.0, 30.0);
    assert_eq!(set.focused(), Some(0));
    // Read-only: no focus, and the old focus goes.
    set.mouse_down(210.0, 10.0, 1);
    assert_eq!(set.focused(), None);
    set.mouse_up(210.0, 10.0);
    set.mouse_down(30.0, 30.0, 1);
    set.mouse_up(30.0, 30.0);
    set.mouse_down(700.0, 700.0, 1);
    assert_eq!(set.focused(), None);
}

#[test]
fn arrows_step_a_continuous_control_by_gestures() {
    let (mut set, log) = key_rig();
    focus(&mut set, 0);
    assert!(set.key_down(Key::Up, NO));
    let g = take(&log);
    assert_eq!((g[0], g[2]), (Begin(0), End(0)));
    near(g[1], 0, 0.48);
    assert!(set.key_down(Key::Right, NO));
    near(take(&log)[1], 0, 0.96);
    assert!(set.key_down(Key::Down, NO));
    assert!(set.key_down(Key::Left, NO));
    let g = take(&log);
    near(g[1], 0, 0.48);
    near(g[4], 0, 0.0);
    // Page keys move a tenth of the range.
    assert!(set.key_down(Key::PageUp, NO));
    near(take(&log)[1], 0, 4.8);
    assert!(set.key_down(Key::PageDown, NO));
    near(take(&log)[1], 0, 0.0);
    // Shift and Command make it a tenth of that.
    assert!(set.key_down(Key::Up, SHIFT));
    near(take(&log)[1], 0, 0.048);
    assert!(set.key_down(Key::PageUp, CMD));
    near(take(&log)[1], 0, 0.048 + 0.48);
}

#[test]
fn keys_clamp_at_the_ends_and_send_nothing_there() {
    let (mut set, log) = key_rig();
    focus(&mut set, 0);
    set.param_changed(0, 23.9);
    assert!(set.key_down(Key::PageUp, NO));
    assert_eq!(take(&log), vec![Begin(0), Perform(0, 24.0), End(0)]);
    // Handled, but already at the maximum: no gesture.
    assert!(set.key_down(Key::Up, NO));
    assert!(set.key_down(Key::PageUp, NO));
    assert!(take(&log).is_empty());
    set.param_changed(0, -24.0);
    assert!(set.key_down(Key::PageDown, NO));
    assert!(take(&log).is_empty());
    assert_eq!(set.get(0).unwrap().value(), -24.0);
}

#[test]
fn home_and_end_go_to_the_ends() {
    let (mut set, log) = key_rig();
    focus(&mut set, 0);
    assert!(set.key_down(Key::End, NO));
    assert_eq!(take(&log), vec![Begin(0), Perform(0, 24.0), End(0)]);
    assert!(set.key_down(Key::Home, SHIFT));
    assert_eq!(take(&log), vec![Begin(0), Perform(0, -24.0), End(0)]);
    // Stepped and choice parameters land on a position.
    focus(&mut set, 4);
    assert!(set.key_down(Key::End, NO));
    assert_eq!(take(&log), vec![Begin(2), Perform(2, 10.0), End(2)]);
    focus(&mut set, 3);
    assert!(set.key_down(Key::End, NO));
    assert_eq!(take(&log), vec![Begin(3), Perform(3, 3.0), End(3)]);
    assert!(set.key_down(Key::Home, NO));
    assert_eq!(take(&log), vec![Begin(3), Perform(3, 0.0), End(3)]);
    // Toggle: Home is off, End is on. A button has no ends.
    focus(&mut set, 1);
    assert!(set.key_down(Key::End, NO));
    assert!(set.key_down(Key::Home, NO));
    assert_eq!(take(&log), vec![Begin(1), Perform(1, 1.0), End(1), Begin(1), Perform(1, 0.0), End(1)]);
    focus(&mut set, 5);
    assert!(!set.key_down(Key::End, NO));
    assert!(!set.key_down(Key::Up, NO));
    assert!(take(&log).is_empty());
}

#[test]
fn stepped_controls_move_by_positions() {
    let (mut set, log) = key_rig();
    // Positions 0,2,4,6,8,10: an arrow is one position, a page is a tenth of six, rounded up, so one.
    focus(&mut set, 4);
    assert!(set.key_down(Key::Up, NO));
    assert!(set.key_down(Key::PageUp, SHIFT));
    assert!(set.key_down(Key::Right, CMD));
    assert_eq!(
        take(&log),
        vec![Begin(2), Perform(2, 2.0), End(2), Begin(2), Perform(2, 4.0), End(2), Begin(2), Perform(2, 6.0), End(2)]
    );
    assert!(set.key_down(Key::Down, NO));
    assert_eq!(take(&log), vec![Begin(2), Perform(2, 4.0), End(2)]);
    // Choice: a horizontal bank raises with Right.
    focus(&mut set, 3);
    assert_eq!(set.get(3).unwrap().selected_key(), 1);
    assert!(set.key_down(Key::Right, NO));
    assert!(set.key_down(Key::PageUp, NO));
    assert!(set.key_down(Key::Right, NO), "already on the last key");
    assert!(set.key_down(Key::Left, NO));
    assert_eq!(
        take(&log),
        vec![Begin(3), Perform(3, 2.0), End(3), Begin(3), Perform(3, 3.0), End(3), Begin(3), Perform(3, 2.0), End(3)]
    );
    // A vertical bank counts from the top: Up goes to the previous key.
    focus(&mut set, 6);
    assert!(set.key_down(Key::Up, NO));
    assert!(set.key_down(Key::Up, NO));
    assert!(set.key_down(Key::Down, NO));
    assert_eq!(take(&log), vec![Begin(8), Perform(8, 0.0), End(8), Begin(8), Perform(8, 1.0), End(8)]);
    // A toggle: up is on, down is off, a repeat sends nothing.
    focus(&mut set, 1);
    assert!(set.key_down(Key::Up, NO));
    assert!(set.key_down(Key::Up, NO));
    assert!(set.key_down(Key::Left, NO));
    assert_eq!(take(&log), vec![Begin(1), Perform(1, 1.0), End(1), Begin(1), Perform(1, 0.0), End(1)]);
}

#[test]
fn return_and_space_flip_a_toggle_once_per_press() {
    let (mut set, log) = key_rig();
    focus(&mut set, 1);
    assert!(set.key_down(Key::Space, NO));
    assert_eq!(take(&log), vec![Begin(1), Perform(1, 1.0), End(1)]);
    assert!(set.get(1).unwrap().pressed());
    // Auto-repeat of the held key, and another key meanwhile, change nothing.
    assert!(set.key_down(Key::Space, NO));
    assert!(set.key_down(Key::Space, NO));
    assert!(set.key_down(Key::Return, NO));
    assert!(take(&log).is_empty());
    assert!(set.key_up(Key::Space, NO));
    assert!(!set.get(1).unwrap().pressed());
    assert!(take(&log).is_empty());
    assert!(set.key_down(Key::Return, NO));
    assert!(set.key_up(Key::Return, NO));
    assert_eq!(take(&log), vec![Begin(1), Perform(1, 0.0), End(1)]);
    assert!(!set.get(1).unwrap().is_on());
}

#[test]
fn return_and_space_hold_a_button_until_the_key_is_up() {
    let (mut set, log) = key_rig();
    focus(&mut set, 5);
    assert!(set.key_down(Key::Return, NO));
    assert_eq!(take(&log), vec![Begin(7), Perform(7, 1.0)]);
    assert!(set.get(5).unwrap().is_on() && set.get(5).unwrap().pressed());
    assert!(set.key_down(Key::Return, NO), "repeat");
    assert!(take(&log).is_empty());
    // The host's echo of the held parameter is ignored.
    set.param_changed(7, 0.0);
    assert!(set.get(5).unwrap().is_on());
    assert!(set.key_up(Key::Return, NO));
    assert_eq!(take(&log), vec![Perform(7, 0.0), End(7)]);
    assert!(!set.get(5).unwrap().is_on() && !set.get(5).unwrap().pressed());
    // Losing keyboard focus while held lets the button go.
    assert!(set.key_down(Key::Space, NO));
    take(&log);
    set.release_keys();
    assert_eq!(take(&log), vec![Perform(7, 0.0), End(7)]);
    assert!(!set.key_up(Key::Space, NO));
    // Moving focus away does the same.
    assert!(set.key_down(Key::Space, NO));
    take(&log);
    assert!(set.key_down(Key::Tab, NO));
    assert_eq!(take(&log), vec![Perform(7, 0.0), End(7)]);
    // Space means nothing to a knob or a key bank (Return opens the text field).
    focus(&mut set, 0);
    assert!(!set.key_down(Key::Space, NO));
    focus(&mut set, 3);
    assert!(!set.key_down(Key::Space, NO));
    assert!(take(&log).is_empty());
}

#[test]
fn delete_and_backspace_reset_to_the_default() {
    let (mut set, log) = key_rig();
    focus(&mut set, 0);
    set.param_changed(0, 10.0);
    assert!(set.key_down(Key::Delete, NO));
    assert_eq!(take(&log), vec![Begin(0), Perform(0, 0.0), End(0)]);
    assert!(set.key_down(Key::Backspace, NO), "handled even at the default");
    assert!(take(&log).is_empty());
    focus(&mut set, 3);
    set.param_changed(3, 3.0);
    assert!(set.key_down(Key::Backspace, NO));
    assert_eq!(take(&log), vec![Begin(3), Perform(3, 1.0), End(3)]);
    focus(&mut set, 4);
    set.param_changed(2, 8.0);
    assert!(set.key_down(Key::Delete, NO));
    assert_eq!(take(&log), vec![Begin(2), Perform(2, 0.0), End(2)]);
    focus(&mut set, 5);
    assert!(!set.key_down(Key::Delete, NO), "a button has no value to reset");
    // Command-Delete is the host's.
    focus(&mut set, 0);
    set.param_changed(0, 5.0);
    assert!(!set.key_down(Key::Delete, CMD));
    assert!(take(&log).is_empty());
}

#[test]
fn escape_clears_focus_and_otherwise_goes_to_the_host() {
    let (mut set, _log) = key_rig();
    assert!(!set.key_down(Key::Escape, NO));
    focus(&mut set, 0);
    assert!(!set.key_down(Key::Escape, CMD));
    assert_eq!(set.focused(), Some(0));
    assert!(set.key_down(Key::Escape, NO));
    assert_eq!(set.focused(), None);
    assert!(!set.get(0).unwrap().focused());
    assert!(!set.key_down(Key::Escape, NO));
}

#[test]
fn keys_the_set_does_not_use_reach_the_host() {
    let (mut set, log) = key_rig();
    // Nothing focused: no key is handled, and none sends a gesture.
    let all = [
        Key::Left,
        Key::Up,
        Key::Down,
        Key::PageUp,
        Key::PageDown,
        Key::Home,
        Key::End,
        Key::Return,
        Key::Space,
        Key::Delete,
        Key::Backspace,
        Key::Escape,
        Key::Char('a'),
    ];
    for key in all {
        assert!(!set.key_down(key, NO), "{key:?}");
        assert!(!set.key_up(key, NO), "{key:?}");
    }
    focus(&mut set, 0);
    assert!(!set.key_down(Key::Char('a'), NO));
    assert!(!set.key_down(Key::Char(' '), NO));
    // Command, Control or Alt on a key that is not an arrow or Page key keeps it for the host.
    for m in [CMD, CTRL, ALT] {
        for key in [Key::Home, Key::End, Key::Return, Key::Space, Key::Delete, Key::Backspace, Key::Tab, Key::Escape] {
            assert!(!set.key_down(key, m), "{key:?} {m:?}");
        }
    }
    assert_eq!(set.focused(), Some(0));
    assert!(take(&log).is_empty());
}

#[test]
fn key_up_follows_key_down() {
    let (mut set, _log) = key_rig();
    focus(&mut set, 0);
    assert!(set.key_down(Key::Up, NO));
    assert!(set.key_down(Key::Up, NO), "auto-repeat");
    assert!(set.key_up(Key::Up, NO));
    assert!(!set.key_up(Key::Up, NO), "one up per run of downs");
    assert!(!set.key_down(Key::Char('x'), NO));
    assert!(!set.key_up(Key::Char('x'), NO));
    assert!(set.key_down(Key::Tab, NO));
    assert!(set.key_up(Key::Tab, NO));
    // A Tab that left the set is the host's, down and up.
    focus(&mut set, 6);
    assert!(!set.key_down(Key::Tab, NO));
    assert!(!set.key_up(Key::Tab, NO));
}

#[test]
fn keys_wait_while_the_mouse_holds_a_control() {
    let (mut set, log) = key_rig();
    set.mouse_down(30.0, 30.0, 1);
    take(&log);
    assert!(!set.key_down(Key::Up, NO));
    assert!(!set.key_down(Key::Tab, NO));
    set.mouse_up(30.0, 30.0);
    assert_eq!(take(&log), vec![End(0)]);
    assert!(set.key_down(Key::Up, NO), "the clicked control is focused");
    assert_eq!(take(&log).len(), 3);
}

#[test]
fn keys_send_only_finite_values_in_range() {
    let (mut set, log) = key_rig();
    focus(&mut set, 0);
    set.param_changed(0, 1e30);
    for key in [Key::Up, Key::PageUp, Key::Home, Key::End, Key::Down, Key::PageDown, Key::Delete] {
        for m in [NO, SHIFT, CMD] {
            set.key_down(key, m);
        }
    }
    let g = take(&log);
    assert!(!g.is_empty());
    for g in g {
        if let Perform(_, v) = g {
            assert!((-24.0..=24.0).contains(&v), "{v}");
        }
    }
}

#[test]
fn take_changed_reports_value_hover_pressed_and_focus_once() {
    let (mut set, _log) = key_rig();
    let all: Vec<ControlId> = (0..set.len()).collect();
    assert_eq!(set.take_changed(), all, "the first call reports everything");
    assert!(set.take_changed().is_empty(), "and then only changes");
    // Hover.
    set.mouse_move(30.0, 30.0);
    assert_eq!(set.take_changed(), vec![0]);
    set.mouse_move(31.0, 31.0);
    assert!(set.take_changed().is_empty(), "moving inside a control changes nothing drawn");
    // Press and drag: pressed, focus and value.
    set.mouse_down(30.0, 30.0, 1);
    assert_eq!(set.take_changed(), vec![0]);
    set.mouse_move(30.0, 10.0);
    assert_eq!(set.take_changed(), vec![0]);
    set.mouse_up(30.0, 10.0);
    assert_eq!(set.take_changed(), vec![0], "released");
    // Moving to another control changes the old and the new one.
    set.mouse_move(110.0, 10.0);
    assert_eq!(set.take_changed(), vec![0, 1]);
    // A value from the host, and a value that is already there.
    set.param_changed(1, 1.0);
    assert_eq!(set.take_changed(), vec![1]);
    set.param_changed(1, 1.0);
    assert!(set.take_changed().is_empty());
    // Keyboard focus and a key step.
    set.key_down(Key::Tab, NO);
    assert_eq!(set.take_changed(), vec![0, 1], "focus left the knob and arrived on the toggle");
    set.key_down(Key::Down, NO);
    assert_eq!(set.take_changed().len(), 1);
    // A control added later is reported on its own.
    let id = set.add(Control::knob(Area::rect(600.0, 0.0, 10.0, 10.0), 0, &GAIN));
    assert_eq!(set.take_changed(), vec![id]);
}

// ---- screen readers ----

#[test]
fn accessibility_nodes_name_value_role_and_place() {
    let (mut set, _log) = key_rig();
    set.param_changed(0, -6.0);
    let nodes = set.accessibility_nodes();
    assert_eq!(nodes.len(), 7);
    assert_eq!((nodes[0].label.as_str(), nodes[0].value.as_str(), nodes[0].role), ("Gain", "-6.0 dB", AccessRole::Slider));
    assert_eq!((nodes[1].value.as_str(), nodes[1].role, nodes[1].on), ("Off", AccessRole::Switch, false));
    assert!(!nodes[2].enabled && nodes[0].enabled, "read-only is listed but disabled");
    assert_eq!((nodes[3].value.as_str(), nodes[3].role), ("B", AccessRole::Slider));
    assert_eq!(nodes[5].role, AccessRole::Button);
    assert_eq!(nodes[3].rect, DamageRect::new(0.0, 100.0, 100.0, 20.0));
    assert_eq!(nodes[5].rect, DamageRect::new(440.0, 40.0, 20.0, 20.0));
    focus(&mut set, 1);
    assert!(set.accessibility_nodes()[1].focused);
    set.param_changed(1, 1.0);
    assert!(set.accessibility_nodes()[1].on && set.accessibility_nodes()[1].value == "On");
}

#[test]
fn accessibility_range_reads_and_sets_plain_values() {
    let (mut set, log) = key_rig();
    let r = set.accessibility_range(0).expect("a knob has a range");
    assert_eq!(r.max - r.min, 48.0);
    assert_eq!(r.value, 0.0);
    assert!((r.step - 2.4).abs() < 1e-6, "5% of the range: {}", r.step);
    assert!(set.accessibility_range(1).is_none(), "a toggle has no range");
    assert!(set.accessibility_range(5).is_none(), "a button has no range");
    assert!(set.accessibility_range(99).is_none());
    // A value is one whole gesture, brought into the range.
    assert!(set.accessibility_set_value(0, 6.0));
    let g = take(&log);
    assert_eq!((g.len(), g[0], g[2]), (3, Begin(0), End(0)));
    near(g[1], 0, 6.0);
    assert_eq!(set.accessibility_range(0).unwrap().value, 6.0);
    assert!(set.accessibility_set_value(0, 1000.0));
    near(take(&log)[1], 0, r.max as f32);
    assert!(!set.accessibility_set_value(0, 1000.0), "already at the end");
    assert!(!set.accessibility_set_value(0, f64::NAN));
    assert!(!set.accessibility_set_value(1, 1.0), "a toggle is pressed, not set");
    assert!(!set.accessibility_set_value(2, 0.0), "read-only");
    assert!(!set.accessibility_set_value(99, 0.0));
    assert!(take(&log).is_empty());
}

#[test]
fn accessibility_steps_are_whole_gestures() {
    let (mut set, log) = key_rig();
    // A continuous control moves 5% of 48 dB, as a whole begin, perform, end.
    assert!(set.accessibility_action(0, AccessAction::Increment));
    let g = take(&log);
    assert_eq!(g.len(), 3);
    assert_eq!(g[0], Begin(0));
    near(g[1], 0, 2.4);
    assert_eq!(g[2], End(0));
    assert!(set.accessibility_action(0, AccessAction::Decrement));
    near(take(&log)[1], 0, 0.0);
    // A stepped control moves one position, a key bank one key.
    assert!(set.accessibility_action(4, AccessAction::Increment));
    near(take(&log)[1], 2, 2.0);
    assert!(set.accessibility_action(3, AccessAction::Increment));
    near(take(&log)[1], 3, 2.0);
    assert!(set.accessibility_action(6, AccessAction::Decrement));
    near(take(&log)[1], 8, 0.0);
    // At the end nothing is sent.
    set.param_changed(0, 24.0);
    assert!(!set.accessibility_action(0, AccessAction::Increment));
    assert!(take(&log).is_empty());
    // The same gestures a click sends.
    let (mut clicked, clog) = key_rig();
    clicked.mouse_down(110.0, 10.0, 1);
    clicked.mouse_up(110.0, 10.0);
    let by_mouse = take(&clog);
    assert!(set.accessibility_action(1, AccessAction::Press));
    assert_eq!(take(&log), by_mouse);
    assert_eq!(by_mouse, vec![Begin(1), Perform(1, 1.0), End(1)]);
}

#[test]
fn accessibility_press_and_guards() {
    let (mut set, log) = key_rig();
    // Press pushes a button through its maximum and back, like a click.
    assert!(set.accessibility_action(5, AccessAction::Press));
    assert_eq!(take(&log), vec![Begin(7), Perform(7, 1.0), Perform(7, 0.0), End(7)]);
    assert_eq!(set.get(5).unwrap().value(), 0.0);
    // A toggle: Increment is on, Decrement is off, a repeat sends nothing.
    assert!(set.accessibility_action(1, AccessAction::Increment));
    assert!(!set.accessibility_action(1, AccessAction::Increment));
    assert!(set.accessibility_action(1, AccessAction::Decrement));
    take(&log);
    // Meaningless pairs, read-only controls and unknown nodes do nothing.
    assert!(!set.accessibility_action(0, AccessAction::Press));
    assert!(!set.accessibility_action(5, AccessAction::Increment));
    assert!(!set.accessibility_action(2, AccessAction::Increment));
    assert!(!set.accessibility_action(99, AccessAction::Increment));
    // The mouse holding a control keeps the reader out.
    set.mouse_down(30.0, 30.0, 1);
    take(&log);
    assert!(!set.accessibility_action(1, AccessAction::Press));
    // The reader's cursor takes keyboard focus; read-only ones cannot.
    set.mouse_up(30.0, 30.0);
    assert!(set.accessibility_focus(4) && set.focused() == Some(4));
    assert!(!set.accessibility_focus(2));
}

#[test]
fn double_click_opens_the_text_field_by_default_and_option_resets() {
    let (mut set, log) = knob_rig();
    assert_eq!(set.double_click(), DoubleClick::EditText);
    set.param_changed(0, 10.0);
    set.mouse_down(30.0, 30.0, 2);
    set.mouse_up(30.0, 30.0);
    assert!(take(&log).is_empty(), "opening the field sends nothing");
    let edit = set.take_text_edit().expect("a request");
    assert_eq!((edit.text.as_str(), edit.label.as_str()), ("10.0 dB", "Gain"));
    assert_eq!(edit.rect, DamageRect::new(0.0, 0.0, 60.0, 60.0));
    assert!(set.take_text_edit().is_none(), "once");
    assert_eq!(set.editing(), Some(0));
    set.text_edit_cancel();
    // Option-double-click resets, as a whole gesture.
    set.set_modifiers(Modifiers { alt: true, ..Modifiers::NONE });
    set.mouse_down(30.0, 30.0, 2);
    set.mouse_up(30.0, 30.0);
    assert_eq!(take(&log), vec![Begin(0), Perform(0, 0.0), End(0)]);
    assert!(set.take_text_edit().is_none());
    // With Reset configured it is the other way round.
    set.set_modifiers(Modifiers::NONE);
    set.set_double_click(DoubleClick::Reset);
    set.mouse_down(30.0, 30.0, 2);
    set.mouse_up(30.0, 30.0);
    assert!(take(&log).len() == 3 && set.take_text_edit().is_none());
    set.set_modifiers(Modifiers { alt: true, ..Modifiers::NONE });
    set.mouse_down(30.0, 30.0, 2);
    set.mouse_up(30.0, 30.0);
    assert!(set.take_text_edit().is_some() && take(&log).is_empty());
}

#[test]
fn right_click_asks_the_host_and_falls_back_to_the_sdk_menu() {
    use std::cell::Cell;
    use std::rc::Rc;
    // A host with a menu: it is asked for the right parameter, no fallback.
    let log: Log = Rc::new(std::cell::RefCell::new(Vec::new()));
    let asked = Rc::new(Cell::new(None));
    let (sink, seen) = (log.clone(), asked.clone());
    let host = EditorHost::new(move |g| sink.borrow_mut().push(g)).with_context_menu(move |p, x, y| {
        seen.set(Some((p, x, y)));
        true
    });
    let mut set = ControlSet::new(host).with(Control::knob(Area::rect(0.0, 0.0, 60.0, 60.0), 0, &GAIN));
    assert!(!set.context_click(100.0, 100.0), "empty space is the host's");
    assert!(asked.get().is_none());
    assert!(set.context_click(30.0, 20.0));
    assert_eq!(asked.get(), Some((0, 30, 20)));
    assert!(set.take_param_menu().is_none() && take(&log).is_empty());
    // No host menu: the SDK queues its own, once.
    let (mut set, log) = knob_rig();
    assert!(set.context_click(30.0, 20.0));
    let menu = set.take_param_menu().expect("fallback menu");
    assert_eq!((menu.param, menu.label.as_str()), (0, "Gain"));
    assert!(set.take_param_menu().is_none() && take(&log).is_empty());
    // A held control keeps the click.
    set.mouse_down(30.0, 30.0, 1);
    assert!(!set.context_click(30.0, 30.0));
}

#[test]
fn sdk_menu_items_reset_copy_paste_and_type() {
    let (mut set, log) = knob_rig();
    set.param_changed(0, 10.0);
    assert_eq!(set.param_menu_action(0, ParamMenuAction::Copy), Some("10.0 dB".to_string()));
    assert!(take(&log).is_empty(), "copy changes nothing");
    assert_eq!(set.param_menu_action(0, ParamMenuAction::Reset), None);
    assert_eq!(take(&log), vec![Begin(0), Perform(0, 0.0), End(0)]);
    // Paste reads units and clamps; junk and unknown parameters do nothing.
    set.param_menu_action(0, ParamMenuAction::Paste("-6 dB".into()));
    assert_eq!(take(&log), vec![Begin(0), Perform(0, -6.0), End(0)]);
    set.param_menu_action(0, ParamMenuAction::Paste("99".into()));
    assert_eq!(take(&log), vec![Begin(0), Perform(0, GAIN.max), End(0)]);
    set.param_menu_action(0, ParamMenuAction::Paste("banana".into()));
    set.param_menu_action(7, ParamMenuAction::Paste("1".into()));
    assert!(take(&log).is_empty());
    assert_eq!(set.param_menu_action(7, ParamMenuAction::Copy), None);
    // Type opens the text field over the control.
    set.param_menu_action(0, ParamMenuAction::Type);
    assert_eq!(set.take_text_edit().map(|e| e.label), Some("Gain".to_string()));
    assert_eq!(set.editing(), Some(0));
}

#[test]
fn return_opens_the_field_on_sliders_and_still_flips_toggles() {
    let (mut set, log) = key_rig();
    focus(&mut set, 0);
    assert!(set.key_down(Key::Return, Modifiers::NONE));
    assert!(set.key_up(Key::Return, Modifiers::NONE));
    assert_eq!(set.take_text_edit().map(|e| e.text), Some("0.0 dB".to_string()));
    set.text_edit_cancel();
    focus(&mut set, 3); // key bank: the choice's name
    assert!(set.key_down(Key::Return, Modifiers::NONE));
    assert_eq!(set.take_text_edit().map(|e| e.text), Some("B".to_string()));
    set.text_edit_cancel();
    focus(&mut set, 1);
    assert!(set.key_down(Key::Return, Modifiers::NONE));
    assert!(set.take_text_edit().is_none());
    assert_eq!(take(&log), vec![Begin(1), Perform(1, 1.0), End(1)]);
}

#[test]
fn committing_text_parses_clamps_and_sends_one_gesture() {
    let (mut set, log) = knob_rig();
    assert!(!set.text_edit_commit("3"), "no edit is open");
    set.mouse_down(30.0, 30.0, 2);
    set.mouse_up(30.0, 30.0);
    assert!(set.text_edit_commit("-6 dB"));
    assert_eq!(take(&log), vec![Begin(0), Perform(0, -6.0), End(0)]);
    assert_eq!(set.get(0).unwrap().value(), -6.0);
    assert_eq!(set.editing(), None);
    // Out of range text is clamped, like every value.
    set.begin_text_edit(0);
    assert!(set.text_edit_commit("99"));
    assert_eq!(take(&log), vec![Begin(0), Perform(0, 24.0), End(0)]);
}

#[test]
fn invalid_text_is_refused_and_keeps_the_edit_open() {
    let (mut set, log) = knob_rig();
    set.begin_text_edit(0);
    for bad in ["", "abc", "12 parsecs", "nan"] {
        assert!(!set.text_edit_commit(bad), "{bad:?}");
    }
    assert!(take(&log).is_empty());
    assert_eq!(set.editing(), Some(0));
    assert!(set.text_edit_commit("1"));
    // Cancel sends nothing and ends it.
    set.begin_text_edit(0);
    take(&log);
    set.text_edit_cancel();
    assert!(take(&log).is_empty() && set.editing().is_none() && !set.text_edit_commit("2"));
}

#[test]
fn nothing_to_type_for_toggles_buttons_and_read_only_controls() {
    let (mut set, _log) = key_rig();
    for id in [1, 2, 5] {
        assert!(!set.begin_text_edit(id), "{id}");
    }
    assert!(!set.begin_text_edit(99));
    assert!(set.take_text_edit().is_none());
}

#[test]
fn tooltips_name_the_parameter_and_follow_the_value() {
    let (mut set, _log) = key_rig();
    set.add(Control::knob(Area::rect(0.0, 200.0, 40.0, 40.0), 0, &GAIN).tooltip("Input level"));
    let tips = set.tooltips();
    assert_eq!(tips.len(), set.len());
    assert_eq!((tips[0].text.as_str(), tips[0].rect), ("Gain: 0.0 dB", DamageRect::new(0.0, 0.0, 60.0, 60.0)));
    assert_eq!(tips[1].text, "Warm: Off");
    assert_eq!(tips[3].text, "Mode: B");
    assert_eq!(tips[7].text, "Input level");
    set.param_changed(0, -6.0);
    assert_eq!(set.tooltips()[0].text, "Gain: -6.0 dB");
}
