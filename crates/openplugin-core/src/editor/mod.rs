//! The format-neutral editor contract.
//!
//! An editor is the plugin's own window content. The SDK hosts it in every
//! format: CLAP (`clap.gui`), LV2 (`ui:CocoaUI`), and the VST3, Audio Unit and
//! AAX shells (`op_editor_*`). The plugin writes one [`Editor`] and one
//! [`EditorFactory`]; the format bridges do the rest.
//!
//! The rules are the same in every format:
//!
//! * Every [`Editor`] call is on the main thread.
//! * The editor never writes to the engine. It reports a change through
//!   [`EditorHost`] as a gesture ([`Gesture`]) in plain units, and the host
//!   brings the value back to the engine as an ordinary parameter change.
//! * Values that change elsewhere (automation, a preset the host loads) reach
//!   the editor through [`Editor::param_changed`].
//! * An editor exists before it has an engine, and the engine it shows can be
//!   replaced while it is open (a shell recreates its engine when the host
//!   reconfigures it). [`Editor::bind`] hands it the [`EditorState`] that the
//!   engine published through [`crate::Plugin::editor_state`], or `None`.
//!
//! Size: an editor is fixed-size unless it says otherwise. [`Editor::size_range`]
//! gives the sizes it can take ([`SizeRange`]) and [`Editor::resize`] is how a
//! host moves it to one of them; [`Editor::size`] is always the current size.
//! An editor asks its host for a size with [`EditorHost::request_resize`].
//!
//! Pixels are 32-bit words `0x00RRGGBB`, rows top to bottom, which is what
//! the macOS view in `openplugin-dri` blits.

use std::any::Any;
use std::path::PathBuf;
use std::sync::Arc;

mod a11y;
mod bridge;
mod damage;
mod host;
mod input;
mod requests;
mod undo;

pub use a11y::{AccessAction, AccessNode, AccessRange, AccessRole};
#[doc(hidden)]
pub use bridge::{GestureQueue, ValueMirror};
pub use damage::{DamageRect, DamageTracker, SizeRange};
pub use host::{EditorHost, Gesture};
pub use input::{Key, Modifiers};
pub use requests::{FileDialog, FolderDialog, ParamMenu, ParamMenuAction, TextEdit, Tooltip};
pub use undo::{ParamEdit, UndoHistory};

/// What an engine shares with its editor: meters, an analyser ring, display
/// choices that survive a reopen. The plugin defines the type and the editor
/// downcasts it (`state.downcast::<MyShared>()`).
pub type EditorState = Arc<dyn Any + Send + Sync>;

/// A rendered editor frame. `pixels.len() == width * height`, each pixel
/// `0x00RRGGBB`, rows from the top. The pixel format never changes.
#[derive(Clone, Copy)]
#[non_exhaustive]
pub struct Frame<'a> {
    /// `width * height` pixels, `0x00RRGGBB`, row by row from the top.
    pub pixels: &'a [u32],
    /// Width in device pixels.
    pub width: usize,
    /// Height in device pixels.
    pub height: usize,
}

impl<'a> Frame<'a> {
    /// A frame over `pixels`. The length is not checked: keep it
    /// `width * height`.
    pub const fn new(pixels: &'a [u32], width: usize, height: usize) -> Self {
        Self { pixels, width, height }
    }
}

/// The plugin's editor. Main thread only; it is never sent to another thread.
/// Calls may allocate. Three methods are required: `size`, `param_changed`
/// and `render`.
///
/// ```
/// use openplugin_core::{Editor, EditorHost, Frame};
///
/// struct Swatch { pixels: Vec<u32>, gain: f32, host: EditorHost }
///
/// impl Editor for Swatch {
///     fn size(&self) -> (u32, u32) { (64, 32) }
///     fn param_changed(&mut self, _index: usize, plain: f32) { self.gain = plain; }
///     fn render(&mut self, scale: f32) -> Frame<'_> {
///         let (w, h) = ((64.0 * scale) as usize, (32.0 * scale) as usize);
///         let shade = (self.gain.clamp(0.0, 1.0) * 255.0) as u32;
///         self.pixels.clear();
///         self.pixels.resize(w * h, shade << 8);
///         Frame::new(&self.pixels, w, h)
///     }
///     fn mouse_down(&mut self, _x: f32, y: f32, _clicks: u32) {
///         self.host.set(0, 1.0 - y / 32.0);
///     }
/// }
///
/// fn make_editor(host: EditorHost) -> Option<Box<dyn Editor>> {
///     Some(Box::new(Swatch { pixels: Vec::new(), gain: 0.0, host }))
/// }
///
/// let factory: openplugin_core::EditorFactory = make_editor;
/// let mut editor = factory(EditorHost::detached()).unwrap();
/// editor.param_changed(0, 0.5);
/// let frame = editor.render(2.0);
/// assert_eq!((frame.width, frame.height), (128, 64));
/// ```
pub trait Editor {
    /// The current size in points (logical pixels). A fixed editor never
    /// changes it; a resizable one changes it in [`Self::resize`].
    fn size(&self) -> (u32, u32);

    /// The sizes this editor can take. The default is the current size alone,
    /// so an editor that does not override this and [`Self::resize`] stays
    /// fixed in every format.
    fn size_range(&self) -> SizeRange {
        let (w, h) = self.size();
        SizeRange::fixed(w, h)
    }

    /// The host gives the editor a new size in points. Called only with a size
    /// inside [`Self::size_range`]. Afterwards [`Self::size`] is that size and
    /// [`Self::render`] draws at it. The default ignores it.
    fn resize(&mut self, _width: u32, _height: u32) {}

    /// Show the engine whose state this is, or no engine. Called after
    /// creation when the engine is known, and again whenever it changes.
    fn bind(&mut self, _state: Option<EditorState>) {}

    /// A parameter value from the host, plain. Only called when it changed.
    fn param_changed(&mut self, index: usize, plain: f32);

    /// The newest levels, before a tick, when audio ran since the last call.
    /// Peaks are the highest since then. The default ignores them.
    fn meters_changed(&mut self, _frame: &crate::MeterFrame) {}

    /// Animation step, about 30 times a second. `dt` is in seconds.
    fn tick(&mut self, _dt: f32) {}

    /// Draw the editor at `scale` device pixels per point.
    fn render(&mut self, scale: f32) -> Frame<'_>;

    /// What changed on screen since the last call: `None` for everything (the
    /// default, so an editor that does not override this is redrawn in full),
    /// or the rectangles in points, none at all when nothing changed. The view
    /// calls it after each [`Self::tick`] and input call, and invalidates only
    /// those rectangles. The rectangles must cover every pixel that differs
    /// from the frame last returned by [`Self::render`], anti-aliasing and
    /// shadows included. A view that does not ask still gets correct frames:
    /// [`Self::render`] repaints whatever is pending itself.
    fn damage(&mut self) -> Option<Vec<DamageRect>> {
        None
    }

    /// The held modifier keys changed. Called before the mouse call that
    /// they belong to, never when nothing changed. Optional: a view that does
    /// not report modifiers leaves this uncalled.
    fn modifiers_changed(&mut self, _modifiers: Modifiers) {}

    /// Whether the editor wants key events. A view takes keyboard focus only
    /// while this is true, so an editor that says no (the default) leaves every
    /// key with the host, as before.
    fn wants_keys(&self) -> bool {
        false
    }

    /// A key went down (auto-repeat sends it again). Return true when the
    /// editor used it. A key the editor does not handle must return false: the
    /// view then passes it to the host, which owns transport and shortcuts.
    fn key_down(&mut self, _key: Key, _modifiers: Modifiers) -> bool {
        false
    }

    /// A key went up. Return true when the editor used it, false to pass it
    /// on to the host.
    fn key_up(&mut self, _key: Key, _modifiers: Modifiers) -> bool {
        false
    }

    /// The view gained or lost keyboard focus. On a loss, forget keys held.
    fn focus_changed(&mut self, _focused: bool) {}

    /// The left button went down at (`x`, `y`) points, origin at the top
    /// left. `clicks` is the click count: 1, then 2 for a double click.
    fn mouse_down(&mut self, _x: f32, _y: f32, _clicks: u32) {}
    /// The pointer moved, with or without a button held.
    fn mouse_move(&mut self, _x: f32, _y: f32) {}
    /// The left button went up.
    fn mouse_up(&mut self, _x: f32, _y: f32) {}
    /// Wheel or trackpad scroll; positive `dy` is away from the user.
    fn wheel(&mut self, _x: f32, _y: f32, _dy: f32) {}

    /// What a screen reader sees: one node per control, in reading order, with
    /// the control's place in editor points. The view turns them into
    /// accessibility elements and asks again whenever it needs them, so the
    /// answer is always current. The default is none, which leaves the editor
    /// as one opaque image to a screen reader. Editors built on the control
    /// registry of `openplugin-dri` forward this to it.
    fn accessibility_nodes(&self) -> Vec<AccessNode> {
        Vec::new()
    }

    /// A screen reader acts on node `node` (an index into
    /// [`Self::accessibility_nodes`]). The editor does what the same input
    /// would do with the mouse, as gestures through its [`EditorHost`], and
    /// returns whether it did anything. The default does nothing.
    fn accessibility_action(&mut self, _node: usize, _action: AccessAction) -> bool {
        false
    }

    /// The range and the plain value of node `node`, when it is a value along
    /// a range. A view whose platform reads numbers (Windows) offers them to
    /// the screen reader; one whose platform reads the value as text (macOS)
    /// never asks. The default is none: the node has its text value only.
    fn accessibility_range(&self, _node: usize) -> Option<AccessRange> {
        None
    }

    /// A screen reader sets node `node` to a plain value. The editor brings it
    /// into the range and sends it as one whole gesture, as
    /// [`Self::accessibility_action`] does for a step, and returns whether the
    /// value changed. The default does nothing.
    fn accessibility_set_value(&mut self, _node: usize, _value: f64) -> bool {
        false
    }

    /// A screen reader moves its cursor to node `node`: take keyboard focus
    /// there. True when it did. The default does nothing.
    fn accessibility_focus(&mut self, _node: usize) -> bool {
        false
    }

    /// The right button (or Control-click) went down at (`x`, `y`) points. An
    /// editor with parameter controls asks the host for the parameter's
    /// context menu through [`EditorHost::context_menu`], and when the host
    /// shows none, queues its own for [`Self::take_param_menu`]. Return true
    /// when the click was on a parameter control (the view then does not pass
    /// it on to the host). The default does nothing and returns false.
    fn right_mouse_down(&mut self, _x: f32, _y: f32) -> bool {
        false
    }

    /// The editor wants the view to show the SDK's own parameter menu (items
    /// "Reset to default", "Copy value", "Paste value", "Type value"). Called
    /// after every input call and tick; return the request once. The choice
    /// comes back through [`Self::param_menu_action`]. The default never asks.
    fn take_param_menu(&mut self) -> Option<ParamMenu> {
        None
    }

    /// The user chose an item of the menu for parameter `param`. The editor
    /// does what the matching gesture would do and, for
    /// [`ParamMenuAction::Copy`], returns the text for the clipboard. For
    /// every other action the result is `None`. The default does nothing.
    fn param_menu_action(&mut self, _param: u32, _action: ParamMenuAction) -> Option<String> {
        None
    }

    /// The host told the plugin about its track (name, colour, kind). Called
    /// when the editor is made, if the host has told by then, and whenever the
    /// host changes it. Main thread. The default ignores it.
    fn track_info(&mut self, _info: &crate::TrackInfo) {}

    /// The editor wants the view to open a native text field. Called after
    /// every input call and tick; return the request once and `None` after.
    /// The view shows a field over [`TextEdit::rect`] with the text selected.
    /// Return (and keypad Enter) commits it through [`Self::text_edit_commit`];
    /// Escape calls [`Self::text_edit_cancel`]. The field losing focus commits
    /// the text if `text_edit_commit` accepts it, and otherwise cancels. While the field
    /// is open every key goes to it and none reaches the editor or the host.
    /// The default never asks.
    fn take_text_edit(&mut self) -> Option<TextEdit> {
        None
    }

    /// The user pressed Return in the field. Parse `text`, send the gestures
    /// through the [`EditorHost`] and return true. Return false for text that
    /// is not a value: the field stays open, turns red and the system beeps.
    fn text_edit_commit(&mut self, _text: &str) -> bool {
        false
    }

    /// The field closed without a commit (Escape, invalid text when focus was
    /// lost, a click on the view, a resize). No gesture is sent.
    fn text_edit_cancel(&mut self) {}

    /// The places that show a tooltip. The view keeps one tooltip rectangle
    /// per entry (empty and non-finite rectangles are skipped) and moves them
    /// with the layout: they are compared after every tick and input call.
    /// The text is read again each time a tip is about to show, so a value
    /// that changed since is current. The default is none.
    fn tooltips(&self) -> Vec<Tooltip> {
        Vec::new()
    }

    /// Whether the editor ever accepts dropped files. Asked when the view is
    /// made and on every tick; only a view whose editor says yes registers as
    /// a drag destination, so an editor that says no (the default) leaves
    /// drops to the host.
    fn wants_drops(&self) -> bool {
        false
    }

    /// A drag of files is over the editor at (`x`, `y`) points. True shows
    /// the copy cursor and lets the drop happen. Called again as it moves.
    fn accepts_drop(&mut self, _x: f32, _y: f32) -> bool {
        false
    }

    /// Files were dropped at (`x`, `y`). True when the editor took them.
    fn files_dropped(&mut self, _paths: &[PathBuf], _x: f32, _y: f32) -> bool {
        false
    }

    /// The editor wants an open-file dialog. Called after every input call
    /// and tick; return the request once. The view shows the system panel
    /// (a sheet on the view's window, or a window of its own when it has none)
    /// and answers later, on the main thread, with [`Self::file_dialog_done`].
    fn take_file_dialog(&mut self) -> Option<FileDialog> {
        None
    }

    /// The answer to a [`FileDialog`]: the chosen files, or `None` when the
    /// user cancelled. Arrives on the main thread, never inside the call that
    /// asked.
    fn file_dialog_done(&mut self, _tag: u32, _paths: Option<Vec<PathBuf>>) {}

    /// The editor wants a choose-folder dialog. Called after every input call
    /// and tick, like [`Self::take_file_dialog`]; return the request once. The
    /// view shows the system's folder chooser and answers later, on the main
    /// thread, with [`Self::folder_dialog_done`]. Where the view takes drops
    /// (macOS, Windows), dropping a folder on it ([`Self::files_dropped`]) gives
    /// one without a dialog.
    fn take_folder_dialog(&mut self) -> Option<FolderDialog> {
        None
    }

    /// The answer to a [`FolderDialog`]: the chosen folder, or `None` when the
    /// user cancelled or no dialog could be shown. Arrives on the main thread,
    /// never inside the call that asked.
    fn folder_dialog_done(&mut self, _tag: u32, _folder: Option<PathBuf>) {}
}

/// Makes the plugin's editor. Passed to `export_clap!`, `export_lv2!` and
/// `export_shell!` as `editor = path::to::fn`. `None` means no editor could
/// be made; the host then shows its generic controls.
pub type EditorFactory = fn(EditorHost) -> Option<Box<dyn Editor>>;
