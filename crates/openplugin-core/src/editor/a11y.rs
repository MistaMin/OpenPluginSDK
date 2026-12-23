//! Accessibility nodes, roles, actions, and numeric ranges for screen readers.

use super::DamageRect;

/// What a screen reader is told an accessibility node is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum AccessRole {
    /// A value along a range: knob, fader, choice.
    Slider,
    /// Two states: on or off.
    Switch,
    /// A momentary push.
    Button,
}

/// What a screen reader asks a node to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum AccessAction {
    /// One step up (VoiceOver: Control-Option-Up).
    Increment,
    /// One step down.
    Decrement,
    /// Press (VoiceOver: Control-Option-Space): flip a switch, push a button.
    Press,
}

/// One thing a screen reader can find in an editor: a control with a name, a
/// value as text, a role and a place. What [`super::Editor::accessibility_nodes`]
/// returns.
#[derive(Clone, Debug, PartialEq)]
pub struct AccessNode {
    /// The name read first (the parameter's name).
    pub label: String,
    /// The value as text (`ParamInfo::format`).
    pub value: String,
    /// What kind of control it is.
    pub role: AccessRole,
    /// A [`AccessRole::Switch`] is on.
    pub on: bool,
    /// Where it is, in editor points, origin top left.
    pub rect: DamageRect,
    /// The node has the editor's keyboard focus.
    pub focused: bool,
    /// False for a read-only control: it is listed but takes no actions.
    pub enabled: bool,
}

/// The numbers behind a [`AccessRole::Slider`] node, for a screen reader that
/// reads and sets a value along a range (UI Automation's range value). What
/// [`super::Editor::accessibility_range`] returns. Plain values.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AccessRange {
    /// Lowest plain value.
    pub min: f64,
    /// Highest plain value.
    pub max: f64,
    /// Current plain value.
    pub value: f64,
    /// One step: what a screen reader's "increase" adds.
    pub step: f64,
}
