//! One-shot UI requests: inline text editing, tooltips, file dialogs, and parameter menus.

use super::DamageRect;

/// A small native text field the editor asks the view to open over a control
/// (see [`super::Editor::take_text_edit`]).
#[derive(Clone, Debug, PartialEq)]
pub struct TextEdit {
    /// The control the field covers, in editor points, origin top left.
    pub rect: DamageRect,
    /// What the field starts with (`ParamInfo::format` of the value).
    pub text: String,
    /// The name a screen reader gives the field (the parameter's name).
    pub label: String,
}

/// A tooltip for a place in the editor (see [`super::Editor::tooltips`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Tooltip {
    /// Where the pointer must rest, in editor points, origin top left.
    pub rect: DamageRect,
    /// The text shown. The view asks for it again whenever it shows the tip.
    pub text: String,
}

/// A request for an open-file dialog (see [`super::Editor::take_file_dialog`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDialog {
    /// The editor's own number for this request, handed back with the answer.
    pub tag: u32,
    /// The message shown in the dialog. Empty for none.
    pub title: String,
    /// File name extensions that can be chosen, without the dot, any case.
    /// Empty allows every file.
    pub extensions: Vec<String>,
    /// More than one file may be chosen.
    pub multiple: bool,
}

/// A request for a choose-folder dialog (see [`super::Editor::take_folder_dialog`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderDialog {
    /// The editor's own number for this request, handed back with the answer.
    pub tag: u32,
    /// The message shown in the dialog. Empty for none.
    pub title: String,
}

/// What the user chose in the SDK's own parameter menu (see
/// [`super::Editor::take_param_menu`]).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum ParamMenuAction {
    /// Set the parameter to its default.
    Reset,
    /// Put the formatted value on the clipboard (the editor returns the text).
    Copy,
    /// Set the parameter from clipboard text, read with `ParamInfo::parse`.
    Paste(String),
    /// Open the text field over the control.
    Type,
}

/// A request for the SDK's own parameter menu, made when the host has none
/// (see [`super::Editor::take_param_menu`]).
#[derive(Clone, Debug, PartialEq)]
pub struct ParamMenu {
    /// The parameter's descriptor index.
    pub param: u32,
    /// Where the click was, in editor points from the left.
    pub x: f32,
    /// Where the click was, in editor points from the top.
    pub y: f32,
    /// The parameter's name, for the menu's title.
    pub label: String,
}
