//! One test that looks at a finished editor: it works every control, checks the page, saves a
//! picture and says in plain words what is wrong.

use std::path::PathBuf;

use openplugin_core::editor::DamageRect;
use openplugin_core::{EditorFactory, Plugin};

/// Opens the editor, works every control, checks the page, saves a picture.
/// Panics with the list of findings.
pub fn assert_gui<P: Plugin + Default>(_make: EditorFactory) {
    todo!("filled by package D")
}

/// [`assert_gui`] without the panic, for an editor that breaks a rule on purpose: filter the list.
pub fn check_gui<P: Plugin + Default>(_make: EditorFactory) -> GuiReport {
    todo!("filled by package D")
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
}
