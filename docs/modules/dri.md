# `openplugin-dri`: Drawing, controls, and platform editor views

## Purpose

Procedural hardware UI engine wrapping GoodLookin DRI: `DrawList` (dual `Scene` + flattened `DrawCmd` list), `SceneCanvas` (software rasterizer with static-layer caching and damage rects), `ControlSet` (hit-testing, gestures, focus, text entry, tooltips, accessibility), CSV-driven `DesignEditor`, `Color`/`MeterStyle`, and OS-gated platform views (`cocoa`, `win32`, `x11`).

**Cargo feature:** crate `openplugin-dri`; via `openplugin`, enable feature `dri` (on by default), which also enables `openplugin-targets?/editor` so format bridges host the native editor view.

## Example

```rust
use openplugin_core::{ParamInfo, Unit};
use openplugin_dri::{
    draw_faceplate, draw_knob, Area, Color, Control, ControlSet, DrawList, SceneCanvas,
};

static GAIN: ParamInfo = ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db);

let mut controls = ControlSet::new();
let gain_id = controls.add(Control::knob(Area::circle(60.0, 70.0, 28.0), 0, &GAIN));

let mut canvas = SceneCanvas::new(240.0, 160.0);
let plate_key = 1u64; // bump when theme, plate code, or disabled state changes
let norm = controls.get(gain_id).normalized();

let frame = canvas.frame_layered(
    2.0,
    plate_key,
    |dl: &mut DrawList| draw_faceplate(dl, 240.0, 160.0, "Navy"),
    |dl: &mut DrawList| {
        draw_knob(dl, 60.0, 70.0, 28.0, norm, "GAIN", "0.0 dB", "Brit", Color::RED);
    },
);
assert_eq!((frame.width, frame.height), (480, 320));
```

## Pitfalls

1. **`DrawList::fill_rect`, `line`, `text`, etc. do not appear on `SceneCanvas`.** Those helpers write only to `DrawList::commands()` (the flattened list for basic hosts). `SceneCanvas` rasterizes `DrawList::scene()` exclusively. To draw custom shapes on a canvas, build a `goodlookindri::scene::Scene` and call `dl.append(scene)`.
2. **Process-wide paint lock (`PAINT: Mutex<()>`).** GoodLookin DRI keeps knob scale, floor color, and device scale globally, so `SceneCanvas` serializes frames behind `PAINT`. Parallel snapshot tests should always go through `SceneCanvas` rather than mutating GoodLookin globals directly.
3. **Prefer `frame_layered` / `frame_damaged` over `frame`.** GoodLookin 0.2 plates are shaded per pixel (~16 ms at 240×160 @ 2×, ~300 ms at 1080×700). `frame_layered` caches the static plate layer and repaints only moving controls; `frame_damaged` clips repaint to changed `DamageRect`s.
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

### `render`
Paint a GoodLookin DRI `Scene` into the pixels an `openplugin_core::Editor` returns from `render`

- `SceneCanvas` (struct) — A reusable drawing surface of a size in points (`Self::resize` changes it)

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
- Functions: `display_scale`, `run_window`
- Constants: `TICK_INTERVAL_MS`, `DOUBLE_CLICK_MS`, `CLIPBOARD_WAIT_MS`, `TOOLTIP_DELAY_MS`
<!-- END:GENERATED -->
