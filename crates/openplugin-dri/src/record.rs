//! What the GUI checker hears from the editor it runs. Per thread: tests run side by side.

use std::cell::RefCell;

use goodlookindri::scene::Scene;

use crate::check::Finding;

/// What was heard between `start` and `stop`.
#[derive(Default)]
#[allow(dead_code)] // read by the checker: package D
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
#[allow(dead_code)] // called by the checker: package D
pub(crate) fn start() {
    TAPE.with(|t| *t.borrow_mut() = Some(Tape::default()));
}

/// Stop listening on this thread and hand over the tape.
#[allow(dead_code)] // called by the checker: package D
pub(crate) fn stop() -> Tape {
    TAPE.with(|t| t.borrow_mut().take()).unwrap_or_default()
}

/// The same finding twice counts once (`Values::get` runs for every point of a curve).
#[allow(dead_code)] // called by `Panel`: package B
pub(crate) fn note(finding: Finding) {
    tape(|t| {
        if !t.notes.contains(&finding) {
            t.notes.push(finding);
        }
    });
}

/// `Panel::hide` was called for this id.
#[allow(dead_code)] // called by `Panel`: package B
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
