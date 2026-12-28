# `openplugin-dri`: Drawing, controls, and platform editor views

## Purpose

Whole pages from a list of parameters (`panel::Panel`), finished looks (`theme::Theme`), a test for finished editors (`check::assert_gui`), and the engine under them, wrapping GoodLookin DRI: `DrawList` (dual `Scene` + flattened `DrawCmd` list), `SceneCanvas` (software rasterizer with static-layer caching and damage rects), `ControlSet` (hit-testing, gestures, focus, text entry, tooltips, accessibility), CSV-driven `DesignEditor`, `Color`/`MeterStyle`, and OS-gated platform views (`cocoa`, `win32`, `x11`).

**Cargo feature:** crate `openplugin-dri`; via `openplugin`, enable feature `dri` (on by default), which also enables `openplugin-targets?/editor` so format bridges host the native editor view.

## Example

A whole page needs no drawing: see [../recipes/add-editor.md](../recipes/add-editor.md) (`panel::Panel`, and `check::assert_gui` to test it). A page drawn by hand, in short:

```rust
use openplugin_core::{EditorHost, ParamInfo, Unit};
use openplugin_dri::{draw_faceplate, draw_knob, Area, Color, Control, ControlSet, SceneCanvas};

static GAIN: ParamInfo = ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db);

let mut controls = ControlSet::new(EditorHost::detached());
let gain = controls.add(Control::knob(Area::circle(60.0, 70.0, 28.0), 0, &GAIN));
let position = controls.get(gain).map_or(0.0, |c| c.normalized());

let mut canvas = SceneCanvas::new(240.0, 160.0);
let frame = canvas.frame_layered(
    2.0,
    1, // the key: change it when the plate or its printed words change
    |dl| draw_faceplate(dl, 240.0, 160.0, "Navy"),
    |dl| draw_knob(dl, 60.0, 70.0, 28.0, position, "GAIN", "0.0 dB", "Brit", Color::RED),
);
assert_eq!((frame.width, frame.height), (480, 320));
```

The complete editor is [../recipes/custom-editor.md](../recipes/custom-editor.md).

## Pitfalls

1. **`DrawList::fill_rect`, `line`, `text`, etc. do not appear on `SceneCanvas`.** Those helpers write only to `DrawList::commands()` (the flattened list for basic hosts). `SceneCanvas` rasterizes `DrawList::scene()` exclusively. To draw custom shapes on a canvas, build a `goodlookindri::scene::Scene` and call `dl.append(scene)`.
2. **Process-wide paint lock (`PAINT: Mutex<()>`).** GoodLookin DRI keeps knob scale, floor color, and device scale globally, so `SceneCanvas` serializes frames behind `PAINT`. Parallel snapshot tests should always go through `SceneCanvas` rather than mutating GoodLookin globals directly.
3. **Prefer `frame_layered` / `frame_parts` over `frame`.** GoodLookin 0.2 plates are shaded per pixel (~16 ms at 240×160 @ 2×, ~300 ms at 1080×700). `frame_layered` caches the static plate layer and repaints only moving controls; `frame_parts` repaints only the changed `DamageRect`s and tells `paint` which parts to draw (`Repaint::touches`).
4. **`ControlSet` defaults to `DoubleClick::EditText`, not reset.** Double-clicking a knob or fader opens a text-entry field. Users can Option/Alt-double-click (or press Delete/Backspace when focused) to reset, or call `controls.set_double_click(DoubleClick::Reset)` to invert the default.
5. **Two `Color` types exist.** `openplugin::dri::Color` stores straight float RGBA (`0.0..=1.0`), while `goodlookindri::color::Color(u32)` packs `0xAARRGGBB`. Do not mix them up when dropping down to `Scene`.
6. **`MeterStyle` variants:** `AnalogVu`, `Ppm`, `LedLadder`, `RetroBar` (for `draw_vu_meter`).
7. **Platform views are OS-gated and UI-thread only.** `cocoa`, `win32`, and `x11` exist only on macOS, Windows, and Linux respectively. Nothing in `openplugin-dri` is realtime-safe — never call it from the audio thread.

## API

<!-- BEGIN:GENERATED api -->
### `canvas`
2D canvas

- `DrawCmd` (enum) — One shape of the flattened list (`DrawList::commands`)
- `DrawList` (struct) — What one frame draws: a GoodLookin DRI `Scene` (`Self::scene`) and its flattened copy…

### `check`
One test that looks at a finished editor: it works every control, checks the page, saves a picture…

- `GuiReport` (struct) — What `check_gui` found
- `Finding` (struct) — One problem of a page
- `FindingKind` (enum) — The rules of the checker
- Functions: `assert_gui`, `check_gui`

### `controls`
Hardware controls

- Functions: `knob_angle`, `draw_faceplate`, `draw_knob`, `draw_vu_meter`, `fader_pos_to_db`, `fader_db_to_pos`, `draw_fader`, `draw_slider`, `draw_pan_knob`

### `design_editor`
An `openplugin_core::Editor` built from a GoodLookin design file

- `IssueKind` (enum) — Why a row has no control
- `RowIssue` (struct) — A row that is bound to no parameter
- `DesignEditorError` (enum) — Why a design editor could not be built
- `DesignOptions` (struct) — Layout and look choices a design file does not carry
- `Look` (enum) — What a bound row is, for tests and tooling
- `Binding` (struct) — A design row bound to a parameter
- `DesignEditor` (struct) — An editor made from a GoodLookin design

### `hit`
Controls with hit areas: a registry an `openplugin_core::Editor` uses instead of hand-coded hit…

- `Area` (enum) — Where a control answers the mouse, in points, origin top left
- `ControlKind` (enum) — What a control is and how it answers input
- `DoubleClick` (enum) — What a double-click on a knob or fader does (see `ControlSet::set_double_click`)
- `ControlId` (type) — Index of a control in its `ControlSet`, in the order they were added
- `Control` (struct) — One control
- `ControlSet` (struct) — The registry
- Constants: `DEFAULT_DRAG_RANGE`, `KEY_STEP`, `PAGE_STEP`, `WHEEL_STEP`, `FINE_FACTOR`, `ACCESS_STEP`

### `panel`
A whole plugin page from a list of parameters: name them under a few titles and the SDK places and…

- `Panel` (struct) — A plugin page described by its content
- `Meter` (struct) — A level meter beside the page
- `Graph` (struct) — A curve made from the parameter values
- `Values` (struct) — The current parameter values in plain units

### `render`
Paint a GoodLookin DRI `Scene` into the pixels an `openplugin_core::Editor` returns from `render`

- `SceneCanvas` (struct) — A reusable drawing surface of a size in points (`Self::resize` changes it)
- `Repaint` (struct) — What a frame repaints

### `styles`
Meter styles and colours

- `MeterStyle` (enum) — How `crate::draw_vu_meter` draws a level
- `Color` (struct) — A straight (not premultiplied) RGBA colour, each part 0 to 1

### `cocoa` [macos]
The macOS view that hosts an `Editor`: an `NSView` subclass made through the Objective-C runtime,…

- `NSViewPtr` (type) — An `NSView *` (for `EditorView::raw` and `EditorView::attach`)
- `Poll` (type) — Called before every tick with the editor, so a format bridge can pass it the values that changed…
- `EditorView` (struct) — An editor in an `NSView`
- Functions: `on_main_thread`, `run_window`

### `win32` [windows]
The Windows view that hosts an `Editor`: a child `HWND` of a window class of its own, a 30 Hz…

- `Hwnd` (type) — A window handle (`HWND`)
- `Poll` (type) — Called before every tick with the editor, so a format bridge can pass it the values that changed…
- `EditorView` (struct) — An editor in a child window
- `TopWindow` (struct) — A window with a title bar whose client area is an `EditorView`: a floating CLAP editor, the…
- Functions: `set_process_dpi_aware`, `run_window`

### `x11` [linux]
The Linux view that hosts an `Editor`: an X11 child window, a 30 Hz tick, and a blit of the frame…

- `Window` (type) — An X11 window id (an XID), as hosts hand it over
- `Poll` (type) — Called before every tick with the editor, so a format bridge can pass it the values that changed…
- `EditorView` (struct) — An `Editor` in an X11 window
- Functions: `run_window`, `display_scale`, `host_scale`
- Constants: `TICK_INTERVAL_MS`, `DOUBLE_CLICK_MS`, `CLIPBOARD_WAIT_MS`, `TOOLTIP_DELAY_MS`
<!-- END:GENERATED -->
