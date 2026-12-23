//! Contract tests for `openplugin_core::editor`.

use std::rc::Rc;
use std::sync::Arc;

use openplugin_core::editor::{
    AccessAction, DamageRect, DamageTracker, Editor, EditorHost, Frame, Gesture, GestureQueue,
    ParamMenuAction, SizeRange, ValueMirror,
};
use openplugin_core::TrackInfo;

#[test]
fn damage_tracker_merges_and_clears() {
    let mut d = DamageTracker::new();
    assert!(d.pending().is_none(), "nothing drawn yet: everything");
    d.clear();
    assert!(d.is_clean() && d.pending() == Some(&[][..]));
    d.add(DamageRect::new(0.0, 0.0, 10.0, 10.0));
    d.add(DamageRect::new(50.0, 50.0, 5.0, 5.0));
    d.add(DamageRect::new(0.0, 0.0, 0.0, 9.0));
    assert_eq!(d.pending().map(<[_]>::len), Some(2));
    d.add(DamageRect::new(8.0, 8.0, 50.0, 50.0));
    assert_eq!(d.pending(), Some(&[DamageRect::new(0.0, 0.0, 58.0, 58.0)][..]));
    d.add(DamageRect::new(f32::NAN, 0.0, 1.0, 1.0));
    assert!(d.pending().is_none());
    d.clear();
    for i in 0..40 {
        d.add(DamageRect::new(i as f32 * 20.0, 0.0, 5.0, 5.0));
    }
    assert!(d.pending().is_none(), "too many rectangles become everything");
    assert!(Probe(Vec::new()).damage().is_none(), "the default is a full redraw");
}

#[test]
fn queue_keeps_order_and_rejects_when_full() {
    let q = GestureQueue::new(3);
    assert!(q.push(Gesture::Begin(7)));
    assert!(q.push(Gesture::Perform(7, -2.5)));
    assert!(q.push(Gesture::End(7)));
    assert!(!q.push(Gesture::Begin(1)), "full");
    assert_eq!(q.pop(), Some(Gesture::Begin(7)));
    assert_eq!(q.pop(), Some(Gesture::Perform(7, -2.5)));
    assert_eq!(q.pop(), Some(Gesture::End(7)));
    assert_eq!(q.pop(), None);
    assert!(q.is_empty());
}

#[test]
fn queue_works_across_threads() {
    let q = Arc::new(GestureQueue::new(64));
    let producer = {
        let q = q.clone();
        std::thread::spawn(move || {
            for i in 0..10_000u32 {
                while !q.push(Gesture::Perform(i % 100, i as f32)) {
                    std::thread::yield_now();
                }
            }
        })
    };
    let mut next = 0u32;
    while next < 10_000 {
        if let Some(Gesture::Perform(i, v)) = q.pop() {
            assert_eq!((i, v), (next % 100, next as f32));
            next += 1;
        }
    }
    producer.join().unwrap();
}

#[test]
fn size_range_clamps_each_side_without_an_aspect() {
    let r = SizeRange::between((100, 50), (400, 200));
    assert_eq!(r.clamp(10, 10), (100, 50));
    assert_eq!(r.clamp(1000, 1000), (400, 200));
    assert_eq!(r.clamp(250, 60), (250, 60));
    assert_eq!(r.clamp(0, 0), (100, 50));
    assert!(r.contains(100, 200) && !r.contains(99, 100) && !r.contains(100, 201));
    assert!(r.can_resize_horizontally() && r.can_resize_vertically() && !r.is_fixed());
}

#[test]
fn fixed_range_always_gives_its_size() {
    let r = SizeRange::fixed(240, 160);
    assert!(r.is_fixed() && !r.can_resize_horizontally() && !r.can_resize_vertically());
    for (w, h) in [(0, 0), (240, 160), (1, 9999), (u32::MAX, u32::MAX)] {
        assert_eq!(r.clamp(w, h), (240, 160));
    }
    // Written upside down, the bounds are put in order.
    let odd = SizeRange { min: (300, 300), max: (10, 10), aspect: Some((0, 5)) };
    assert_eq!(odd.clamp(5, 5), (300, 300));
    assert!(odd.is_fixed());
}

#[test]
fn aspect_keeps_the_shape_inside_the_bounds() {
    let r = SizeRange::between((180, 120), (480, 320)).with_aspect(3, 2);
    assert_eq!(r.clamp(240, 160), (240, 160));
    for (w, h) in [(300, 160), (100, 100), (900, 100), (1, 1), (481, 321), (333, 777), (u32::MAX, 1)] {
        let (cw, ch) = r.clamp(w, h);
        assert!(r.contains(cw, ch), "{w}x{h} gave {cw}x{ch}");
        assert!((i64::from(cw) * 2 - i64::from(ch) * 3).abs() <= 2, "{w}x{h} gave {cw}x{ch}");
        assert_eq!(r.clamp(cw, ch), (cw, ch), "a result is a fixed point");
    }
    assert_eq!(r.clamp(2000, 2000), (480, 320));
    assert_eq!(r.clamp(1, 1), (180, 120));
    for (aw, ah) in [(3, 2), (16, 9), (1, 1), (7, 5)] {
        let r = SizeRange::between((151, 97), (611, 433)).with_aspect(aw, ah);
        for w in (1..800).step_by(13) {
            for h in (1..600).step_by(11) {
                let c = r.clamp(w, h);
                assert!(r.contains(c.0, c.1), "{aw}:{ah} {w}x{h} gave {c:?}");
                assert_eq!(r.clamp(c.0, c.1), c, "{aw}:{ah} {w}x{h} gave {c:?}");
            }
        }
    }
}

#[test]
fn aspect_with_bounds_of_another_shape_stays_inside_them() {
    // 1:1 inside a wide box: the height limit decides.
    let r = SizeRange::between((100, 100), (400, 200)).with_aspect(1, 1);
    assert_eq!(r.clamp(900, 900), (200, 200));
    assert_eq!(r.clamp(5, 5), (100, 100));
}

#[test]
fn default_editor_is_fixed_and_ignores_resize() {
    let mut probe = Probe(Vec::new());
    assert_eq!(probe.size_range(), SizeRange::fixed(1, 1));
    probe.resize(50, 50);
    assert_eq!(probe.size(), (1, 1));
}

#[test]
fn default_editor_has_no_accessibility_nodes_and_ignores_actions() {
    let mut probe = Probe(Vec::new());
    assert!(probe.accessibility_nodes().is_empty());
    assert!(!probe.accessibility_action(0, AccessAction::Increment));
    assert!(!probe.accessibility_focus(0));
    assert!(probe.accessibility_range(0).is_none());
    assert!(!probe.accessibility_set_value(0, 1.0));
}

#[test]
fn default_editor_ignores_text_tooltips_and_files() {
    let mut probe = Probe(Vec::new());
    assert!(probe.take_text_edit().is_none() && !probe.text_edit_commit("1"));
    assert!(probe.tooltips().is_empty() && !probe.wants_drops());
    assert!(!probe.accepts_drop(1.0, 1.0) && !probe.files_dropped(&[], 1.0, 1.0));
    assert!(probe.take_file_dialog().is_none() && probe.take_folder_dialog().is_none());
    probe.folder_dialog_done(1, None);
}

#[test]
fn default_editor_has_no_menu_and_ignores_track_info() {
    let mut probe = Probe(Vec::new());
    assert!(!probe.right_mouse_down(1.0, 1.0) && probe.take_param_menu().is_none());
    assert!(probe.param_menu_action(0, ParamMenuAction::Copy).is_none());
    probe.track_info(&TrackInfo::default());
}

#[test]
fn context_menu_needs_a_handler_and_finite_points() {
    assert!(!EditorHost::detached().context_menu(0, 1.0, 1.0));
    let seen = Rc::new(std::cell::Cell::new((0, 0, 0)));
    let sink = seen.clone();
    let host = EditorHost::detached().with_context_menu(move |p, x, y| {
        sink.set((p, x, y));
        true
    });
    assert!(host.context_menu(3, 10.4, 20.6));
    assert_eq!(seen.get(), (3, 10, 21));
    seen.set((0, 0, 0));
    assert!(!host.context_menu(3, f32::NAN, 1.0));
    assert_eq!(seen.get(), (0, 0, 0));
}

#[test]
fn request_resize_needs_a_handler_and_clamps() {
    let range = SizeRange::between((10, 10), (100, 100));
    assert!(!EditorHost::detached().request_resize(&range, 50, 50));
    let seen = Rc::new(std::cell::Cell::new((0, 0)));
    let sink = seen.clone();
    let host = EditorHost::detached().with_resize(move |w, h| {
        sink.set((w, h));
        true
    });
    assert!(host.request_resize(&range, 500, 5));
    assert_eq!(seen.get(), (100, 10));
}

struct Probe(Vec<(usize, f32)>);
impl Editor for Probe {
    fn size(&self) -> (u32, u32) {
        (1, 1)
    }
    fn param_changed(&mut self, index: usize, plain: f32) {
        self.0.push((index, plain));
    }
    fn render(&mut self, _: f32) -> Frame<'_> {
        Frame::new(&[0], 1, 1)
    }
}

#[test]
fn mirror_reports_everything_once_then_only_changes() {
    let mut mirror = ValueMirror::new(3);
    let mut probe = Probe(Vec::new());
    let values = std::cell::RefCell::new([1.0f32, 2.0, 3.0]);
    mirror.update(&mut probe, |i| Some(values.borrow()[i]));
    assert_eq!(probe.0.len(), 3);
    probe.0.clear();
    mirror.update(&mut probe, |i| Some(values.borrow()[i]));
    assert!(probe.0.is_empty());
    values.borrow_mut()[1] = 5.0;
    mirror.update(&mut probe, |i| Some(values.borrow()[i]));
    assert_eq!(probe.0, vec![(1, 5.0)]);
    mirror.invalidate();
    probe.0.clear();
    mirror.update(&mut probe, |i| Some(values.borrow()[i]));
    assert_eq!(probe.0.len(), 3);
}

#[test]
fn host_set_is_a_full_gesture() {
    let log = Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = log.clone();
    let host = EditorHost::new(move |g| sink.borrow_mut().push(g));
    host.set(4, 0.5);
    host.perform(4, f32::NAN);
    assert_eq!(*log.borrow(), vec![Gesture::Begin(4), Gesture::Perform(4, 0.5), Gesture::End(4)]);
}
