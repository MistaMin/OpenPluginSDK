//! Undo and redo of parameter edits.

use std::collections::VecDeque;

/// A value to give a parameter, from [`UndoHistory::undo`] or [`UndoHistory::redo`].
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParamEdit {
    /// The parameter's position in the table.
    pub index: usize,
    /// Its value, in the unit that was recorded.
    pub value: f32,
}

#[derive(Clone, Copy, Debug)]
struct Change {
    index: usize,
    from: f32,
    to: f32,
}

impl Change {
    fn is_net(&self) -> bool {
        self.from.to_bits() != self.to.to_bits()
    }
}

/// The edits a user made in the editor, as steps to undo and redo. A step is everything recorded
/// between [`begin`](Self::begin) and [`end`](Self::end), so a whole drag is one step.
///
/// The editor sends the edits it gets back to the host as normal gestures, and does not record
/// them again. For the UI thread: it allocates.
///
/// ```
/// use openplugin_core::editor::UndoHistory;
/// let mut history = UndoHistory::new(100);
/// history.begin();
/// history.record(3, 0.0, 0.5);
/// history.record(3, 0.5, 1.0);
/// history.end();
/// let undo = history.undo();
/// assert_eq!((undo.len(), undo[0].index, undo[0].value), (1, 3, 0.0));
/// assert_eq!(history.redo()[0].value, 1.0);
/// assert!(history.can_undo() && !history.can_redo());
/// ```
#[derive(Clone, Debug)]
pub struct UndoHistory {
    limit: usize,
    done: VecDeque<Vec<Change>>,
    undone: Vec<Vec<Change>>,
    open: Option<Vec<Change>>,
}

impl UndoHistory {
    /// An empty history that keeps the newest `limit` steps.
    pub const fn new(limit: usize) -> Self {
        Self { limit, done: VecDeque::new(), undone: Vec::new(), open: None }
    }

    /// Start a step, usually where the gesture begins. A step still open is closed first.
    pub fn begin(&mut self) {
        self.end();
        self.open = Some(Vec::new());
    }

    /// Parameter `index` went from `from` to `to`. Repeated changes of one parameter in a step keep
    /// the first `from` and the last `to`. Outside a step, the change is a step of its own.
    pub fn record(&mut self, index: usize, from: f32, to: f32) {
        let change = Change { index, from, to };
        match &mut self.open {
            Some(step) => match step.iter_mut().find(|c| c.index == index) {
                Some(earlier) => earlier.to = to,
                None => step.push(change),
            },
            None => self.push(vec![change]),
        }
    }

    /// Close the step. One that changed nothing in the end leaves no trace; any other clears redo.
    pub fn end(&mut self) {
        if let Some(step) = self.open.take() {
            self.push(step);
        }
    }

    fn push(&mut self, mut step: Vec<Change>) {
        step.retain(Change::is_net);
        if step.is_empty() {
            return;
        }
        self.undone.clear();
        self.done.push_back(step);
        if self.done.len() > self.limit {
            self.done.pop_front();
        }
    }

    /// Forget everything, for example when the host loads another state.
    pub fn clear(&mut self) {
        self.done.clear();
        self.undone.clear();
        self.open = None;
    }

    /// The edits that take the newest step back, last change first; empty when there is none.
    /// Closes an open step first.
    pub fn undo(&mut self) -> Vec<ParamEdit> {
        self.end();
        let Some(step) = self.done.pop_back() else { return Vec::new() };
        let edits = step.iter().rev().map(|c| ParamEdit { index: c.index, value: c.from }).collect();
        self.undone.push(step);
        edits
    }

    /// The edits that repeat the step last undone; empty when there is none. Closes an open step
    /// first, which clears redo if that step changed something.
    pub fn redo(&mut self) -> Vec<ParamEdit> {
        self.end();
        let Some(step) = self.undone.pop() else { return Vec::new() };
        let edits = step.iter().map(|c| ParamEdit { index: c.index, value: c.to }).collect();
        self.done.push_back(step);
        edits
    }

    /// Whether [`undo`](Self::undo) would return edits.
    pub fn can_undo(&self) -> bool {
        !self.done.is_empty() || (self.limit > 0 && self.open_step_is_net())
    }

    /// Whether [`redo`](Self::redo) would return edits.
    pub fn can_redo(&self) -> bool {
        !self.undone.is_empty() && !self.open_step_is_net()
    }

    fn open_step_is_net(&self) -> bool {
        self.open.iter().flatten().any(Change::is_net)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(edits: Vec<ParamEdit>) -> Vec<(usize, f32)> {
        edits.iter().map(|e| (e.index, e.value)).collect()
    }

    #[test]
    fn a_drag_is_one_step_and_comes_back() {
        let mut h = UndoHistory::new(10);
        h.begin();
        for i in 0..100 {
            h.record(2, i as f32, (i + 1) as f32);
        }
        h.end();
        assert_eq!(pairs(h.undo()), [(2, 0.0)]);
        assert!(!h.can_undo() && h.can_redo());
        assert_eq!(pairs(h.undo()), []);
        assert_eq!(pairs(h.redo()), [(2, 100.0)]);
        assert!(h.can_undo() && !h.can_redo());
        assert_eq!(pairs(h.redo()), []);
    }

    #[test]
    fn two_parameters_come_back_in_reverse_order() {
        let mut h = UndoHistory::new(10);
        h.begin();
        h.record(0, 1.0, 2.0);
        h.record(1, 3.0, 4.0);
        h.record(0, 2.0, 5.0);
        h.end();
        assert_eq!(pairs(h.undo()), [(1, 3.0), (0, 1.0)]);
        assert_eq!(pairs(h.redo()), [(0, 5.0), (1, 4.0)]);
    }

    #[test]
    fn the_limit_drops_the_oldest_step() {
        let mut h = UndoHistory::new(2);
        for i in 0..3 {
            h.record(i, 0.0, 1.0);
        }
        assert_eq!([pairs(h.undo()), pairs(h.undo()), pairs(h.undo())], [vec![(2, 0.0)], vec![(1, 0.0)], vec![]]);
        let mut none = UndoHistory::new(0);
        none.record(0, 0.0, 1.0);
        none.begin();
        none.record(0, 0.0, 1.0);
        assert!(!none.can_undo() && none.undo().is_empty());
    }

    #[test]
    fn a_step_without_a_net_change_leaves_nothing_and_keeps_redo() {
        let mut h = UndoHistory::new(10);
        h.record(0, 0.0, 1.0);
        h.undo();
        h.begin();
        h.record(1, 0.5, 0.9);
        assert!(h.can_undo() && !h.can_redo());
        h.record(1, 0.9, 0.5);
        assert!(!h.can_undo() && h.can_redo());
        h.end();
        assert_eq!(pairs(h.redo()), [(0, 1.0)]);
    }

    #[test]
    fn a_new_step_clears_redo_and_undo_closes_an_open_one() {
        let mut h = UndoHistory::new(10);
        h.record(0, 0.0, 1.0);
        h.undo();
        h.begin();
        h.record(1, 0.0, 1.0);
        assert_eq!(pairs(h.undo()), [(1, 0.0)], "undo during the gesture");
        assert_eq!(pairs(h.redo()), [(1, 1.0)]);
        assert_eq!(pairs(h.redo()), [], "the first step is gone from redo");
        h.clear();
        assert!(!h.can_undo() && !h.can_redo());
    }
}
