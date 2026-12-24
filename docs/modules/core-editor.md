# `openplugin-core`: Editor contract

## Purpose

Platform-independent `Editor` trait, `EditorHost`, `EditorState`, gestures, keyboard/modifiers, damage tracking, and accessibility nodes. Format bridges (CLAP, LV2, VST3/AU/AAX shells) host one `Editor` returned by `EditorFactory`.

**Crate / feature:** `openplugin-core::editor` (always on).

## Example

```rust
use openplugin_core::{Editor, EditorFactory, EditorHost, Frame};

struct MinimalEditor {
    pixels: Vec<u32>,
    gain: f32,
    host: EditorHost,
}

impl Editor for MinimalEditor {
    fn size(&self) -> (u32, u32) { (200, 100) }

    fn param_changed(&mut self, _index: usize, plain: f32) {
        self.gain = plain;
    }

    fn render(&mut self, scale: f32) -> Frame<'_> {
        let (w, h) = ((200.0 * scale) as usize, (100.0 * scale) as usize);
        let shade = (self.gain.clamp(0.0, 1.0) * 255.0) as u32;
        self.pixels.clear();
        self.pixels.resize(w * h, shade << 8);
        Frame::new(&self.pixels, w, h)
    }

    fn mouse_down(&mut self, _x: f32, y: f32, _clicks: u32) {
        self.host.begin(0);
        self.host.perform(0, (1.0 - y / 100.0).clamp(0.0, 1.0));
    }

    fn mouse_up(&mut self, _x: f32, _y: f32) {
        self.host.end(0);
    }
}

pub fn make_editor(host: EditorHost) -> Option<Box<dyn Editor>> {
    Some(Box::new(MinimalEditor { pixels: Vec::new(), gain: 0.0, host }))
}

let _factory: EditorFactory = make_editor;
```

## Pitfalls

- **Main thread only:** Every `Editor` method and `EditorHost` (`!Send`) runs on the main/UI thread. Calls may allocate.
- **Pixel format:** `Frame` holds `width * height` words of `0x00RRGGBB`, row-major from the top. `Frame::new` does not validate slice length; keep `pixels.len() == width * height`.
- **Plain units:** `Editor::param_changed` receives plain (not normalized) values and only when they change.
- **Gesture pairing:** Never write to the engine from the editor. Send changes via `EditorHost` as paired `begin(idx)` / `perform(idx, plain)` / `end(idx)` gestures (or `set(idx, plain)` for one-shot clicks/steps). `perform` drops non-finite values; `send` does not.
- **Engine replacement & shared state:** `EditorState` is `Arc<dyn Any + Send + Sync>` published via `Plugin::editor_state` and handed to `Editor::bind` (which can be called again with a new engine or `None` while open).
- **Incremental repaint:** `DamageTracker` starts marked as "everything" (`pending() == None`). Call `clear()` after rendering, `add(rect)` for dirty regions (folds touching rects; >16 rects or non-finite rect falls back to full repaint).
- **Keyboards & one-shot UI requests:** Return `false` from `key_down`/`key_up` for unhandled keys so host transport/shortcuts keep working. `take_param_menu`, `take_text_edit`, `take_file_dialog`, and `take_folder_dialog` (`FolderDialog` / `folder_dialog_done`) must return each request once and `None` afterwards.

## API

<!-- BEGIN:GENERATED api -->
### `editor`
The format-neutral editor contract

- `EditorState` (type) — What an engine shares with its editor: meters, an analyser ring, display choices that survive a…
- `Frame` (struct) — A rendered editor frame
- `Editor` (trait) — The plugin's editor
  - Required: `size`, `param_changed`, `render`
  - Provided: `size_range`, `resize`, `bind`, `meters_changed`, `tick`, `damage`, `modifiers_changed`, `wants_keys`, `key_down`, `key_up`, `focus_changed`, `mouse_down`, `mouse_move`, `mouse_up`, `wheel`, `accessibility_nodes`, `accessibility_action`, `accessibility_range`, `accessibility_set_value`, `accessibility_focus`, `right_mouse_down`, `take_param_menu`, `param_menu_action`, `track_info`, `take_text_edit`, `text_edit_commit`, `text_edit_cancel`, `tooltips`, `wants_drops`, `accepts_drop`, `files_dropped`, `take_file_dialog`, `file_dialog_done`, `take_folder_dialog`, `folder_dialog_done`
- `EditorFactory` (type) — Makes the plugin's editor
- `AccessAction` (enum) — What a screen reader asks a node to do
- `AccessNode` (struct) — One thing a screen reader can find in an editor: a control with a name, a value as text, a role…
- `AccessRange` (struct) — The numbers behind a `AccessRole::Slider` node, for a screen reader that reads and sets a value…
- `AccessRole` (enum) — What a screen reader is told an accessibility node is
- `DamageRect` (struct) — A rectangle of the editor in points, origin top left
- `DamageTracker` (struct) — Collects what an editor has to repaint, for `super::Editor::damage` and `super::Editor::render`
- `SizeRange` (struct) — The sizes an editor can take, in points
- `EditorHost` (struct) — Where an editor sends its gestures
- `Gesture` (enum) — One editor gesture on one parameter, by descriptor index, in plain units
- `Key` (enum) — A key an editor can ask for
- `Modifiers` (struct) — Which modifier keys are held
- `FileDialog` (struct) — A request for an open-file dialog (see `super::Editor::take_file_dialog`)
- `FolderDialog` (struct) — A request for a choose-folder dialog (see `super::Editor::take_folder_dialog`)
- `ParamMenu` (struct) — A request for the SDK's own parameter menu, made when the host has none (see…
- `ParamMenuAction` (enum) — What the user chose in the SDK's own parameter menu (see `super::Editor::take_param_menu`)
- `TextEdit` (struct) — A small native text field the editor asks the view to open over a control (see…
- `Tooltip` (struct) — A tooltip for a place in the editor (see `super::Editor::tooltips`)
- `ParamEdit` (struct) — A value to give a parameter, from `UndoHistory::undo` or `UndoHistory::redo`
- `UndoHistory` (struct) — The edits a user made in the editor, as steps to undo and redo
<!-- END:GENERATED -->
