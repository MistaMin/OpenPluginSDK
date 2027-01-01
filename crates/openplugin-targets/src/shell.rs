//! `export_shell!` emits the C ABI in [`openplugin_host::shell`].
//!
//! A native VST3, Audio Unit, or AAX adapter links the plugin static library and
//! calls `op_shell_*`. One plugin binary exports one shell.
//!
//! `export_shell!(P, editor = make_editor)` also exports the editor ABI of
//! `native/include/op_editor.h` (`op_editor_*`, on macOS, Linux and Windows),
//! written here in Rust over the `EditorView` of `openplugin_dri` (`cocoa`,
//! `x11` or `win32`). Build the shells with
//! `-DOP_EDITOR=ON` for it. Resizing is a second, optional block of that
//! header (`OP_EDITOR_RESIZE`): the size range, `op_editor_resize`, and a
//! callback for an editor that asks its host for a size. Both forms export `op_shell_tail_seconds` from
//! [`Plugin::tail`](openplugin_core::Plugin::tail), for `-DOP_TAIL=ON`, and
//! `op_shell_save_state` / `op_shell_load_state` for the whole plugin state.

pub use openplugin_host::shell::{
    kind,
    layout_count,
    layout_selected,
    midi_dropped,
    midi_long_in,
    midi_long_out,
    midi_out,
    note_ports,
    process_events,
    set_layout,
    set_offline,
    set_track_info,
    track_info_from_abi,
    write_layout,
    OpLayout,
    OpMidiEvent,
    OpProcess,
    create,
    destroy,
    editor_state,
    get_normalized,
    get_plain,
    latency,
    load_state,
    param_format,
    param_group,
    param_parse,
    process,
    reset,
    save_state,
    set_normalized,
    set_plain,
    tail_seconds,
    to_normalized,
    to_plain,
    trace,
    write_info,
    write_param,
    OpParamDesc,
    OpShellInfo,
    ShellInstance,
    ABI,
    PARAM_AUTOMATABLE,
    PARAM_DISCRETE,
    PARAM_LOG,
    STATE_MAX,
    STATE_OK,
    STATE_TOO_SMALL,
    // ABI 6: telling the host about changes.
    take_changes,
    CHANGE_LATENCY,
    CHANGE_PARAM_INFO,
    // ABI 7: per-note expression.
    expression_format,
    expression_info,
    expression_parse,
    expressions,
    OpExpressionInfo,
    // ABI 8: identity pins.
    au_code,
    identity,
    param_aax_id,
    param_host_id,
    // ABI 9: the instance's own parameter table, and its largest latency.
    instance_param,
    instance_param_format,
    instance_param_parse,
    latency_now,
    max_latency,
    // The parameter table, for the editor bridge's host values.
    params,
    // ABI 10: states the plugin replaces.
    foreign_kinds,
    load_foreign_state,
    // ABI 11: the instance's ARA link.
    set_ara_link,
    // ABI 13: an engine prepared once, with its state and values.
    create_unprepared,
    prepare,
    prepare_again,
    // ABI 15: 64-bit audio.
    process_events_f64,
    supports_f64,
    OpProcess64,
    // ABI 15: several further buses.
    aux_bus_count,
    has_bus_list,
    process_aux,
    write_aux_bus,
    OpAux,
    OpAuxBus,
    // ABI 14: factory presets.
    apply_preset,
    preset_count,
    preset_index,
    preset_name,
    // ABI 15: loop, timecode, host time, edit origin.
    set_transport_extras,
    OpTransportExtras,
    // ABI 12: the instance's session data.
    session_data_attach,
    session_data_compose,
    session_data_free,
    session_data_new,
    session_data_take_changed,
};
/// ABI 11: the ARA calls `export_shell!` exports as `op_ara_*`.
pub use openplugin_host::ara;

/// How many samples [`ara_resample`] makes of `frames` samples at `from` Hz
/// for playback at `to` Hz: every `i` with `i * from / to < frames`, which is
/// `ceil(frames * to / from)` but for rounding, or 0 when it refuses
/// (a rate that is not finite and positive, `from / to` outside
/// [`openplugin_dsp::resample::MIN_RATIO`]..=[`openplugin_dsp::resample::MAX_RATIO`],
/// or more than 2^40 samples, a bound far above any source that fits in
/// memory, below which the count is exact in an `f64`).
pub fn ara_resampled_len(frames: u64, from: f64, to: f64) -> u64 {
    // At most 64 times as many come out: 2^46, where one more is still another f64.
    const MAX_FRAMES: u64 = 1 << 40;
    let ratio = from / to;
    if frames > MAX_FRAMES
        || !(from.is_finite() && to.is_finite() && from > 0.0 && to > 0.0)
        || !(openplugin_dsp::resample::MIN_RATIO..=openplugin_dsp::resample::MAX_RATIO).contains(&ratio)
    {
        return 0;
    }
    let mut len = (frames as f64 / ratio).ceil();
    // The division may round past a whole number either way: count as the kernel does.
    while len >= 1.0 && (len - 1.0) * ratio >= frames as f64 {
        len -= 1.0;
    }
    while len * ratio < frames as f64 {
        len += 1.0;
    }
    if len < u64::MAX as f64 { len as u64 } else { 0 }
}

/// What the ARA shells play of a source at another rate than the instance's
/// (ABI 15, `op_shell_ara_resample`): one channel of `from` Hz audio at `to`
/// Hz, by [`openplugin_dsp::SincKernel`] of [`openplugin_dsp::Quality::High`].
/// Output sample `i` is the source at position `i * from / to`, with no delay.
/// Writes `min(out.len(), ara_resampled_len(..))` samples and returns that
/// count. Allocates the kernel on its first call: never the audio thread.
pub fn ara_resample(input: &[f32], from: f64, to: f64, out: &mut [f32]) -> usize {
    static KERNEL: std::sync::OnceLock<openplugin_dsp::SincKernel> = std::sync::OnceLock::new();
    let len = ara_resampled_len(input.len() as u64, from, to).min(out.len() as u64) as usize;
    if len == 0 {
        return 0;
    }
    KERNEL.get_or_init(|| openplugin_dsp::SincKernel::new(openplugin_dsp::Quality::High)).resample(input, from / to, &mut out[..len])
}

/// `op_shell_ara_resample` (ABI 15): [`ara_resample`] for the ARA glue. A null
/// `out` asks for the length. 0 for a null input, a refused rate or a panic.
///
/// # Safety
/// `input` holds `frames` samples and `out`, when not null, room for `capacity`.
pub unsafe fn ara_resample_raw(input: *const f32, frames: u64, from: f64, to: f64, out: *mut f32, capacity: u64) -> u64 {
    if out.is_null() {
        return ara_resampled_len(frames, from, to);
    }
    let (Ok(frames), Ok(capacity)) = (usize::try_from(frames), usize::try_from(capacity)) else { return 0 };
    if input.is_null() {
        return 0;
    }
    std::panic::catch_unwind(|| {
        // SAFETY: the caller's contract.
        let (input, out) = unsafe { (std::slice::from_raw_parts(input, frames), std::slice::from_raw_parts_mut(out, capacity)) };
        ara_resample(input, from, to, out) as u64
    })
    .unwrap_or(0)
}

#[cfg(all(feature = "editor", any(target_os = "macos", windows, target_os = "linux")))]
pub use editor::OpEditorHost;

/// The editor ABI (`op_editor.h`). The functions take the plugin's
/// [`EditorFactory`](openplugin_core::EditorFactory); `export_shell!` wraps
/// them in the `#[unsafe(no_mangle)]` symbols the shells link.
#[cfg(all(feature = "editor", any(target_os = "macos", windows, target_os = "linux")))]
pub mod editor {
    use super::ShellInstance;
    use openplugin_core::{Editor, EditorFactory, EditorHost, Gesture, HostSpace, MeterRelay, ParamInfo};
    #[cfg(target_os = "macos")]
    use openplugin_dri::cocoa::{EditorView, Poll};
    #[cfg(windows)]
    use openplugin_dri::win32::{EditorView, Poll};
    #[cfg(target_os = "linux")]
    use openplugin_dri::x11::{EditorView, Poll};
    use std::cell::{Cell, RefCell};
    use std::ffi::c_void;
    use std::rc::Rc;
    use std::sync::{Arc, OnceLock};

    /// `OpEditorRequestResize`: the editor wants this size; non-zero if the
    /// shell's host agreed (and will then call `op_editor_resize`).
    pub type RequestResize = unsafe extern "C" fn(context: *mut c_void, width: u32, height: u32) -> u32;

    /// What `op_editor_create` returns: the view, and the callback an editor
    /// uses to ask for a size (set by `op_editor_set_request_resize`).
    pub struct Handle {
        view: EditorView,
        request: Rc<Cell<Option<(usize, RequestResize)>>>,
        menu: Rc<Cell<Option<(usize, ContextMenu)>>>,
        levels: Levels,
        /// Inside [`pump`]: the view is in use further up the stack.
        #[cfg(target_os = "linux")]
        pumping: Cell<bool>,
        /// [`destroy`] came inside [`pump`], which then frees the handle as it returns.
        #[cfg(target_os = "linux")]
        closing: Cell<bool>,
    }

    /// The level relay of the engine [`bind`] named, shared with the view's poll.
    type Levels = Rc<RefCell<Option<Arc<MeterRelay>>>>;

    /// What the view runs before each tick.
    fn poll_for(levels: Levels) -> Poll {
        Box::new(move |editor: &mut dyn Editor| {
            // Not borrowed while the editor runs.
            let relay = levels.borrow().clone();
            if let Some(relay) = relay {
                relay.show(editor);
            }
        })
    }

    /// Show the levels of `instance` from now on; none when it is not a live instance.
    fn follow(levels: &Levels, instance: *const ShellInstance) {
        let relay = openplugin_host::shell::meter_relay(instance);
        if let Some(relay) = &relay {
            relay.take(); // what piled up while no editor was open
        }
        *levels.borrow_mut() = relay;
    }

    /// `OpEditorContextMenu`: the editor wants the host's context menu for
    /// parameter `index` at (`x`, `y`) points in the view, origin top left;
    /// non-zero if the shell's host showed one.
    pub type ContextMenu = unsafe extern "C" fn(context: *mut c_void, index: u32, x: i32, y: i32) -> u32;

    /// How the editor reports a gesture to the host (`OpEditorHost` in C).
    /// Plain values; main thread.
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct OpEditorHost {
        pub context: *mut c_void,
        pub begin_edit: Option<unsafe extern "C" fn(context: *mut c_void, index: u32)>,
        pub perform_edit: Option<unsafe extern "C" fn(context: *mut c_void, index: u32, plain: f64)>,
        pub end_edit: Option<unsafe extern "C" fn(context: *mut c_void, index: u32)>,
    }

    /// The binary's parameter table: the shells speak host values ([`HostSpace::SHELLS`]), the editor
    /// plain ones. Set by `export_shell!` before the first editor exists (one plugin per binary).
    static PARAMS: std::sync::OnceLock<&'static [ParamInfo]> = std::sync::OnceLock::new();

    pub fn use_params(params: &'static [ParamInfo]) {
        let _ = PARAMS.set(params);
    }

    fn to_host(index: u32, plain: f32) -> f32 {
        PARAMS.get().and_then(|p| p.get(index as usize)).map_or(plain, |p| p.to_host(HostSpace::SHELLS, plain))
    }

    fn from_host(index: u32, value: f32) -> f32 {
        PARAMS.get().and_then(|p| p.get(index as usize)).map_or(value, |p| p.from_host(HostSpace::SHELLS, value))
    }

    /// The gestures of an editor, sent to an `OpEditorHost`.
    pub fn host_for(callbacks: OpEditorHost) -> EditorHost {
        EditorHost::new(move |gesture| unsafe {
            let c = callbacks;
            match gesture {
                Gesture::Begin(i) => {
                    if let Some(f) = c.begin_edit {
                        f(c.context, i);
                    }
                }
                Gesture::Perform(i, v) => {
                    if let Some(f) = c.perform_edit {
                        f(c.context, i, f64::from(to_host(i, v)));
                    }
                }
                Gesture::End(i) => {
                    if let Some(f) = c.end_edit {
                        f(c.context, i);
                    }
                }
                _ => {}
            }
        })
    }

    /// `op_editor_size`. The size of an editor made for the question, with no host. Asked each
    /// time: an editor may open at the size the user gave the last window.
    ///
    /// # Safety
    /// `width` and `height` are null or writable.
    pub unsafe fn size(factory: EditorFactory, width: *mut u32, height: *mut u32) -> u32 {
        if width.is_null() || height.is_null() {
            return 0;
        }
        let Some((w, h)) = factory(EditorHost::detached()).map(|e| e.size()) else { return 0 };
        unsafe {
            *width = w;
            *height = h;
        }
        1
    }

    /// `op_editor_create`. Null on failure. The host struct is copied.
    ///
    /// # Safety
    /// `host` is null or points at an `OpEditorHost` whose callbacks stay
    /// valid until [`destroy`].
    pub unsafe fn create(factory: EditorFactory, host: *const OpEditorHost) -> *mut c_void {
        let editor_host = match unsafe { host.as_ref() } {
            Some(callbacks) => host_for(*callbacks),
            None => EditorHost::detached(),
        };
        let request: Rc<Cell<Option<(usize, RequestResize)>>> = Rc::new(Cell::new(None));
        let asked = request.clone();
        let editor_host = editor_host.with_resize(move |w, h| match asked.get() {
            Some((context, f)) => unsafe { f(context as *mut c_void, w, h) != 0 },
            None => false,
        });
        let menu: Rc<Cell<Option<(usize, ContextMenu)>>> = Rc::new(Cell::new(None));
        let shown = menu.clone();
        let editor_host = editor_host.with_context_menu(move |index, x, y| match shown.get() {
            Some((context, f)) => unsafe { f(context as *mut c_void, index, x, y) != 0 },
            None => false,
        });
        let Some(mut editor) = factory(editor_host) else { return std::ptr::null_mut() };
        editor.bind(None);
        let levels = Levels::default();
        match EditorView::new(editor, Some(poll_for(levels.clone()))) {
            Some(view) => Box::into_raw(Box::new(Handle {
                view,
                request,
                menu,
                levels,
                #[cfg(target_os = "linux")]
                pumping: Cell::new(false),
                #[cfg(target_os = "linux")]
                closing: Cell::new(false),
            })) as *mut c_void,
            None => std::ptr::null_mut(),
        }
    }

    unsafe fn view<'a>(editor: *mut c_void) -> Option<&'a mut EditorView> {
        unsafe { (editor as *mut Handle).as_mut() }.map(|h| &mut h.view)
    }

    /// `op_editor_size_range`. The range of an editor made once with no host.
    /// The aspect is 0, 0 for any shape.
    ///
    /// # Safety
    /// Every pointer is null or writable.
    pub unsafe fn size_range(factory: EditorFactory, min_w: *mut u32, min_h: *mut u32, max_w: *mut u32, max_h: *mut u32, aspect_w: *mut u32, aspect_h: *mut u32) -> u32 {
        static RANGE: OnceLock<Option<openplugin_core::editor::SizeRange>> = OnceLock::new();
        let Some(r) = *RANGE.get_or_init(|| factory(EditorHost::detached()).map(|e| e.size_range())) else { return 0 };
        let (aw, ah) = r.aspect_ratio().unwrap_or((0, 0));
        let values = [(min_w, r.min.0), (min_h, r.min.1), (max_w, r.max.0), (max_h, r.max.1), (aspect_w, aw), (aspect_h, ah)];
        if values.iter().any(|(p, _)| p.is_null()) {
            return 0;
        }
        for (p, v) in values {
            unsafe { *p = v };
        }
        1
    }

    /// `op_editor_get_size`. The editor's current size.
    ///
    /// # Safety
    /// `editor` is null or from [`create`]; the pointers are null or writable.
    pub unsafe fn get_size(editor: *mut c_void, width: *mut u32, height: *mut u32) -> u32 {
        let Some(v) = (unsafe { view(editor) }) else { return 0 };
        if width.is_null() || height.is_null() {
            return 0;
        }
        let (w, h) = v.size();
        unsafe {
            *width = w;
            *height = h;
        }
        1
    }

    /// `op_editor_adjust_size`. Replaces a proposed size with the nearest one
    /// the editor takes (the host's `checkSizeConstraint`, `adjust_size`).
    ///
    /// # Safety
    /// `editor` is null or from [`create`]; the pointers are null or read-write.
    pub unsafe fn adjust_size(editor: *mut c_void, width: *mut u32, height: *mut u32) -> u32 {
        let Some(v) = (unsafe { view(editor) }) else { return 0 };
        if width.is_null() || height.is_null() {
            return 0;
        }
        unsafe {
            let (w, h) = v.size_range().clamp(*width, *height);
            *width = w;
            *height = h;
        }
        1
    }

    /// `op_editor_resize`. 1 if the size is inside the editor's bounds and the
    /// editor and its view now have it; 0, and no change, if not.
    ///
    /// # Safety
    /// `editor` is null or from [`create`].
    pub unsafe fn resize(editor: *mut c_void, width: u32, height: u32) -> u32 {
        match unsafe { view(editor) } {
            Some(v) if v.size_range().contains(width, height) => {
                v.resize(width, height);
                1
            }
            _ => 0,
        }
    }

    /// `op_editor_set_request_resize`. A null `request` removes it.
    ///
    /// # Safety
    /// `editor` is null or from [`create`]. `request` stays valid, with
    /// `context`, until it is replaced or [`destroy`].
    pub unsafe fn set_request_resize(editor: *mut c_void, context: *mut c_void, request: Option<RequestResize>) {
        if let Some(h) = unsafe { (editor as *mut Handle).as_mut() } {
            h.request.set(request.map(|f| (context as usize, f)));
        }
    }

    /// `op_editor_set_context_menu`. A null `show` removes it.
    ///
    /// # Safety
    /// `editor` is null or from [`create`]. `show` stays valid, with
    /// `context`, until it is replaced or [`destroy`].
    pub unsafe fn set_context_menu(editor: *mut c_void, context: *mut c_void, show: Option<ContextMenu>) {
        if let Some(h) = unsafe { (editor as *mut Handle).as_mut() } {
            h.menu.set(show.map(|f| (context as usize, f)));
        }
    }

    /// `op_editor_set_track_info`: tell the editor about the host's track
    /// ([`openplugin_core::Editor::track_info`]).
    ///
    /// # Safety
    /// `editor` is null or from [`create`]; `name` is null or NUL-terminated.
    pub unsafe fn set_track_info(editor: *mut c_void, name: *const std::ffi::c_char, rgba: u32, flags: u32) {
        let info = unsafe { super::track_info_from_abi(name, rgba, flags) };
        if let Some(e) = unsafe { view(editor) }.and_then(|v| v.editor()) {
            e.track_info(&info);
        }
    }

    /// `op_editor_view`.
    ///
    /// # Safety
    /// `editor` is null or from [`create`].
    pub unsafe fn raw_view(editor: *mut c_void) -> *mut c_void {
        // On Linux the view is an X window id, handed over as a pointer-sized integer.
        #[cfg(target_os = "linux")]
        return unsafe { view(editor) }.map(|v| v.raw() as usize as *mut c_void).unwrap_or(std::ptr::null_mut());
        #[cfg(not(target_os = "linux"))]
        unsafe { view(editor) }.map(|v| v.raw()).unwrap_or(std::ptr::null_mut())
    }

    /// `op_editor_attach`.
    ///
    /// # Safety
    /// `editor` is null or from [`create`]; `parent` is null or an `NSView`
    /// (an `HWND` on Windows; an X window id on Linux, VST3's
    /// `kPlatformTypeX11EmbedWindowID`).
    pub unsafe fn attach(editor: *mut c_void, parent: *mut c_void) -> u32 {
        match unsafe { view(editor) } {
            #[cfg(target_os = "linux")]
            Some(v) => u32::from(u32::try_from(parent as usize).is_ok_and(|window| v.attach(window))),
            #[cfg(not(target_os = "linux"))]
            Some(v) => u32::from(unsafe { v.attach(parent) }),
            None => 0,
        }
    }

    /// `op_editor_bind`. A pointer that is not a live instance binds nothing.
    ///
    /// # Safety
    /// `editor` is null or from [`create`]. `instance` may be anything.
    pub unsafe fn bind(editor: *mut c_void, instance: *mut c_void) {
        let instance = instance as *const ShellInstance;
        if let Some(h) = unsafe { (editor as *mut Handle).as_ref() } {
            follow(&h.levels, instance);
        }
        let state = super::editor_state(instance);
        if let Some(e) = unsafe { view(editor) }.and_then(|v| v.editor()) {
            e.bind(state);
        }
    }

    /// `op_editor_set_plain`.
    ///
    /// # Safety
    /// `editor` is null or from [`create`].
    pub unsafe fn set_plain(editor: *mut c_void, index: u32, plain: f32) {
        if !plain.is_finite() {
            return;
        }
        super::trace::write("host");
        if let Some(e) = unsafe { view(editor) }.and_then(|v| v.editor()) {
            e.param_changed(index as usize, from_host(index, plain));
        }
    }

    /// `op_editor_set_scale` (Windows, `op_editor_win.h`): pixels per point,
    /// from the host (VST3 `setContentScaleFactor`). The view's window becomes
    /// `points x scale` pixels. 0 for a scale that is not a positive number.
    ///
    /// # Safety
    /// `editor` is null or from [`create`].
    #[cfg(windows)]
    pub unsafe fn set_scale(editor: *mut c_void, scale: f64) -> u32 {
        match unsafe { view(editor) } {
            Some(v) => u32::from(v.set_scale(scale as f32)),
            None => 0,
        }
    }

    /// `op_editor_scale` (Windows): pixels per point in use: the host's
    /// scale, or the DPI of the view's window over 96. 0 for no editor.
    ///
    /// # Safety
    /// `editor` is null or from [`create`].
    #[cfg(windows)]
    pub unsafe fn scale(editor: *mut c_void) -> f64 {
        unsafe { view(editor) }.map(|v| f64::from(v.scale())).unwrap_or(0.0)
    }

    /// `op_editor_set_pixel_size` (Windows): the host made the view's place
    /// `width` x `height` pixels (VST3 `onSize`). The window takes exactly
    /// that, the editor the nearest size in points its range allows. 0 for no editor.
    ///
    /// # Safety
    /// `editor` is null or from [`create`].
    #[cfg(windows)]
    pub unsafe fn set_pixel_size(editor: *mut c_void, width: u32, height: u32) -> u32 {
        match unsafe { view(editor) } {
            Some(v) => {
                v.set_pixel_size(width, height);
                1
            }
            None => 0,
        }
    }

    /// `op_editor_set_scale` on Linux (`op_editor_x11.h`): pixels per point,
    /// from the host. 0 when the view keeps its own scale. With no editor:
    /// whether an editor would take it.
    ///
    /// # Safety
    /// `editor` is null or from [`create`].
    #[cfg(target_os = "linux")]
    pub unsafe fn set_scale(editor: *mut c_void, scale: f64) -> u32 {
        u32::from(match unsafe { view(editor) } {
            Some(v) => v.set_scale(scale as f32),
            None => openplugin_dri::x11::host_scale(scale as f32).is_some(),
        })
    }

    /// `op_editor_scale` on Linux: device pixels per point of the view. 0 for no editor.
    ///
    /// # Safety
    /// `editor` is null or from [`create`].
    #[cfg(target_os = "linux")]
    pub unsafe fn scale(editor: *mut c_void) -> f64 {
        unsafe { view(editor) }.map(|v| f64::from(v.scale())).unwrap_or(0.0)
    }

    /// `op_editor_set_pixel_size` on Linux: the host made the view's place
    /// `width` x `height` pixels; the editor takes the nearest size in points
    /// its range allows. 0 for no editor.
    ///
    /// # Safety
    /// `editor` is null or from [`create`].
    #[cfg(target_os = "linux")]
    pub unsafe fn set_pixel_size(editor: *mut c_void, width: u32, height: u32) -> u32 {
        match unsafe { view(editor) } {
            Some(v) => {
                let scale = v.scale();
                let points = |pixels: u32| ((pixels as f32 / scale).round() as u32).max(1);
                v.resize(points(width), points(height));
                1
            }
            None => 0,
        }
    }

    /// `op_editor_display_scale` (Linux): the scale a view opened now would
    /// use, for the sizes a host asks before an editor exists.
    #[cfg(target_os = "linux")]
    pub fn display_scale() -> f64 {
        f64::from(openplugin_dri::x11::display_scale())
    }

    /// `op_editor_fd` (Linux): the X connection's descriptor, for the host's
    /// run loop to watch (VST3 `Linux::IRunLoop::registerEventHandler`); -1 for
    /// no editor or a lost connection.
    ///
    /// # Safety
    /// `editor` is null or from [`create`].
    #[cfg(target_os = "linux")]
    pub unsafe fn fd(editor: *mut c_void) -> i32 {
        match unsafe { view(editor) } {
            Some(v) if !v.dead() => v.fd(),
            _ => -1,
        }
    }

    /// `op_editor_pump` (Linux): handle the X events that arrived and draw a
    /// frame when one is due. The shell calls it from the host's run loop: on
    /// its timer and when the descriptor is readable. Never blocks itself, but
    /// the host may run a loop of its own in a call made from here (its context
    /// menu): a call from inside that loop does nothing, and [`destroy`] there
    /// takes effect when this returns.
    ///
    /// # Safety
    /// `editor` is null or from [`create`].
    #[cfg(target_os = "linux")]
    pub unsafe fn pump(editor: *mut c_void) {
        let handle = editor as *mut Handle;
        if handle.is_null() || unsafe { (*handle).pumping.replace(true) } {
            return;
        }
        unsafe { (*handle).view.pump() };
        unsafe { (*handle).pumping.set(false) };
        if unsafe { (*handle).closing.get() } {
            drop(unsafe { Box::from_raw(handle) });
        }
    }

    /// `op_editor_destroy`.
    ///
    /// # Safety
    /// `editor` is null or from [`create`], and not used again.
    pub unsafe fn destroy(editor: *mut c_void) {
        let handle = editor as *mut Handle;
        if handle.is_null() {
            return;
        }
        // The view's pump is on the stack and still uses the handle.
        #[cfg(target_os = "linux")]
        if unsafe { (*handle).pumping.get() } {
            unsafe { (*handle).closing.set(true) };
            return;
        }
        drop(unsafe { Box::from_raw(handle) });
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::shell;
        use openplugin_core::{Category, Frame, MeterFrame, Plugin, PluginInfo};
        use std::sync::atomic::{AtomicU32, Ordering};

        static INFO: PluginInfo = PluginInfo::new("com.opengrid.test.levels", "Levels", "OpenGrid", "0.0.1", Category::Dynamics, &[])
            .with_url("https://github.com/MistaMin/OpenPluginSDK")
            .with_email("contact@mistamin.com");

        /// Reduces by what its first sample says, in dB.
        #[derive(Default)]
        struct Reducer(f32);

        impl Plugin for Reducer {
            fn info(&self) -> &'static PluginInfo {
                &INFO
            }
            fn prepare(&mut self, _: f32, _: usize, _: usize) {}
            fn reset(&mut self) {}
            fn set_param(&mut self, _: &str, _: f32) -> bool {
                false
            }
            fn param(&self, _: &str) -> Option<f32> {
                None
            }
            fn process(&mut self, io: &mut [&mut [f32]], _: usize) {
                self.0 = io[0][0];
            }
            fn meters(&self) -> MeterFrame {
                let mut frame = MeterFrame::SILENT;
                frame.reduction_db = self.0;
                frame
            }
        }

        #[derive(Default)]
        struct Shown(Vec<f32>);

        impl Editor for Shown {
            fn size(&self) -> (u32, u32) {
                (1, 1)
            }
            fn param_changed(&mut self, _: usize, _: f32) {}
            fn meters_changed(&mut self, frame: &MeterFrame) {
                self.0.push(frame.reduction_db);
            }
            fn render(&mut self, _: f32) -> Frame<'_> {
                Frame::new(&[], 0, 0)
            }
        }

        fn run(engine: *mut ShellInstance, reduction: f32) {
            let input = [reduction; 8];
            let (mut left, mut right) = ([0.0; 8], [0.0; 8]);
            let (i, l, r) = (input.as_ptr(), left.as_mut_ptr(), right.as_mut_ptr());
            assert_eq!(unsafe { shell::process(engine, i, i, l, r, 8) }, 1);
        }

        /// Opens at the size the user gave the last window.
        struct Remembers;
        static WIDTH: AtomicU32 = AtomicU32::new(400);

        impl Editor for Remembers {
            fn size(&self) -> (u32, u32) {
                (WIDTH.load(Ordering::Relaxed), 300)
            }
            fn param_changed(&mut self, _: usize, _: f32) {}
            fn render(&mut self, _: f32) -> Frame<'_> {
                Frame::new(&[], 0, 0)
            }
        }

        #[test]
        fn the_opening_size_is_the_one_the_editor_has_now() {
            let opens_at = || {
                let (mut width, mut height) = (0, 0);
                assert_eq!(unsafe { size(|_| Some(Box::new(Remembers)), &mut width, &mut height) }, 1);
                (width, height)
            };
            assert_eq!(opens_at(), (400, 300));
            WIDTH.store(640, Ordering::Relaxed);
            assert_eq!(opens_at(), (640, 300), "the next window");
            assert_eq!(unsafe { size(|_| None, &mut 0, &mut 0) }, 0, "no editor");
        }

        #[test]
        fn a_bound_editor_gets_the_levels_of_its_engine() {
            let engine = shell::create::<Reducer>(48_000.0, 64, 2);
            let other = shell::create::<Reducer>(48_000.0, 64, 2);
            assert!(!engine.is_null() && !other.is_null());
            let levels = Levels::default();
            let mut poll = poll_for(levels.clone());
            let mut editor = Shown::default();
            run(engine, 20.0); // before the editor was bound: dropped
            poll(&mut editor);
            follow(&levels, engine);
            poll(&mut editor);
            assert!(editor.0.is_empty(), "{:?}", editor.0);

            run(engine, 3.0);
            run(other, 12.0);
            poll(&mut editor);
            poll(&mut editor);
            run(engine, 9.0);
            run(engine, 1.0);
            poll(&mut editor);
            assert_eq!(editor.0, [3.0, 9.0], "the highest since the last poll, of this engine only");

            // An engine that is gone gives nothing, whatever takes its address.
            unsafe { shell::destroy(engine) };
            let next = shell::create::<Reducer>(48_000.0, 64, 2);
            run(next, 7.0);
            poll(&mut editor);
            assert_eq!(editor.0.len(), 2);
            follow(&levels, engine.wrapping_byte_add(1));
            assert!(levels.borrow().is_none(), "not a live engine");
            poll(&mut editor);
            assert_eq!(editor.0.len(), 2);
            unsafe {
                shell::destroy(other);
                shell::destroy(next);
            }
        }
    }
}

#[cfg(feature = "editor")]
#[doc(hidden)]
#[macro_export]
macro_rules! __export_shell_editor {
    ($plugin:ty, $editor:path) => {
        $crate::export_shell!($plugin);

        #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_editor_size(width: *mut u32, height: *mut u32) -> u32 {
            $crate::shell::editor::size($editor, width, height)
        }

        #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_editor_create(host: *const $crate::shell::OpEditorHost) -> *mut ::std::ffi::c_void {
            $crate::shell::editor::use_params($crate::shell::params::<$plugin>());
            $crate::shell::editor::create($editor, host)
        }

        #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_editor_view(editor: *mut ::std::ffi::c_void) -> *mut ::std::ffi::c_void {
            $crate::shell::editor::raw_view(editor)
        }

        #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_editor_attach(editor: *mut ::std::ffi::c_void, parent: *mut ::std::ffi::c_void) -> u32 {
            $crate::shell::editor::attach(editor, parent)
        }

        #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_editor_bind(editor: *mut ::std::ffi::c_void, instance: *mut ::std::ffi::c_void) {
            $crate::shell::editor::bind(editor, instance)
        }

        #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_editor_set_plain(editor: *mut ::std::ffi::c_void, index: u32, plain: f32) {
            $crate::shell::editor::set_plain(editor, index, plain)
        }

        #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_editor_size_range(min_w: *mut u32, min_h: *mut u32, max_w: *mut u32, max_h: *mut u32, aspect_w: *mut u32, aspect_h: *mut u32) -> u32 {
            unsafe { $crate::shell::editor::size_range($editor, min_w, min_h, max_w, max_h, aspect_w, aspect_h) }
        }

        #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_editor_get_size(editor: *mut ::std::ffi::c_void, width: *mut u32, height: *mut u32) -> u32 {
            unsafe { $crate::shell::editor::get_size(editor, width, height) }
        }

        #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_editor_adjust_size(editor: *mut ::std::ffi::c_void, width: *mut u32, height: *mut u32) -> u32 {
            unsafe { $crate::shell::editor::adjust_size(editor, width, height) }
        }

        #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_editor_resize(editor: *mut ::std::ffi::c_void, width: u32, height: u32) -> u32 {
            unsafe { $crate::shell::editor::resize(editor, width, height) }
        }

        #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_editor_set_request_resize(
            editor: *mut ::std::ffi::c_void,
            context: *mut ::std::ffi::c_void,
            request: ::std::option::Option<$crate::shell::editor::RequestResize>,
        ) {
            unsafe { $crate::shell::editor::set_request_resize(editor, context, request) }
        }

        #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_editor_set_context_menu(
            editor: *mut ::std::ffi::c_void,
            context: *mut ::std::ffi::c_void,
            show: ::std::option::Option<$crate::shell::editor::ContextMenu>,
        ) {
            unsafe { $crate::shell::editor::set_context_menu(editor, context, show) }
        }

        #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_editor_set_track_info(editor: *mut ::std::ffi::c_void, name: *const ::std::ffi::c_char, rgba: u32, flags: u32) {
            unsafe { $crate::shell::editor::set_track_info(editor, name, rgba, flags) }
        }

        #[cfg(any(windows, target_os = "linux"))]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_editor_set_scale(editor: *mut ::std::ffi::c_void, scale: f64) -> u32 {
            #[allow(unused_unsafe)]
            unsafe {
                $crate::shell::editor::set_scale(editor, scale)
            }
        }

        #[cfg(any(windows, target_os = "linux"))]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_editor_scale(editor: *mut ::std::ffi::c_void) -> f64 {
            unsafe { $crate::shell::editor::scale(editor) }
        }

        #[cfg(target_os = "linux")]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_editor_display_scale() -> f64 {
            $crate::shell::editor::display_scale()
        }

        #[cfg(target_os = "linux")]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_editor_fd(editor: *mut ::std::ffi::c_void) -> i32 {
            unsafe { $crate::shell::editor::fd(editor) }
        }

        #[cfg(target_os = "linux")]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_editor_pump(editor: *mut ::std::ffi::c_void) {
            unsafe { $crate::shell::editor::pump(editor) }
        }

        #[cfg(any(windows, target_os = "linux"))]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_editor_set_pixel_size(editor: *mut ::std::ffi::c_void, width: u32, height: u32) -> u32 {
            unsafe { $crate::shell::editor::set_pixel_size(editor, width, height) }
        }

        #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_editor_destroy(editor: *mut ::std::ffi::c_void) {
            $crate::shell::editor::destroy(editor)
        }
    };
}

#[cfg(not(feature = "editor"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __export_shell_editor {
    ($plugin:ty, $editor:path) => {
        ::core::compile_error!("enable the `editor` feature on openplugin-targets (or `dri` on openplugin) to export an editor");
    };
}

/// Export `op_shell_*` from the plugin crate. `$plugin` implements [`Plugin`](openplugin_core::Plugin)
/// and [`Default`]. Link the staticlib into `native/`.
///
/// `export_shell!(P, editor = make_editor)` adds `op_editor_*` on macOS, Linux
/// and Windows. The C contract (threads, return values, null handles) is the one
/// in `native/include`; `op_shell_process` is the audio thread and does not
/// allocate or lock. Use it once per staticlib. See the [crate example](crate#example).
#[macro_export]
macro_rules! export_shell {
    ($plugin:ty, editor = $editor:path) => {
        $crate::__export_shell_editor!($plugin, $editor);
    };
    ($plugin:ty) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_abi_version() -> u32 {
            $crate::shell::ABI
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_foreign_kinds() -> u32 {
            $crate::shell::foreign_kinds::<$plugin>()
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_kind() -> u32 {
            $crate::shell::kind::<$plugin>()
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_note_ports() -> u32 {
            $crate::shell::note_ports::<$plugin>()
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_layout_count() -> u32 {
            $crate::shell::layout_count::<$plugin>()
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_layout(index: u32, out: *mut $crate::shell::OpLayout) -> u32 {
            unsafe { $crate::shell::write_layout::<$plugin>(index, out) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_set_layout(instance: *mut ::std::ffi::c_void, index: u32) -> u32 {
            unsafe { $crate::shell::set_layout(instance as *mut $crate::shell::ShellInstance, index) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_layout_selected(instance: *mut ::std::ffi::c_void) -> u32 {
            unsafe { $crate::shell::layout_selected(instance as *mut $crate::shell::ShellInstance) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_set_offline(instance: *mut ::std::ffi::c_void, offline: u32) {
            unsafe { $crate::shell::set_offline(instance as *mut $crate::shell::ShellInstance, offline) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_set_track_info(instance: *mut ::std::ffi::c_void, name: *const ::std::ffi::c_char, rgba: u32, flags: u32) -> u32 {
            unsafe { $crate::shell::set_track_info(instance as *mut $crate::shell::ShellInstance, name, rgba, flags) }
        }

        // ABI 6: telling the host about changes.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_take_changes(instance: *mut ::std::ffi::c_void) -> u32 {
            unsafe { $crate::shell::take_changes(instance as *const $crate::shell::ShellInstance) }
        }

        // ABI 7: per-note expression.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_expressions() -> u32 {
            $crate::shell::expressions::<$plugin>()
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_expression_info(id: u32, out: *mut $crate::shell::OpExpressionInfo) -> u32 {
            unsafe { $crate::shell::expression_info::<$plugin>(id, out) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_expression_format(id: u32, value: f64, buf: *mut ::std::ffi::c_char, cap: usize) -> usize {
            unsafe { $crate::shell::expression_format(id, value, buf as *mut u8, cap) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_expression_parse(id: u32, text: *const ::std::ffi::c_char, out: *mut f64) -> i32 {
            unsafe { $crate::shell::expression_parse(id, text, out) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_process_events(instance: *mut ::std::ffi::c_void, args: *const $crate::shell::OpProcess) -> u32 {
            unsafe { $crate::shell::process_events(instance as *mut $crate::shell::ShellInstance, args) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_midi_out(instance: *mut ::std::ffi::c_void, out: *mut $crate::shell::OpMidiEvent, capacity: u32) -> u32 {
            unsafe { $crate::shell::midi_out(instance as *mut $crate::shell::ShellInstance, out, capacity) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_midi_long_in(instance: *mut ::std::ffi::c_void, bytes: *const u8, size: u32) -> u32 {
            unsafe { $crate::shell::midi_long_in(instance as *mut $crate::shell::ShellInstance, bytes, size) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_midi_long_out(instance: *mut ::std::ffi::c_void, index: u32, offset: *mut u32, size: *mut u32) -> *const u8 {
            unsafe { $crate::shell::midi_long_out(instance as *mut $crate::shell::ShellInstance, index, offset, size) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_midi_dropped(instance: *const ::std::ffi::c_void) -> u32 {
            unsafe { $crate::shell::midi_dropped(instance as *const $crate::shell::ShellInstance) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_tail_seconds(instance: *mut ::std::ffi::c_void) -> f64 {
            $crate::shell::tail_seconds(instance as *const $crate::shell::ShellInstance)
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_info(out: *mut $crate::shell::OpShellInfo) -> u32 {
            unsafe { $crate::shell::write_info::<$plugin>(out) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_param(index: u32, out: *mut $crate::shell::OpParamDesc) -> u32 {
            unsafe { $crate::shell::write_param::<$plugin>(index, out) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_to_plain(index: u32, normalized: f64) -> f64 {
            $crate::shell::to_plain::<$plugin>(index, normalized)
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_to_normalized(index: u32, plain: f64) -> f64 {
            $crate::shell::to_normalized::<$plugin>(index, plain)
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_param_format(index: u32, plain: f64, buf: *mut ::std::ffi::c_char, cap: usize) -> usize {
            unsafe { $crate::shell::param_format::<$plugin>(index, plain, buf as *mut u8, cap) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_param_parse(index: u32, text: *const ::std::ffi::c_char, out_plain: *mut f64) -> i32 {
            unsafe { $crate::shell::param_parse::<$plugin>(index, text, out_plain) }
        }

        // ---- ABI 5: parameter groups ----
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_param_group(index: u32, buf: *mut ::std::ffi::c_char, cap: usize) -> usize {
            unsafe { $crate::shell::param_group::<$plugin>(index, buf as *mut u8, cap) }
        }

        // ---- ABI 8: identity pins ----
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_identity() -> u32 {
            $crate::shell::identity::<$plugin>()
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_param_host_id(format: u32, index: u32) -> u32 {
            $crate::shell::param_host_id::<$plugin>(format, index)
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_param_aax_id(index: u32, buf: *mut ::std::ffi::c_char, cap: usize) -> usize {
            unsafe { $crate::shell::param_aax_id::<$plugin>(index, buf as *mut u8, cap) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_au_code(which: u32) -> u32 {
            $crate::shell::au_code::<$plugin>(which)
        }

        // ---- ABI 9: the instance's own parameter table, and its largest latency ----
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_instance_param(instance: *const ::std::ffi::c_void, index: u32, out: *mut $crate::shell::OpParamDesc) -> u32 {
            unsafe { $crate::shell::instance_param::<$plugin>(instance as *const $crate::shell::ShellInstance, index, out) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_instance_param_format(
            instance: *const ::std::ffi::c_void,
            index: u32,
            plain: f64,
            buf: *mut ::std::ffi::c_char,
            cap: usize,
        ) -> usize {
            unsafe { $crate::shell::instance_param_format::<$plugin>(instance as *const $crate::shell::ShellInstance, index, plain, buf as *mut u8, cap) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_instance_param_parse(
            instance: *const ::std::ffi::c_void,
            index: u32,
            text: *const ::std::ffi::c_char,
            out_plain: *mut f64,
        ) -> i32 {
            unsafe { $crate::shell::instance_param_parse::<$plugin>(instance as *const $crate::shell::ShellInstance, index, text, out_plain) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_max_latency(instance: *const ::std::ffi::c_void) -> u32 {
            unsafe { $crate::shell::max_latency(instance as *const $crate::shell::ShellInstance) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_latency_now(instance: *const ::std::ffi::c_void) -> u32 {
            unsafe { $crate::shell::latency_now(instance as *const $crate::shell::ShellInstance) }
        }

        // ---- ABI 15: an ARA source at another sample rate ----
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_ara_resample(input: *const f32, frames: u64, from_rate: f64, to_rate: f64, out: *mut f32, capacity: u64) -> u64 {
            unsafe { $crate::shell::ara_resample_raw(input, frames, from_rate, to_rate, out, capacity) }
        }

        // ---- ABI 11: ARA document model, instance binding and archive ----
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_ara_document(document: u64, what: u32, host: *const $crate::shell::ara::OpAraHost) {
            unsafe { $crate::shell::ara::document_event(document, what, host) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_ara_source(document: u64, what: u32, source: *const $crate::shell::ara::OpAraSource) {
            unsafe { $crate::shell::ara::source_event(document, what, source) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_ara_region(document: u64, what: u32, region: *const $crate::shell::ara::OpAraRegion) {
            unsafe { $crate::shell::ara::region_event(document, what, region) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_ara_link_new() -> u64 {
            $crate::shell::ara::link_new()
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_ara_link_free(link: u64) {
            $crate::shell::ara::link_free(link)
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_ara_link_bind(link: u64, document: u64, known: u32, assigned: u32) {
            $crate::shell::ara::link_bind(link, document, known, assigned)
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_ara_link_assign(link: u64, role: u32, regions: *const u64, region_count: usize, sequences: *const u64, sequence_count: usize) {
            unsafe { $crate::shell::ara::link_assign(link, role, regions, region_count, sequences, sequence_count) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_ara_archive_store(
            document: u64,
            flags: u32,
            sources: *const u64,
            count: usize,
            write: ::std::option::Option<$crate::shell::ara::OpAraWrite>,
            context: *mut ::std::ffi::c_void,
        ) -> u32 {
            unsafe { $crate::shell::ara::archive_store(document, flags, sources, count, write, context) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_ara_archive_restore(
            document: u64,
            flags: u32,
            data: *const u8,
            size: usize,
            map: ::std::option::Option<$crate::shell::ara::OpAraMap>,
            context: *mut ::std::ffi::c_void,
        ) -> u32 {
            unsafe { $crate::shell::ara::archive_restore(document, flags, data, size, map, context) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_set_ara_link(instance: *mut ::std::ffi::c_void, link: u64) -> u32 {
            unsafe { $crate::shell::set_ara_link(instance as *mut $crate::shell::ShellInstance, link) }
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn op_shell_session_data_new() -> *mut ::std::ffi::c_void {
            $crate::shell::session_data_new()
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_session_data_free(data: *mut ::std::ffi::c_void) {
            unsafe { $crate::shell::session_data_free(data) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_session_data_attach(instance: *mut ::std::ffi::c_void, data: *const ::std::ffi::c_void) -> u32 {
            unsafe { $crate::shell::session_data_attach(instance as *mut $crate::shell::ShellInstance, data) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_session_data_compose(
            data: *const ::std::ffi::c_void,
            blob: *const u8,
            length: u32,
            out: *mut u8,
            capacity: u32,
            needed: *mut u32,
        ) -> u32 {
            unsafe { $crate::shell::session_data_compose(data, blob, length, out, capacity, needed) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_session_data_take_changed(data: *const ::std::ffi::c_void) -> u32 {
            unsafe { $crate::shell::session_data_take_changed(data) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_create(sample_rate: f64, max_block: u32, channels: u32) -> *mut ::std::ffi::c_void {
            $crate::shell::create::<$plugin>(sample_rate, max_block, channels) as *mut ::std::ffi::c_void
        }

        // ABI 13: an engine prepared once, with its state and values.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_create_unprepared(sample_rate: f64, max_block: u32, channels: u32) -> *mut ::std::ffi::c_void {
            $crate::shell::create_unprepared::<$plugin>(sample_rate, max_block, channels) as *mut ::std::ffi::c_void
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_prepare(instance: *mut ::std::ffi::c_void) -> u32 {
            unsafe { $crate::shell::prepare(instance as *mut $crate::shell::ShellInstance) }
        }

        // ABI 15: another prepare before the first block.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_prepare_again(instance: *mut ::std::ffi::c_void) -> u32 {
            unsafe { $crate::shell::prepare_again(instance as *mut $crate::shell::ShellInstance) }
        }

        // ABI 15: 64-bit audio.
        #[unsafe(no_mangle)]
        pub extern "C" fn op_shell_supports_f64() -> u32 {
            $crate::shell::supports_f64::<$plugin>()
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_process_events_f64(instance: *mut ::std::ffi::c_void, args: *const $crate::shell::OpProcess64) -> u32 {
            unsafe { $crate::shell::process_events_f64(instance as *mut $crate::shell::ShellInstance, args) }
        }

        // ABI 15: several further buses.
        #[unsafe(no_mangle)]
        pub extern "C" fn op_shell_has_bus_list() -> u32 {
            $crate::shell::has_bus_list::<$plugin>()
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn op_shell_aux_bus_count(input: u32) -> u32 {
            $crate::shell::aux_bus_count::<$plugin>(input)
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_aux_bus(input: u32, index: u32, out: *mut $crate::shell::OpAuxBus) -> u32 {
            unsafe { $crate::shell::write_aux_bus::<$plugin>(input, index, out) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_process_aux(instance: *mut ::std::ffi::c_void, args: *const $crate::shell::OpProcess, aux: *const $crate::shell::OpAux) -> u32 {
            unsafe { $crate::shell::process_aux(instance as *mut $crate::shell::ShellInstance, args, aux) }
        }

        // ABI 14: factory presets.
        #[unsafe(no_mangle)]
        pub extern "C" fn op_shell_preset_count() -> u32 {
            $crate::shell::preset_count::<$plugin>()
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_preset_name(index: u32, buf: *mut ::std::ffi::c_char, cap: usize) -> usize {
            unsafe { $crate::shell::preset_name::<$plugin>(index, buf as *mut u8, cap) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_apply_preset(instance: *mut ::std::ffi::c_void, index: u32) -> u32 {
            unsafe { $crate::shell::apply_preset(instance as *mut $crate::shell::ShellInstance, index) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_preset_index(instance: *const ::std::ffi::c_void) -> i32 {
            unsafe { $crate::shell::preset_index(instance as *const $crate::shell::ShellInstance) }
        }

        // ABI 15: loop, timecode, host time, edit origin.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_set_transport_extras(instance: *mut ::std::ffi::c_void, extras: *const $crate::shell::OpTransportExtras) -> u32 {
            unsafe { $crate::shell::set_transport_extras(instance as *mut $crate::shell::ShellInstance, extras) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_destroy(instance: *mut ::std::ffi::c_void) {
            $crate::shell::destroy(instance as *mut $crate::shell::ShellInstance);
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_reset(instance: *mut ::std::ffi::c_void) {
            $crate::shell::reset(instance as *mut $crate::shell::ShellInstance);
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_latency(instance: *const ::std::ffi::c_void) -> u32 {
            $crate::shell::latency(instance as *const $crate::shell::ShellInstance)
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_set_plain(instance: *mut ::std::ffi::c_void, index: u32, plain: f32) -> u32 {
            $crate::shell::set_plain(instance as *mut $crate::shell::ShellInstance, index, plain)
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_get_plain(instance: *const ::std::ffi::c_void, index: u32) -> f32 {
            $crate::shell::get_plain(instance as *const $crate::shell::ShellInstance, index)
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_set_normalized(instance: *mut ::std::ffi::c_void, index: u32, normalized: f32) -> u32 {
            $crate::shell::set_normalized(instance as *mut $crate::shell::ShellInstance, index, normalized)
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_get_normalized(instance: *const ::std::ffi::c_void, index: u32) -> f32 {
            $crate::shell::get_normalized(instance as *const $crate::shell::ShellInstance, index)
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_save_state(instance: *mut ::std::ffi::c_void, out: *mut u8, capacity: u32, needed: *mut u32) -> u32 {
            unsafe { $crate::shell::save_state(instance as *mut $crate::shell::ShellInstance, out, capacity, needed) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_load_state(instance: *mut ::std::ffi::c_void, data: *const u8, length: u32) -> u32 {
            unsafe { $crate::shell::load_state(instance as *mut $crate::shell::ShellInstance, data, length) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_load_foreign_state(instance: *mut ::std::ffi::c_void, kind: u32, data: *const u8, length: u32) -> u32 {
            unsafe { $crate::shell::load_foreign_state(instance as *mut $crate::shell::ShellInstance, kind, data, length) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_shell_process(
            instance: *mut ::std::ffi::c_void,
            in_left: *const f32,
            in_right: *const f32,
            out_left: *mut f32,
            out_right: *mut f32,
            frames: u32,
        ) -> u32 {
            $crate::shell::process(instance as *mut $crate::shell::ShellInstance, in_left, in_right, out_left, out_right, frames)
        }
    };
}

/// The three ARA hooks a plugin built with an ARA SDK (`--ara-sdk`) must export
/// (`op_ara_url`, `op_ara_analyze`, `op_ara_select` in `native/include/op_shell.h`),
/// for a plugin that reads the host's audio sources, regions and selection
/// through [`Plugin::set_ara`](openplugin_core::Plugin::set_ara) instead:
/// `op_ara_url` returns `url`, the web page ARA requires of a factory, and the
/// other two do nothing. A plugin that implements the three itself (as
/// plugins written before ABI 11 do) does not use this macro. Use it once per
/// library, next to `export_shell!` and `export_clap!`.
///
/// ```
/// openplugin_targets::export_ara!("https://example.com/my-plugin");
/// # fn main() {
/// # let url = unsafe { std::ffi::CStr::from_ptr(op_ara_url()) };
/// # assert_eq!(url.to_str(), Ok("https://example.com/my-plugin"));
/// # }
/// ```
#[macro_export]
macro_rules! export_ara {
    ($url:literal) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn op_ara_url() -> *const ::std::ffi::c_char {
            ::std::concat!($url, "\0").as_ptr() as *const ::std::ffi::c_char
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_ara_analyze(_id: *const ::std::ffi::c_char, _channels: u32, _frames: u64, _sample_rate: f64, _data: *const *const f32) {}

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn op_ara_select(_ids: *const *const ::std::ffi::c_char, _count: u32) {}
    };
}
