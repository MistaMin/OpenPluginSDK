// SPDX-License-Identifier: MIT
// The editor ABI on Linux. op_editor.h holds as written, and so do the three
// scale calls of op_editor_win.h, with these readings; this header adds the
// three calls a Linux shell needs to drive the view. A plugin built with
// export_shell!(P, editor = ...) exports all of them. Every call is on the
// host's GUI thread, the one that runs its event loop.
//
// - The view is an X11 child window on the plugin's own X connection
//   (openplugin-dri/src/x11). op_editor_attach(editor, parent): parent is the
//   host's X window id (VST3 IPlugView::attached with
//   kPlatformTypeX11EmbedWindowID), passed as a pointer-sized integer.
// - The view's scale is the host's (op_editor_set_scale) or, without one, the
//   display's (op_editor_display_scale; openplugin-dri/src/x11/scale.rs has the
//   sources). op_editor_set_scale answers 0 when the view keeps its own: for a
//   value that is no scale, for a 1 from a host that never gave another scale,
//   and while the user has set OPENPLUGIN_EDITOR_SCALE.
//   With a null editor it answers whether an editor would take the scale.
//   Libraries built before this answer 0 to every scale. Sizes in op_editor.h
//   stay in points; a VST3 host on Linux works in pixels: round(points x scale).
// - Nothing runs the view's X connection but the host's loop: call
//   op_editor_pump every OP_EDITOR_TICK_MS and whenever op_editor_fd is
//   readable (VST3 Linux::IRunLoop timer and event handler).
#pragma once
#include <stdint.h>
#include "op_editor_win.h"
#ifdef __cplusplus
extern "C" {
#endif
// The view's tick: openplugin-dri x11::TICK_INTERVAL_MS.
#define OP_EDITOR_TICK_MS 33
// The scale a view opened now would use, for sizes asked before an editor exists.
double op_editor_display_scale(void);
// The X connection's descriptor to watch for reading; -1 for a null editor or a
// lost connection (stop watching it then).
int32_t op_editor_fd(void* editor);
// Handle the X events that arrived and draw a frame when one is due. Never blocks
// itself, but a call to the host made from here may run the host's own loop (its
// context menu). From inside that loop op_editor_pump does nothing, and
// op_editor_destroy frees the editor when this call returns.
void op_editor_pump(void* editor);
#ifdef __cplusplus
}
#endif
