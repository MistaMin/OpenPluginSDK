//! What the GUI checker hears from the editor it runs. Per thread: tests run side by side.

use std::cell::RefCell;

use goodlookindri::scene::Scene;

use crate::check::Finding;

/// What was heard between `start` and `stop`.
#[derive(Default)]
pub(crate) struct Tape {
    pub notes: Vec<Finding>,
    /// Ids that the editor left out on purpose (`Panel::hide`).
    pub hidden: Vec<String>,
    /// The fixed layer, from the last frame in which the `layer` closure ran.
    pub layer: Scene,
    /// The moving parts of the last full repaint.
    pub parts: Scene,
}

thread_local! {
    static TAPE: RefCell<Option<Tape>> = const { RefCell::new(None) };
}

fn tape(f: impl FnOnce(&mut Tape)) {
    TAPE.with(|t| {
        if let Some(tape) = t.borrow_mut().as_mut() {
            f(tape);
        }
    });
}

/// Listen on this thread, with an empty tape.
pub(crate) fn start() {
    TAPE.with(|t| *t.borrow_mut() = Some(Tape::default()));
}

/// Stop listening on this thread and hand over the tape.
pub(crate) fn stop() -> Tape {
    TAPE.with(|t| t.borrow_mut().take()).unwrap_or_default()
}

/// The same finding twice counts once (`Values::get` runs for every point of a curve).
pub(crate) fn note(finding: Finding) {
    tape(|t| {
        if !t.notes.contains(&finding) {
            t.notes.push(finding);
        }
    });
}

/// `Panel::hide` was called for this id.
pub(crate) fn hidden(id: &str) {
    tape(|t| t.hidden.push(id.to_string()));
}

/// A frame painted its fixed layer.
pub(crate) fn layer(scene: &Scene) {
    tape(|t| t.layer = scene.clone());
}

/// A full repaint painted its moving parts.
pub(crate) fn parts(scene: &Scene) {
    tape(|t| t.parts = scene.clone());
}

#[cfg(test)]
mod tests {
    use goodlookindri::color::Color;
    use goodlookindri::scene::{Point, Rect};

    use super::*;
    use crate::SceneCanvas;
    use crate::check::FindingKind;

    fn finding(text: &str) -> Finding {
        Finding { kind: FindingKind::BadId, text: text.into(), at: None }
    }

    #[test]
    fn a_note_counts_once_and_nothing_is_heard_before_start_or_after_stop() {
        note(finding("early"));
        start();
        for text in ["a", "b", "a", "a"] {
            note(finding(text));
        }
        hidden("mix");
        let tape = stop();
        assert_eq!(tape.notes, [finding("a"), finding("b")]);
        assert_eq!(tape.hidden, ["mix"]);
        note(finding("late"));
        assert!(stop().notes.is_empty());
    }

    #[test]
    fn each_thread_has_a_recorder_of_its_own() {
        start();
        note(finding("mine"));
        let other = std::thread::spawn(|| {
            note(finding("not heard"));
            start();
            note(finding("theirs"));
            stop().notes
        });
        assert_eq!(other.join().expect("the other thread"), [finding("theirs")]);
        assert_eq!(stop().notes, [finding("mine")]);
    }

    #[test]
    fn a_full_repaint_hands_over_its_layer_and_its_parts() {
        let words = |text: &str| {
            let mut scene = Scene::new();
            scene.fill_rect(Rect::new(0.0, 0.0, 9.0, 9.0), Color(0xff20_2020), Color(0xff20_2020), true);
            scene.text(Point::new(4.0, 4.0), text, Color(0xffff_ffff), 10.0, false);
            scene
        };
        let mut canvas = SceneCanvas::new(40.0, 20.0);
        start();
        let mut frame = |text: &str, damage: Option<&[crate::DamageRect]>| {
            canvas.frame_parts(1.0, 0, |dl| dl.append(words("layer")), |dl, _| dl.append(words(text)), damage);
        };
        frame("one", None);
        // A partial repaint may leave parts out, so it is not what the page looks like.
        frame("two", Some(&[crate::DamageRect::new(0.0, 0.0, 4.0, 4.0)]));
        let tape = stop();
        assert_eq!((tape.layer.cmds, tape.parts.cmds), (words("layer").cmds, words("one").cmds));
    }
}
