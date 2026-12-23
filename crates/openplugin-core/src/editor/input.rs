//! Keyboard keys and modifier flags delivered to editors.

/// Which modifier keys are held. A view that knows them reports a change
/// through [`super::Editor::modifiers_changed`]; a view that does not never calls it
/// and the editor sees none held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    /// Shift.
    pub shift: bool,
    /// Control.
    pub ctrl: bool,
    /// Alt (Option on a Mac).
    pub alt: bool,
    /// Command on a Mac, the Windows key elsewhere.
    pub command: bool,
}

impl Modifiers {
    /// No key held.
    pub const NONE: Self = Self { shift: false, ctrl: false, alt: false, command: false };

    /// The modifiers that ask for fine adjustment: Shift or Command. Control
    /// is left out because a Control-click is a right click on macOS.
    pub fn fine(&self) -> bool {
        self.shift || self.command
    }
}

/// A key an editor can ask for. The view maps the platform's key codes to
/// these; everything else arrives as [`Key::Char`] (the character the key
/// types without modifiers, in lower case) or is not delivered at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Key {
    /// Left arrow.
    Left,
    /// Right arrow.
    Right,
    /// Up arrow.
    Up,
    /// Down arrow.
    Down,
    /// Page Up.
    PageUp,
    /// Page Down.
    PageDown,
    /// Home.
    Home,
    /// End.
    End,
    /// Tab (with Shift for backwards).
    Tab,
    /// Return and the keypad Enter.
    Return,
    /// Escape.
    Escape,
    /// The key that deletes forward (Fn-Delete on a Mac keyboard).
    Delete,
    /// The key above Return, which deletes backward.
    Backspace,
    /// The space bar.
    Space,
    /// Any other key that types a character: that character, unmodified, lower case.
    Char(char),
}
