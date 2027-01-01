//! CLAP target bridge.
//!
//! The lifecycle matches OpenGridder's from-scratch CLAP shell
//! (`OpenGridder-Plugins/native/clap/OpenGridderCLAP.mm`): `clap_entry`, one factory,
//! `init` / `activate` / `process`, then the audio-ports, note-ports, latency, params,
//! and state extensions. Parameter values are the plugin's real units. OpenGridder's
//! shell talks to the offload client and draws a Cocoa editor; this one calls
//! [`openplugin_core::Plugin`].
//!
//! With an editor (`export_clap!(P, editor = make_editor)`), the adapter also
//! offers `clap.gui` (macOS, Windows and Linux). The editor's gestures store the value in the
//! parameter plane at once (so the engine and `get_value` see it), and are
//! reported to the host as gesture-begin, param-value and gesture-end events
//! from the next `process` or `flush`, after a `request_flush`. Values that
//! the host changes reach the editor from the plane, polled by the view.
//!
//! A host loads the `clap_entry` symbol from a cdylib that called [`export_clap!`](crate::export_clap).
//! [`ClapAdapter`] builds the same instance in-process so a test can drive it.

use std::ffi::{CStr, CString, c_char, c_void};
use std::marker::PhantomData;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{fence, AtomicBool, AtomicPtr, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use openplugin_core::midi::{self, LongQueue};
use openplugin_core::DenormalGuard;
#[cfg(feature = "editor")]
use openplugin_core::EditorFactory;
use openplugin_core::{
    AuxIo, BusList, Channels, ChannelsMut, decode_session, encode_params, encode_session, has_state_chunk, identity::clap_id_valid, mpe, release_momentary,
    sample_rate_supported, BusMeters, EditorState, Expression, ExpressionSet, Gesture, GestureQueue, HostNotifier, HostSpace, IoConfig, MpeReceiver, NoteRef, MeterFrame,
    MeterRelay, ParamCursor, ParamFlags, ParamIdMap, ParamInfo, ParamPlane, PinFormat, Plugin, PluginGate, PluginInfo, PortKind, Seqlock, SessionData, SpeakerLayout,
    Tail, TrackInfo, Transport, MAX_AUDIO_CHANNELS,
};
use openplugin_core::session_data::decode_record;

use crate::clap_abi::*;

type CreateFn = fn() -> Box<dyn Plugin>;

static CREATOR: Mutex<Option<CreateFn>> = Mutex::new(None);

struct Published {
    owned: Vec<CString>,
    features_owned: Vec<CString>,
    feature_ptrs: Vec<*const c_char>,
    desc: clap_plugin_descriptor,
}

// The raw pointers address this value's own CStrings and are not mutated after publication.
unsafe impl Send for Published {}
unsafe impl Sync for Published {}

static PUBLISHED: std::sync::OnceLock<Box<Published>> = std::sync::OnceLock::new();

/// Install the plugin a CLAP host will create. [`export_clap!`](crate::export_clap) does this from `clap_entry.init`.
pub fn set_creator(create: CreateFn) {
    *CREATOR.lock().expect("clap creator lock") = Some(create);
}

fn creator() -> Option<CreateFn> {
    *CREATOR.lock().expect("clap creator lock")
}

#[cfg(feature = "editor")]
static EDITOR: Mutex<Option<EditorFactory>> = Mutex::new(None);

/// Install the editor `clap.gui` will open. `export_clap!(P, editor = f)`
/// does this from `clap_entry.init`.
#[cfg(feature = "editor")]
pub fn set_editor(factory: EditorFactory) {
    if let Ok(mut slot) = EDITOR.lock() {
        *slot = Some(factory);
    }
}

#[cfg(all(feature = "editor", any(target_os = "macos", target_os = "linux", windows)))]
fn editor_factory() -> Option<EditorFactory> {
    EDITOR.lock().ok().and_then(|slot| *slot)
}

/// Gestures an editor can have waiting before the host collects them.
const GESTURE_CAPACITY: usize = 1024;

/// The id in the CLAP descriptor: [`Plugin::clap_id`] when the plugin pins a
/// usable one, else [`PluginInfo::id`].
fn clap_plugin_id(plugin: &dyn Plugin) -> &'static str {
    plugin.clap_id().filter(|id| clap_id_valid(id)).unwrap_or(plugin.info().id)
}

fn cstring(text: &str) -> CString {
    CString::new(text).unwrap_or_else(|_| CString::new("openplugin").expect("static cstring"))
}

fn publish() -> Option<&'static Published> {
    let create = creator()?;
    Some(PUBLISHED.get_or_init(|| {
        let plugin = create();
        let info = plugin.info();
        let owned = vec![
            cstring(clap_plugin_id(plugin.as_ref())),
            cstring(info.name),
            cstring(info.vendor),
            cstring(info.url),
            cstring(info.url),
            cstring(info.email),
            cstring(info.version),
            cstring(info.name),
        ];
        #[allow(unused_mut)]
        let mut features_owned: Vec<CString> = feature_labels(plugin.as_ref()).into_iter().map(cstring).collect();
        #[cfg(target_os = "macos")]
        if ara::lib([owned[0].as_c_str(), owned[1].as_c_str(), owned[2].as_c_str(), owned[6].as_c_str(), owned[3].as_c_str()]).is_some() {
            features_owned.push(cstring("ara:supported"));
        }
        let mut published = Box::new(Published {
            owned,
            features_owned,
            feature_ptrs: Vec::new(),
            desc: clap_plugin_descriptor {
                clap_version: CLAP_VERSION,
                id: std::ptr::null(),
                name: std::ptr::null(),
                vendor: std::ptr::null(),
                url: std::ptr::null(),
                manual_url: std::ptr::null(),
                support_url: std::ptr::null(),
                version: std::ptr::null(),
                description: std::ptr::null(),
                features: std::ptr::null(),
            },
        });
        let raw = published.as_mut() as *mut Published;
        unsafe {
            let p = &mut *raw;
            p.feature_ptrs = p.features_owned.iter().map(|s| s.as_ptr()).collect();
            p.feature_ptrs.push(std::ptr::null());
            let s = |i: usize| p.owned[i].as_ptr();
            p.desc = clap_plugin_descriptor {
                clap_version: CLAP_VERSION,
                id: s(0),
                name: s(1),
                vendor: s(2),
                url: s(3),
                manual_url: s(4),
                support_url: s(5),
                version: s(6),
                description: s(7),
                features: p.feature_ptrs.as_ptr(),
            };
        }
        published
    }))
}

const MAX_SCHED: usize = 256;
const KIND_PARAM: u8 = 0;
const KIND_NOTE_ON: u8 = 1;
const KIND_NOTE_OFF: u8 = 2;
const KIND_MIDI: u8 = 3;
const KIND_EXPRESSION: u8 = 4;
const KIND_MOD: u8 = 5;
/// A queued note start withdrawn by `push_sched`; `apply_event` skips it.
const KIND_CANCELLED: u8 = 6;
/// A whole SysEx; `param` is its place in the instance's `long_in`.
const KIND_MIDI_LONG: u8 = 7;

#[derive(Clone, Copy)]
struct Sched {
    time: u32,
    kind: u8,
    param: u32,
    value: f32,
    velocity: u8,
    /// Expression id (`KIND_EXPRESSION`).
    expression: u8,
    midi: [u8; 3],
    /// The note a note, expression or modulation event is for.
    target: NoteRef,
}

impl Sched {
    const fn empty() -> Self {
        Self { time: 0, kind: 0, param: 0, value: 0.0, velocity: 0, expression: 0, midi: [0; 3], target: NoteRef::ALL }
    }
}

/// Latest value of one parameter whose event did not fit in `sched`.
#[derive(Clone, Copy)]
struct OverflowSlot {
    epoch: u32,
    value: f32,
}

/// A CLAP note id: 0 or more, else -1 (none).
fn note_id(id: i32) -> i32 {
    if id < 0 { -1 } else { id }
}

/// Whether the event's header claims at least the size of its struct, so a
/// short event is never read past its end.
fn sized<T>(header: &clap_event_header) -> bool {
    header.size as usize >= std::mem::size_of::<T>()
}

/// One factory preset: display name, discovery load key and plain values.
struct ClapPreset {
    name: CString,
    key: CString,
    values: &'static [f32],
}

struct Instance {
    plugin: clap_plugin,
    desc: clap_plugin_descriptor,
    strings: Vec<CString>,
    feature_ptrs: Vec<*const c_char>,
    inner: Box<dyn Plugin>,
    /// Factory presets with `preset_values` at creation, in order; never mutated after.
    presets: Vec<ClapPreset>,
    plane: Arc<ParamPlane>,
    /// The audio thread's consistent copy of `plane`; the cursor pulls from it.
    snapshot: ParamPlane,
    /// Odd while a state load is writing the plane (see `pull_params`).
    plane_epoch: AtomicU32,
    /// Who is inside the plugin object: a block, or a state call.
    gate: PluginGate,
    /// Serialises state calls against each other (the host calls them on the main thread).
    state_lock: Mutex<()>,
    /// The plugin has a chunk (`has_state_chunk`, asked once). When false the
    /// state is the parameters alone and state calls never touch `inner`.
    has_chunk: bool,
    info: &'static PluginInfo,
    /// The host's `param_id` of every parameter and back: the pins of the
    /// table, or the positions (`openplugin_core::identity`). Everything
    /// inside the instance addresses a parameter by its position.
    ids: Arc<ParamIdMap>,
    cursor: ParamCursor,
    /// Editor gestures waiting to be reported to the host.
    gestures: Arc<GestureQueue>,
    /// What the engine shares with its editor, taken once at creation.
    editor_state: Option<EditorState>,
    host_params: *const clap_host_params,
    /// What the host last said about the track (main thread), kept for an editor made later.
    track_info: Option<TrackInfo>,
    #[cfg(all(feature = "editor", any(target_os = "macos", target_os = "linux", windows)))]
    gui: Option<gui::Gui>,
    meters: Seqlock<MeterFrame>,
    /// The same frames on their way to the open editor.
    levels: Arc<MeterRelay>,
    bus_meters: Seqlock<BusMeters>,
    sched: [Sched; MAX_SCHED],
    sched_count: usize,
    /// How many entries at the head of `sched` wait from blocks a state call made
    /// the audio thread skip; the next block delivers them first.
    carried: usize,
    /// Latest value per parameter for events that overflowed `sched` this block.
    overflow: Vec<OverflowSlot>,
    /// The parameters touched in `overflow` this block (preallocated for every parameter).
    overflow_touched: Vec<u32>,
    overflow_epoch: u32,
    /// [`Plugin::note_expressions`], read once at creation.
    expressions: ExpressionSet,
    /// The MPE receiver for a plugin that asked for MPE ([`Plugin::mpe_input`]).
    mpe: Option<MpeReceiver>,
    /// The SysEx of the block in flight and of skipped blocks before it, copied in.
    long_in: LongQueue,
    /// The SysEx the plugin sent in the last block: the host may read the bytes until the next one.
    long_out: LongQueue,
    /// Three-byte MIDI output of the block being rendered, at the block's sample.
    midi_out: Vec<(u32, [u8; 3])>,
    buffers: Vec<Vec<f32>>,
    sidechain: Vec<Vec<f32>>,
    /// [`Plugin::supports_f64`], read once at creation: the ports then carry the 64-bit flag
    /// and `activate` makes the two scratch buses below, which a `data64` block uses.
    wide: bool,
    buffers64: Vec<Vec<f64>>,
    sidechain64: Vec<Vec<f64>>,
    /// [`Plugin::bus_list`], read once. With a list `sidechain` holds every further input,
    /// `aux_out` every further output, and `aux_ports` the host's ports of the block in flight.
    bus_list: Option<&'static BusList>,
    aux_out: Vec<Vec<f32>>,
    aux_ports: AuxPorts,
    /// Whether the selected layout has a main input and a main output: a skipped block
    /// cannot ask the plugin. Written at creation and by a config select.
    main_ports: (bool, bool),
    sample_rate: f32,
    max_block: usize,
    host: *const clap_host,
    /// The latency the host was last told (`latency.changed` in `activate`).
    reported_latency: u32,
    /// The latency the host last read (`latency.get`), or was told since. It can differ from
    /// `reported_latency`: REAPER reads it at both ends of a render without having been told.
    read_latency: AtomicU32,
    /// The plugin's [`HostNotifier`] (a clone of the one it was given).
    notifier: HostNotifier,
    /// `request_restart` was called for a latency change; cleared by `activate`.
    restart_requested: AtomicBool,
    /// A block saw the latency move and asked for that restart, so the plugin already runs with
    /// the new one; cleared by `activate`.
    latency_moved: AtomicBool,
    /// The host renders offline (`render.set`): no restart is asked for until it is over.
    offline: AtomicBool,
    /// Prepared by the last `activate`, and no block has run since: see [`settle_before_first_block`].
    fresh: AtomicBool,
    /// `reset` came while a state call held the plugin: the next block does it.
    reset_pending: AtomicBool,
    /// The rate, block size and layout of the last `prepare_layout`.
    prepared: Option<(f32, usize, IoConfig)>,
    /// `request_callback` was called for pending changes; cleared by `on_main_thread`.
    callback_requested: AtomicBool,
    /// The instance's session data ([`Plugin::set_session_data`]), saved in the state of a
    /// parameters-only plugin. Main thread, but for the plugin's own `set` from any thread.
    session_data: SessionData,
    /// The host, for the changes of saved state the plugin reports from any thread: its session
    /// data's change hook and `HostNotifier::state_changed`.
    waker: Arc<HostWaker>,
    reported_tail: Option<u32>,
    layout_index: u32,
    activated: bool,
    /// Set when a callback into the plugin panicked; see [`guarded`]. Cleared by `activate`.
    poisoned: AtomicBool,
    /// [`Plugin::flush_denormals`], read once at creation: `process`, `params.flush` and
    /// `reset` hold a [`DenormalGuard`] while they are inside the plugin.
    flush_denormals: bool,
    /// ARA 2 (macOS, when the bundle carries the ARA library): see the `ara` module.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    ara: AraState,
}

/// One instance's ARA binding and, when it is a playback renderer, the buffers it plays the
/// host's regions into and the delay a renderer-only instance passes them through. Used on
/// macOS only (the ARA library for CLAP is built there); elsewhere it stays empty.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
struct AraState {
    ext: *mut c_void,
    rendering: bool,
    buf: Vec<Vec<f32>>,
    ptrs: Vec<*mut f32>,
    delay: Vec<Vec<f32>>,
    delay_len: usize,
    delay_pos: usize,
}

impl Default for AraState {
    fn default() -> Self {
        Self { ext: std::ptr::null_mut(), rendering: false, buf: Vec::new(), ptrs: Vec::new(), delay: Vec::new(), delay_len: 0, delay_pos: 0 }
    }
}

fn instance<'a>(plugin: *const clap_plugin) -> Option<&'a mut Instance> {
    if plugin.is_null() {
        return None;
    }
    unsafe {
        let data = (*plugin).plugin_data;
        if data.is_null() { None } else { Some(&mut *(data as *mut Instance)) }
    }
}

/// Runs one `extern "C"` entry so a panic never unwinds into the host.
///
/// `catch_unwind` costs nothing and allocates nothing unless a panic happens. On a panic the
/// call returns `fail` (the format's failure value). When `plugin` is not null (only
/// `process`, `params.flush`, `reset` and `activate` pass it) the instance is also marked
/// poisoned: `process` then outputs silence and reports an error until the host activates the
/// plugin again. State, port and query calls fail without poisoning. The default
/// panic hook still prints the message to stderr; install your own hook if that matters on the
/// audio thread.
fn guarded<R>(plugin: *const clap_plugin, fail: R, body: impl FnOnce() -> R) -> R {
    match catch_unwind(AssertUnwindSafe(body)) {
        Ok(value) => value,
        Err(_) => {
            poison(plugin);
            fail
        }
    }
}

fn poison(plugin: *const clap_plugin) {
    if plugin.is_null() {
        return;
    }
    let data = unsafe { (*plugin).plugin_data } as *mut Instance;
    if !data.is_null() {
        unsafe { &*std::ptr::addr_of!((*data).poisoned) }.store(true, Ordering::Release);
    }
}

fn is_poisoned(plugin: *const clap_plugin) -> bool {
    let data = unsafe { (*plugin).plugin_data } as *mut Instance;
    !data.is_null() && unsafe { &*std::ptr::addr_of!((*data).poisoned) }.load(Ordering::Acquire)
}

/// Writes silence to every output buffer the host handed to `process`.
fn silence_outputs(process: &clap_process) {
    if process.audio_outputs.is_null() {
        return;
    }
    let frames = process.frames_count as usize;
    for port in 0..process.audio_outputs_count as usize {
        let buffer = unsafe { &*process.audio_outputs.add(port) };
        for channel in 0..buffer.channel_count as usize {
            if !buffer.data32.is_null() {
                let row = unsafe { *buffer.data32.add(channel) };
                if !row.is_null() {
                    unsafe { std::ptr::write_bytes(row, 0, frames) };
                }
            }
            if !buffer.data64.is_null() {
                let row = unsafe { *buffer.data64.add(channel) };
                if !row.is_null() {
                    unsafe { std::ptr::write_bytes(row, 0, frames) };
                }
            }
        }
    }
}

fn copy_cstr(dst: &mut [c_char], text: &str) {
    let bytes = text.as_bytes();
    let n = bytes.len().min(dst.len().saturating_sub(1));
    for (i, b) in bytes.iter().take(n).enumerate() {
        dst[i] = *b as c_char;
    }
    if !dst.is_empty() {
        dst[n] = 0;
    }
}

/// The parts of the instance that take in a block's events. A state call uses none of
/// them but the plane (atomic), so a skipped block may fill the queue while one runs.
struct Events<'a> {
    sched: &'a mut [Sched; MAX_SCHED],
    sched_count: &'a mut usize,
    carried: &'a mut usize,
    long_in: &'a mut LongQueue,
    overflow: &'a mut [OverflowSlot],
    overflow_touched: &'a mut Vec<u32>,
    overflow_epoch: &'a mut u32,
    ids: &'a ParamIdMap,
    expressions: ExpressionSet,
    info: &'static PluginInfo,
    plane: &'a ParamPlane,
    /// The plugin, for an event applied past a full queue; `None` in a skipped block.
    plugin: Option<(&'a mut dyn Plugin, &'a mut Option<MpeReceiver>)>,
}

/// # Safety
/// `raw` is a live instance and the caller is its audio thread (or has it to itself);
/// with `live`, the caller also holds the plugin (the gate, or a chunkless plugin).
unsafe fn events_of<'a>(raw: *mut Instance, live: bool) -> Events<'a> {
    unsafe {
        Events {
            sched: &mut *std::ptr::addr_of_mut!((*raw).sched),
            sched_count: &mut *std::ptr::addr_of_mut!((*raw).sched_count),
            carried: &mut *std::ptr::addr_of_mut!((*raw).carried),
            long_in: &mut *std::ptr::addr_of_mut!((*raw).long_in),
            overflow: &mut *std::ptr::addr_of_mut!((*raw).overflow),
            overflow_touched: &mut *std::ptr::addr_of_mut!((*raw).overflow_touched),
            overflow_epoch: &mut *std::ptr::addr_of_mut!((*raw).overflow_epoch),
            ids: &*std::ptr::addr_of!((*raw).ids),
            expressions: (*raw).expressions,
            info: (*raw).info,
            plane: &*std::ptr::addr_of!((*raw).plane),
            plugin: live.then(|| ((*raw).inner.as_mut(), &mut *std::ptr::addr_of_mut!((*raw).mpe))),
        }
    }
}

/// Records a parameter value that overflowed `sched`. Overflowed events all follow the
/// queued events in the block, so they are applied after them; `overwrite` is false
/// for a value evicted from the queue by a note end, which is older than any overflow
/// already recorded for that parameter.
fn set_overflow_param(instance: &mut Events, param: u32, value: f32, overwrite: bool) {
    let Some(slot) = instance.overflow.get_mut(param as usize) else { return };
    let epoch = *instance.overflow_epoch;
    if slot.epoch != epoch {
        slot.epoch = epoch;
        slot.value = value;
        instance.overflow_touched.push(param);
    } else if overwrite {
        slot.value = value;
    }
}

fn push_sched(instance: &mut Events, event: Sched) {
    if *instance.sched_count < MAX_SCHED {
        instance.sched[*instance.sched_count] = event;
        *instance.sched_count += 1;
        return;
    }
    // The queue is full. A parameter stays in the overflow table for the end of the
    // block; a note-off or MIDI event applies now, out of order, so nothing that ends
    // a note is dropped.
    let cancelled = match event.kind {
        KIND_PARAM => {
            set_overflow_param(instance, event.param, event.value, true);
            return;
        }
        KIND_NOTE_OFF => cancel_queued_start(
            instance,
            |queued| queued.kind == KIND_NOTE_ON && queued.target == event.target,
            |queued| queued.kind == KIND_NOTE_OFF && queued.target == event.target,
        ),
        KIND_MIDI => midi_note_off(event.midi).is_some_and(|note| {
            cancel_queued_start(
                instance,
                |queued| queued.kind == KIND_MIDI && midi_note_on(queued.midi) == Some(note),
                |queued| queued.kind == KIND_MIDI && midi_note_off(queued.midi) == Some(note),
            )
        }),
        _ => return,
    };
    match instance.plugin.as_mut() {
        Some((inner, mpe)) => apply_event(instance.plane, &mut **inner, mpe, instance.long_in, &event),
        // A skipped block must not touch the plugin: unless the end withdrew its own
        // start, it takes the place of the last queued event that ends nothing.
        None if !cancelled => {
            let evicted = match instance.sched.iter_mut().rev().find(|queued| !matches!(queued.kind, KIND_NOTE_OFF | KIND_MIDI)) {
                Some(slot) => {
                    let evicted = (slot.kind == KIND_PARAM).then_some((slot.param, slot.value));
                    *slot = event;
                    evicted
                }
                None => None,
            };
            if let Some((param, value)) = evicted {
                set_overflow_param(instance, param, value, false);
            }
        }
        None => {}
    }
}

/// An end applied ahead of the queue must not leave the queued start of the same
/// note to sound after it: the latest queued start, unless an end follows it, is cancelled.
fn cancel_queued_start(instance: &mut Events, start: impl Fn(&Sched) -> bool, end: impl Fn(&Sched) -> bool) -> bool {
    for queued in instance.sched[..*instance.sched_count].iter_mut().rev() {
        if end(queued) {
            return false;
        }
        if start(queued) {
            queued.kind = KIND_CANCELLED;
            return true;
        }
    }
    false
}

/// (channel, key) of a MIDI note-on with a non-zero velocity.
fn midi_note_on(midi: [u8; 3]) -> Option<(u8, u8)> {
    (midi[0] & 0xF0 == 0x90 && midi[2] > 0).then_some((midi[0] & 0x0F, midi[1]))
}

/// (channel, key) of a MIDI note-off, or of a note-on with velocity 0.
fn midi_note_off(midi: [u8; 3]) -> Option<(u8, u8)> {
    (midi[0] & 0xF0 == 0x80 || (midi[0] & 0xF0 == 0x90 && midi[2] == 0)).then_some((midi[0] & 0x0F, midi[1]))
}

/// Fills the queue with the block's events, sorted by time, after the ones carried
/// from skipped blocks (time 0).
fn collect_events(instance: &mut Instance, events: *const clap_input_events) {
    collect_into(&mut unsafe { events_of(instance, true) }, events);
}

fn collect_into(instance: &mut Events, events: *const clap_input_events) {
    // Nothing carried: no queued event names a message of an earlier block.
    if *instance.carried == 0 {
        instance.long_in.clear();
    }
    *instance.sched_count = std::mem::take(instance.carried);
    *instance.overflow_epoch = instance.overflow_epoch.wrapping_add(1);
    if *instance.overflow_epoch == 0 {
        for slot in instance.overflow.iter_mut() {
            slot.epoch = 0;
        }
        *instance.overflow_epoch = 1;
    }
    instance.overflow_touched.clear();
    if events.is_null() {
        return;
    }
    let events = unsafe { &*events };
    let (Some(size), Some(get)) = (events.size, events.get) else { return };
    let count = unsafe { size(events) };
    for index in 0..count {
        let header = unsafe { get(events, index) };
        if header.is_null() {
            continue;
        }
        let header = unsafe { &*header };
        match header.type_ {
            EVENT_PARAM_VALUE => {
                // CLAP namespace 0 is the only namespace defined for parameter events.
                // Events from another namespace must not reach the parameter plane.
                if header.space_id != 0 {
                    continue;
                }
                let event = unsafe { &*(header as *const clap_event_header as *const clap_event_param_value) };
                // An id the plugin does not have is not a parameter of this build.
                let Some(index) = instance.ids.index(event.param_id) else { continue };
                let value = host_to_plain(instance.info, index, event.value);
                push_sched(instance, Sched { time: header.time, kind: KIND_PARAM, param: index as u32, value, ..Sched::empty() });
            }
            EVENT_NOTE_ON => {
                let event = unsafe { &*(header as *const clap_event_header as *const clap_event_note) };
                let velocity = (event.velocity.clamp(0.0, 1.0) * 127.0).round() as u8;
                let channel = if event.channel < 0 { 0 } else { event.channel.min(15) };
                // The key goes on as given: Plugin::note_on_ref's default hands
                // it to note_on_channel exactly as before note ids existed.
                push_sched(
                    instance,
                    Sched {
                        time: header.time,
                        kind: KIND_NOTE_ON,
                        velocity,
                        target: NoteRef::new(note_id(event.note_id), event.port_index.max(0), channel, event.key),
                        ..Sched::empty()
                    },
                );
            }
            EVENT_NOTE_OFF => {
                let event = unsafe { &*(header as *const clap_event_header as *const clap_event_note) };
                let velocity = if event.velocity.is_finite() { (event.velocity.clamp(0.0, 1.0) * 127.0).round() as u8 } else { 0 };
                push_sched(
                    instance,
                    Sched {
                        time: header.time,
                        kind: KIND_NOTE_OFF,
                        velocity,
                        target: NoteRef::new(note_id(event.note_id), event.port_index, event.channel, event.key),
                        ..Sched::empty()
                    },
                );
            }
            EVENT_NOTE_EXPRESSION => {
                if instance.expressions.is_empty() || !sized::<clap_event_note_expression>(header) {
                    continue;
                }
                let event = unsafe { &*(header as *const clap_event_header as *const clap_event_note_expression) };
                let Some(expression) = Expression::from_id(i64::from(event.expression_id)) else { continue };
                if !instance.expressions.contains(expression) {
                    continue;
                }
                let (Some(target), Some(value)) = (NoteRef::checked(event.note_id, event.port_index, event.channel, event.key), expression.sanitize(event.value)) else {
                    continue;
                };
                push_sched(instance, Sched { time: header.time, kind: KIND_EXPRESSION, expression: expression as u8, value, target, ..Sched::empty() });
            }
            EVENT_PARAM_MOD => {
                if header.space_id != 0 || !sized::<clap_event_param_mod>(header) {
                    continue;
                }
                let event = unsafe { &*(header as *const clap_event_header as *const clap_event_param_mod) };
                let Some(index) = instance.ids.index(event.param_id) else { continue };
                let Some(param) = instance.info.params.get(index) else { continue };
                let Some(target) = NoteRef::checked(event.note_id, event.port_index, event.channel, event.key) else {
                    continue;
                };
                // A per-note amount only for a parameter that offers it; the
                // whole-plugin form for any modulatable one.
                let allowed = if target.is_all() {
                    param.flags.contains(ParamFlags::MODULATABLE)
                } else {
                    param.flags.contains(ParamFlags::POLY_MODULATION)
                };
                if !allowed || !event.amount.is_finite() {
                    continue;
                }
                let span = (param.max - param.min).abs();
                push_sched(
                    instance,
                    Sched { time: header.time, kind: KIND_MOD, param: index as u32, value: (event.amount as f32).clamp(-span, span), target, ..Sched::empty() },
                );
            }
            EVENT_MIDI => {
                let event = unsafe { &*(header as *const clap_event_header as *const clap_event_midi) };
                push_sched(instance, Sched { time: header.time, kind: KIND_MIDI, midi: event.data, ..Sched::empty() });
            }
            EVENT_MIDI_SYSEX => {
                if header.space_id != 0 || !sized::<clap_event_midi_sysex>(header) {
                    continue;
                }
                let event = unsafe { &*(header as *const clap_event_header as *const clap_event_midi_sysex) };
                // The size is checked before the bytes are looked at; the queue checks the rest
                // and refuses a message whole.
                if event.buffer.is_null() || event.size as usize > midi::LONG_MAX {
                    continue;
                }
                let msg = unsafe { std::slice::from_raw_parts(event.buffer, event.size as usize) };
                if instance.long_in.push(0, msg) {
                    let param = instance.long_in.len() as u32 - 1;
                    push_sched(instance, Sched { time: header.time, kind: KIND_MIDI_LONG, param, ..Sched::empty() });
                }
            }
            _ => {}
        }
    }
    let count = *instance.sched_count;
    for index in 1..count {
        let mut cursor = index;
        while cursor > 0 && instance.sched[cursor].time < instance.sched[cursor - 1].time {
            instance.sched.swap(cursor, cursor - 1);
            cursor -= 1;
        }
    }
}

/// A raw three-byte event that is a whole SysEx: `F0 xx F7`, or `F0 F7` and a zero.
fn short_sysex(data: &[u8; 3]) -> Option<&[u8]> {
    if midi::is_long(data) {
        Some(data)
    } else if data[2] == 0 && midi::is_long(&data[..2]) {
        Some(&data[..2])
    } else {
        None
    }
}

/// The most three-byte MIDI output messages one block carries, as in the shell library.
pub(crate) const MIDI_OUT_MAX: usize = 1024;

/// Move what the plugin queued in the span `[start, start + n)` to the block's lists, at
/// the block's sample. Bounded, so a plugin that never stops cannot hang the block, and
/// without allocation: `short` was made with room for [`MIDI_OUT_MAX`]. What does not fit
/// is dropped.
pub(crate) fn collect_midi(inner: &mut dyn Plugin, short: &mut Vec<(u32, [u8; 3])>, long: &mut LongQueue, start: usize, n: usize) {
    let at = |time: u32| (start as u32).saturating_add(time.min(n.saturating_sub(1) as u32));
    for _ in 0..2 * MIDI_OUT_MAX {
        let Some((time, data)) = inner.pull_midi() else { break };
        if short.len() < MIDI_OUT_MAX {
            // rt-lint: allow(RT-1) created with room for MIDI_OUT_MAX.
            short.push((at(time), data));
        }
    }
    for _ in 0..2 * midi::LONG_QUEUE_MESSAGES {
        let Some((time, msg)) = inner.pull_midi_long() else { break };
        long.push(at(time), msg);
    }
}

fn apply_event(plane: &ParamPlane, inner: &mut dyn Plugin, mpe: &mut Option<MpeReceiver>, long: &LongQueue, event: &Sched) {
    match event.kind {
        KIND_PARAM => {
            plane.store(event.param as usize, event.value);
        }
        KIND_NOTE_ON => inner.note_on_ref(0, event.target, event.velocity),
        KIND_NOTE_OFF => inner.note_off_ref(0, event.target, event.velocity),
        KIND_MIDI => match (short_sysex(&event.midi), mpe.as_mut()) {
            (Some(msg), _) => inner.midi_long(0, msg),
            (None, Some(receiver)) => mpe::receive_into(receiver, inner, 0, event.midi),
            (None, None) => inner.midi(0, event.midi),
        },
        KIND_EXPRESSION => {
            if let Some(expression) = Expression::from_id(i64::from(event.expression)) {
                inner.note_expression(0, event.target, expression, event.value);
            }
        }
        KIND_MOD => inner.param_modulation(0, event.param as usize, event.target, event.value),
        KIND_MIDI_LONG => {
            if let Some((_, msg)) = long.get(event.param as usize) {
                inner.midi_long(0, msg);
            }
        }
        _ => {}
    }
}

fn apply_group(instance: &mut Instance, start: usize, end: usize) {
    for index in start..end {
        let event = instance.sched[index];
        apply_event(&instance.plane, instance.inner.as_mut(), &mut instance.mpe, &instance.long_in, &event);
    }
    let group = &mut instance.sched[start..end];
    if !group.iter().any(|event| event.kind == KIND_PARAM) {
        return;
    }
    // Parameters reach the plugin after the group's other events and in index order, as
    // a full pull would apply them; only the group's own slots are visited. Stable
    // insertion sort: no allocation, and the other events keep their order.
    let key = |event: &Sched| if event.kind == KIND_PARAM { u64::from(event.param) + 1 } else { 0 };
    for index in 1..group.len() {
        let mut cursor = index;
        while cursor > 0 && key(&group[cursor]) < key(&group[cursor - 1]) {
            group.swap(cursor, cursor - 1);
            cursor -= 1;
        }
    }
    // The same epoch rule as `pull_params`: no slot is applied while a state load writes the plane.
    let before = instance.plane_epoch.load(Ordering::Acquire);
    if before & 1 == 0 {
        for index in start..end {
            let event = instance.sched[index];
            if event.kind == KIND_PARAM {
                let slot = event.param as usize;
                instance.snapshot.store(slot, instance.plane.load(slot).unwrap_or(0.0));
            }
        }
        fence(Ordering::Acquire);
        if instance.plane_epoch.load(Ordering::Relaxed) == before {
            for index in start..end {
                let event = instance.sched[index];
                if event.kind == KIND_PARAM {
                    instance.cursor.pull_index(&instance.snapshot, event.param as usize, instance.inner.as_mut());
                }
            }
        }
    }
    sync_bypass(&instance.plane, instance.inner.as_mut());
}

/// The host's samples for the plugin, with 0 for one that is not finite: a filter that has
/// read one NaN stays silent for good. The host layer does the same for the other formats.
pub(crate) fn copy_in(src: &[f32], dst: &mut [f32]) {
    for (out, sample) in dst.iter_mut().zip(src) {
        *out = if sample.is_finite() { *sample } else { 0.0 };
    }
}

fn copy_bus(buffers: &mut [Vec<f32>], input: &clap_audio_buffer, start: usize, frames: usize) {
    let host_channels = input.channel_count as usize;
    for (channel, dst_buf) in buffers.iter_mut().enumerate() {
        let dst = &mut dst_buf[..frames];
        if channel >= host_channels || input.data32.is_null() {
            dst.fill(0.0);
            continue;
        }
        let src = unsafe { *input.data32.add(channel) };
        if src.is_null() {
            dst.fill(0.0);
        } else {
            let samples = unsafe { std::slice::from_raw_parts(src.add(start), frames) };
            copy_in(samples, dst);
        }
    }
}

/// The host's ports after the main ones, for one block of a plugin with a bus list.
#[derive(Clone, Copy)]
struct AuxPorts {
    inputs: *const clap_audio_buffer,
    input_count: usize,
    outputs: *mut clap_audio_buffer,
    output_count: usize,
}

impl AuxPorts {
    const NONE: Self = Self { inputs: std::ptr::null(), input_count: 0, outputs: std::ptr::null_mut(), output_count: 0 };

    /// Further input `bus`, if the host passed that port.
    fn input<'a>(self, bus: usize) -> Option<&'a clap_audio_buffer> {
        (bus < self.input_count).then(|| unsafe { &*self.inputs.add(bus) })
    }

    /// Further output `bus`, if the host passed that port.
    fn output<'a>(self, bus: usize) -> Option<&'a mut clap_audio_buffer> {
        (bus < self.output_count).then(|| unsafe { &mut *self.outputs.add(bus) })
    }
}

/// Scratch channels to the host's port, from `start`; channels the port has beyond the
/// scratch get silence, null channels are skipped.
fn write_bus(buffers: &[Vec<f32>], output: &mut clap_audio_buffer, start: usize, n: usize) {
    if output.data32.is_null() {
        return;
    }
    for channel in 0..output.channel_count as usize {
        let dst = unsafe { *output.data32.add(channel) };
        if dst.is_null() {
            continue;
        }
        let out = unsafe { std::slice::from_raw_parts_mut(dst.add(start), n) };
        match buffers.get(channel) {
            Some(buffer) => out.copy_from_slice(&buffer[..n]),
            None => out.fill(0.0),
        }
    }
}

/// Silence on every output port from `first` on: the further outputs of a block that was
/// not rendered.
fn silence_aux_outputs(process: &clap_process, first: usize) {
    if process.audio_outputs.is_null() {
        return;
    }
    for port in first..process.audio_outputs_count as usize {
        let buffer = unsafe { &mut *process.audio_outputs.add(port) };
        write_bus(&[], buffer, 0, process.frames_count as usize);
    }
}

fn process_span(instance: &mut Instance, input: &clap_audio_buffer, sidechain: Option<&clap_audio_buffer>, output: &mut clap_audio_buffer, start: usize, end: usize) {
    let n = end.saturating_sub(start);
    if n == 0 || instance.buffers.is_empty() || instance.buffers[0].len() < n {
        return;
    }
    if instance.bus_list.is_none() && output.data32.is_null() {
        return process_span_f64(instance, input, sidechain, output, start, n);
    }
    copy_bus(&mut instance.buffers, input, start, n);
    if let Some(list) = instance.bus_list {
        // Every input is in scratch before an output is written: the host may share buffers.
        let ports = instance.aux_ports;
        let mut first = 0;
        for (bus, info) in list.inputs().iter().enumerate() {
            let end = (first + info.channels()).min(instance.sidechain.len());
            let scratch = &mut instance.sidechain[first.min(end)..end];
            match ports.input(bus) {
                Some(port) => copy_bus(scratch, port, start, n),
                None => scratch.iter_mut().for_each(|channel| channel[..n].fill(0.0)),
            }
            first = end;
        }
        let Instance { inner, buffers, sidechain, aux_out, midi_out, long_out, .. } = instance;
        AuxIo::run(inner.as_mut(), list, &mut ChannelsMut::new(buffers), sidechain, aux_out, n);
        collect_midi(inner.as_mut(), midi_out, long_out, start, n);
        write_bus(buffers, output, start, n);
        let mut first = 0;
        for (bus, info) in list.outputs().iter().enumerate() {
            let end = (first + info.channels()).min(aux_out.len());
            if let Some(port) = ports.output(bus) {
                write_bus(&aux_out[first.min(end)..end], port, start, n);
                port.constant_mask = 0;
            }
            first = end;
        }
        return;
    }
    if let Some(side) = sidechain {
        if !instance.sidechain.is_empty() && instance.sidechain[0].len() >= n {
            copy_bus(&mut instance.sidechain, side, start, n);
        }
    } else {
        for channel in &mut instance.sidechain {
            channel[..n].fill(0.0);
        }
    }
    let Instance { inner, buffers, sidechain, midi_out, long_out, .. } = instance;
    let sidechain_arg = Channels::new(sidechain);
    let sidechain_arg = (!sidechain_arg.is_empty()).then_some(&*sidechain_arg);
    inner.process_buses(&mut ChannelsMut::new(buffers), sidechain_arg, n);
    collect_midi(inner.as_mut(), midi_out, long_out, start, n);
    let out_channels = (output.channel_count as usize).min(buffers.len());
    if output.data32.is_null() {
        return;
    }
    for (channel, buffer) in buffers.iter().enumerate().take(out_channels) {
        let dst = unsafe { *output.data32.add(channel) };
        if dst.is_null() {
            continue;
        }
        let out = unsafe { std::slice::from_raw_parts_mut(dst.add(start), n) };
        out.copy_from_slice(&buffer[..n]);
    }
}

/// A bus of a 64-bit block into the scratch: `data64`, or `data32` widened for a host that mixes
/// the two. Missing channels are silent; a sample that is not finite reads as 0.
fn copy_bus_f64(buffers: &mut [Vec<f64>], input: &clap_audio_buffer, start: usize, frames: usize) {
    let host_channels = input.channel_count as usize;
    for (channel, dst_buf) in buffers.iter_mut().enumerate() {
        let dst = &mut dst_buf[..frames];
        dst.fill(0.0);
        if channel >= host_channels {
            continue;
        }
        if !input.data64.is_null() {
            let src = unsafe { *input.data64.add(channel) };
            if !src.is_null() {
                let samples = unsafe { std::slice::from_raw_parts(src.add(start), frames) };
                for (out, sample) in dst.iter_mut().zip(samples) {
                    *out = if sample.is_finite() { *sample } else { 0.0 };
                }
            }
        } else if !input.data32.is_null() {
            let src = unsafe { *input.data32.add(channel) };
            if !src.is_null() {
                let samples = unsafe { std::slice::from_raw_parts(src.add(start), frames) };
                for (out, sample) in dst.iter_mut().zip(samples) {
                    *out = if sample.is_finite() { f64::from(*sample) } else { 0.0 };
                }
            }
        }
    }
}

/// [`process_span`] for a block whose output is `data64`: the samples go to
/// [`Plugin::process_buses_f64`] and back without passing through `f32`.
fn process_span_f64(instance: &mut Instance, input: &clap_audio_buffer, sidechain: Option<&clap_audio_buffer>, output: &mut clap_audio_buffer, start: usize, n: usize) {
    if output.data64.is_null() || instance.buffers64.is_empty() || instance.buffers64[0].len() < n {
        return;
    }
    copy_bus_f64(&mut instance.buffers64, input, start, n);
    match sidechain {
        Some(side) => copy_bus_f64(&mut instance.sidechain64, side, start, n),
        None => instance.sidechain64.iter_mut().for_each(|channel| channel[..n].fill(0.0)),
    }
    let Instance { inner, buffers64, sidechain64, midi_out, long_out, .. } = instance;
    let mut main: [&mut [f64]; MAX_AUDIO_CHANNELS] = std::array::from_fn(|_| Default::default());
    let channels = buffers64.len().min(MAX_AUDIO_CHANNELS);
    for (slot, buffer) in main.iter_mut().zip(buffers64.iter_mut()) {
        *slot = &mut buffer[..n];
    }
    let mut side: [&[f64]; MAX_AUDIO_CHANNELS] = [&[]; MAX_AUDIO_CHANNELS];
    let side_len = sidechain64.len().min(MAX_AUDIO_CHANNELS);
    for (slot, buffer) in side.iter_mut().zip(sidechain64.iter()) {
        *slot = &buffer[..n];
    }
    inner.process_buses_f64(&mut main[..channels], (side_len > 0).then_some(&side[..side_len]), n);
    collect_midi(inner.as_mut(), midi_out, long_out, start, n);
    for (channel, buffer) in buffers64.iter().enumerate().take(output.channel_count as usize) {
        let dst = unsafe { *output.data64.add(channel) };
        if !dst.is_null() {
            unsafe { std::slice::from_raw_parts_mut(dst.add(start), n) }.copy_from_slice(&buffer[..n]);
        }
    }
}

fn render_block(instance: &mut Instance, input: &clap_audio_buffer, sidechain: Option<&clap_audio_buffer>, output: &mut clap_audio_buffer, frames: usize) {
    let max_block = instance.max_block.max(1);
    let count = instance.sched_count;
    let mut done = 0;
    let mut event = 0;
    instance.midi_out.clear();
    instance.long_out.clear();
    while done < frames {
        let chunk_end = (done + max_block).min(frames);
        pull_params(instance);
        sync_bypass(&instance.plane, instance.inner.as_mut());
        let mut cursor = done;
        while event < count {
            let raw = instance.sched[event].time as usize;
            if raw > chunk_end {
                break;
            }
            let at = raw.clamp(done, chunk_end);
            if at > cursor {
                process_span(instance, input, sidechain, output, cursor, at);
                cursor = at;
            }
            let group_time = instance.sched[event].time;
            let group_start = event;
            while event < count && instance.sched[event].time == group_time {
                event += 1;
            }
            apply_group(instance, group_start, event);
        }
        if cursor < chunk_end {
            process_span(instance, input, sidechain, output, cursor, chunk_end);
        }
        done = chunk_end;
    }
    apply_overflow_params(instance);
    let meters = instance.inner.meters();
    instance.meters.publish(meters);
    instance.levels.push(meters);
    instance.bus_meters.publish(instance.inner.bus_meters());
    watch_latency(instance);
    watch_tail(instance);
}

unsafe extern "C" fn plugin_init(plugin: *const clap_plugin) -> bool {
    guarded(std::ptr::null(), false, || {
        let Some(instance) = instance(plugin) else { return false };
        instance.host_params = host_call(instance.host, EXT_PARAMS) as *const clap_host_params;
        // The host knows its track by now; a plugin that asks early starts with the right name.
        track_info_changed(plugin);
        true
    })
}

unsafe extern "C" fn plugin_destroy(plugin: *const clap_plugin) {
    guarded(std::ptr::null(), (), || {
        if plugin.is_null() {
            return;
        }
        let data = unsafe { (*plugin).plugin_data };
        if !data.is_null() {
            #[cfg_attr(not(any(feature = "editor", target_os = "macos")), allow(unused_mut))]
            let mut instance = unsafe { Box::from_raw(data as *mut Instance) };
            // The view goes before the engine whose state it shows.
            #[cfg(all(feature = "editor", any(target_os = "macos", target_os = "linux", windows)))]
            {
                instance.gui = None;
            }
            #[cfg(target_os = "macos")]
            if let (Some(lib), false) = (ara::loaded(), instance.ara.ext.is_null()) {
                unsafe { (lib.ext_delete)(instance.ara.ext) };
                instance.ara.ext = std::ptr::null_mut();
            }
            // The plugin's workers may still hold its session data and its notifier: from now on
            // neither reaches the host.
            instance.waker.close();
            drop(instance);
        }
    })
}

unsafe extern "C" fn plugin_activate(plugin: *const clap_plugin, sample_rate: f64, _min_frames: u32, max_frames: u32) -> bool {
    guarded(plugin, false, || {
        let Some(instance) = instance(plugin) else { return false };
        if !sample_rate_supported(sample_rate) {
            return false;
        }
        let rate = sample_rate as f32;
        if !instance.inner.accepts_sample_rate(rate) {
            return false;
        }
        let max_block = max_frames.max(1) as usize;
        let layout = selected_layout(instance);
        let main = layout.main_channels().clamp(1, MAX_AUDIO_CHANNELS);
        let side = layout.sidechain_channels().min(MAX_AUDIO_CHANNELS);
        // The answer to our own request after a block saw the latency move: the plugin runs with the
        // new latency already and only the host has to read it. Preparing it again would clear its
        // delay lines, and take long enough (180 ms in one plugin) for a host whose audio goes on
        // meanwhile to play the input past it.
        let answered = instance.restart_requested.load(Ordering::Acquire) && instance.latency_moved.load(Ordering::Acquire);
        let configuration = Some((rate, max_block, layout));
        let prepares = !answered || instance.prepared != configuration || instance.poisoned.load(Ordering::Acquire);
        if prepares {
            instance.sample_rate = rate;
            instance.max_block = max_block;
            instance.buffers = vec![vec![0.0; max_block]; main];
            instance.sidechain = vec![vec![0.0; max_block]; side];
            if instance.wide {
                instance.buffers64 = vec![vec![0.0; max_block]; main];
                instance.sidechain64 = vec![vec![0.0; max_block]; side];
            }
            if let Some(list) = instance.bus_list {
                (instance.sidechain, instance.aux_out) = list.scratch(max_block);
            }
            // Stays `None` when `prepare_layout` panics.
            instance.prepared = None;
            instance.notifier.quiet(|| {
                // The values first, as in the other shells: the plugin prepares for them.
                instance.cursor.pull(&instance.plane, instance.inner.as_mut());
                instance.inner.prepare_layout(rate, max_block, layout);
            });
            instance.prepared = configuration;
            instance.cursor.invalidate();
            instance.reset_pending.store(false, Ordering::Release);
        }
        instance.cursor.pull(&instance.plane, instance.inner.as_mut());
        sync_bypass(&instance.plane, instance.inner.as_mut());
        // `latency.changed` is allowed here only; it reports whatever moved, whether
        // a block saw it or the plugin said so.
        instance.notifier.take_some(HostNotifier::LATENCY);
        notify_latency(instance);
        #[cfg(target_os = "macos")]
        ara_activate(instance, f64::from(rate), main, max_block);
        instance.latency_moved.store(false, Ordering::Release);
        instance.restart_requested.store(false, Ordering::Release);
        instance.poisoned.store(false, Ordering::Release);
        instance.fresh.store(prepares, Ordering::Release);
        instance.activated = true;
        unsafe { main_thread_changes(instance as *mut Instance) };
        true
    })
}

unsafe extern "C" fn plugin_deactivate(plugin: *const clap_plugin) {
    guarded(std::ptr::null(), (), || {
        if let Some(instance) = instance(plugin) {
            instance.activated = false;
            instance.fresh.store(false, Ordering::Release);
            unsafe { main_thread_changes(instance as *mut Instance) };
        }
    })
}

unsafe extern "C" fn plugin_start(_plugin: *const clap_plugin) -> bool {
    true
}

unsafe extern "C" fn plugin_stop(_plugin: *const clap_plugin) {}

unsafe extern "C" fn plugin_reset(plugin: *const clap_plugin) {
    // `[audio-thread & active]`: the plugin's own code runs, so it runs flushed like `process`.
    let _flush = DenormalGuard::new_if(flushes(plugin));
    guarded(plugin, (), || {
        let Some(raw) = (unsafe { state_target(plugin) }) else { return };
        // A state call may be inside the plugin on the main thread.
        match unsafe { &*std::ptr::addr_of!((*raw).gate) }.enter_audio() {
            Some(_held) => unsafe { &mut *std::ptr::addr_of_mut!((*raw).inner) }.reset(),
            None => unsafe { &*std::ptr::addr_of!((*raw).reset_pending) }.store(true, Ordering::Release),
        }
    })
}

/// [`Plugin::flush_denormals`] of the instance behind `plugin`, read through a field pointer
/// (no `&mut Instance`). False for a null plugin or instance: then nothing is called anyway.
fn flushes(plugin: *const clap_plugin) -> bool {
    if plugin.is_null() {
        return false;
    }
    let data = unsafe { (*plugin).plugin_data } as *mut Instance;
    !data.is_null() && unsafe { *std::ptr::addr_of!((*data).flush_denormals) }
}

/// How long a state call waits for a block in flight before it gives up.
pub(crate) const STATE_WAIT: Duration = Duration::from_millis(250);

/// Brackets a write of several plane slots so `pull_params` never applies half of it.
fn plane_write<R>(epoch: &AtomicU32, write: impl FnOnce() -> R) -> R {
    epoch.fetch_add(1, Ordering::Relaxed);
    fence(Ordering::Release);
    let result = write();
    epoch.fetch_add(1, Ordering::Release);
    result
}

/// Applies the plane to the plugin from a consistent copy. While a state load is
/// writing the plane, the pull is skipped and the plugin keeps its values for this
/// chunk; the cursor applies the loaded set whole at the next one.
fn pull_params(instance: &mut Instance) {
    let before = instance.plane_epoch.load(Ordering::Acquire);
    if before & 1 == 1 {
        return;
    }
    // Read before the copy: a store during it moves the revision past this one.
    let revision = instance.plane.revision();
    if instance.cursor.pulled(revision) {
        return;
    }
    for index in 0..instance.plane.len() {
        instance.snapshot.store(index, instance.plane.load(index).unwrap_or(0.0));
    }
    fence(Ordering::Acquire);
    if instance.plane_epoch.load(Ordering::Relaxed) != before {
        return;
    }
    instance.cursor.pull(&instance.snapshot, instance.inner.as_mut());
    instance.cursor.mark_pulled(revision);
}

/// Applies the parameters whose events overflowed `sched`: after the queued events (the
/// last write in the block wins), to the plane and, through the cursor, to the plugin.
fn apply_overflow_params(instance: &mut Instance) {
    if instance.overflow_touched.is_empty() {
        return;
    }
    let epoch = instance.overflow_epoch;
    for &param in &instance.overflow_touched {
        let index = param as usize;
        if let Some(slot) = instance.overflow.get(index) {
            if slot.epoch == epoch {
                instance.plane.store(index, slot.value);
            }
        }
    }
    let before = instance.plane_epoch.load(Ordering::Acquire);
    if before & 1 == 0 {
        for &param in &instance.overflow_touched {
            let index = param as usize;
            instance.snapshot.store(index, instance.plane.load(index).unwrap_or(0.0));
        }
        fence(Ordering::Acquire);
        if instance.plane_epoch.load(Ordering::Relaxed) == before {
            for &param in &instance.overflow_touched {
                let index = param as usize;
                instance.cursor.pull_index(&instance.snapshot, index, instance.inner.as_mut());
            }
        }
    }
    instance.overflow_touched.clear();
    sync_bypass(&instance.plane, instance.inner.as_mut());
}

/// The block a state call made the audio thread skip: parameter events still reach
/// the plane, notes and the other events wait for the start of the next block, the
/// input passes through (silence where it has no channel), and nothing touches the
/// plugin object.
unsafe fn skipped_block(raw: *mut Instance, process: &clap_process) -> i32 {
    let mut events = unsafe { events_of(raw, false) };
    collect_into(&mut events, process.in_events);
    let mut kept = 0;
    for index in 0..*events.sched_count {
        let mut event = events.sched[index];
        if event.kind == KIND_PARAM {
            events.plane.store(event.param as usize, event.value);
            continue;
        }
        event.time = 0;
        events.sched[kept] = event;
        kept += 1;
    }
    // Overflowed and evicted parameter values come last: the block's last write wins.
    let epoch = *events.overflow_epoch;
    for &param in events.overflow_touched.iter() {
        let index = param as usize;
        if let Some(slot) = events.overflow.get(index) {
            if slot.epoch == epoch {
                events.plane.store(index, slot.value);
            }
        }
    }
    events.overflow_touched.clear();
    *events.carried = kept;
    if process.frames_count == 0 || process.audio_outputs_count == 0 || process.audio_outputs.is_null() {
        return PROCESS_CONTINUE;
    }
    // With a bus list, port 0 is a further bus when the layout has no main one: nothing
    // passes through from or to it.
    let (main_in, main_out) = unsafe { main_ports_of(raw) };
    if !main_out {
        return PROCESS_CONTINUE;
    }
    let output = unsafe { &*process.audio_outputs };
    let frames = process.frames_count as usize;
    let input = if !main_in || process.audio_inputs_count == 0 || process.audio_inputs.is_null() {
        None
    } else {
        Some(unsafe { &*process.audio_inputs })
    };
    if output.data32.is_null() {
        // As a block that runs: refused, with nothing written, unless the plugin opted in
        // (both fields are set once, at creation and at the ARA binding, never by a state call).
        let wide = unsafe { *std::ptr::addr_of!((*raw).wide) && (*std::ptr::addr_of!((*raw).ara.ext)).is_null() };
        if output.data64.is_null() || !wide {
            return PROCESS_ERROR;
        }
        // A 64-bit block: the same dry copy on doubles; an input in `data32` only is widened.
        for channel in 0..output.channel_count as usize {
            let dst = unsafe { *output.data64.add(channel) };
            if dst.is_null() {
                continue;
            }
            let (src, narrow) = match input {
                Some(input) if channel < input.channel_count as usize && !input.data64.is_null() => (unsafe { *input.data64.add(channel) }, std::ptr::null_mut()),
                Some(input) if channel < input.channel_count as usize && !input.data32.is_null() => (std::ptr::null_mut(), unsafe { *input.data32.add(channel) }),
                _ => (std::ptr::null_mut(), std::ptr::null_mut()),
            };
            if !narrow.is_null() {
                for i in 0..frames {
                    unsafe { *dst.add(i) = f64::from(*narrow.add(i)) };
                }
            } else if src.is_null() {
                unsafe { std::ptr::write_bytes(dst, 0, frames) };
            } else if src != dst {
                unsafe { std::ptr::copy(src, dst, frames) };
            }
        }
        return PROCESS_CONTINUE;
    }
    for channel in 0..output.channel_count as usize {
        let dst = unsafe { *output.data32.add(channel) };
        if dst.is_null() {
            continue;
        }
        let src = match input {
            Some(input) if channel < input.channel_count as usize && !input.data32.is_null() => unsafe { *input.data32.add(channel) },
            _ => std::ptr::null_mut(),
        };
        if src.is_null() {
            unsafe { std::ptr::write_bytes(dst, 0, frames) };
        } else if src != dst {
            unsafe { std::ptr::copy(src, dst, frames) };
        }
    }
    PROCESS_CONTINUE
}

/// Whether port 0 is the main port, per side. Without a bus list it always is.
///
/// # Safety
/// `raw` is the live instance. Reads no field a state call writes.
unsafe fn main_ports_of(raw: *const Instance) -> (bool, bool) {
    match unsafe { *std::ptr::addr_of!((*raw).bus_list) } {
        Some(_) => unsafe { *std::ptr::addr_of!((*raw).main_ports) },
        None => (true, true),
    }
}

unsafe extern "C" fn plugin_process(plugin: *const clap_plugin, process: *const clap_process) -> i32 {
    if plugin.is_null() || process.is_null() {
        return PROCESS_ERROR;
    }
    let raw = unsafe { (*plugin).plugin_data } as *mut Instance;
    if raw.is_null() {
        return PROCESS_ERROR;
    }
    // A poisoned instance never calls into the plugin again until it is activated anew.
    if is_poisoned(plugin) {
        silence_outputs(unsafe { &*process });
        return PROCESS_ERROR;
    }
    // Only the gate is touched before the block owns the instance: a state call may
    // be inside the plugin object, and it never touches the rest.
    let gate = unsafe { &*std::ptr::addr_of!((*raw).gate) };
    let Some(_held) = gate.enter_block() else {
        let result = unsafe { skipped_block(raw, &*process) };
        silence_aux_outputs(unsafe { &*process }, usize::from(unsafe { main_ports_of(raw) }.1));
        return result;
    };
    // Flush-to-zero for the plugin, the host's mode back when this drops: after the block,
    // and after a panic, which `guarded` catches inside.
    let flush = DenormalGuard::new_if(unsafe { *std::ptr::addr_of!((*raw).flush_denormals) });
    let result = guarded(plugin, PROCESS_ERROR, || process_block(unsafe { &mut *raw }, process));
    drop(flush);
    if result == PROCESS_ERROR && is_poisoned(plugin) {
        silence_outputs(unsafe { &*process });
    }
    result
}

fn process_block(instance: &mut Instance, process: *const clap_process) -> i32 {
    let process = unsafe { &*process };
    instance.fresh.store(false, Ordering::Release);
    if instance.reset_pending.swap(false, Ordering::AcqRel) {
        instance.inner.reset();
    }
    collect_events(instance, process.in_events);
    report_gestures(instance, process.out_events);
    apply_transport(instance, process.transport, process.steady_time);
    if process.frames_count == 0 || process.audio_outputs_count == 0 {
        if instance.sched_count > 0 {
            let count = instance.sched_count;
            apply_group(instance, 0, count);
        }
        apply_overflow_params(instance);
        drain_note_ends(instance, process.out_events, 0);
        watch_latency(instance);
        watch_tail(instance);
        return PROCESS_CONTINUE;
    }
    if process.audio_outputs.is_null() {
        return PROCESS_ERROR;
    }
    let layout = selected_layout(instance);
    // A layout without a main output: every host port is a further output of the list.
    let main_out = usize::from(instance.bus_list.is_none() || layout.output != SpeakerLayout::Absent);
    let mut no_main = clap_audio_buffer { data32: std::ptr::null_mut(), data64: std::ptr::null_mut(), channel_count: 0, latency: 0, constant_mask: 0 };
    let output = if main_out == 1 { unsafe { &mut *process.audio_outputs } } else { &mut no_main };
    if main_out == 1 && output.data32.is_null() && !takes_data64(instance, output) {
        return PROCESS_ERROR;
    }
    let frames = process.frames_count as usize;
    let (input, sidechain) = if process.audio_inputs_count == 0 || process.audio_inputs.is_null() {
        (None, None)
    } else {
        let input = unsafe { &*process.audio_inputs };
        let side = if process.audio_inputs_count > 1 && layout.sidechain_channels() > 0 {
            Some(unsafe { &*process.audio_inputs.add(1) })
        } else {
            None
        };
        (Some(input), side)
    };
    if instance.buffers.is_empty() {
        return PROCESS_ERROR;
    }
    // A 32-bit block cannot read a sidechain the host gave in `data64` only.
    if sidechain.is_some_and(|side| !output.data32.is_null() && side.data32.is_null() && !side.data64.is_null()) {
        return PROCESS_ERROR;
    }
    // ARA playback renderer: the input is the host's regions at the song position.
    #[cfg(target_os = "macos")]
    let ara_input;
    #[cfg(target_os = "macos")]
    let input = match ara_render(instance, process, frames) {
        AraBlock::Host => input,
        AraBlock::Through => {
            ara_pass_through(instance, output, frames);
            silence_aux_outputs(process, main_out);
            drain_note_ends(instance, process.out_events, process.frames_count.saturating_sub(1));
            return PROCESS_CONTINUE;
        }
        AraBlock::Process => {
            ara_input = clap_audio_buffer {
                data32: instance.ara.ptrs.as_ptr() as *mut *mut f32,
                data64: std::ptr::null_mut(),
                channel_count: instance.ara.ptrs.len() as u32,
                latency: 0,
                constant_mask: 0,
            };
            Some(&ara_input)
        }
    };
    if instance.bus_list.is_some() {
        let main_in = usize::from(layout.input != SpeakerLayout::Absent);
        let host_in = if process.audio_inputs.is_null() { 0 } else { process.audio_inputs_count as usize };
        instance.aux_ports = AuxPorts {
            inputs: if host_in > main_in { unsafe { process.audio_inputs.add(main_in) } } else { std::ptr::null() },
            input_count: host_in.saturating_sub(main_in),
            outputs: unsafe { process.audio_outputs.add(main_out) },
            output_count: (process.audio_outputs_count as usize).saturating_sub(main_out),
        };
    }
    // An instrument's first input port is its first further input, not a main input.
    let input = input.filter(|_| layout.input != SpeakerLayout::Absent || instance.bus_list.is_none());
    if let Some(input) = input {
        // A 64-bit block (output `data64` only) reads either width of an input.
        if input.data32.is_null() && layout.input_channels() > 0 && (instance.bus_list.is_some() || !output.data32.is_null() || input.data64.is_null()) {
            return PROCESS_ERROR;
        }
        render_block(instance, input, sidechain, output, frames);
    } else {
        let silent = clap_audio_buffer { data32: std::ptr::null_mut(), data64: std::ptr::null_mut(), channel_count: 0, latency: 0, constant_mask: 0 };
        render_block(instance, &silent, None, output, frames);
    }
    if !process.out_events.is_null() {
        drain_midi(instance, process.out_events);
    }
    drain_note_ends(instance, process.out_events, process.frames_count.saturating_sub(1));
    PROCESS_CONTINUE
}

fn selected_layout(instance: &Instance) -> IoConfig {
    instance.inner.supported_layouts().get(instance.layout_index as usize).copied().unwrap_or(IoConfig::STEREO)
}

fn port_type_ptr(layout: SpeakerLayout) -> *const c_char {
    let bytes: &'static [u8] = match layout.kind() {
        PortKind::Mono => PORT_MONO,
        PortKind::Stereo => PORT_STEREO,
        PortKind::Surround => PORT_SURROUND,
        PortKind::Ambisonic => PORT_AMBISONIC,
        _ => return std::ptr::null(),
    };
    bytes.as_ptr() as *const c_char
}

/// The 64-bit flags of every audio port: set for a plugin with [`Plugin::supports_f64`], all
/// ports at one sample size. Not in a bundle that carries the ARA library, whose renderer is
/// `f32`.
fn wide_port_flags(instance: &Instance) -> u32 {
    #[cfg(target_os = "macos")]
    if ara::loaded().is_some() {
        return 0;
    }
    if instance.wide { AUDIO_PORT_SUPPORTS_64BITS | AUDIO_PORT_REQUIRES_COMMON_SAMPLE_SIZE } else { 0 }
}

/// Whether a block whose output has only `data64` can run: the plugin opted in, `activate`
/// made the scratch, and the instance is not bound to ARA.
fn takes_data64(instance: &Instance, output: &clap_audio_buffer) -> bool {
    !output.data64.is_null() && !instance.buffers64.is_empty() && instance.ara.ext.is_null()
}

/// `paired`: the main port on the other side exists, so the main ports are an in-place
/// pair. An instrument (no audio input) has no pair for its output.
fn write_audio_port(info: &mut clap_audio_port_info, id: u32, name: &str, layout: SpeakerLayout, main: bool, paired: bool) {
    info.id = id;
    copy_cstr(&mut info.name, name);
    info.flags = if main { AUDIO_PORT_IS_MAIN } else { 0 };
    info.channel_count = layout.channels().unwrap_or(0) as u32;
    info.port_type = port_type_ptr(layout);
    info.in_place_pair = if main && paired { id } else { CLAP_INVALID_ID };
}

/// Whether the main port opposite a main port on `is_input`'s side exists.
fn main_pair_exists(layout: IoConfig, is_input: bool) -> bool {
    if is_input {
        layout.output != SpeakerLayout::Absent
    } else {
        layout.input != SpeakerLayout::Absent
    }
}

/// Ports on one side: the main one if the layout has it, then the further buses (the bus
/// list's, else the layout's sidechain).
fn port_count(layout: IoConfig, list: Option<&'static BusList>, is_input: bool) -> u32 {
    let main = if is_input { layout.input } else { layout.output };
    let further = match list {
        Some(list) => (if is_input { list.inputs() } else { list.outputs() }).len() as u32,
        None => u32::from(is_input && layout.sidechain_channels() > 0),
    };
    u32::from(main != SpeakerLayout::Absent) + further
}

fn layout_port(layout: IoConfig, list: Option<&'static BusList>, is_input: bool, index: u32) -> Option<(u32, &'static str, SpeakerLayout, bool)> {
    if let Some(list) = list {
        let main = if is_input { layout.input } else { layout.output };
        let has_main = main != SpeakerLayout::Absent;
        if has_main && index == 0 {
            return Some((0, if is_input { "Audio In" } else { "Audio Out" }, main, true));
        }
        // Ids are stable whether or not there is a main port: further bus `n` is port id `n + 1`.
        let bus = index.checked_sub(u32::from(has_main))?;
        let info = (if is_input { list.inputs() } else { list.outputs() }).get(bus as usize)?;
        return Some((bus + 1, info.name, info.layout, false));
    }
    if is_input {
        if layout.input != SpeakerLayout::Absent && index == 0 {
            return Some((0, "Audio In", layout.input, true));
        }
        let side_index = if layout.input == SpeakerLayout::Absent { 0 } else { 1 };
        if index == side_index {
            if let Some(side) = layout.sidechain {
                if side.channels().unwrap_or(0) > 0 {
                    return Some((1, "Sidechain", side, false));
                }
            }
        }
        None
    } else if index == 0 && layout.output != SpeakerLayout::Absent {
        Some((0, "Audio Out", layout.output, true))
    } else {
        None
    }
}

unsafe extern "C" fn audio_ports_count(plugin: *const clap_plugin, is_input: bool) -> u32 {
    guarded(std::ptr::null(), 0, || {
        let Some(instance) = instance(plugin) else { return 0 };
        port_count(selected_layout(instance), instance.bus_list, is_input)
    })
}

unsafe extern "C" fn audio_ports_get(plugin: *const clap_plugin, index: u32, is_input: bool, info: *mut clap_audio_port_info) -> bool {
    guarded(std::ptr::null(), false, || {
        let Some(instance) = instance(plugin) else { return false };
        if info.is_null() {
            return false;
        }
        let selected = selected_layout(instance);
        let Some((id, name, layout, main)) = layout_port(selected, instance.bus_list, is_input, index) else {
            return false;
        };
        unsafe {
            std::ptr::write_bytes(info, 0, 1);
            write_audio_port(&mut *info, id, name, layout, main, main_pair_exists(selected, is_input));
            (*info).flags |= wide_port_flags(instance);
        }
        true
    })
}

static AUDIO_PORTS: clap_plugin_audio_ports = clap_plugin_audio_ports { count: Some(audio_ports_count), get: Some(audio_ports_get) };

unsafe extern "C" fn note_ports_count(plugin: *const clap_plugin, is_input: bool) -> u32 {
    guarded(std::ptr::null(), 0, || {
        let Some(instance) = instance(plugin) else { return 0 };
        let ports = instance.inner.note_ports();
        u32::from(if is_input { ports.input } else { ports.output })
    })
}

unsafe extern "C" fn note_ports_get(plugin: *const clap_plugin, index: u32, is_input: bool, info: *mut clap_note_port_info) -> bool {
    guarded(std::ptr::null(), false, || {
        if !is_input || index != 0 || info.is_null() {
            return false;
        }
        // A plugin that takes per-note expressions prefers CLAP note events
        // (they carry note ids); one that asked for MPE also takes MPE MIDI.
        let (expressive, mpe) = instance(plugin).map_or((false, false), |i| (!i.expressions.is_empty(), i.mpe.is_some()));
        unsafe {
            std::ptr::write_bytes(info, 0, 1);
            let info = &mut *info;
            info.id = 0;
            info.supported_dialects = NOTE_DIALECT_CLAP | NOTE_DIALECT_MIDI | if mpe { NOTE_DIALECT_MIDI_MPE } else { 0 };
            info.preferred_dialect = if expressive { NOTE_DIALECT_CLAP } else { NOTE_DIALECT_MIDI };
            copy_cstr(&mut info.name, "MIDI In");
        }
        true
    })
}

static NOTE_PORTS: clap_plugin_note_ports = clap_plugin_note_ports { count: Some(note_ports_count), get: Some(note_ports_get) };

unsafe extern "C" fn latency_get(plugin: *const clap_plugin) -> u32 {
    guarded(std::ptr::null(), 0, || {
        let Some(instance) = instance(plugin) else { return 0 };
        let now = instance.inner.latency().min(u32::MAX as usize) as u32;
        instance.read_latency.store(now, Ordering::Release);
        now
    })
}

static LATENCY: clap_plugin_latency = clap_plugin_latency { get: Some(latency_get) };

unsafe extern "C" fn params_count(plugin: *const clap_plugin) -> u32 {
    guarded(std::ptr::null(), 0, || instance(plugin).map(|instance| instance.inner.info().params.len() as u32).unwrap_or(0))
}

unsafe extern "C" fn params_get_info(plugin: *const clap_plugin, index: u32, info: *mut clap_param_info) -> bool {
    guarded(std::ptr::null(), false, || {
        let Some(instance) = instance(plugin) else { return false };
        let Some(param) = instance.inner.info().params.get(index as usize) else { return false };
        if info.is_null() {
            return false;
        }
        unsafe {
            std::ptr::write_bytes(info, 0, 1);
            let info = &mut *info;
            info.id = instance.ids.id(index as usize).unwrap_or(index);
            info.flags = clap_param_flags(param);
            copy_cstr(&mut info.name, param.name);
            // The group path is CLAP's module path ("Filter/Envelope"); empty is the top level.
            copy_cstr(&mut info.module, param.host_group());
            let (min, max, default) = param.host_range(HostSpace::CLAP);
            info.min_value = min as f64;
            info.max_value = max as f64;
            info.default_value = default as f64;
        }
        true
    })
}

unsafe extern "C" fn params_get_value(plugin: *const clap_plugin, param_id: u32, out_value: *mut f64) -> bool {
    guarded(std::ptr::null(), false, || {
        let Some(instance) = instance(plugin) else { return false };
        let Some(index) = instance.ids.index(param_id) else { return false };
        let Some(value) = instance.plane.load(index) else { return false };
        if out_value.is_null() {
            return false;
        }
        let value = instance.inner.info().params.get(index).map_or(value, |p| p.to_host(HostSpace::CLAP, value));
        unsafe { *out_value = value as f64 };
        true
    })
}

unsafe extern "C" fn params_value_to_text(plugin: *const clap_plugin, param_id: u32, value: f64, out_buffer: *mut c_char, capacity: u32) -> bool {
    guarded(std::ptr::null(), false, || {
        let Some(instance) = instance(plugin) else { return false };
        let Some(param) = instance.ids.index(param_id).and_then(|index| instance.inner.info().params.get(index)) else { return false };
        if out_buffer.is_null() || capacity == 0 {
            return false;
        }
        let text = param.format(param.from_host(HostSpace::CLAP, value as f32));
        let dst = unsafe { std::slice::from_raw_parts_mut(out_buffer, capacity as usize) };
        copy_cstr(dst, &text);
        true
    })
}

unsafe extern "C" fn params_text_to_value(plugin: *const clap_plugin, param_id: u32, text: *const c_char, out_value: *mut f64) -> bool {
    guarded(std::ptr::null(), false, || {
        if text.is_null() || out_value.is_null() {
            return false;
        }
        let Some(instance) = instance(plugin) else { return false };
        let Some(param) = instance.ids.index(param_id).and_then(|index| instance.inner.info().params.get(index)) else { return false };
        let text = unsafe { CStr::from_ptr(text) }.to_string_lossy();
        let Some(value) = param.parse(&text) else { return false };
        unsafe { *out_value = param.to_host(HostSpace::CLAP, value) as f64 };
        true
    })
}

fn event_header(kind: u16, size: usize) -> clap_event_header {
    clap_event_header { size: size as u32, time: 0, space_id: 0, type_: kind, flags: 0 }
}

/// Hand the editor's gestures to the host: begin, value and end events in
/// the order the editor made them. The values are already in the plane.
fn report_gestures(instance: &Instance, out: *const clap_output_events) {
    if instance.gestures.is_empty() {
        return;
    }
    let push = if out.is_null() { None } else { unsafe { (*out).try_push } };
    let infos = instance.plane.infos();
    while let Some(gesture) = instance.gestures.pop() {
        let Some(push) = push else { continue };
        match gesture {
            Gesture::Begin(index) | Gesture::End(index) => {
                if index as usize >= infos.len() {
                    continue;
                }
                let Some(id) = instance.ids.id(index as usize) else { continue };
                let kind = if matches!(gesture, Gesture::Begin(_)) {
                    EVENT_PARAM_GESTURE_BEGIN
                } else {
                    EVENT_PARAM_GESTURE_END
                };
                let event = clap_event_param_gesture { header: event_header(kind, std::mem::size_of::<clap_event_param_gesture>()), param_id: id };
                unsafe { push(out, &event.header) };
            }
            Gesture::Perform(index, value) => {
                let Some(info) = infos.get(index as usize) else { continue };
                let Some(id) = instance.ids.id(index as usize) else { continue };
                let event = clap_event_param_value {
                    header: event_header(EVENT_PARAM_VALUE, std::mem::size_of::<clap_event_param_value>()),
                    param_id: id,
                    cookie: std::ptr::null_mut(),
                    note_id: -1,
                    port_index: -1,
                    channel: -1,
                    key: -1,
                    value: info.to_host(HostSpace::CLAP, info.clamp(value)) as f64,
                };
                unsafe { push(out, &event.header) };
            }
            _ => {}
        }
    }
}

unsafe extern "C" fn params_flush(plugin: *const clap_plugin, input: *const clap_input_events, output: *const clap_output_events) {
    // On the audio thread while active, and `set_param` runs here as it does inside
    // `process`: flushed alike, so a coefficient computed here matches one computed there.
    let _flush = DenormalGuard::new_if(flushes(plugin));
    guarded(plugin, (), || {
        if !plugin.is_null() && is_poisoned(plugin) {
            return;
        }
        let Some(raw) = (unsafe { state_target(plugin) }) else { return };
        // While active this is the audio thread, and a state call may be inside the plugin on the
        // main thread: the values then go to the plane, as in a skipped block.
        let Some(_held) = unsafe { &*std::ptr::addr_of!((*raw).gate) }.enter_audio() else {
            let events_only = clap_process {
                steady_time: 0,
                frames_count: 0,
                transport: std::ptr::null(),
                audio_inputs: std::ptr::null(),
                audio_outputs: std::ptr::null_mut(),
                audio_inputs_count: 0,
                audio_outputs_count: 0,
                in_events: input,
                out_events: output,
            };
            unsafe { skipped_block(raw, &events_only) };
            return;
        };
        if let Some(instance) = instance(plugin) {
            collect_events(instance, input);
            report_gestures(instance, output);
            if instance.sched_count > 0 {
                let count = instance.sched_count;
                apply_group(instance, 0, count);
            }
            apply_overflow_params(instance);
            watch_latency(instance);
        }
    })
}

static PARAMS: clap_plugin_params = clap_plugin_params {
    count: Some(params_count),
    get_info: Some(params_get_info),
    get_value: Some(params_get_value),
    value_to_text: Some(params_value_to_text),
    text_to_value: Some(params_text_to_value),
    flush: Some(params_flush),
};

/// State calls reach the instance through field pointers and never form a
/// `&mut Instance`, which would alias the audio thread's. `gate` decides who may use
/// `inner` and `cursor`.
/// The instance's state lock, waited for at most [`STATE_WAIT`] like the gate: a state call that
/// comes while another of the same instance runs on this thread (a plugin's `set_offline` that
/// makes the host save) gives up instead of waiting for itself.
fn serial_state(lock: &Mutex<()>) -> Option<std::sync::MutexGuard<'_, ()>> {
    let start = std::time::Instant::now();
    loop {
        match lock.try_lock() {
            Ok(serial) => return Some(serial),
            Err(std::sync::TryLockError::Poisoned(serial)) => return Some(serial.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) if start.elapsed() >= STATE_WAIT => return None,
            Err(std::sync::TryLockError::WouldBlock) => std::thread::sleep(std::time::Duration::from_micros(100)),
        }
    }
}

unsafe fn state_target(plugin: *const clap_plugin) -> Option<*mut Instance> {
    if plugin.is_null() {
        return None;
    }
    let raw = unsafe { (*plugin).plugin_data } as *mut Instance;
    (!raw.is_null()).then_some(raw)
}

unsafe extern "C" fn state_save(plugin: *const clap_plugin, stream: *const clap_ostream) -> bool {
    guarded(std::ptr::null(), false, || {
        let Some(raw) = (unsafe { state_target(plugin) }) else { return false };
        if stream.is_null() {
            return false;
        }
        let stream = unsafe { &*stream };
        let Some(write) = stream.write else { return false };
        let (plane, info, has_chunk) = unsafe { (&*std::ptr::addr_of!((*raw).plane), (*raw).info, (*raw).has_chunk) };
        let Some(_serial) = serial_state(unsafe { &*std::ptr::addr_of!((*raw).state_lock) }) else { return false };
        let chunk = if has_chunk {
            // The plugin owns state beyond its parameters: take it between blocks.
            let gate = unsafe { &*std::ptr::addr_of!((*raw).gate) };
            let Some(_held) = gate.enter_state(STATE_WAIT) else { return false };
            // A value the host set outside a processed block (flush, skipped block) is in the
            // plane only: hand it to the plugin first, or the chunk misses it.
            pull_params(unsafe { &mut *raw });
            unsafe { &mut *std::ptr::addr_of_mut!((*raw).inner) }.save_state().unwrap_or_default()
        } else {
            // A parameters-only plugin's chunk field holds its session data, if it has any; every
            // build of such a plugin skips the field on load.
            unsafe { &*std::ptr::addr_of!((*raw).session_data) }.record()
        };
        // With a chunk (or session data), the session the shells write: the parameters, then
        // the chunk. Without, the bare snapshot CLAP always wrote, which older builds read.
        let values: Vec<f32> = (0..plane.len()).map(|index| plane.load(index).unwrap_or(0.0)).collect();
        let bytes = if chunk.is_empty() { encode_params(info, &values) } else { encode_session(info, &values, &chunk) };
        let mut offset = 0usize;
        while offset < bytes.len() {
            let remaining = &bytes[offset..];
            let wrote = unsafe { write(stream, remaining.as_ptr() as *const c_void, remaining.len() as u64) };
            if wrote <= 0 {
                return false;
            }
            offset = offset.saturating_add(wrote as usize);
        }
        true
    })
}

unsafe extern "C" fn state_load(plugin: *const clap_plugin, stream: *const clap_istream) -> bool {
    guarded(std::ptr::null(), false, || {
        let Some(raw) = (unsafe { state_target(plugin) }) else { return false };
        if stream.is_null() {
            return false;
        }
        let stream = unsafe { &*stream };
        let Some(read) = stream.read else { return false };
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = unsafe { read(stream, chunk.as_mut_ptr() as *mut c_void, chunk.len() as u64) };
            if n <= 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..n as usize]);
        }
        if bytes.is_empty() {
            return false;
        }
        let (plane, epoch, info, has_chunk, host) =
            unsafe { (&*std::ptr::addr_of!((*raw).plane), &*std::ptr::addr_of!((*raw).plane_epoch), (*raw).info, (*raw).has_chunk, (*raw).host) };
        let Some(_serial) = serial_state(unsafe { &*std::ptr::addr_of!((*raw).state_lock) }) else { return false };
        let gate = unsafe { &*std::ptr::addr_of!((*raw).gate) };
        let notifier = unsafe { &*std::ptr::addr_of!((*raw).notifier) };
        // Everything is checked before the plugin or the first slot is touched.
        let session = decode_session(info, &bytes);
        let mut own_state: &[u8] = &[];
        if let Some(session) = &session {
            let store = || {
                plane_write(epoch, || {
                    for (index, value) in session.values.iter().enumerate() {
                        plane.store(index, *value);
                    }
                })
            };
            // A chunk field that holds a session data record was written by an earlier build of this
            // plugin that had no chunk: not a chunk for this one (see `HostSession::load_bytes`).
            let record = decode_record(&session.chunk);
            if has_chunk && !session.chunk.is_empty() && record.is_none() {
                let Some(_held) = gate.enter_state(STATE_WAIT) else { return false };
                let inner = unsafe { &mut *std::ptr::addr_of_mut!((*raw).inner) };
                if !notifier.quiet(|| inner.load_state(&session.chunk)) {
                    return false;
                }
                store();
                // The chunk may have moved plugin parameters; push the plane again.
                unsafe { &mut *std::ptr::addr_of_mut!((*raw).cursor) }.invalidate();
                own_state = &session.chunk;
            } else {
                // Parameters alone go to the plane, and the engine pulls them before
                // the next block.
                store();
                let data = unsafe { &*std::ptr::addr_of!((*raw).session_data) };
                if !has_chunk {
                    // A record the plugin's session data wrote, or none (a session without data,
                    // or a damaged record): the data the SDK holds follows.
                    data.load(record.unwrap_or(&[]));
                } else if let Some(record) = record {
                    // The earlier build's data, for the plugin to take into its own state.
                    data.load(record);
                }
            }
        } else if has_chunk {
            // A session saved before CLAP wrote sessions: the plugin's chunk as it is.
            let Some(_held) = gate.enter_state(STATE_WAIT) else { return false };
            let inner = unsafe { &mut *std::ptr::addr_of_mut!((*raw).inner) };
            if !notifier.quiet(|| inner.load_state(&bytes)) {
                return false;
            }
            // The host reads parameters from the plane. That chunk changed the plugin
            // directly, so republish its values or the host would keep the old ones.
            plane_write(epoch, || plane.seed_from(inner.as_ref()));
            unsafe { &mut *std::ptr::addr_of_mut!((*raw).cursor) }.invalidate();
            own_state = &bytes;
        } else {
            return false;
        }
        unsafe { settle_before_first_block(plugin, raw, own_state) };
        notify_params_rescan(host);
        // `load_state` may have said its latency or parameter info changed.
        unsafe { main_thread_changes(raw) };
        true
    })
}

/// Hands the plugin what the plane holds now and prepares it on that, once more, as long as no block
/// has run since `activate`. For a host that loads the session only then: REAPER does, and reads the
/// latency for a render before any block, so what waits for the next block comes too late. It is
/// what `activate` does with a session that comes before it, and `HostSession::prepare_again` in the
/// other shells; `own_state` is the plugin's chunk just loaded, which it gets again afterwards,
/// because it may work its latency out only in a `load_state` that finds it prepared.
///
/// From the first block on this does nothing: a prepare would clear what the plugin plays, and the
/// next block brings the values.
///
/// # Safety
/// `raw` is `plugin`'s live instance. Main thread, with `state_lock` held.
unsafe fn settle_before_first_block(plugin: *const clap_plugin, raw: *mut Instance, own_state: &[u8]) {
    let fresh = unsafe { &*std::ptr::addr_of!((*raw).fresh) };
    if !fresh.load(Ordering::Acquire) {
        return;
    }
    let gate = unsafe { &*std::ptr::addr_of!((*raw).gate) };
    let Some(_held) = gate.enter_state(STATE_WAIT) else { return };
    // Again, now that no block can start: one may have run since.
    let Some((rate, max_block, layout)) = (unsafe { *std::ptr::addr_of!((*raw).prepared) }) else { return };
    if !fresh.load(Ordering::Acquire) || is_poisoned(plugin) {
        return;
    }
    let (plane, notifier) = unsafe { (&*std::ptr::addr_of!((*raw).plane), &*std::ptr::addr_of!((*raw).notifier)) };
    let (cursor, inner) = unsafe { (&mut *std::ptr::addr_of_mut!((*raw).cursor), &mut *std::ptr::addr_of_mut!((*raw).inner)) };
    // A panic poisons the instance, as in `activate`, before a block can get in.
    guarded(plugin, (), || {
        notifier.quiet(|| {
            if cursor.pull(plane, inner.as_mut()) == 0 && own_state.is_empty() {
                return;
            }
            inner.prepare_layout(rate, max_block, layout);
            if !own_state.is_empty() {
                inner.load_state(own_state);
            }
            cursor.invalidate();
            cursor.pull(plane, inner.as_mut());
            sync_bypass(plane, inner.as_mut());
        })
    });
}

static STATE: clap_plugin_state = clap_plugin_state { save: Some(state_save), load: Some(state_load) };

/// The plain value for a CLAP host's value of parameter `index` ([`HostSpace::CLAP`]).
fn host_to_plain(info: &PluginInfo, index: usize, value: f64) -> f32 {
    host_to_plain_infos(info.params, index, value)
}

fn host_to_plain_infos(params: &[ParamInfo], index: usize, value: f64) -> f32 {
    params.get(index).map_or(value as f32, |p| p.from_host(HostSpace::CLAP, value as f32))
}

fn clap_param_flags(param: &ParamInfo) -> u32 {
    // A parameter shown normalized is continuous travel to the host, as in the SDK it came from.
    // CLAP's stepped parameters take whole values only, so a grid finer than 1 (0.1 dB steps,
    // for example) stays continuous: a host would round it to whole numbers. The same rule as
    // the LV2 `lv2:integer` property.
    let whole_grid = param.steps > 1 && param.min.fract() == 0.0 && (param.max - param.min) == (param.steps - 1) as f32;
    let stepped = !param.normalized_in.contains(HostSpace::CLAP)
        && (param.flags.contains(ParamFlags::STEPPED)
            || whole_grid
            || !param.choices.is_empty()
            || matches!(param.unit, openplugin_core::Unit::Toggle | openplugin_core::Unit::Choice));
    let mut flags = 0;
    if stepped {
        flags |= PARAM_IS_STEPPED;
    }
    if param.flags.contains(ParamFlags::HIDDEN) {
        flags |= PARAM_IS_HIDDEN;
    }
    if param.flags.contains(ParamFlags::READ_ONLY) {
        flags |= PARAM_IS_READONLY;
    }
    if param.flags.contains(ParamFlags::BYPASS) {
        flags |= PARAM_IS_BYPASS;
    }
    if param.flags.contains(ParamFlags::NOT_REALTIME) {
        flags |= PARAM_REQUIRES_PROCESS;
    }
    if param.flags.contains(ParamFlags::AUTOMATABLE) && !param.flags.contains(ParamFlags::READ_ONLY) && !param.flags.contains(ParamFlags::NOT_REALTIME) {
        flags |= PARAM_IS_AUTOMATABLE;
    }
    if param.flags.contains(ParamFlags::MODULATABLE) {
        flags |= PARAM_IS_MODULATABLE;
    }
    if param.flags.contains(ParamFlags::POLY_MODULATION) {
        flags |= PARAM_IS_MODULATABLE_PER_NOTE_ID | PARAM_IS_MODULATABLE_PER_KEY | PARAM_IS_MODULATABLE_PER_CHANNEL | PARAM_IS_MODULATABLE_PER_PORT;
    }
    flags
}

fn sync_bypass(plane: &ParamPlane, inner: &mut dyn Plugin) {
    let params = inner.info().params;
    for (index, param) in params.iter().enumerate() {
        if !param.flags.contains(ParamFlags::BYPASS) {
            continue;
        }
        let value = plane.load(index).unwrap_or(param.default);
        inner.set_host_bypass(value >= 0.5);
    }
}

fn host_call(host: *const clap_host, id: &[u8]) -> *const c_void {
    if host.is_null() {
        return std::ptr::null();
    }
    unsafe {
        match (*host).get_extension {
            Some(get) => get(host, id.as_ptr() as *const c_char),
            None => std::ptr::null(),
        }
    }
}

fn notify_params_rescan(host: *const clap_host) {
    notify_params_rescan_flags(host, CLAP_PARAM_RESCAN_VALUES);
}

/// `clap_host_params.rescan(flags)`. Main thread.
fn notify_params_rescan_flags(host: *const clap_host, flags: u32) {
    let ext = host_call(host, EXT_PARAMS) as *const clap_host_params;
    if ext.is_null() {
        return;
    }
    unsafe {
        if let Some(rescan) = (*ext).rescan {
            rescan(host, flags);
        }
    }
}

fn request_restart(host: *const clap_host) {
    if host.is_null() {
        return;
    }
    unsafe {
        if let Some(restart) = (*host).request_restart {
            restart(host);
        }
    }
}

/// The latency, when it is not both what the host was told and what it last read.
fn news_of_latency(instance: &Instance) -> Option<u32> {
    let now = instance.inner.latency().min(u32::MAX as usize) as u32;
    (now != instance.reported_latency || now != instance.read_latency.load(Ordering::Acquire)).then_some(now)
}

fn notify_latency(instance: &mut Instance) {
    let Some(now) = news_of_latency(instance) else { return };
    let ext = host_call(instance.host, EXT_LATENCY) as *const clap_host_latency;
    if !ext.is_null() {
        unsafe {
            if let Some(changed) = (*ext).changed {
                changed(instance.host);
            }
        }
    }
    instance.reported_latency = now;
    // Also for a host that does not read it again: it is asked once per change.
    instance.read_latency.store(now, Ordering::Release);
}

/// After every block (audio thread): a latency that moved asks the host for a restart, once
/// until the next `activate` reports it; other pending changes ask for a main-thread
/// callback, once until `on_main_thread` takes them. Nothing here allocates or locks;
/// `request_restart` and `request_callback` are thread-safe in CLAP.
///
/// An offline render asks for no restart: a host may answer on another thread while the render
/// goes on (REAPER does), and the file then holds the input for as long as the plugin is away.
/// The first block after the render compares again and asks if the latency still differs.
fn watch_latency(instance: &mut Instance) {
    if !instance.offline.load(Ordering::Acquire) {
        // The comparison below is what an explicit `latency_changed` asks for.
        instance.notifier.take_some(HostNotifier::LATENCY);
        if instance.activated && news_of_latency(instance).is_some() {
            instance.latency_moved.store(true, Ordering::Release);
            ask_restart(instance.host, &instance.restart_requested);
        }
    }
    if instance.notifier.pending() & HostNotifier::PARAM_INFO != 0 {
        ask_callback(instance.host, &instance.callback_requested);
    }
}

fn ask_restart(host: *const clap_host, requested: &AtomicBool) {
    if !requested.swap(true, Ordering::AcqRel) {
        request_restart(host);
    }
}

fn ask_callback(host: *const clap_host, requested: &AtomicBool) {
    if host.is_null() || requested.swap(true, Ordering::AcqRel) {
        return;
    }
    match unsafe { (*host).request_callback } {
        Some(callback) => unsafe { callback(host) },
        // No callback: the next main-thread call (activate, deactivate, a state load) tells.
        None => requested.store(false, Ordering::Release),
    }
}

/// Tell the host what the plugin said changed, on the main thread. A latency change while
/// active asks for a restart (CLAP lets `latency.changed` run only inside `activate`, which
/// reports it); while inactive the next `activate` reports it. Parameter info is rescanned
/// now: names and flags (`INFO`), value text (`TEXT`) and values (`VALUES`), which CLAP
/// lets change while active. Saved state that changed, by the plugin's word or in its session
/// data, is one `mark_dirty`. During an offline render a latency change stays pending, as in
/// [`watch_latency`]. Works through field pointers, like the state calls, so it
/// never forms a reference to the instance the audio thread is using.
unsafe fn main_thread_changes(raw: *mut Instance) {
    let notifier = unsafe { &*std::ptr::addr_of!((*raw).notifier) };
    let host = unsafe { (*raw).host };
    let activated = unsafe { (*raw).activated };
    let offline = unsafe { &*std::ptr::addr_of!((*raw).offline) }.load(Ordering::Acquire);
    let flags = notifier.take_some(if offline && activated { HostNotifier::ALL & !HostNotifier::LATENCY } else { HostNotifier::ALL });
    if flags & HostNotifier::LATENCY != 0 && activated {
        ask_restart(host, unsafe { &*std::ptr::addr_of!((*raw).restart_requested) });
    }
    if flags & HostNotifier::PARAM_INFO != 0 {
        notify_params_rescan_flags(host, CLAP_PARAM_RESCAN_VALUES | CLAP_PARAM_RESCAN_TEXT | CLAP_PARAM_RESCAN_INFO);
    }
    let session_changed = unsafe { &*std::ptr::addr_of!((*raw).session_data) }.take_changed();
    if session_changed || flags & HostNotifier::STATE != 0 {
        let ext = host_call(host, EXT_STATE) as *const clap_host_state;
        if !ext.is_null() {
            if let Some(mark_dirty) = unsafe { (*ext).mark_dirty } {
                unsafe { mark_dirty(host) };
            }
        }
    }
}

fn watch_tail(instance: &mut Instance) {
    let now = instance.inner.tail().to_clap_samples();
    if now == instance.reported_tail {
        return;
    }
    instance.reported_tail = now;
    let ext = host_call(instance.host, EXT_TAIL) as *const clap_host_tail;
    if !ext.is_null() {
        unsafe {
            if let Some(changed) = (*ext).changed {
                changed(instance.host);
            }
        }
    }
}

/// Whether a block plays and where it is: the one answer the plugin's transport and the ARA
/// renderer both use. The song position comes from the host's seconds timeline when it has one;
/// without one (a host that gives beats only) there is no song position, and both use the host's
/// steady sample counter, which counts samples since activation; with no transport at all (a
/// free-running host) the block is not playing, at the steady counter.
fn block_position(transport: *const clap_event_transport, steady_time: i64, rate: f32) -> (bool, i64) {
    let steady = steady_time.max(0);
    if transport.is_null() {
        return (false, steady);
    }
    let transport = unsafe { &*transport };
    let position = if transport.flags & TRANSPORT_HAS_SECONDS != 0 {
        (transport.song_pos_seconds as f64 / (1i64 << 31) as f64 * f64::from(rate)).round() as i64
    } else {
        steady
    };
    (transport.flags & TRANSPORT_IS_PLAYING != 0, position)
}

fn apply_transport(instance: &mut Instance, transport: *const clap_event_transport, steady_time: i64) {
    let mut info = Transport::default();
    (info.playing, info.sample_pos) = block_position(transport, steady_time, instance.sample_rate);
    // No transport (a free-running host): not playing, and nothing else known. The plugin hears it,
    // rather than keep the last block's transport.
    if transport.is_null() {
        instance.inner.set_transport(&info);
        return;
    }
    let transport = unsafe { &*transport };
    let flags = transport.flags;
    info.recording = flags & TRANSPORT_IS_RECORDING != 0;
    if flags & TRANSPORT_HAS_TEMPO != 0 && transport.tempo.is_finite() {
        info.tempo = transport.tempo;
    }
    if flags & TRANSPORT_HAS_SIGNATURE != 0 {
        info.numerator = u32::from(transport.tsig_num);
        info.denominator = u32::from(transport.tsig_denom);
    }
    let beat = (1i64 << 31) as f64;
    if flags & TRANSPORT_HAS_BEATS != 0 {
        info.quarter_notes = transport.song_pos_beats as f64 / beat;
        info.bar_start = transport.bar_start as f64 / beat;
        info.bar_number = i64::from(transport.bar_number);
        // The loop in beats needs the beats timeline; CLAP has no timecode, host clock or edit origin.
        let (start, end) = (transport.loop_start_beats as f64 / beat, transport.loop_end_beats as f64 / beat);
        if flags & TRANSPORT_IS_LOOP_ACTIVE != 0 && end > start {
            info.loop_range = Some((start, end));
        }
    }
    if flags & TRANSPORT_HAS_SECONDS != 0 {
        info.seconds = transport.song_pos_seconds as f64 / beat;
    }
    instance.inner.set_transport(&info);
}

fn drain_midi(instance: &mut Instance, out: *const clap_output_events) {
    if out.is_null() {
        return;
    }
    let out = unsafe { &*out };
    let Some(push) = out.try_push else { return };
    // What the spans of the block collected, in time order: at one time the three-byte
    // messages first. The lists stay until the next block, so the host may read the bytes
    // of a SysEx until then.
    let mut sent = 0;
    let mut send_long = |queue: &LongQueue, until: Option<u32>| {
        while let Some((time, msg)) = queue.get(sent).filter(|(time, _)| until.is_none_or(|until| *time < until)) {
            sent += 1;
            let event = clap_event_midi_sysex {
                header: clap_event_header { size: std::mem::size_of::<clap_event_midi_sysex>() as u32, time, space_id: 0, type_: EVENT_MIDI_SYSEX, flags: 0 },
                port_index: 0,
                buffer: msg.as_ptr(),
                size: msg.len() as u32,
            };
            if !unsafe { push(out, &event.header) } {
                return false;
            }
        }
        true
    };
    for &(time, data) in &instance.midi_out {
        let event = clap_event_midi {
            header: clap_event_header { size: std::mem::size_of::<clap_event_midi>() as u32, time, space_id: 0, type_: EVENT_MIDI, flags: 0 },
            port_index: 0,
            data,
        };
        if !send_long(&instance.long_out, Some(time)) || !unsafe { push(out, &event.header) } {
            return;
        }
    }
    send_long(&instance.long_out, None);
}

/// The most `CLAP_EVENT_NOTE_END` events one block sends.
const MAX_NOTE_ENDS: usize = 4096;

/// Every voice the plugin says has ended ([`Plugin::pull_note_end`]) as a
/// `CLAP_EVENT_NOTE_END` at `time`, the block's last sample, after its MIDI output so
/// the events stay in time order. A plugin's queue is drained even with no output list
/// or a full one, so a later block never reports a stale end (up to [`MAX_NOTE_ENDS`]).
/// No allocation.
fn drain_note_ends(instance: &mut Instance, out: *const clap_output_events, time: u32) {
    let push = if out.is_null() { None } else { unsafe { (*out).try_push } };
    let mut open = push.is_some();
    // Bounded, so a plugin that never returns None cannot hold the audio thread.
    for _ in 0..MAX_NOTE_ENDS {
        let Some(note) = instance.inner.pull_note_end() else { break };
        let Some(push) = push.filter(|_| open) else { continue };
        let event = clap_event_note {
            header: clap_event_header { size: std::mem::size_of::<clap_event_note>() as u32, time, space_id: 0, type_: EVENT_NOTE_END, flags: 0 },
            note_id: note.id,
            port_index: note.port,
            channel: note.channel,
            key: note.key,
            velocity: 0.0,
        };
        open = unsafe { push(out, &event.header) };
    }
}

fn release_offline_momentary(plane: &ParamPlane, inner: &mut dyn Plugin, offline: bool) {
    if !offline {
        return;
    }
    let params = inner.info().params;
    for (index, param) in params.iter().enumerate() {
        if param.flags.contains(ParamFlags::MOMENTARY) {
            plane.store(index, param.default);
        }
    }
    release_momentary(inner);
}

unsafe extern "C" fn tail_get(plugin: *const clap_plugin) -> u32 {
    guarded(std::ptr::null(), 0, || instance(plugin).and_then(|item| item.inner.tail().to_clap_samples()).unwrap_or(0))
}

static TAIL: clap_plugin_tail = clap_plugin_tail { get: Some(tail_get) };

/// `voice-info.get` (main thread): [`Plugin::voice_info`], read each time the host asks.
/// The capacity is never below the count.
unsafe extern "C" fn voice_info_get(plugin: *const clap_plugin, info: *mut clap_voice_info) -> bool {
    guarded(std::ptr::null(), false, || {
        if info.is_null() {
            return false;
        }
        let Some(voices) = instance(plugin).and_then(|item| item.inner.voice_info()) else { return false };
        let flags = if voices.overlapping_notes { VOICE_INFO_SUPPORTS_OVERLAPPING_NOTES } else { 0 };
        unsafe {
            info.write(clap_voice_info { voice_count: voices.count, voice_capacity: voices.capacity.max(voices.count), flags });
        }
        true
    })
}

static VOICE_INFO: clap_plugin_voice_info = clap_plugin_voice_info { get: Some(voice_info_get) };

/// Whether CLAP can describe every bus of `layout`: a surround bus must use only the
/// `CLAP_SURROUND_*` channel ids (`SpeakerLayout::clap_expressible`). The beds with top side
/// or wide channels (5.1.2, 7.1.2, 9.1.6) cannot be, so the entry does not offer them.
fn layout_expressible(layout: IoConfig) -> bool {
    let ok = |bus: SpeakerLayout| bus.kind() != PortKind::Surround || bus.clap_expressible();
    ok(layout.input) && ok(layout.output) && layout.sidechain.is_none_or(ok)
}

/// The layouts the entry offers, with their config ids (the index in `supported_layouts`).
fn offered_layouts(plugin: &dyn Plugin) -> impl Iterator<Item = (u32, IoConfig)> + '_ {
    plugin
        .supported_layouts()
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, layout)| layout_expressible(*layout))
        .map(|(index, layout)| (index as u32, layout))
}

/// The offered layouts as a host sees them listed: of those with the same main buses, the ones with a
/// sidechain come first. REAPER selects the first whose main buses fit the track, and would take the
/// plain one. The ids stay the same. A bus list brings its own sidechains. Allocates.
fn listed_layouts(plugin: &dyn Plugin) -> Vec<(u32, IoConfig)> {
    let mut listed: Vec<_> = offered_layouts(plugin).collect();
    if plugin.bus_list().is_none() {
        let all = plugin.supported_layouts();
        listed.sort_by_key(|(_, layout)| {
            let main = all.iter().position(|other| (other.input, other.output) == (layout.input, layout.output));
            (main, layout.sidechain_channels() == 0)
        });
    }
    listed
}

/// The config id an instance starts with: the first layout, or the first one with the same main
/// buses and a sidechain, which is also the first of [`listed_layouts`] in its group. A bus list
/// brings its own sidechains.
fn starting_layout(plugin: &dyn Plugin) -> u32 {
    let Some(first) = plugin.supported_layouts().first() else { return 0 };
    if first.sidechain_channels() > 0 || plugin.bus_list().is_some() {
        return 0;
    }
    offered_layouts(plugin)
        .find(|(_, layout)| layout.sidechain_channels() > 0 && (layout.input, layout.output) == (first.input, first.output))
        .map_or(0, |(id, _)| id)
}

/// The layout with config id `config_id`, if it exists and CLAP can express it.
fn offered_layout(plugin: &dyn Plugin, config_id: u32) -> Option<IoConfig> {
    offered_layouts(plugin).find(|(id, _)| *id == config_id).map(|(_, layout)| layout)
}

unsafe extern "C" fn config_count(plugin: *const clap_plugin) -> u32 {
    guarded(std::ptr::null(), 0, || instance(plugin).map(|item| offered_layouts(item.inner.as_ref()).count() as u32).unwrap_or(0))
}

unsafe extern "C" fn config_get(plugin: *const clap_plugin, index: u32, config: *mut clap_audio_ports_config) -> bool {
    guarded(std::ptr::null(), false, || {
        let Some(instance) = instance(plugin) else { return false };
        let Some((id, layout)) = listed_layouts(instance.inner.as_ref()).into_iter().nth(index as usize) else {
            return false;
        };
        if config.is_null() {
            return false;
        }
        unsafe {
            std::ptr::write_bytes(config, 0, 1);
            let config = &mut *config;
            config.id = id;
            copy_cstr(&mut config.name, &layout.name());
            config.input_port_count = port_count(layout, instance.bus_list, true);
            config.output_port_count = port_count(layout, instance.bus_list, false);
            config.has_main_input = layout.input != SpeakerLayout::Absent;
            config.main_input_channel_count = layout.input_channels() as u32;
            config.main_input_port_type = port_type_ptr(layout.input);
            config.has_main_output = layout.output != SpeakerLayout::Absent;
            config.main_output_channel_count = layout.output_channels() as u32;
            config.main_output_port_type = port_type_ptr(layout.output);
        }
        true
    })
}

unsafe extern "C" fn config_select(plugin: *const clap_plugin, config_id: u32) -> bool {
    guarded(std::ptr::null(), false, || {
        let Some(instance) = instance(plugin) else { return false };
        if instance.activated {
            return false;
        }
        let Some(layout) = offered_layout(instance.inner.as_ref(), config_id) else {
            return false;
        };
        if !instance.inner.set_layout(layout) {
            return false;
        }
        instance.layout_index = config_id;
        instance.main_ports = (layout.input != SpeakerLayout::Absent, layout.output != SpeakerLayout::Absent);
        true
    })
}

static AUDIO_PORTS_CONFIG: clap_plugin_audio_ports_config =
    clap_plugin_audio_ports_config { count: Some(config_count), get: Some(config_get), select: Some(config_select) };

unsafe extern "C" fn config_current(plugin: *const clap_plugin) -> u32 {
    guarded(std::ptr::null(), 0, || instance(plugin).map(|item| item.layout_index).unwrap_or(CLAP_INVALID_ID))
}

unsafe extern "C" fn config_info_get(plugin: *const clap_plugin, config_id: u32, port_index: u32, is_input: bool, info: *mut clap_audio_port_info) -> bool {
    guarded(std::ptr::null(), false, || {
        let Some(instance) = instance(plugin) else { return false };
        let Some(layout) = offered_layout(instance.inner.as_ref(), config_id) else {
            return false;
        };
        if info.is_null() {
            return false;
        }
        let Some((id, name, speakers, main)) = layout_port(layout, instance.bus_list, is_input, port_index) else {
            return false;
        };
        unsafe {
            std::ptr::write_bytes(info, 0, 1);
            write_audio_port(&mut *info, id, name, speakers, main, main_pair_exists(layout, is_input));
            (*info).flags |= wide_port_flags(instance);
        }
        true
    })
}

static AUDIO_PORTS_CONFIG_INFO: clap_plugin_audio_ports_config_info =
    clap_plugin_audio_ports_config_info { current_config: Some(config_current), get: Some(config_info_get) };

fn mask_supported(instance: &Instance, channel_mask: u64) -> bool {
    instance
        .inner
        .supported_layouts()
        .iter()
        .any(|layout| layout.input.surround_mask() == Some(channel_mask) || layout.output.surround_mask() == Some(channel_mask))
}

unsafe extern "C" fn surround_supported(plugin: *const clap_plugin, channel_mask: u64) -> bool {
    guarded(std::ptr::null(), false, || instance(plugin).map(|item| mask_supported(item, channel_mask)).unwrap_or(false))
}

unsafe extern "C" fn surround_map(plugin: *const clap_plugin, is_input: bool, port_index: u32, channel_map: *mut u8, channel_map_capacity: u32) -> u32 {
    guarded(std::ptr::null(), 0, || {
        let Some(instance) = instance(plugin) else { return 0 };
        let Some((_, _, layout, _)) = layout_port(selected_layout(instance), instance.bus_list, is_input, port_index) else {
            return 0;
        };
        let Some(map) = layout.clap_map() else { return 0 };
        if channel_map.is_null() || (channel_map_capacity as usize) < map.len() {
            return 0;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(map.as_ptr(), channel_map, map.len());
        }
        map.len() as u32
    })
}

static SURROUND: clap_plugin_surround = clap_plugin_surround { is_channel_mask_supported: Some(surround_supported), get_channel_map: Some(surround_map) };

unsafe extern "C" fn ambisonic_supported(_plugin: *const clap_plugin, config: *const clap_ambisonic_config) -> bool {
    guarded(std::ptr::null(), false, || {
        if config.is_null() {
            return false;
        }
        let config = unsafe { &*config };
        config.ordering == AMBISONIC_ORDERING_ACN && config.normalization == AMBISONIC_NORMALIZATION_SN3D
    })
}

unsafe extern "C" fn ambisonic_get(plugin: *const clap_plugin, is_input: bool, port_index: u32, config: *mut clap_ambisonic_config) -> bool {
    guarded(std::ptr::null(), false, || {
        let Some(instance) = instance(plugin) else { return false };
        let Some((_, _, layout, _)) = layout_port(selected_layout(instance), instance.bus_list, is_input, port_index) else {
            return false;
        };
        if layout.kind() != PortKind::Ambisonic || config.is_null() {
            return false;
        }
        unsafe {
            *config = clap_ambisonic_config { ordering: AMBISONIC_ORDERING_ACN, normalization: AMBISONIC_NORMALIZATION_SN3D };
        }
        true
    })
}

static AMBISONIC: clap_plugin_ambisonic = clap_plugin_ambisonic { is_config_supported: Some(ambisonic_supported), get_config: Some(ambisonic_get) };

unsafe extern "C" fn render_hard(_plugin: *const clap_plugin) -> bool {
    false
}

unsafe extern "C" fn render_set(plugin: *const clap_plugin, mode: u32) -> bool {
    guarded(std::ptr::null(), false, || {
        let Some(raw) = (unsafe { state_target(plugin) }) else { return false };
        let offline = mode == RENDER_OFFLINE;
        // Serialised with the instance's state calls. One that comes while a state call of this
        // instance is in progress (a host calling it from inside a state callback) is refused: it
        // would take a second hold, whose end would release the first.
        let _serial = match unsafe { &*std::ptr::addr_of!((*raw).state_lock) }.try_lock() {
            Ok(serial) => serial,
            Err(std::sync::TryLockError::Poisoned(serial)) => serial.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return false,
        };
        // The plugin object is changed between blocks, as for a state call (`process` may run).
        let gate = unsafe { &*std::ptr::addr_of!((*raw).gate) };
        let Some(_held) = gate.enter_state(STATE_WAIT) else { return false };
        // Offline a block waits for a state call instead of passing dry.
        gate.set_offline(offline);
        unsafe { &*std::ptr::addr_of!((*raw).offline) }.store(offline, Ordering::Release);
        // Only the plugin object and the atomic parameter plane: a refused block may meanwhile
        // use the rest of the instance (its event queue).
        let (plane, inner) = unsafe { (&*std::ptr::addr_of!((*raw).plane), &mut *std::ptr::addr_of_mut!((*raw).inner)) };
        inner.set_offline(offline);
        release_offline_momentary(plane, inner.as_mut(), offline);
        true
    })
}

static RENDER: clap_plugin_render = clap_plugin_render { has_hard_realtime_requirement: Some(render_hard), set: Some(render_set) };

// ---- Factory presets: clap.preset-load and preset discovery ------------------
// Presets inside the plugin (CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN). The
// provider's one location is `kind = PLUGIN`, `location` NULL, factory flags;
// each preset's `load_key` is its index in the preset table as a decimal string
// (from_location also accepts a preset's name, and never a negative key).
// Loading one writes its plain values to the parameter plane inside the
// instance's `plane_epoch` window (the same one `state_load` uses, so the audio
// thread never pulls half a preset and never locks or allocates for it), then
// tells the host: `clap_host_params.rescan(CLAP_PARAM_RESCAN_VALUES)`, the host's
// `clap.preset-load` `loaded` callback, and `clap.state`'s `mark_dirty` (main
// thread only). Choosing a preset saves only parameter values, as today.

fn collect_clap_presets(plugin: &dyn Plugin) -> Vec<ClapPreset> {
    let mut out = Vec::new();
    for index in 0..plugin.preset_count() {
        let Some(values) = plugin.preset_values(index) else { continue };
        out.push(ClapPreset { name: cstring(plugin.preset_name(index)), key: cstring(&out.len().to_string()), values });
    }
    out
}

/// Index in `entries` named or numbered by `key`: a run of ASCII digits is an
/// index into `entries`; any other non-empty key (not starting with a sign)
/// matches a preset's name. Negative keys, unknown keys and out-of-range indices
/// are None.
fn find_clap_preset(entries: &[ClapPreset], key: &[u8]) -> Option<usize> {
    if key.is_empty() {
        return None;
    }
    if key.iter().all(u8::is_ascii_digit) {
        if key.len() > 20 {
            return None;
        }
        let text = std::str::from_utf8(key).ok()?;
        let index: usize = text.parse().ok()?;
        return entries.get(index).map(|_| index);
    }
    if key[0] == b'-' || key[0] == b'+' {
        return None;
    }
    entries.iter().position(|entry| entry.name.as_bytes() == key)
}

fn preset_load_error(host: *const clap_host, location_kind: u32, location: *const c_char, load_key: *const c_char, msg: &CStr) {
    let ext = host_call(host, EXT_PRESET_LOAD) as *const clap_host_preset_load;
    if !ext.is_null() {
        if let Some(on_error) = unsafe { (*ext).on_error } {
            unsafe { on_error(host, location_kind, location, load_key, 0, msg.as_ptr()) };
        }
    }
}

unsafe extern "C" fn preset_from_location(plugin: *const clap_plugin, location_kind: u32, location: *const c_char, load_key: *const c_char) -> bool {
    guarded(plugin, false, || {
        let Some(raw) = (unsafe { state_target(plugin) }) else { return false };
        let host = unsafe { (*raw).host };
        let entries = unsafe { &*std::ptr::addr_of!((*raw).presets) };
        let index = if load_key.is_null() {
            None
        } else {
            find_clap_preset(entries, unsafe { CStr::from_ptr(load_key) }.to_bytes())
        };
        if location_kind != PRESET_DISCOVERY_LOCATION_PLUGIN || !location.is_null() || load_key.is_null() || index.is_none() {
            preset_load_error(host, location_kind, location, load_key, c"unknown factory preset location or key");
            return false;
        }
        let index = index.unwrap_or(0);
        let Some(values) = entries.get(index).map(|entry| entry.values) else { return false };
        let plane = unsafe { &*std::ptr::addr_of!((*raw).plane) };
        if values.len() != plane.len() {
            preset_load_error(host, location_kind, location, load_key, c"preset value count differs from parameter count");
            return false;
        }
        // Serialise preset loads with each other and with state loads exactly as state_load does.
        let lock = unsafe { &*std::ptr::addr_of!((*raw).state_lock) };
        let Some(serial) = serial_state(lock) else {
            preset_load_error(host, location_kind, location, load_key, c"another state call is in progress");
            return false;
        };
        let epoch = unsafe { &*std::ptr::addr_of!((*raw).plane_epoch) };
        plane_write(epoch, || {
            for (slot, value) in values.iter().enumerate() {
                plane.store(slot, *value);
            }
        });
        unsafe { settle_before_first_block(plugin, raw, &[]) };
        drop(serial);
        let key_ptr = entries[index].key.as_ptr();
        notify_params_rescan(host);
        unsafe { main_thread_changes(raw) };
        let load_ext = host_call(host, EXT_PRESET_LOAD) as *const clap_host_preset_load;
        if !load_ext.is_null() {
            if let Some(loaded) = unsafe { (*load_ext).loaded } {
                unsafe { loaded(host, PRESET_DISCOVERY_LOCATION_PLUGIN, std::ptr::null(), key_ptr) };
            }
        }
        let state_ext = host_call(host, EXT_STATE) as *const clap_host_state;
        if !state_ext.is_null() {
            if let Some(mark_dirty) = unsafe { (*state_ext).mark_dirty } {
                unsafe { mark_dirty(host) };
            }
        }
        true
    })
}

static PRESET_LOAD: clap_plugin_preset_load = clap_plugin_preset_load { from_location: Some(preset_from_location) };

struct DiscoveryData {
    presets: Vec<ClapPreset>,
    desc: clap_preset_discovery_provider_descriptor,
    _id: CString,
    _name: CString,
    _vendor: CString,
}

// The raw pointers address `_id`, `_name` and `_vendor`, which never move their heap
// strings and are never mutated after the OnceLock publishes the box.
unsafe impl Send for DiscoveryData {}
unsafe impl Sync for DiscoveryData {}

fn discovery() -> Option<&'static DiscoveryData> {
    static SLOT: std::sync::OnceLock<Option<Box<DiscoveryData>>> = std::sync::OnceLock::new();
    SLOT.get_or_init(|| {
        std::panic::catch_unwind(AssertUnwindSafe(|| {
            let create = creator()?;
            let published = publish()?;
            let plugin = create();
            let presets = collect_clap_presets(plugin.as_ref());
            if presets.is_empty() {
                return None;
            }
            let info = plugin.info();
            // The plugin's own id: REAPER 7.80 opens only a provider whose id is the plugin's.
            let id = unsafe { CStr::from_ptr(published.desc.id) }.to_owned();
            let name = cstring(&format!("{} Factory Presets", info.name));
            let vendor = cstring(info.vendor);
            let desc = clap_preset_discovery_provider_descriptor { clap_version: CLAP_VERSION, id: id.as_ptr(), name: name.as_ptr(), vendor: vendor.as_ptr() };
            Some(Box::new(DiscoveryData { presets, desc, _id: id, _name: name, _vendor: vendor }))
        }))
        .ok()
        .flatten()
    })
    .as_deref()
}

unsafe extern "C" fn pd_factory_count(_factory: *const clap_preset_discovery_factory) -> u32 {
    if discovery().is_some() { 1 } else { 0 }
}

unsafe extern "C" fn pd_factory_descriptor(_factory: *const clap_preset_discovery_factory, index: u32) -> *const clap_preset_discovery_provider_descriptor {
    guarded(std::ptr::null(), std::ptr::null(), || {
        if index != 0 {
            return std::ptr::null();
        }
        discovery().map(|data| &data.desc as *const clap_preset_discovery_provider_descriptor).unwrap_or(std::ptr::null())
    })
}

unsafe extern "C" fn pd_factory_create(
    _factory: *const clap_preset_discovery_factory,
    indexer: *const clap_preset_discovery_indexer,
    provider_id: *const c_char,
) -> *const clap_preset_discovery_provider {
    guarded(std::ptr::null(), std::ptr::null(), || {
        let Some(data) = discovery() else { return std::ptr::null() };
        if indexer.is_null() || provider_id.is_null() {
            return std::ptr::null();
        }
        if unsafe { CStr::from_ptr(provider_id) }.to_bytes() != unsafe { CStr::from_ptr(data.desc.id) }.to_bytes() {
            return std::ptr::null();
        }
        // `indexer` is kept in `provider_data` and only read in `init`, never in `create`.
        let provider = Box::new(clap_preset_discovery_provider {
            desc: &data.desc as *const clap_preset_discovery_provider_descriptor,
            provider_data: indexer as *mut c_void,
            init: Some(pd_provider_init),
            destroy: Some(pd_provider_destroy),
            get_metadata: Some(pd_provider_metadata),
            get_extension: Some(pd_provider_extension),
        });
        Box::into_raw(provider) as *const clap_preset_discovery_provider
    })
}

unsafe extern "C" fn pd_provider_init(provider: *const clap_preset_discovery_provider) -> bool {
    guarded(std::ptr::null(), false, || {
        if provider.is_null() {
            return false;
        }
        let indexer = unsafe { (*provider).provider_data } as *const clap_preset_discovery_indexer;
        if indexer.is_null() {
            return false;
        }
        let Some(declare_location) = (unsafe { (*indexer).declare_location }) else { return false };
        let location = clap_preset_discovery_location {
            flags: PRESET_DISCOVERY_IS_FACTORY_CONTENT,
            name: c"Factory".as_ptr(),
            kind: PRESET_DISCOVERY_LOCATION_PLUGIN,
            location: std::ptr::null(),
        };
        unsafe { declare_location(indexer, &location) }
    })
}

unsafe extern "C" fn pd_provider_destroy(provider: *const clap_preset_discovery_provider) {
    guarded(std::ptr::null(), (), || {
        if !provider.is_null() {
            drop(unsafe { Box::from_raw(provider as *mut clap_preset_discovery_provider) });
        }
    });
}

unsafe extern "C" fn pd_provider_metadata(
    provider: *const clap_preset_discovery_provider,
    location_kind: u32,
    location: *const c_char,
    receiver: *const clap_preset_discovery_metadata_receiver,
) -> bool {
    guarded(std::ptr::null(), false, || {
        if provider.is_null() || receiver.is_null() || location_kind != PRESET_DISCOVERY_LOCATION_PLUGIN || !location.is_null() {
            return false;
        }
        let Some(data) = discovery() else { return false };
        let Some(begin) = (unsafe { (*receiver).begin_preset }) else { return false };
        let add_id = unsafe { (*receiver).add_plugin_id };
        let plugin_id = publish().map(|published| published.desc.id).unwrap_or(std::ptr::null());
        let universal = clap_universal_plugin_id { abi: c"clap".as_ptr(), id: plugin_id };
        for entry in &data.presets {
            if !unsafe { begin(receiver, entry.name.as_ptr(), entry.key.as_ptr()) } {
                // The receiver asked to stop: stop calling back into it.
                return true;
            }
            if let Some(add_id) = add_id {
                if !plugin_id.is_null() {
                    unsafe { add_id(receiver, &universal) };
                }
            }
        }
        true
    })
}

unsafe extern "C" fn pd_provider_extension(_provider: *const clap_preset_discovery_provider, _id: *const c_char) -> *const c_void {
    std::ptr::null()
}

static PRESET_DISCOVERY_FACTORY: clap_preset_discovery_factory =
    clap_preset_discovery_factory { count: Some(pd_factory_count), get_descriptor: Some(pd_factory_descriptor), create: Some(pd_factory_create) };

unsafe extern "C" fn plugin_extension(plugin: *const clap_plugin, id: *const c_char) -> *const c_void {
    guarded(std::ptr::null(), std::ptr::null(), || {
        if id.is_null() {
            return std::ptr::null();
        }
        let id = unsafe { CStr::from_ptr(id) }.to_bytes_with_nul();
        if id == EXT_AUDIO_PORTS {
            return &AUDIO_PORTS as *const clap_plugin_audio_ports as *const c_void;
        }
        if id == EXT_NOTE_PORTS {
            return &NOTE_PORTS as *const clap_plugin_note_ports as *const c_void;
        }
        if id == EXT_LATENCY {
            return &LATENCY as *const clap_plugin_latency as *const c_void;
        }
        #[cfg(target_os = "macos")]
        if ara::EXT_PLUGIN_IDS.contains(&id) && ara::loaded().is_some() {
            return &ARA_PLUGIN_EXT as *const AraPluginExt as *const c_void;
        }
        if id == EXT_PARAMS {
            return &PARAMS as *const clap_plugin_params as *const c_void;
        }
        if id == EXT_TRACK_INFO || id == EXT_TRACK_INFO_COMPAT {
            return &TRACK_INFO as *const clap_plugin_track_info as *const c_void;
        }
        if id == EXT_CONTEXT_MENU || id == EXT_CONTEXT_MENU_COMPAT {
            return &CONTEXT_MENU as *const clap_plugin_context_menu as *const c_void;
        }
        if id == EXT_STATE {
            return &STATE as *const clap_plugin_state as *const c_void;
        }
        if id == EXT_PRESET_LOAD || id == EXT_PRESET_LOAD_COMPAT {
            // Offered only when the plugin has factory presets.
            let has_presets = unsafe { state_target(plugin) }.is_some_and(|raw| unsafe { !(*raw).presets.is_empty() });
            if has_presets {
                return &PRESET_LOAD as *const clap_plugin_preset_load as *const c_void;
            }
            return std::ptr::null();
        }
        if id == EXT_RENDER {
            return &RENDER as *const clap_plugin_render as *const c_void;
        }
        if id == EXT_TAIL {
            let unknown = instance(plugin).map(|item| item.inner.tail() == Tail::Unknown).unwrap_or(true);
            if unknown {
                return std::ptr::null();
            }
            return &TAIL as *const clap_plugin_tail as *const c_void;
        }
        if id == EXT_VOICE_INFO {
            // Offered only to a plugin that describes its voices.
            if instance(plugin).is_some_and(|item| item.inner.voice_info().is_some()) {
                return &VOICE_INFO as *const clap_plugin_voice_info as *const c_void;
            }
            return std::ptr::null();
        }
        if id == EXT_AUDIO_PORTS_CONFIG {
            return &AUDIO_PORTS_CONFIG as *const clap_plugin_audio_ports_config as *const c_void;
        }
        if id == EXT_AUDIO_PORTS_CONFIG_INFO {
            return &AUDIO_PORTS_CONFIG_INFO as *const clap_plugin_audio_ports_config_info as *const c_void;
        }
        if id == EXT_SURROUND || id == EXT_SURROUND_COMPAT {
            return &SURROUND as *const clap_plugin_surround as *const c_void;
        }
        if id == EXT_AMBISONIC || id == EXT_AMBISONIC_COMPAT {
            return &AMBISONIC as *const clap_plugin_ambisonic as *const c_void;
        }
        #[cfg(all(feature = "editor", any(target_os = "macos", target_os = "linux", windows)))]
        if id == EXT_GUI && editor_factory().is_some() {
            return &gui::GUI as *const clap_plugin_gui as *const c_void;
        }
        // The host's timer and descriptor calls that drive the X11 view.
        #[cfg(all(feature = "editor", target_os = "linux"))]
        if let Some(ext) = gui::driver_extension(id) {
            return ext;
        }
        std::ptr::null()
    })
}

// ---- Track info and the context menu -----------------------------------------

/// The host's track info extension (the final id, then the draft id).
fn host_track_info(host: *const clap_host) -> *const clap_host_track_info {
    let ext = host_call(host, EXT_TRACK_INFO);
    let ext = if ext.is_null() { host_call(host, EXT_TRACK_INFO_COMPAT) } else { ext };
    ext as *const clap_host_track_info
}

/// Read the track from the host: name and colour only when the host flags them, kind bits
/// from the return, bus and master flags. `None` when the host has no track info or says no.
fn read_track_info(host: *const clap_host) -> Option<TrackInfo> {
    let ext = unsafe { host_track_info(host).as_ref() }?;
    let get = ext.get?;
    let mut raw = clap_track_info { flags: 0, name: [0; NAME_SIZE], color: clap_color::default(), audio_channel_count: 0, audio_port_type: std::ptr::null() };
    if !unsafe { get(host, &mut raw) } {
        return None;
    }
    let name = (raw.flags & TRACK_INFO_HAS_TRACK_NAME != 0)
        .then(|| {
            // The host's array is fixed-size; never read past it if it forgot the NUL.
            let bytes: Vec<u8> = raw.name.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
            String::from_utf8_lossy(&bytes).into_owned()
        })
        .filter(|name| !name.is_empty());
    let colour = (raw.flags & TRACK_INFO_HAS_TRACK_COLOR != 0).then(|| u32::from_be_bytes([raw.color.red, raw.color.green, raw.color.blue, raw.color.alpha]));
    let mut kind = 0;
    if raw.flags & TRACK_INFO_IS_FOR_RETURN_TRACK != 0 {
        kind |= TrackInfo::IS_RETURN;
    }
    if raw.flags & TRACK_INFO_IS_FOR_BUS != 0 {
        kind |= TrackInfo::IS_BUS;
    }
    if raw.flags & TRACK_INFO_IS_FOR_MASTER != 0 {
        kind |= TrackInfo::IS_MASTER;
    }
    let mut info = TrackInfo::default();
    info.name = name;
    info.colour = colour;
    info.kind = kind;
    Some(info)
}

/// Read the host's track info again and, when it differs from what the plugin last heard,
/// give it to the plugin and the open editor. Main thread. The plugin object is taken the
/// way a state call takes it: between blocks, never while `process` runs.
fn track_info_changed(plugin: *const clap_plugin) {
    let Some(raw) = (unsafe { state_target(plugin) }) else { return };
    let Some(info) = read_track_info(unsafe { (*raw).host }) else { return };
    // Each field by its address, never the whole instance: `process` may hold that on the audio
    // thread meanwhile. `track_info` and `gui` are the main thread's alone.
    let known = unsafe { &mut *std::ptr::addr_of_mut!((*raw).track_info) };
    if known.as_ref() == Some(&info) {
        return;
    }
    *known = Some(info.clone());
    {
        let Some(_serial) = serial_state(unsafe { &*std::ptr::addr_of!((*raw).state_lock) }) else { return };
        let gate = unsafe { &*std::ptr::addr_of!((*raw).gate) };
        if let Some(_held) = gate.enter_state(STATE_WAIT) {
            unsafe { &mut *std::ptr::addr_of_mut!((*raw).inner) }.track_info_changed(&info);
        }
    }
    #[cfg(all(feature = "editor", any(target_os = "macos", target_os = "linux", windows)))]
    if let Some(editor) = unsafe { &mut *std::ptr::addr_of_mut!((*raw).gui) }.as_mut().and_then(|gui| gui.view.editor()) {
        editor.track_info(&info);
    }
    unsafe { main_thread_changes(raw) };
}

unsafe extern "C" fn track_info_plugin_changed(plugin: *const clap_plugin) {
    guarded(std::ptr::null(), (), || track_info_changed(plugin))
}

static TRACK_INFO: clap_plugin_track_info = clap_plugin_track_info { changed: Some(track_info_plugin_changed) };

/// The plugin adds no items of its own to the host's menus; the extension is offered so a
/// host that asks every plugin for its items gets an answer (an empty one).
unsafe extern "C" fn context_populate(_plugin: *const clap_plugin, _target: *const clap_context_menu_target, _builder: *const clap_context_menu_builder) -> bool {
    true
}

unsafe extern "C" fn context_perform(_plugin: *const clap_plugin, _target: *const clap_context_menu_target, _action_id: u32) -> bool {
    false
}

static CONTEXT_MENU: clap_plugin_context_menu = clap_plugin_context_menu { populate: Some(context_populate), perform: Some(context_perform) };

/// Ask the host to pop up its context menu for the parameter it calls `param` (the CLAP id) at (`x`, `y`), relative to
/// the plugin's window. False when the host has no such menu, cannot show one now, or declines.
fn host_context_popup(host: *const clap_host, param: u32, x: i32, y: i32) -> bool {
    let ext = host_call(host, EXT_CONTEXT_MENU);
    let ext = if ext.is_null() { host_call(host, EXT_CONTEXT_MENU_COMPAT) } else { ext };
    let Some(ext) = (unsafe { (ext as *const clap_host_context_menu).as_ref() }) else { return false };
    let (Some(can_popup), Some(popup)) = (ext.can_popup, ext.popup) else { return false };
    if !unsafe { can_popup(host) } {
        return false;
    }
    let target = clap_context_menu_target { kind: CONTEXT_MENU_TARGET_KIND_PARAM, id: param };
    unsafe { popup(host, &target, 0, x, y) }
}

/// The host's answer to `request_callback`: tell it what changed. Main thread.
unsafe extern "C" fn plugin_main_thread(plugin: *const clap_plugin) {
    guarded(std::ptr::null(), (), || {
        let Some(raw) = (unsafe { state_target(plugin) }) else { return };
        unsafe { &*std::ptr::addr_of!((*raw).callback_requested) }.store(false, Ordering::Release);
        unsafe { main_thread_changes(raw) };
    })
}

fn feature_labels(plugin: &dyn Plugin) -> Vec<&'static str> {
    let mut labels = Vec::with_capacity(4);
    labels.push(if plugin.info().is_instrument { "instrument" } else { "audio-effect" });
    let layouts = plugin.supported_layouts();
    let stereo = layouts.is_empty() || layouts.iter().any(|layout| layout.input.kind() == PortKind::Stereo || layout.output.kind() == PortKind::Stereo);
    let surround = layouts.iter().any(|layout| layout.input.kind() == PortKind::Surround || layout.output.kind() == PortKind::Surround);
    let ambisonic = layouts.iter().any(|layout| layout.input.kind() == PortKind::Ambisonic || layout.output.kind() == PortKind::Ambisonic);
    if stereo || (!surround && !ambisonic) {
        labels.push("stereo");
    }
    if surround {
        labels.push("surround");
    }
    if ambisonic {
        labels.push("ambisonic");
    }
    labels
}

/// Asks the host for a main-thread callback, from any thread, the audio thread included: no lock
/// and no allocation. `request_callback`, the only call made through the pointer, is thread-safe
/// in CLAP.
struct HostWaker {
    /// Null once the instance is destroyed.
    host: AtomicPtr<clap_host>,
    /// Threads inside [`Self::wake`], for [`Self::close`] to wait for.
    inside: AtomicU32,
}

impl HostWaker {
    fn wake(&self) {
        // SeqCst with `close`: either it sees this thread inside, or this thread sees null.
        self.inside.fetch_add(1, Ordering::SeqCst);
        let host = self.host.load(Ordering::SeqCst);
        if !host.is_null() {
            if let Some(callback) = unsafe { (*host).request_callback } {
                unsafe { callback(host) };
            }
        }
        self.inside.fetch_sub(1, Ordering::SeqCst);
    }

    /// Main thread: when this returns, no call reaches the host any more.
    fn close(&self) {
        self.host.store(std::ptr::null_mut(), Ordering::SeqCst);
        while self.inside.load(Ordering::SeqCst) != 0 {
            std::thread::yield_now();
        }
    }
}

fn spawn(mut inner: Box<dyn Plugin>, host: *const clap_host) -> *const clap_plugin {
    let bus_list = inner.bus_list();
    // A list is the same for every layout, so a bus CLAP cannot describe (a surround bed with
    // channels that have no CLAP id) leaves nothing to offer: no instance, where a layout
    // alone would only be left out of the configs. (`BusList::new` holds a side to 64 channels.)
    if let Some(list) = bus_list {
        let ok = |bus: &openplugin_core::BusInfo| bus.channels() > 0 && (bus.layout.kind() != PortKind::Surround || bus.layout.clap_expressible());
        if !list.inputs().iter().chain(list.outputs()).all(ok) {
            return std::ptr::null();
        }
    }
    let first = inner.supported_layouts().first().copied().unwrap_or(IoConfig::STEREO);
    let mut layout_index = starting_layout(inner.as_ref());
    if layout_index != 0 && !inner.set_layout(inner.supported_layouts()[layout_index as usize]) {
        layout_index = 0;
    }
    let main_ports = (first.input != SpeakerLayout::Absent, first.output != SpeakerLayout::Absent);
    let notifier = HostNotifier::new();
    inner.set_host_notifier(notifier.clone());
    let info = inner.info();
    let labels = feature_labels(inner.as_ref());
    let reported_latency = inner.latency().min(u32::MAX as usize) as u32;
    let reported_tail = inner.tail().to_clap_samples();
    let mut strings = vec![
        cstring(clap_plugin_id(inner.as_ref())),
        cstring(info.name),
        cstring(info.vendor),
        cstring(info.url),
        cstring(info.url),
        cstring(info.email),
        cstring(info.version),
        cstring(info.name),
    ];
    for label in labels {
        strings.push(cstring(label));
    }
    // The same features as the factory's descriptor (`publish`), ARA included.
    #[cfg(target_os = "macos")]
    if ara::loaded().is_some() {
        strings.push(cstring("ara:supported"));
    }
    let plane = Arc::new(ParamPlane::new(info));
    plane.seed_from(inner.as_ref());
    let param_count = plane.len();
    let cursor = ParamCursor::new(param_count);
    let has_chunk = has_state_chunk(inner.as_mut());
    let presets = collect_clap_presets(inner.as_ref());
    // Session data: the plugin's own `set`, from any thread, asks for a main-thread callback,
    // which tells the host its state changed (`mark_dirty` is main-thread only).
    let session_data = SessionData::new();
    session_data.set_parameters_only(!has_chunk);
    let waker = Arc::new(HostWaker { host: AtomicPtr::new(host.cast_mut()), inside: AtomicU32::new(0) });
    session_data.set_change_hook({
        let waker = Arc::clone(&waker);
        move || waker.wake()
    });
    inner.set_session_data(session_data.clone());
    let editor_state = inner.editor_state();
    let expressions = inner.note_expressions();
    let mpe = MpeReceiver::for_plugin(inner.as_ref());
    let flush_denormals = inner.flush_denormals();
    // The further buses of a list have no 64-bit call: such a plugin is offered as 32-bit.
    let wide = inner.supports_f64() && inner.bus_list().is_none();
    notifier.set_wake({
        let waker = Arc::clone(&waker);
        move || waker.wake()
    });
    // What the plugin set while it was made is no change of the project. After `set_wake`: a
    // change left pending without a wake would keep every later one from waking the host.
    notifier.take_some(HostNotifier::STATE);
    let instance = Box::new(Instance {
        plugin: clap_plugin {
            desc: std::ptr::null(),
            plugin_data: std::ptr::null_mut(),
            init: Some(plugin_init),
            destroy: Some(plugin_destroy),
            activate: Some(plugin_activate),
            deactivate: Some(plugin_deactivate),
            start_processing: Some(plugin_start),
            stop_processing: Some(plugin_stop),
            reset: Some(plugin_reset),
            process: Some(plugin_process),
            get_extension: Some(plugin_extension),
            on_main_thread: Some(plugin_main_thread),
        },
        desc: clap_plugin_descriptor {
            clap_version: CLAP_VERSION,
            id: std::ptr::null(),
            name: std::ptr::null(),
            vendor: std::ptr::null(),
            url: std::ptr::null(),
            manual_url: std::ptr::null(),
            support_url: std::ptr::null(),
            version: std::ptr::null(),
            description: std::ptr::null(),
            features: std::ptr::null(),
        },
        strings,
        feature_ptrs: Vec::new(),
        inner,
        presets,
        snapshot: ParamPlane::new(info),
        plane_epoch: AtomicU32::new(0),
        gate: PluginGate::new(),
        state_lock: Mutex::new(()),
        has_chunk,
        info,
        ids: Arc::new(ParamIdMap::new(info.params, PinFormat::Clap)),
        plane,
        cursor,
        gestures: Arc::new(GestureQueue::new(GESTURE_CAPACITY)),
        editor_state,
        host_params: std::ptr::null(),
        track_info: None,
        #[cfg(all(feature = "editor", any(target_os = "macos", target_os = "linux", windows)))]
        gui: None,
        meters: Seqlock::new(MeterFrame::SILENT),
        levels: Arc::new(MeterRelay::new()),
        bus_meters: Seqlock::new(BusMeters::SILENT),
        sched: [Sched::empty(); MAX_SCHED],
        sched_count: 0,
        carried: 0,
        overflow: vec![OverflowSlot { epoch: 0, value: 0.0 }; param_count],
        overflow_touched: Vec::with_capacity(param_count),
        overflow_epoch: 0,
        expressions,
        mpe,
        long_in: LongQueue::new(),
        long_out: LongQueue::new(),
        midi_out: Vec::with_capacity(MIDI_OUT_MAX),
        buffers: Vec::new(),
        sidechain: Vec::new(),
        wide,
        buffers64: Vec::new(),
        sidechain64: Vec::new(),
        bus_list,
        aux_out: Vec::new(),
        aux_ports: AuxPorts::NONE,
        main_ports,
        sample_rate: 48_000.0,
        max_block: 0,
        host,
        reported_latency,
        read_latency: AtomicU32::new(reported_latency),
        notifier,
        restart_requested: AtomicBool::new(false),
        latency_moved: AtomicBool::new(false),
        offline: AtomicBool::new(false),
        fresh: AtomicBool::new(false),
        reset_pending: AtomicBool::new(false),
        prepared: None,
        callback_requested: AtomicBool::new(false),
        session_data,
        waker,
        reported_tail,
        layout_index,
        activated: false,
        poisoned: AtomicBool::new(false),
        flush_denormals,
        ara: AraState::default(),
    });
    let raw = Box::into_raw(instance);
    unsafe {
        let inst = &mut *raw;
        inst.plugin.plugin_data = raw as *mut c_void;
        inst.feature_ptrs = inst.strings[8..].iter().map(|text| text.as_ptr()).collect();
        inst.feature_ptrs.push(std::ptr::null());
        let s = |i: usize| inst.strings[i].as_ptr();
        inst.desc = clap_plugin_descriptor {
            clap_version: CLAP_VERSION,
            id: s(0),
            name: s(1),
            vendor: s(2),
            url: s(3),
            manual_url: s(4),
            support_url: s(5),
            version: s(6),
            description: s(7),
            features: inst.feature_ptrs.as_ptr(),
        };
        inst.plugin.desc = &inst.desc;
        &inst.plugin
    }
}

/// In-process CLAP instance. Dropping it calls the same `destroy` a host calls.
pub struct ClapAdapter<P: Plugin> {
    raw: *const clap_plugin,
    _plugin: PhantomData<P>,
}

impl<P: Plugin + 'static> ClapAdapter<P> {
    pub fn new(inner: P) -> Self {
        let raw = spawn(Box::new(inner), std::ptr::null());
        unsafe {
            if let Some(init) = (*raw).init {
                init(raw);
            }
        }
        Self { raw, _plugin: PhantomData }
    }

    /// The same, with a host the plugin calls back (extensions, requests). The host
    /// must outlive the adapter.
    ///
    /// # Safety
    /// `host` is a valid `clap_host` for as long as the adapter lives.
    pub unsafe fn with_host(inner: P, host: *const clap_host) -> Self {
        let raw = spawn(Box::new(inner), host);
        unsafe {
            if let Some(init) = (*raw).init {
                init(raw);
            }
        }
        Self { raw, _plugin: PhantomData }
    }

    pub fn as_plugin(&self) -> *const clap_plugin {
        self.raw
    }

    /// One field of the instance by its address, never a reference to the whole instance:
    /// `process` may hold that on the audio thread meanwhile.
    fn field<T>(&self, at: impl FnOnce(*mut Instance) -> *const T) -> Option<&T> {
        unsafe { state_target(self.raw) }.map(|raw| unsafe { &*at(raw) })
    }

    /// Last meter frame published by `process`.
    pub fn meters(&self) -> MeterFrame {
        self.field(|raw| unsafe { std::ptr::addr_of!((*raw).meters) }).map(|meters| meters.read()).unwrap_or(MeterFrame::SILENT)
    }

    pub fn bus_meters(&self) -> BusMeters {
        self.field(|raw| unsafe { std::ptr::addr_of!((*raw).bus_meters) }).map(|meters| meters.read()).unwrap_or(BusMeters::SILENT)
    }

    /// What the engine shares with its editor ([`Plugin::editor_state`]).
    pub fn editor_state(&self) -> Option<EditorState> {
        self.field(|raw| unsafe { std::ptr::addr_of!((*raw).editor_state) }).and_then(Clone::clone)
    }

    /// Blocks passed through dry because a state call held the plugin
    /// (`openplugin_core::gate`). For tests.
    pub fn dry_blocks(&self) -> u64 {
        // The gate by its address: `process` may hold the instance meanwhile.
        self.field(|raw| unsafe { std::ptr::addr_of!((*raw).gate) }).map_or(0, PluginGate::dry_blocks)
    }

    /// Blocks whose first compare-exchange at the gate failed: a call held the plugin, had
    /// announced itself or only raised its soft bit, even one that cleared at once
    /// (`PluginGate::waited_blocks`). For tests.
    pub fn waited_blocks(&self) -> u64 {
        self.field(|raw| unsafe { std::ptr::addr_of!((*raw).gate) }).map_or(0, PluginGate::waited_blocks)
    }

    /// The plugin's parameter plane, as the host and the editor see it.
    pub fn plane(&self) -> Option<Arc<ParamPlane>> {
        self.field(|raw| unsafe { std::ptr::addr_of!((*raw).plane) }).cloned()
    }

    /// The host side of an editor: gestures go where `clap.gui` would send
    /// them. For tests that drive an editor without a window.
    pub fn editor_host(&self) -> Option<openplugin_core::EditorHost> {
        instance(self.raw).map(|inst| editor_host_for(inst))
    }

    pub fn activate(&mut self, sample_rate: f64, min_frames: u32, max_frames: u32) -> bool {
        unsafe { (*self.raw).activate.map(|activate| activate(self.raw, sample_rate, min_frames, max_frames)).unwrap_or(false) }
    }
}

impl<P: Plugin> Drop for ClapAdapter<P> {
    fn drop(&mut self) {
        if self.raw.is_null() {
            return;
        }
        unsafe {
            if let Some(destroy) = (*self.raw).destroy {
                destroy(self.raw);
            }
        }
        self.raw = std::ptr::null();
    }
}

unsafe extern "C" fn factory_count(_factory: *const clap_plugin_factory) -> u32 {
    if creator().is_some() { 1 } else { 0 }
}

unsafe extern "C" fn factory_descriptor(_factory: *const clap_plugin_factory, index: u32) -> *const clap_plugin_descriptor {
    guarded(std::ptr::null(), std::ptr::null(), || {
        if index != 0 {
            return std::ptr::null();
        }
        publish().map(|published| &published.desc as *const clap_plugin_descriptor).unwrap_or(std::ptr::null())
    })
}

unsafe extern "C" fn factory_create(_factory: *const clap_plugin_factory, host: *const clap_host, plugin_id: *const c_char) -> *const clap_plugin {
    guarded(std::ptr::null(), std::ptr::null(), || {
        let Some(create) = creator() else { return std::ptr::null() };
        let Some(published) = publish() else { return std::ptr::null() };
        if plugin_id.is_null() {
            return std::ptr::null();
        }
        let requested = unsafe { CStr::from_ptr(plugin_id) };
        let published_id = unsafe { CStr::from_ptr(published.desc.id) };
        if requested != published_id {
            return std::ptr::null();
        }
        spawn(create(), host)
    })
}

/// ARA 2 for CLAP (macOS). The `.clap` carries `libOpenPluginARA.dylib` in its Resources (built
/// from OpenPluginSDK `native/ara`, `build_plugin.sh --ara-sdk`); this entry loads it, and gives it
/// the plugin's identity and its `op_ara_analyze` / `op_ara_url` exports. Without the library or
/// the exports the plugin is a plain CLAP.
#[cfg(target_os = "macos")]
mod ara {
    use std::ffi::{c_char, c_void, CStr, CString};
    use std::sync::OnceLock;

    /// ARA_API/ARACLAP.h: CLAP_EXT_ARA_FACTORY and CLAP_EXT_ARA_PLUGINEXTENSION, and the draft
    /// IDs hosts of the draft used (the `_COMPAT` names).
    pub const FACTORY_IDS: [&[u8]; 2] = [b"org.ara-audio.ara.factory/2\0", b"org.ara-audio.ara.factory.draft/2\0"];
    pub const EXT_PLUGIN_IDS: [&[u8]; 2] = [b"org.ara-audio.ara.pluginextension/2\0", b"org.ara-audio.ara.pluginextension.draft/2\0"];

    #[repr(C)]
    struct DlInfo {
        fname: *const c_char,
        fbase: *mut c_void,
        sname: *const c_char,
        saddr: *mut c_void,
    }
    unsafe extern "C" {
        fn dlopen(path: *const c_char, mode: i32) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dladdr(addr: *const c_void, info: *mut DlInfo) -> i32;
    }
    const RTLD_LAZY: i32 = 0x1;
    const RTLD_LOCAL: i32 = 0x4;
    const RTLD_NOLOAD: i32 = 0x10;

    use openplugin_host::ara as abi;

    type Analyze = unsafe extern "C" fn(*const c_char, u32, u64, f64, *const *const f32);
    type Select = unsafe extern "C" fn(*const *const c_char, u32);
    /// `OpAraClapInit` of `native/ara/ara_c.cpp`, third version: the ABI 11 calls follow the
    /// selection, so the library keeps the plugin's model of the document and its links.
    #[repr(C)]
    struct Init {
        struct_size: u32,
        name: *const c_char,
        vendor: *const c_char,
        version: *const c_char,
        id: *const c_char,
        url: *const c_char,
        analyze: Option<Analyze>,
        select: Option<Select>,
        document: Option<unsafe extern "C" fn(u64, u32, *const abi::OpAraHost)>,
        source: Option<unsafe extern "C" fn(u64, u32, *const abi::OpAraSource)>,
        region: Option<unsafe extern "C" fn(u64, u32, *const abi::OpAraRegion)>,
        link_new: Option<extern "C" fn() -> u64>,
        link_free: Option<extern "C" fn(u64)>,
        link_bind: Option<extern "C" fn(u64, u64, u32, u32)>,
        link_assign: Option<unsafe extern "C" fn(u64, u32, *const u64, usize, *const u64, usize)>,
        archive_store: Option<unsafe extern "C" fn(u64, u32, *const u64, usize, Option<abi::OpAraWrite>, *mut c_void) -> u32>,
        archive_restore: Option<unsafe extern "C" fn(u64, u32, *const u8, usize, Option<abi::OpAraMap>, *mut c_void) -> u32>,
        /// Fourth version (ABI 15): a source at another sample rate.
        resample: Option<unsafe extern "C" fn(*const f32, u64, f64, f64, *mut f32, u64) -> u64>,
    }
    unsafe extern "C" fn resample(input: *const f32, frames: u64, from: f64, to: f64, out: *mut f32, capacity: u64) -> u64 {
        unsafe { crate::shell::ara_resample_raw(input, frames, from, to, out, capacity) }
    }

    pub struct Lib {
        pub factory: unsafe extern "C" fn() -> *const c_void,
        pub ext_new: unsafe extern "C" fn() -> *mut c_void,
        pub ext_delete: unsafe extern "C" fn(*mut c_void),
        pub bind: unsafe extern "C" fn(*mut c_void, *mut c_void, u32, u32) -> *const c_void,
        pub enable: unsafe extern "C" fn(*mut c_void, f64, i32) -> i32,
        pub render: unsafe extern "C" fn(*mut c_void, *const *mut f32, i64, i64, i32) -> i32,
        /// The instance's link after `bind` (ABI 11); absent in a library from before it.
        pub link: Option<unsafe extern "C" fn(*mut c_void) -> u64>,
        pub plugin_id: CString,
    }
    // Function pointers and an owned string, set once.
    unsafe impl Send for Lib {}
    unsafe impl Sync for Lib {}

    static LIB: OnceLock<Option<Lib>> = OnceLock::new();

    /// Loads the library once. `identity`: id, name, vendor, version, url.
    pub fn lib(identity: [&CStr; 5]) -> Option<&'static Lib> {
        LIB.get_or_init(|| unsafe { load(identity) }).as_ref()
    }

    pub fn loaded() -> Option<&'static Lib> {
        LIB.get().and_then(|lib| lib.as_ref())
    }

    unsafe fn sym<T: Copy>(handle: *mut c_void, name: &CStr) -> Option<T> {
        let p = unsafe { dlsym(handle, name.as_ptr()) };
        if p.is_null() { None } else { Some(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&p) }) }
    }

    unsafe fn load(identity: [&CStr; 5]) -> Option<Lib> {
        let mut info = DlInfo { fname: std::ptr::null(), fbase: std::ptr::null_mut(), sname: std::ptr::null(), saddr: std::ptr::null_mut() };
        if unsafe { dladdr(load as *const c_void, &mut info) } == 0 || info.fname.is_null() {
            return None;
        }
        let me = unsafe { CStr::from_ptr(info.fname) }.to_str().ok()?;
        // Contents/MacOS/<binary> -> Contents/Resources/libOpenPluginARA.dylib
        let path = std::path::Path::new(me).parent()?.parent()?.join("Resources/libOpenPluginARA.dylib");
        if !path.is_file() {
            return None;
        }
        let own = unsafe { dlopen(info.fname, RTLD_LAZY | RTLD_NOLOAD) };
        if own.is_null() {
            return None;
        }
        let analyze: Analyze = unsafe { sym(own, c"op_ara_analyze") }?;
        let url_fn: unsafe extern "C" fn() -> *const c_char = unsafe { sym(own, c"op_ara_url") }?;
        let select: Option<Select> = unsafe { sym(own, c"op_ara_select") };
        let cpath = CString::new(path.to_str()?).ok()?;
        let handle = unsafe { dlopen(cpath.as_ptr(), RTLD_LAZY | RTLD_LOCAL) };
        if handle.is_null() {
            return None;
        }
        let init: unsafe extern "C" fn(*const Init) -> i32 = unsafe { sym(handle, c"op_ara_clap_init") }?;
        let url = unsafe { url_fn() };
        let data = Init {
            struct_size: std::mem::size_of::<Init>() as u32,
            name: identity[1].as_ptr(),
            vendor: identity[2].as_ptr(),
            version: identity[3].as_ptr(),
            id: identity[0].as_ptr(),
            url: if url.is_null() { identity[4].as_ptr() } else { url },
            analyze: Some(analyze),
            select,
            document: Some(abi::document_event),
            source: Some(abi::source_event),
            region: Some(abi::region_event),
            link_new: Some(abi::link_new),
            link_free: Some(abi::link_free),
            link_bind: Some(abi::link_bind),
            link_assign: Some(abi::link_assign),
            archive_store: Some(abi::archive_store),
            archive_restore: Some(abi::archive_restore),
            resample: Some(resample),
        };
        // The library copies the strings.
        if unsafe { init(&data) } == 0 {
            return None;
        }
        Some(Lib {
            factory: unsafe { sym(handle, c"op_ara_clap_factory") }?,
            ext_new: unsafe { sym(handle, c"op_ara_clap_ext_new") }?,
            ext_delete: unsafe { sym(handle, c"op_ara_clap_ext_delete") }?,
            bind: unsafe { sym(handle, c"op_ara_clap_bind") }?,
            enable: unsafe { sym(handle, c"op_ara_clap_enable") }?,
            render: unsafe { sym(handle, c"op_ara_clap_render") }?,
            link: unsafe { sym(handle, c"op_ara_clap_link") },
            plugin_id: identity[0].to_owned(),
        })
    }
}

/// `clap_ara_factory` (ARA_API/ARACLAP.h).
#[cfg(target_os = "macos")]
#[repr(C)]
struct AraFactory {
    get_factory_count: Option<unsafe extern "C" fn(*const AraFactory) -> u32>,
    get_ara_factory: Option<unsafe extern "C" fn(*const AraFactory, u32) -> *const c_void>,
    get_plugin_id: Option<unsafe extern "C" fn(*const AraFactory, u32) -> *const c_char>,
}

/// `clap_ara_plugin_extension` (ARA_API/ARACLAP.h).
#[cfg(target_os = "macos")]
#[repr(C)]
struct AraPluginExt {
    get_factory: Option<unsafe extern "C" fn(*const clap_plugin) -> *const c_void>,
    bind_to_document_controller: Option<unsafe extern "C" fn(*const clap_plugin, *mut c_void, u32, u32) -> *const c_void>,
}

#[cfg(target_os = "macos")]
static ARA_FACTORY: AraFactory =
    AraFactory { get_factory_count: Some(ara_factory_count), get_ara_factory: Some(ara_factory_get), get_plugin_id: Some(ara_factory_plugin_id) };

#[cfg(target_os = "macos")]
static ARA_PLUGIN_EXT: AraPluginExt = AraPluginExt { get_factory: Some(ara_plugin_factory), bind_to_document_controller: Some(ara_plugin_bind) };

#[cfg(target_os = "macos")]
unsafe extern "C" fn ara_factory_count(_f: *const AraFactory) -> u32 {
    if ara::loaded().is_some() { 1 } else { 0 }
}

#[cfg(target_os = "macos")]
unsafe extern "C" fn ara_factory_get(_f: *const AraFactory, index: u32) -> *const c_void {
    match (index, ara::loaded()) {
        (0, Some(lib)) => unsafe { (lib.factory)() },
        _ => std::ptr::null(),
    }
}

#[cfg(target_os = "macos")]
unsafe extern "C" fn ara_factory_plugin_id(_f: *const AraFactory, index: u32) -> *const c_char {
    match (index, ara::loaded()) {
        (0, Some(lib)) => lib.plugin_id.as_ptr(),
        _ => std::ptr::null(),
    }
}

#[cfg(target_os = "macos")]
unsafe extern "C" fn ara_plugin_factory(_plugin: *const clap_plugin) -> *const c_void {
    ara::loaded().map(|lib| unsafe { (lib.factory)() }).unwrap_or(std::ptr::null())
}

/// Binds the instance to the host's ARA document (before `activate`, main thread).
#[cfg(target_os = "macos")]
unsafe extern "C" fn ara_plugin_bind(plugin: *const clap_plugin, document: *mut c_void, known: u32, assigned: u32) -> *const c_void {
    guarded(std::ptr::null(), std::ptr::null(), || {
        let (Some(instance), Some(lib)) = (instance(plugin), ara::loaded()) else { return std::ptr::null() };
        if instance.ara.ext.is_null() {
            instance.ara.ext = unsafe { (lib.ext_new)() };
        }
        if instance.ara.ext.is_null() {
            return std::ptr::null();
        }
        let bound = unsafe { (lib.bind)(instance.ara.ext, document, known, assigned) };
        // ABI 11: the plugin learns its binding (Plugin::set_ara), taken between blocks like a
        // state call. The binding comes before `activate`, so no block waits.
        let link = lib.link.map_or(0, |link| unsafe { link(instance.ara.ext) });
        if let (false, Some(link)) = (bound.is_null(), openplugin_core::ara::entry::link(link)) {
            ara_give_link(plugin, link);
        }
        bound
    })
}

/// Hands the plugin its ARA link on the main thread, between blocks.
#[cfg(target_os = "macos")]
fn ara_give_link(plugin: *const clap_plugin, link: openplugin_core::ara::Link) {
    let Some(raw) = (unsafe { state_target(plugin) }) else { return };
    // The fields by their addresses, never the whole instance (as in `track_info_changed`).
    let Some(_serial) = serial_state(unsafe { &*std::ptr::addr_of!((*raw).state_lock) }) else { return };
    let gate = unsafe { &*std::ptr::addr_of!((*raw).gate) };
    if let Some(_held) = gate.enter_state(STATE_WAIT) {
        unsafe { &mut *std::ptr::addr_of_mut!((*raw).inner) }.set_ara(link);
    }
}

/// At activation: a playback renderer gets its buffers and the delay a renderer-only instance
/// passes the regions through (the reported latency, as the host compensates it).
#[cfg(target_os = "macos")]
fn ara_activate(instance: &mut Instance, rate: f64, channels: usize, max_block: usize) {
    instance.ara.rendering = false;
    let Some(lib) = ara::loaded() else { return };
    if instance.ara.ext.is_null() || unsafe { (lib.enable)(instance.ara.ext, rate, channels as i32) } != 1 {
        return;
    }
    instance.ara.rendering = true;
    instance.ara.buf = vec![vec![0.0; max_block]; channels];
    instance.ara.ptrs = instance.ara.buf.iter_mut().map(|c| c.as_mut_ptr()).collect();
    instance.ara.delay_len = instance.reported_latency as usize;
    instance.ara.delay = vec![vec![0.0; instance.ara.delay_len + 1]; channels];
    instance.ara.delay_pos = 0;
}

#[cfg(target_os = "macos")]
enum AraBlock {
    Host,
    Process,
    Through,
}

/// Renders the host's regions into the ARA buffers: `Process` to process them, `Through` for a
/// renderer-only instance, `Host` when the instance is not a renderer (the host's input stands).
#[cfg(target_os = "macos")]
fn ara_render(instance: &mut Instance, process: &clap_process, frames: usize) -> AraBlock {
    let Some(lib) = ara::loaded() else { return AraBlock::Host };
    if !instance.ara.rendering || instance.ara.buf.first().is_none_or(|c| c.len() < frames) {
        return AraBlock::Host;
    }
    // The plugin's transport says the same (block_position).
    let (playing, position) = block_position(process.transport, process.steady_time, instance.sample_rate);
    match unsafe { (lib.render)(instance.ara.ext, instance.ara.ptrs.as_ptr(), position, frames as i64, i32::from(playing)) } {
        1 => AraBlock::Process,
        2 => AraBlock::Through,
        _ => AraBlock::Host,
    }
}

/// A renderer-only instance: the rendered regions, delayed by the reported latency, to the output.
#[cfg(target_os = "macos")]
fn ara_pass_through(instance: &mut Instance, output: &mut clap_audio_buffer, frames: usize) {
    let len = instance.ara.delay_len + 1;
    let start = instance.ara.delay_pos;
    for c in 0..(output.channel_count as usize) {
        let dst = unsafe { *output.data32.add(c) };
        if dst.is_null() {
            continue;
        }
        let out = unsafe { std::slice::from_raw_parts_mut(dst, frames) };
        let Some(src) = instance.ara.buf.get(c) else {
            out.fill(0.0);
            continue;
        };
        let delay = &mut instance.ara.delay[c];
        let mut pos = start;
        for (o, &x) in out.iter_mut().zip(&src[..frames]) {
            delay[pos] = x;
            let read = (pos + 1) % len;
            *o = if len == 1 { x } else { delay[read] };
            pos = (pos + 1) % len;
        }
    }
    instance.ara.delay_pos = (start + frames) % len;
}

static FACTORY: clap_plugin_factory =
    clap_plugin_factory { get_plugin_count: Some(factory_count), get_plugin_descriptor: Some(factory_descriptor), create_plugin: Some(factory_create) };

/// `clap_entry.get_factory`. Returns the plugin factory after [`set_creator`].
///
/// # Safety
/// `factory_id` is null or a NUL-terminated string owned by the host and
/// valid for the call.
pub unsafe extern "C" fn entry_get_factory(factory_id: *const c_char) -> *const c_void {
    if factory_id.is_null() {
        return std::ptr::null();
    }
    let id = unsafe { CStr::from_ptr(factory_id) }.to_bytes_with_nul();
    if id == FACTORY_ID {
        return &FACTORY as *const clap_plugin_factory as *const c_void;
    }
    if id == FACTORY_PRESET_DISCOVERY || id == FACTORY_PRESET_DISCOVERY_COMPAT {
        if discovery().is_some() {
            return &PRESET_DISCOVERY_FACTORY as *const clap_preset_discovery_factory as *const c_void;
        }
        return std::ptr::null();
    }
    #[cfg(target_os = "macos")]
    if ara::FACTORY_IDS.contains(&id) && publish().is_some() && ara::loaded().is_some() {
        return &ARA_FACTORY as *const AraFactory as *const c_void;
    }
    std::ptr::null()
}

/// `clap_entry.deinit`. Nothing to release.
///
/// # Safety
/// Called by the CLAP host on unload; it has no preconditions.
pub unsafe extern "C" fn entry_deinit() {}

/// What an editor's gestures do in CLAP: store the value in the plane, queue
/// the gesture for the host, and ask the host to collect it.
fn editor_host_for(instance: &Instance) -> openplugin_core::EditorHost {
    #[derive(Clone, Copy)]
    struct Link(*const clap_host, *const clap_host_params);
    let link = Link(instance.host, instance.host_params);
    let plane = instance.plane.clone();
    let queue = instance.gestures.clone();
    let host = instance.host;
    // A right click on a control asks the host for its menu on that parameter.
    let ids = instance.ids.clone();
    let menu = move |param: u32, x: i32, y: i32| ids.id(param as usize).is_some_and(|id| host_context_popup(host, id, x, y));
    openplugin_core::EditorHost::new(move |gesture| {
        let link = link;
        if let Gesture::Perform(id, value) = gesture {
            if !plane.store(id as usize, value) {
                return;
            }
        }
        queue.push(gesture);
        // `request_flush` is for any thread but the audio thread; this is the main thread.
        if let Some(params) = unsafe { link.1.as_ref() } {
            if let Some(flush) = params.request_flush {
                unsafe { flush(link.0) };
            }
        }
    })
    .with_context_menu(menu)
}

#[cfg(all(feature = "editor", windows))]
#[path = "clap_gui_win32.rs"]
mod gui;

#[cfg(all(feature = "editor", target_os = "macos"))]
mod gui {
    //! `clap.gui` on macOS: the editor in an `NSView`, embedded. The window
    //! is as resizable as the editor says: `can_resize`, `get_resize_hints`,
    //! `adjust_size` and `set_size` follow its `SizeRange`, and the editor can
    //! ask the host for a size through `clap_host_gui::request_resize`.
    use super::*;
    use openplugin_core::{Editor, ValueMirror};
    use openplugin_core::editor::SizeRange;
    use openplugin_dri::cocoa::EditorView;

    pub(super) struct Gui {
        pub(super) view: EditorView,
    }

    fn is_cocoa(api: *const c_char, floating: bool) -> bool {
        !api.is_null() && !floating && unsafe { CStr::from_ptr(api) }.to_bytes_with_nul() == WINDOW_API_COCOA
    }

    unsafe extern "C" fn is_api_supported(_plugin: *const clap_plugin, api: *const c_char, floating: bool) -> bool {
        guarded(std::ptr::null(), false, || is_cocoa(api, floating))
    }

    unsafe extern "C" fn get_preferred_api(_plugin: *const clap_plugin, api: *mut *const c_char, floating: *mut bool) -> bool {
        guarded(std::ptr::null(), false, || {
            if api.is_null() || floating.is_null() {
                return false;
            }
            unsafe {
                *api = WINDOW_API_COCOA.as_ptr() as *const c_char;
                *floating = false;
            }
            true
        })
    }

    unsafe extern "C" fn create(plugin: *const clap_plugin, api: *const c_char, floating: bool) -> bool {
        guarded(std::ptr::null(), false, || {
            if !is_cocoa(api, floating) {
                return false;
            }
            let Some(instance) = instance(plugin) else { return false };
            let Some(factory) = editor_factory() else { return false };
            instance.gui = None;
            // The host's gui extension, if any: how the editor asks for a size.
            let host = instance.host;
            let host_gui = host_call(host, EXT_GUI) as *const clap_host_gui;
            let request = move |w: u32, h: u32| -> bool {
                let Some(gui) = (unsafe { host_gui.as_ref() }) else { return false };
                match gui.request_resize {
                    Some(f) => unsafe { f(host, w, h) },
                    None => false,
                }
            };
            let Some(mut editor) = factory(editor_host_for(instance).with_resize(request)) else { return false };
            editor.bind(instance.editor_state.clone());
            if let Some(info) = instance.track_info.as_ref() {
                editor.track_info(info);
            }
            let plane = instance.plane.clone();
            let mut mirror = ValueMirror::new(plane.len());
            // The current values before the first frame, then whatever changes.
            mirror.update(editor.as_mut(), |i| plane.load(i));
            let levels = instance.levels.clone();
            levels.take(); // what piled up while no editor was open
            let poll = Box::new(move |editor: &mut dyn Editor| {
                mirror.update(editor, |i| plane.load(i));
                levels.show(editor);
            });
            match EditorView::new(editor, Some(poll)) {
                Some(view) => {
                    instance.gui = Some(Gui { view });
                    true
                }
                None => false,
            }
        })
    }

    unsafe extern "C" fn destroy(plugin: *const clap_plugin) {
        guarded(std::ptr::null(), (), || {
            if let Some(instance) = instance(plugin) {
                instance.gui = None;
            }
        })
    }

    unsafe extern "C" fn set_scale(_plugin: *const clap_plugin, _scale: f64) -> bool {
        guarded(std::ptr::null(), false, || {
            // Cocoa works in points; the view reads the backing scale itself.
            false
        })
    }

    fn size(plugin: *const clap_plugin) -> Option<(u32, u32)> {
        instance(plugin).and_then(|inst| inst.gui.as_ref()).map(|gui| gui.view.size())
    }

    unsafe extern "C" fn get_size(plugin: *const clap_plugin, width: *mut u32, height: *mut u32) -> bool {
        guarded(std::ptr::null(), false, || {
            let Some((w, h)) = size(plugin) else { return false };
            if width.is_null() || height.is_null() {
                return false;
            }
            unsafe {
                *width = w;
                *height = h;
            }
            true
        })
    }

    fn range(plugin: *const clap_plugin) -> Option<SizeRange> {
        instance(plugin).and_then(|inst| inst.gui.as_ref()).map(|gui| gui.view.size_range())
    }

    unsafe extern "C" fn can_resize(plugin: *const clap_plugin) -> bool {
        guarded(std::ptr::null(), false, || range(plugin).is_some_and(|r| !r.is_fixed()))
    }

    unsafe extern "C" fn get_resize_hints(plugin: *const clap_plugin, hints: *mut clap_gui_resize_hints) -> bool {
        guarded(std::ptr::null(), false, || {
            let Some(r) = range(plugin) else { return false };
            if hints.is_null() || r.is_fixed() {
                return false;
            }
            let (aw, ah) = r.aspect_ratio().unwrap_or((0, 0));
            unsafe {
                *hints = clap_gui_resize_hints {
                    can_resize_horizontally: r.can_resize_horizontally(),
                    can_resize_vertically: r.can_resize_vertically(),
                    preserve_aspect_ratio: aw > 0,
                    aspect_ratio_width: aw,
                    aspect_ratio_height: ah,
                };
            }
            true
        })
    }

    /// The size nearest to the one proposed that the editor takes.
    unsafe extern "C" fn adjust_size(plugin: *const clap_plugin, width: *mut u32, height: *mut u32) -> bool {
        guarded(std::ptr::null(), false, || {
            let Some(r) = range(plugin) else { return false };
            if width.is_null() || height.is_null() {
                return false;
            }
            unsafe {
                let (w, h) = r.clamp(*width, *height);
                *width = w;
                *height = h;
            }
            true
        })
    }

    /// Take a size inside the editor's bounds. A fixed editor takes its own
    /// size only. The aspect is a hint (`adjust_size` gives sizes that keep
    /// it), so a size inside the bounds with another shape is taken too.
    unsafe extern "C" fn set_size(plugin: *const clap_plugin, width: u32, height: u32) -> bool {
        guarded(std::ptr::null(), false, || {
            let Some(inst) = instance(plugin) else { return false };
            let Some(gui) = inst.gui.as_ref() else { return false };
            if !gui.view.size_range().contains(width, height) {
                return false;
            }
            gui.view.resize(width, height);
            true
        })
    }

    unsafe extern "C" fn set_parent(plugin: *const clap_plugin, window: *const clap_window) -> bool {
        guarded(std::ptr::null(), false, || {
            let Some(gui) = instance(plugin).and_then(|inst| inst.gui.as_ref()) else { return false };
            if window.is_null() {
                return false;
            }
            unsafe { gui.view.attach((*window).ptr) }
        })
    }

    unsafe extern "C" fn set_transient(_plugin: *const clap_plugin, _window: *const clap_window) -> bool {
        false
    }

    unsafe extern "C" fn suggest_title(_plugin: *const clap_plugin, _title: *const c_char) {}

    unsafe extern "C" fn show(plugin: *const clap_plugin) -> bool {
        guarded(std::ptr::null(), false, || match instance(plugin).and_then(|inst| inst.gui.as_ref()) {
            Some(gui) => {
                gui.view.set_hidden(false);
                true
            }
            None => false,
        })
    }

    unsafe extern "C" fn hide(plugin: *const clap_plugin) -> bool {
        guarded(std::ptr::null(), false, || match instance(plugin).and_then(|inst| inst.gui.as_ref()) {
            Some(gui) => {
                gui.view.set_hidden(true);
                true
            }
            None => false,
        })
    }

    pub(super) static GUI: clap_plugin_gui = clap_plugin_gui {
        is_api_supported: Some(is_api_supported),
        get_preferred_api: Some(get_preferred_api),
        create: Some(create),
        destroy: Some(destroy),
        set_scale: Some(set_scale),
        get_size: Some(get_size),
        can_resize: Some(can_resize),
        get_resize_hints: Some(get_resize_hints),
        adjust_size: Some(adjust_size),
        set_size: Some(set_size),
        set_parent: Some(set_parent),
        set_transient: Some(set_transient),
        suggest_title: Some(suggest_title),
        show: Some(show),
        hide: Some(hide),
    };
}

#[cfg(all(feature = "editor", target_os = "linux"))]
#[path = "clap_gui_x11.rs"]
mod gui;

#[cfg(feature = "editor")]
#[doc(hidden)]
#[macro_export]
macro_rules! __export_clap_editor {
    ($plugin:ty, $editor:path) => {
        fn __openplugin_clap_create() -> ::std::boxed::Box<dyn $crate::__core::Plugin> {
            ::std::boxed::Box::new(<$plugin as ::std::default::Default>::default())
        }

        unsafe extern "C" fn __openplugin_clap_init(_path: *const ::std::ffi::c_char) -> bool {
            ::std::panic::catch_unwind(::std::panic::AssertUnwindSafe(|| {
                $crate::clap::set_creator(__openplugin_clap_create);
                $crate::clap::set_editor($editor);
                true
            }))
            .unwrap_or(false)
        }

        #[unsafe(no_mangle)]
        pub static clap_entry: $crate::clap_abi::clap_plugin_entry = $crate::clap_abi::clap_plugin_entry {
            clap_version: $crate::clap_abi::CLAP_VERSION,
            init: Some(__openplugin_clap_init),
            deinit: Some($crate::clap::entry_deinit),
            get_factory: Some($crate::clap::entry_get_factory),
        };
    };
}

#[cfg(not(feature = "editor"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __export_clap_editor {
    ($plugin:ty, $editor:path) => {
        ::core::compile_error!("enable the `editor` feature on openplugin-targets (or `dri` on openplugin) to export an editor");
    };
}

/// Export `clap_entry` from a cdylib. `$plugin` must implement [`Plugin`] and [`Default`].
///
/// The host calls `clap_entry.init`, which registers the plugin, then `get_factory`.
/// `export_clap!(P, editor = make_editor)` also offers `clap.gui` (Cocoa on macOS,
/// X11 on Linux, Win32 on Windows), with the editor `make_editor`
/// ([`openplugin_core::EditorFactory`]) returns.
///
/// Use it once per cdylib; a second use is a duplicate-symbol error. The host
/// picks the threads: `process` is the audio thread and does not allocate or
/// lock, and a panic in the plugin there gives a silent block. Every other call
/// is the main thread's. See the [crate example](crate#example).
#[macro_export]
macro_rules! export_clap {
    ($plugin:ty, editor = $editor:path) => {
        $crate::__export_clap_editor!($plugin, $editor);
    };
    ($plugin:ty) => {
        fn __openplugin_clap_create() -> ::std::boxed::Box<dyn $crate::__core::Plugin> {
            ::std::boxed::Box::new(<$plugin as ::std::default::Default>::default())
        }

        unsafe extern "C" fn __openplugin_clap_init(_path: *const ::std::ffi::c_char) -> bool {
            ::std::panic::catch_unwind(::std::panic::AssertUnwindSafe(|| {
                $crate::clap::set_creator(__openplugin_clap_create);
                true
            }))
            .unwrap_or(false)
        }

        #[unsafe(no_mangle)]
        pub static clap_entry: $crate::clap_abi::clap_plugin_entry = $crate::clap_abi::clap_plugin_entry {
            clap_version: $crate::clap_abi::CLAP_VERSION,
            init: Some(__openplugin_clap_init),
            deinit: Some($crate::clap::entry_deinit),
            get_factory: Some($crate::clap::entry_get_factory),
        };
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_number_grids_are_stepped() {
        let fine = ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db).with_steps(481);
        let odd_max = ParamInfo::new("threshold", "Threshold", -25.0, 0.1, 0.0, Unit::Db).with_steps(252);
        let whole = ParamInfo::new("mode", "Mode", -3.0, 3.0, 0.0, Unit::None).with_steps(7);
        let toggle = ParamInfo::new("on", "On", 0.0, 1.0, 0.0, Unit::Toggle);
        assert_eq!(clap_param_flags(&fine) & PARAM_IS_STEPPED, 0, "0.1 dB grid stays continuous");
        assert_eq!(clap_param_flags(&odd_max) & PARAM_IS_STEPPED, 0, "fractional maximum stays continuous");
        assert_ne!(clap_param_flags(&whole) & PARAM_IS_STEPPED, 0, "whole-number grid is stepped");
        assert_ne!(clap_param_flags(&toggle) & PARAM_IS_STEPPED, 0, "a toggle is stepped");
    }
    use openplugin_core::{Category, ParamInfo, PluginInfo, Taper, Unit};

    struct Gain {
        db: f32,
        linear: f32,
    }

    static PARAMS: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db).with_taper(Taper::Linear)];

    fn track(name: Option<&str>, colour: Option<u32>, kind: u32) -> TrackInfo {
        let mut info = TrackInfo::default();
        info.name = name.map(String::from);
        info.colour = colour;
        info.kind = kind;
        info
    }

    static INFO: PluginInfo = PluginInfo::new("com.opengrid.test.gain", "Test Gain", "OpenGrid", "0.1.0-beta.1", Category::Utility, &PARAMS)
        .with_url("https://github.com/MistaMin/OpenPluginSDK")
        .with_email("contact@mistamin.com");

    impl Plugin for Gain {
        fn info(&self) -> &'static PluginInfo {
            &INFO
        }
        fn prepare(&mut self, _: f32, _: usize, _: usize) {
            self.linear = 10f32.powf(self.db / 20.0);
        }
        fn reset(&mut self) {}
        fn set_param(&mut self, id: &str, value: f32) -> bool {
            if id != "gain" {
                return false;
            }
            self.db = PARAMS[0].clamp(value);
            self.linear = 10f32.powf(self.db / 20.0);
            true
        }
        fn param(&self, id: &str) -> Option<f32> {
            (id == "gain").then_some(self.db)
        }
        fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
            for channel in io {
                for sample in &mut channel[..frames] {
                    *sample *= self.linear;
                }
            }
        }
        fn save_state(&mut self) -> Option<Vec<u8>> {
            Some(self.db.to_le_bytes().to_vec())
        }
        fn load_state(&mut self, data: &[u8]) -> bool {
            let Ok(bytes) = <[u8; 4]>::try_from(data) else { return false };
            self.set_param("gain", f32::from_le_bytes(bytes))
        }
    }

    struct EventList {
        events: Vec<clap_event_param_value>,
    }

    unsafe extern "C" fn event_size(list: *const clap_input_events) -> u32 {
        unsafe { &*((*list).ctx as *const EventList) }.events.len() as u32
    }

    unsafe extern "C" fn event_get(list: *const clap_input_events, index: u32) -> *const clap_event_header {
        let list = unsafe { &*((*list).ctx as *const EventList) };
        list.events.get(index as usize).map(|event| &event.header as *const clap_event_header).unwrap_or(std::ptr::null())
    }

    #[test]
    fn host_creates_plugin_and_processes_audio() {
        set_creator(|| Box::new(Gain { db: 0.0, linear: 1.0 }));
        let factory = unsafe { entry_get_factory(c"clap.plugin-factory".as_ptr()) } as *const clap_plugin_factory;
        assert!(!factory.is_null());
        unsafe {
            assert_eq!((*factory).get_plugin_count.unwrap()(factory), 1);
            let desc = (*factory).get_plugin_descriptor.unwrap()(factory, 0);
            assert!(!desc.is_null());
            assert_eq!(CStr::from_ptr((*desc).id), c"com.opengrid.test.gain");
            assert!((*factory).create_plugin.unwrap()(factory, std::ptr::null(), c"nope".as_ptr()).is_null());
            let plugin = (*factory).create_plugin.unwrap()(factory, std::ptr::null(), (*desc).id);
            assert!(!plugin.is_null());
            assert!((*plugin).init.unwrap()(plugin));
            assert!((*plugin).activate.unwrap()(plugin, 48_000.0, 1, 64));

            let params = (*plugin).get_extension.unwrap()(plugin, c"clap.params".as_ptr()) as *const clap_plugin_params;
            assert!(!params.is_null());
            assert_eq!((*params).count.unwrap()(plugin), 1);
            let mut info = std::mem::zeroed::<clap_param_info>();
            assert!((*params).get_info.unwrap()(plugin, 0, &mut info));
            assert!((info.default_value - 0.0).abs() < 1e-6);
            assert_eq!(info.flags & PARAM_IS_AUTOMATABLE, PARAM_IS_AUTOMATABLE);

            let event = clap_event_param_value {
                header: clap_event_header { size: std::mem::size_of::<clap_event_param_value>() as u32, time: 0, space_id: 0, type_: EVENT_PARAM_VALUE, flags: 0 },
                param_id: 0,
                cookie: std::ptr::null_mut(),
                note_id: -1,
                port_index: -1,
                channel: -1,
                key: -1,
                value: 6.0,
            };
            let list = EventList { events: vec![event] };
            let input_events = clap_input_events { ctx: &list as *const EventList as *mut c_void, size: Some(event_size), get: Some(event_get) };

            let mut input = [0.5f32; 8];
            let mut output = [0.0f32; 8];
            let mut input_ptr = input.as_mut_ptr();
            let mut output_ptr = output.as_mut_ptr();
            let inputs = clap_audio_buffer { data32: &mut input_ptr, data64: std::ptr::null_mut(), channel_count: 1, latency: 0, constant_mask: 0 };
            let mut outputs = clap_audio_buffer { data32: &mut output_ptr, data64: std::ptr::null_mut(), channel_count: 1, latency: 0, constant_mask: 0 };
            let block = clap_process {
                steady_time: 0,
                frames_count: 8,
                transport: std::ptr::null(),
                audio_inputs: &inputs,
                audio_outputs: &mut outputs,
                audio_inputs_count: 1,
                audio_outputs_count: 1,
                in_events: &input_events,
                out_events: std::ptr::null(),
            };
            assert_eq!((*plugin).process.unwrap()(plugin, &block), PROCESS_CONTINUE);
            let expected = 0.5 * 10f32.powf(6.0 / 20.0);
            assert!((output[0] - expected).abs() < 1e-4, "output {} expected {}", output[0], expected);
            assert!((output[7] - expected).abs() < 1e-4);

            let mut stepped = input;
            stepped.fill(0.5);
            let mut stepped_out = [0.0f32; 8];
            let early = clap_event_param_value {
                header: clap_event_header { size: std::mem::size_of::<clap_event_param_value>() as u32, time: 0, space_id: 0, type_: EVENT_PARAM_VALUE, flags: 0 },
                param_id: 0,
                cookie: std::ptr::null_mut(),
                note_id: -1,
                port_index: -1,
                channel: -1,
                key: -1,
                value: 0.0,
            };
            let late = clap_event_param_value {
                header: clap_event_header { size: std::mem::size_of::<clap_event_param_value>() as u32, time: 4, space_id: 0, type_: EVENT_PARAM_VALUE, flags: 0 },
                param_id: 0,
                cookie: std::ptr::null_mut(),
                note_id: -1,
                port_index: -1,
                channel: -1,
                key: -1,
                value: 6.0,
            };
            let stepped_list = EventList { events: vec![late, early] };
            let stepped_events = clap_input_events { ctx: &stepped_list as *const EventList as *mut c_void, size: Some(event_size), get: Some(event_get) };
            let mut stepped_in = stepped.as_mut_ptr();
            let mut stepped_out_ptr = stepped_out.as_mut_ptr();
            let stepped_inputs = clap_audio_buffer { data32: &mut stepped_in, data64: std::ptr::null_mut(), channel_count: 1, latency: 0, constant_mask: 0 };
            let mut stepped_outputs = clap_audio_buffer { data32: &mut stepped_out_ptr, data64: std::ptr::null_mut(), channel_count: 1, latency: 0, constant_mask: 0 };
            let stepped_block = clap_process {
                steady_time: 8,
                frames_count: 8,
                transport: std::ptr::null(),
                audio_inputs: &stepped_inputs,
                audio_outputs: &mut stepped_outputs,
                audio_inputs_count: 1,
                audio_outputs_count: 1,
                in_events: &stepped_events,
                out_events: std::ptr::null(),
            };
            assert_eq!((*plugin).process.unwrap()(plugin, &stepped_block), PROCESS_CONTINUE);
            assert!((stepped_out[0] - 0.5).abs() < 1e-4, "pre-event {}", stepped_out[0]);
            assert!((stepped_out[3] - 0.5).abs() < 1e-4, "pre-event {}", stepped_out[3]);
            assert!((stepped_out[4] - expected).abs() < 1e-4, "post-event {}", stepped_out[4]);
            let mut read_back = 0.0;
            assert!((*params).get_value.unwrap()(plugin, 0, &mut read_back));
            assert!((read_back - 6.0).abs() < 1e-6);

            let ports = (*plugin).get_extension.unwrap()(plugin, c"clap.audio-ports".as_ptr());
            assert!(!ports.is_null());
            let latency = (*plugin).get_extension.unwrap()(plugin, c"clap.latency".as_ptr()) as *const clap_plugin_latency;
            assert_eq!((*latency).get.unwrap()(plugin), 0);
            let tail = (*plugin).get_extension.unwrap()(plugin, c"clap.tail".as_ptr()) as *const clap_plugin_tail;
            assert!(!tail.is_null());
            assert_eq!((*tail).get.unwrap()(plugin), 0);

            (*plugin).destroy.unwrap()(plugin);
        }
    }

    static WIDE_LAYOUTS: &[openplugin_core::IoConfig] = &[
        openplugin_core::IoConfig::STEREO,
        openplugin_core::IoConfig {
            input: openplugin_core::SpeakerLayout::Surround51,
            output: openplugin_core::SpeakerLayout::Surround51,
            sidechain: Some(openplugin_core::SpeakerLayout::Mono),
        },
    ];

    struct Wide;

    impl Plugin for Wide {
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
        fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
        fn supported_layouts(&self) -> &'static [openplugin_core::IoConfig] {
            WIDE_LAYOUTS
        }
        fn accepts_sample_rate(&self, sample_rate: f32) -> bool {
            sample_rate == 48_000.0 || sample_rate == 96_000.0
        }
    }

    /// Reduces by what its first sample says, in dB.
    #[cfg(feature = "editor")]
    struct Reducer(f32);

    #[cfg(feature = "editor")]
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

    #[cfg(feature = "editor")]
    #[test]
    fn levels_reach_the_editor_with_the_highest_since_the_last_poll() {
        struct Shown(Vec<f32>);
        impl openplugin_core::Editor for Shown {
            fn size(&self) -> (u32, u32) {
                (1, 1)
            }
            fn param_changed(&mut self, _: usize, _: f32) {}
            fn meters_changed(&mut self, frame: &MeterFrame) {
                self.0.push(frame.reduction_db);
            }
            fn render(&mut self, _: f32) -> openplugin_core::Frame<'_> {
                openplugin_core::Frame::new(&[], 0, 0)
            }
        }
        let mut adapter = ClapAdapter::new(Reducer(0.0));
        assert!(adapter.activate(48_000.0, 1, 64));
        let plugin = adapter.as_plugin();
        let run = |reduction: f32| {
            let mut samples = [reduction; 8];
            let mut data = samples.as_mut_ptr();
            let mut buffer = || clap_audio_buffer { data32: &mut data, data64: std::ptr::null_mut(), channel_count: 1, latency: 0, constant_mask: 0 };
            let inputs = buffer();
            let mut outputs = buffer();
            let block = clap_process {
                steady_time: 0,
                frames_count: 8,
                transport: std::ptr::null(),
                audio_inputs: &inputs,
                audio_outputs: &mut outputs,
                audio_inputs_count: 1,
                audio_outputs_count: 1,
                in_events: std::ptr::null(),
                out_events: std::ptr::null(),
            };
            assert_ne!(unsafe { (*plugin).process.unwrap()(plugin, &block) }, PROCESS_ERROR);
        };
        // The relay the three `gui.create` hand to their poll.
        let levels = adapter.field(|raw| unsafe { std::ptr::addr_of!((*raw).levels) }).unwrap().clone();
        let mut editor = Shown(Vec::new());
        levels.show(&mut editor);
        assert!(editor.0.is_empty(), "no audio yet");
        run(3.0);
        levels.show(&mut editor);
        levels.show(&mut editor);
        run(9.0);
        run(1.0);
        levels.show(&mut editor);
        assert_eq!(editor.0, [3.0, 9.0]);
        assert_eq!(adapter.meters().reduction_db, 1.0, "`meters` stays the last block");
    }

    #[test]
    fn surround_layout_adds_a_sidechain_and_a_channel_map() {
        let adapter = ClapAdapter::new(Wide);
        let plugin = adapter.as_plugin();
        unsafe {
            let ports = (*plugin).get_extension.unwrap()(plugin, c"clap.audio-ports".as_ptr()) as *const clap_plugin_audio_ports;
            assert_eq!((*ports).count.unwrap()(plugin, true), 1);
            let configs = (*plugin).get_extension.unwrap()(plugin, c"clap.audio-ports-config".as_ptr()) as *const clap_plugin_audio_ports_config;
            assert_eq!((*configs).count.unwrap()(plugin), 2);
            assert!((*configs).select.unwrap()(plugin, 1));
            assert_eq!((*ports).count.unwrap()(plugin, true), 2);
            let mut info = std::mem::zeroed::<clap_audio_port_info>();
            assert!((*ports).get.unwrap()(plugin, 0, false, &mut info));
            assert_eq!(info.channel_count, 6);
            assert_eq!(CStr::from_ptr(info.port_type), c"surround");
            let surround = (*plugin).get_extension.unwrap()(plugin, c"clap.surround/4".as_ptr()) as *const clap_plugin_surround;
            let mut map = [0u8; 8];
            let stored = (*surround).get_channel_map.unwrap()(plugin, false, 0, map.as_mut_ptr(), map.len() as u32);
            assert_eq!(stored, 6);
            assert_eq!(map[3], 3);
            assert!(!(*plugin).activate.unwrap()(plugin, 11_025.0, 1, 64));
            assert!((*plugin).activate.unwrap()(plugin, 48_000.0, 1, 32));
            assert!(!(*configs).select.unwrap()(plugin, 0));
        }
    }

    static BED_LAYOUTS: &[openplugin_core::IoConfig] = &[
        openplugin_core::IoConfig::STEREO,
        // 5.1.2 uses top side channels CLAP has no ids for.
        openplugin_core::IoConfig { input: openplugin_core::SpeakerLayout::Surround512, output: openplugin_core::SpeakerLayout::Surround512, sidechain: None },
        openplugin_core::IoConfig { input: openplugin_core::SpeakerLayout::Surround714, output: openplugin_core::SpeakerLayout::Surround714, sidechain: None },
        // An expressible main bus with a 9.1.6 sidechain is not expressible either.
        openplugin_core::IoConfig {
            input: openplugin_core::SpeakerLayout::Surround51,
            output: openplugin_core::SpeakerLayout::Surround51,
            sidechain: Some(openplugin_core::SpeakerLayout::Surround916),
        },
    ];

    struct Beds;

    impl Plugin for Beds {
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
        fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
        fn supported_layouts(&self) -> &'static [openplugin_core::IoConfig] {
            BED_LAYOUTS
        }
    }

    #[test]
    fn layouts_clap_cannot_express_are_not_offered() {
        let adapter = ClapAdapter::new(Beds);
        let plugin = adapter.as_plugin();
        unsafe {
            let ext = |id: &CStr| (*plugin).get_extension.unwrap()(plugin, id.as_ptr());
            let configs = ext(c"clap.audio-ports-config") as *const clap_plugin_audio_ports_config;
            let info = ext(c"clap.audio-ports-config-info/1") as *const clap_plugin_audio_ports_config_info;
            // Four layouts, two offered: stereo (id 0) and 7.1.4 (id 2).
            assert_eq!((*configs).count.unwrap()(plugin), 2);
            let mut ids = Vec::new();
            for i in 0..2 {
                let mut config = std::mem::zeroed::<clap_audio_ports_config>();
                assert!((*configs).get.unwrap()(plugin, i, &mut config));
                ids.push(config.id);
                if i == 1 {
                    assert_eq!(config.main_output_channel_count, 12);
                }
            }
            assert_eq!(ids, [0, 2]);
            let mut config = std::mem::zeroed::<clap_audio_ports_config>();
            assert!(!(*configs).get.unwrap()(plugin, 2, &mut config));
            // The hidden ones cannot be selected or described by id.
            assert!(!(*configs).select.unwrap()(plugin, 1));
            assert!(!(*configs).select.unwrap()(plugin, 3));
            let mut port = std::mem::zeroed::<clap_audio_port_info>();
            assert!(!(*info).get.unwrap()(plugin, 1, 0, true, &mut port));
            assert!((*info).get.unwrap()(plugin, 2, 0, true, &mut port));
            assert!((*configs).select.unwrap()(plugin, 2));
            // The channel map is the CLAP one, in the SDK order.
            let surround = ext(c"clap.surround/4") as *const clap_plugin_surround;
            let mut map = [0u8; 16];
            assert_eq!((*surround).get_channel_map.unwrap()(plugin, false, 0, map.as_mut_ptr(), 16), 12);
            assert_eq!(Some(&map[..12]), openplugin_core::SpeakerLayout::Surround714.clap_map());
        }
        let bed = openplugin_core::SpeakerLayout::Surround512;
        assert!(bed.clap_map().is_none() && !layout_expressible(BED_LAYOUTS[1]) && !layout_expressible(BED_LAYOUTS[3]));
        assert!(layout_expressible(BED_LAYOUTS[0]) && layout_expressible(BED_LAYOUTS[2]));
    }

    // ---- A fake host with context-menu and track-info ----------------------

    struct FakeTrack {
        flags: u64,
        name: &'static str,
        colour: [u8; 4],
    }

    type Popup = (u32, u32, i32, i32, i32);

    struct FakeHost {
        track: Mutex<FakeTrack>,
        track_gets: AtomicU32,
        popups: Mutex<Vec<Popup>>,
        can_popup: AtomicBool,
        offer_menu: bool,
        offer_track: bool,
        draft_ids: bool,
        popup_result: AtomicBool,
    }

    impl FakeHost {
        fn new() -> Box<Self> {
            Box::new(Self {
                track: Mutex::new(FakeTrack { flags: 0, name: "", colour: [0; 4] }),
                track_gets: AtomicU32::new(0),
                popups: Mutex::new(Vec::new()),
                can_popup: AtomicBool::new(true),
                offer_menu: true,
                offer_track: true,
                draft_ids: false,
                popup_result: AtomicBool::new(true),
            })
        }

        fn set_track(&self, flags: u64, name: &'static str, colour: [u8; 4]) {
            *self.track.lock().unwrap() = FakeTrack { flags, name, colour };
        }

        fn clap_host(&self) -> clap_host {
            clap_host {
                clap_version: CLAP_VERSION,
                host_data: self as *const FakeHost as *mut c_void,
                name: c"fake".as_ptr(),
                vendor: c"fake".as_ptr(),
                url: c"".as_ptr(),
                version: c"1".as_ptr(),
                get_extension: Some(fake_extension),
                request_restart: None,
                request_process: None,
                request_callback: None,
            }
        }
    }

    fn fake<'a>(host: *const clap_host) -> &'a FakeHost {
        unsafe { &*((*host).host_data as *const FakeHost) }
    }

    unsafe extern "C" fn fake_track_get(host: *const clap_host, info: *mut clap_track_info) -> bool {
        let this = fake(host);
        this.track_gets.fetch_add(1, Ordering::Relaxed);
        let track = this.track.lock().unwrap();
        if track.flags == u64::MAX {
            return false;
        }
        let info = unsafe { &mut *info };
        info.flags = track.flags;
        copy_cstr(&mut info.name, track.name);
        info.color = clap_color { red: track.colour[0], green: track.colour[1], blue: track.colour[2], alpha: track.colour[3] };
        true
    }

    static FAKE_TRACK: clap_host_track_info = clap_host_track_info { get: Some(fake_track_get) };

    unsafe extern "C" fn fake_can_popup(host: *const clap_host) -> bool {
        fake(host).can_popup.load(Ordering::Relaxed)
    }

    unsafe extern "C" fn fake_popup(host: *const clap_host, target: *const clap_context_menu_target, screen: i32, x: i32, y: i32) -> bool {
        let this = fake(host);
        let target = unsafe { *target };
        this.popups.lock().unwrap().push((target.kind, target.id, screen, x, y));
        this.popup_result.load(Ordering::Relaxed)
    }

    static FAKE_MENU: clap_host_context_menu = clap_host_context_menu { populate: None, perform: None, can_popup: Some(fake_can_popup), popup: Some(fake_popup) };

    unsafe extern "C" fn fake_extension(host: *const clap_host, id: *const c_char) -> *const c_void {
        let this = fake(host);
        let id = unsafe { CStr::from_ptr(id) }.to_bytes_with_nul();
        let (menu, track) = if this.draft_ids {
            (EXT_CONTEXT_MENU_COMPAT, EXT_TRACK_INFO_COMPAT)
        } else {
            (EXT_CONTEXT_MENU, EXT_TRACK_INFO)
        };
        if this.offer_menu && id == menu {
            return &FAKE_MENU as *const clap_host_context_menu as *const c_void;
        }
        if this.offer_track && id == track {
            return &FAKE_TRACK as *const clap_host_track_info as *const c_void;
        }
        std::ptr::null()
    }

    /// A plugin that records what `track_info_changed` heard, and whether it overlapped `process`.
    struct Listener {
        heard: Arc<Mutex<Vec<TrackInfo>>>,
        in_process: Arc<AtomicBool>,
        overlapped: Arc<AtomicBool>,
    }

    impl Plugin for Listener {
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
        fn process(&mut self, _: &mut [&mut [f32]], _: usize) {
            self.in_process.store(true, Ordering::SeqCst);
            std::thread::sleep(Duration::from_micros(200));
            self.in_process.store(false, Ordering::SeqCst);
        }
        fn track_info_changed(&mut self, info: &TrackInfo) {
            if self.in_process.load(Ordering::SeqCst) {
                self.overlapped.store(true, Ordering::SeqCst);
            }
            self.heard.lock().unwrap().push(info.clone());
        }
    }

    fn listener() -> (Listener, Arc<Mutex<Vec<TrackInfo>>>, Arc<AtomicBool>) {
        let (heard, overlapped) = (Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicBool::new(false)));
        (Listener { heard: heard.clone(), in_process: Arc::new(AtomicBool::new(false)), overlapped: overlapped.clone() }, heard, overlapped)
    }

    unsafe fn call_changed(plugin: *const clap_plugin) {
        unsafe {
            let ext = (*plugin).get_extension.unwrap()(plugin, c"clap.track-info/1".as_ptr()) as *const clap_plugin_track_info;
            assert!(!ext.is_null());
            (*ext).changed.unwrap()(plugin);
        }
    }

    #[test]
    fn track_info_is_read_at_init_and_again_on_changed() {
        let host = FakeHost::new();
        host.set_track(TRACK_INFO_HAS_TRACK_NAME | TRACK_INFO_HAS_TRACK_COLOR | TRACK_INFO_IS_FOR_RETURN_TRACK, "Vox", [0x11, 0x22, 0x33, 0xff]);
        let ch = host.clap_host();
        let (plugin, heard, overlapped) = listener();
        let adapter = unsafe { ClapAdapter::with_host(plugin, &ch) };
        let p = adapter.as_plugin();
        // Read at init: name, colour as 0xRRGGBBAA, kind from the return flag.
        assert_eq!(*heard.lock().unwrap(), vec![track(Some("Vox"), Some(0x1122_33ff), TrackInfo::IS_RETURN)]);
        // The host renames the track and says so: read again and delivered.
        host.set_track(TRACK_INFO_HAS_TRACK_NAME | TRACK_INFO_IS_FOR_BUS | TRACK_INFO_IS_FOR_MASTER, "Drums", [9, 9, 9, 9]);
        unsafe { call_changed(p) };
        let got = heard.lock().unwrap().last().cloned().unwrap();
        assert_eq!(got, track(Some("Drums"), None, TrackInfo::IS_BUS | TrackInfo::IS_MASTER));
        assert!(got.is_bus() && got.is_master() && !got.is_return());
        // The same answer again is not delivered twice.
        let before = heard.lock().unwrap().len();
        unsafe { call_changed(p) };
        assert_eq!(heard.lock().unwrap().len(), before);
        assert!(host.track_gets.load(Ordering::Relaxed) >= 3, "changed re-reads the host");
        // An empty name reads as no name; a host that refuses delivers nothing.
        host.set_track(TRACK_INFO_HAS_TRACK_NAME, "", [0; 4]);
        unsafe { call_changed(p) };
        assert_eq!(heard.lock().unwrap().last().unwrap().name, None);
        let count = heard.lock().unwrap().len();
        host.set_track(u64::MAX, "", [0; 4]);
        unsafe { call_changed(p) };
        assert_eq!(heard.lock().unwrap().len(), count);
        assert!(!overlapped.load(Ordering::SeqCst));
    }

    #[test]
    fn track_info_accepts_the_draft_id_and_no_host_at_all() {
        let mut host = FakeHost::new();
        host.draft_ids = true;
        host.set_track(TRACK_INFO_HAS_TRACK_NAME, "Draft", [0; 4]);
        let ch = host.clap_host();
        let (plugin, heard, _) = listener();
        let _adapter = unsafe { ClapAdapter::with_host(plugin, &ch) };
        assert_eq!(heard.lock().unwrap().len(), 1);
        assert_eq!(heard.lock().unwrap()[0].name.as_deref(), Some("Draft"));
        // A host without the extension, or none: nothing is delivered, nothing breaks.
        let mut bare = FakeHost::new();
        bare.offer_track = false;
        let ch = bare.clap_host();
        let (plugin, heard, _) = listener();
        let adapter = unsafe { ClapAdapter::with_host(plugin, &ch) };
        unsafe { call_changed(adapter.as_plugin()) };
        assert!(heard.lock().unwrap().is_empty());
        let (plugin, heard, _) = listener();
        let adapter = ClapAdapter::new(plugin);
        unsafe { call_changed(adapter.as_plugin()) };
        assert!(heard.lock().unwrap().is_empty());
    }

    #[test]
    fn track_info_never_overlaps_process() {
        let host = FakeHost::new();
        host.set_track(TRACK_INFO_HAS_TRACK_NAME, "A", [0; 4]);
        let ch = host.clap_host();
        let (plugin, heard, overlapped) = listener();
        let adapter = unsafe { ClapAdapter::with_host(plugin, &ch) };
        let p = adapter.as_plugin() as usize;
        unsafe {
            assert!(((*adapter.as_plugin()).activate.unwrap())(adapter.as_plugin(), 48_000.0, 1, 64));
        }
        let stop = Arc::new(AtomicBool::new(false));
        let audio = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let plugin = p as *const clap_plugin;
                let (mut l, mut r) = ([0.0f32; 16], [0.0f32; 16]);
                let mut lp = [l.as_mut_ptr(), r.as_mut_ptr()];
                let mut rp = [l.as_mut_ptr(), r.as_mut_ptr()];
                let inputs = clap_audio_buffer { data32: lp.as_mut_ptr(), data64: std::ptr::null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
                let mut outputs = clap_audio_buffer { data32: rp.as_mut_ptr(), data64: std::ptr::null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
                let block = clap_process {
                    steady_time: 0,
                    frames_count: 16,
                    transport: std::ptr::null(),
                    audio_inputs: &inputs,
                    audio_outputs: &mut outputs,
                    audio_inputs_count: 1,
                    audio_outputs_count: 1,
                    in_events: std::ptr::null(),
                    out_events: std::ptr::null(),
                };
                while !stop.load(Ordering::Relaxed) {
                    unsafe { ((*plugin).process.unwrap())(plugin, &block) };
                }
            })
        };
        let names = ["B", "C", "D", "E", "F", "G", "H", "I", "J", "K"];
        for name in names {
            host.set_track(TRACK_INFO_HAS_TRACK_NAME, name, [0; 4]);
            unsafe { call_changed(adapter.as_plugin()) };
            std::thread::sleep(Duration::from_millis(2));
        }
        stop.store(true, Ordering::Relaxed);
        audio.join().unwrap();
        assert!(!overlapped.load(Ordering::SeqCst), "track info reached the plugin while process ran");
        assert_eq!(heard.lock().unwrap().len(), 1 + names.len());
    }

    #[test]
    fn editor_right_click_opens_the_host_menu_for_the_parameter() {
        let host = FakeHost::new();
        let ch = host.clap_host();
        let adapter = unsafe { ClapAdapter::with_host(Gain { db: 0.0, linear: 1.0 }, &ch) };
        let editor = adapter.editor_host().expect("editor host");
        // The host shows a menu: true, and it was asked for parameter 0 at the click.
        assert!(editor.context_menu(0, 12.4, 30.6));
        assert_eq!(*host.popups.lock().unwrap(), vec![(CONTEXT_MENU_TARGET_KIND_PARAM, 0, 0, 12, 31)]);
        // The host cannot pop up now: not asked, and the editor falls back to its own menu.
        host.can_popup.store(false, Ordering::Relaxed);
        assert!(!editor.context_menu(0, 1.0, 1.0));
        assert_eq!(host.popups.lock().unwrap().len(), 1);
        // The host declines: false as well.
        host.can_popup.store(true, Ordering::Relaxed);
        host.popup_result.store(false, Ordering::Relaxed);
        assert!(!editor.context_menu(0, 1.0, 1.0));
        assert_eq!(host.popups.lock().unwrap().len(), 2);
        // The plugin offers its side of the extension, with no items of its own.
        unsafe {
            let p = adapter.as_plugin();
            let ext = (*p).get_extension.unwrap()(p, c"clap.context-menu/1".as_ptr()) as *const clap_plugin_context_menu;
            assert!(!ext.is_null());
            assert!((*ext).populate.unwrap()(p, std::ptr::null(), std::ptr::null()));
            assert!(!(*ext).perform.unwrap()(p, std::ptr::null(), 0));
        }
        // The draft id works, and a host without the extension or with none is false.
        let mut draft = FakeHost::new();
        draft.draft_ids = true;
        let ch = draft.clap_host();
        let adapter = unsafe { ClapAdapter::with_host(Gain { db: 0.0, linear: 1.0 }, &ch) };
        assert!(adapter.editor_host().unwrap().context_menu(0, 1.0, 2.0));
        assert_eq!(draft.popups.lock().unwrap().len(), 1);
        let mut none = FakeHost::new();
        none.offer_menu = false;
        let ch = none.clap_host();
        let adapter = unsafe { ClapAdapter::with_host(Gain { db: 0.0, linear: 1.0 }, &ch) };
        assert!(!adapter.editor_host().unwrap().context_menu(0, 1.0, 2.0));
        assert!(!ClapAdapter::new(Gain { db: 0.0, linear: 1.0 }).editor_host().unwrap().context_menu(0, 1.0, 2.0));
    }

    #[test]
    fn clap_context_menu_and_track_info_structs_match_the_host_abi() {
        let ptr = std::mem::size_of::<usize>();
        assert_eq!(std::mem::size_of::<clap_context_menu_target>(), 8);
        assert_eq!(std::mem::size_of::<clap_host_context_menu>(), 4 * ptr);
        assert_eq!(std::mem::size_of::<clap_plugin_context_menu>(), 2 * ptr);
        assert_eq!(std::mem::size_of::<clap_context_menu_builder>(), 3 * ptr);
        assert_eq!(std::mem::size_of::<clap_color>(), 4);
        assert_eq!(std::mem::offset_of!(clap_track_info, name), 8);
        assert_eq!(std::mem::offset_of!(clap_track_info, color), 8 + NAME_SIZE);
        assert_eq!(std::mem::offset_of!(clap_track_info, audio_channel_count), 8 + NAME_SIZE + 4);
        assert_eq!(std::mem::size_of::<clap_track_info>(), 8 + NAME_SIZE + 8 + ptr);
    }

    struct Captured {
        events: Vec<(u16, u32, f64)>,
    }

    unsafe extern "C" fn capture(list: *const clap_output_events, event: *const clap_event_header) -> bool {
        let captured = unsafe { &mut *((*list).ctx as *mut Captured) };
        let header = unsafe { &*event };
        let entry = match header.type_ {
            EVENT_PARAM_VALUE => {
                let e = unsafe { &*(event as *const clap_event_param_value) };
                (header.type_, e.param_id, e.value)
            }
            _ => {
                let e = unsafe { &*(event as *const clap_event_param_gesture) };
                (header.type_, e.param_id, 0.0)
            }
        };
        captured.events.push(entry);
        true
    }

    #[test]
    fn editor_gestures_reach_the_plane_and_the_host_in_order() {
        let adapter = ClapAdapter::new(Gain { db: 0.0, linear: 1.0 });
        let host = adapter.editor_host().expect("editor host");
        host.begin(0);
        host.perform(0, 6.0);
        host.perform(0, 99.0); // clamped to the range
        host.end(0);
        host.set(7, 1.0); // no such parameter: dropped
        let plane = adapter.plane().expect("plane");
        assert_eq!(plane.load(0), Some(24.0));

        let mut captured = Captured { events: Vec::new() };
        let out = clap_output_events { ctx: &mut captured as *mut Captured as *mut c_void, try_push: Some(capture) };
        let plugin = adapter.as_plugin();
        unsafe {
            let params = plugin_extension(plugin, EXT_PARAMS.as_ptr() as *const c_char) as *const clap_plugin_params;
            (*params).flush.unwrap()(plugin, std::ptr::null(), &out);
        }
        assert_eq!(
            captured.events,
            vec![(EVENT_PARAM_GESTURE_BEGIN, 0, 0.0), (EVENT_PARAM_VALUE, 0, 6.0), (EVENT_PARAM_VALUE, 0, 24.0), (EVENT_PARAM_GESTURE_END, 0, 0.0),]
        );
        // Collected once only.
        captured.events.clear();
        unsafe {
            let params = plugin_extension(plugin, EXT_PARAMS.as_ptr() as *const c_char) as *const clap_plugin_params;
            (*params).flush.unwrap()(plugin, std::ptr::null(), &out);
        }
        assert!(captured.events.is_empty());
    }

    struct NoState {
        db: f32,
    }

    impl Plugin for NoState {
        fn info(&self) -> &'static PluginInfo {
            &INFO
        }
        fn prepare(&mut self, _: f32, _: usize, _: usize) {}
        fn reset(&mut self) {}
        fn set_param(&mut self, id: &str, value: f32) -> bool {
            if id != "gain" {
                return false;
            }
            self.db = PARAMS[0].clamp(value);
            true
        }
        fn param(&self, id: &str) -> Option<f32> {
            (id == "gain").then_some(self.db)
        }
        fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
    }

    struct Bytes {
        data: Vec<u8>,
        read: usize,
    }

    unsafe extern "C" fn write_bytes(stream: *const clap_ostream, buffer: *const c_void, size: u64) -> i64 {
        let bytes = unsafe { &mut *((*stream).ctx as *mut Bytes) };
        bytes.data.extend_from_slice(unsafe { std::slice::from_raw_parts(buffer as *const u8, size as usize) });
        size as i64
    }

    unsafe extern "C" fn read_bytes(stream: *const clap_istream, buffer: *mut c_void, size: u64) -> i64 {
        let bytes = unsafe { &mut *((*stream).ctx as *mut Bytes) };
        let n = (bytes.data.len() - bytes.read).min(size as usize);
        unsafe { std::ptr::copy_nonoverlapping(bytes.data[bytes.read..].as_ptr(), buffer as *mut u8, n) };
        bytes.read += n;
        n as i64
    }

    #[test]
    fn state_without_a_plugin_chunk_restores_the_parameters() {
        let first = ClapAdapter::new(NoState { db: 0.0 });
        first.plane().unwrap().store(0, -7.5);
        let mut bytes = Bytes { data: Vec::new(), read: 0 };
        unsafe {
            let state = plugin_extension(first.as_plugin(), EXT_STATE.as_ptr() as *const c_char) as *const clap_plugin_state;
            let out = clap_ostream { ctx: &mut bytes as *mut Bytes as *mut c_void, write: Some(write_bytes) };
            assert!((*state).save.unwrap()(first.as_plugin(), &out));
            let second = ClapAdapter::new(NoState { db: 0.0 });
            let input = clap_istream { ctx: &mut bytes as *mut Bytes as *mut c_void, read: Some(read_bytes) };
            assert!((*state).load.unwrap()(second.as_plugin(), &input));
            assert_eq!(second.plane().unwrap().load(0), Some(-7.5));
            let mut junk = Bytes { data: vec![1, 2, 3], read: 0 };
            let input = clap_istream { ctx: &mut junk as *mut Bytes as *mut c_void, read: Some(read_bytes) };
            assert!(!(*state).load.unwrap()(second.as_plugin(), &input), "junk is refused");
            assert_eq!(second.plane().unwrap().load(0), Some(-7.5), "and changes nothing");
        }
    }

    struct Grouped;

    static GROUPED_PARAMS: [ParamInfo; 4] = [
        ParamInfo::new("level", "Level", 0.0, 1.0, 0.5, Unit::None),
        ParamInfo::new("cutoff", "Cutoff", 20.0, 20_000.0, 1_000.0, Unit::Hz).with_group("Filter"),
        ParamInfo::new("attack", "Attack", 0.0, 1.0, 0.01, Unit::Seconds).with_group("Filter/Envelope"),
        ParamInfo::new("broken", "Broken", 0.0, 1.0, 0.0, Unit::None).with_group("Filter//Envelope"),
    ];

    static GROUPED_INFO: PluginInfo = PluginInfo::new("com.opengrid.test.grouped", "Grouped", "OpenGrid", "0.1.0-beta.1", Category::Utility, &GROUPED_PARAMS)
        .with_url("https://github.com/MistaMin/OpenPluginSDK")
        .with_email("contact@mistamin.com");

    impl Plugin for Grouped {
        fn info(&self) -> &'static PluginInfo {
            &GROUPED_INFO
        }
        fn prepare(&mut self, _: f32, _: usize, _: usize) {}
        fn reset(&mut self) {}
        fn set_param(&mut self, id: &str, _: f32) -> bool {
            GROUPED_INFO.param(id).is_some()
        }
        fn param(&self, id: &str) -> Option<f32> {
            GROUPED_INFO.param(id).map(|p| p.default)
        }
        fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
    }

    fn modules<P: Plugin>(adapter: &ClapAdapter<P>) -> Vec<String> {
        let plugin = adapter.as_plugin();
        unsafe {
            let params = plugin_extension(plugin, EXT_PARAMS.as_ptr() as *const c_char) as *const clap_plugin_params;
            (0..(*params).count.unwrap()(plugin))
                .map(|index| {
                    let mut info = std::mem::zeroed::<clap_param_info>();
                    info.module = [b'x' as c_char; PATH_SIZE];
                    assert!((*params).get_info.unwrap()(plugin, index, &mut info));
                    CStr::from_ptr(info.module.as_ptr()).to_str().unwrap().to_string()
                })
                .collect()
        }
    }

    #[test]
    fn param_info_carries_the_group_as_the_module_path() {
        let grouped = ClapAdapter::new(Grouped);
        // The invalid path is shown as the top level.
        assert_eq!(modules(&grouped), ["", "Filter", "Filter/Envelope", ""]);
        // Without groups every module is empty, as before groups existed.
        let plain = ClapAdapter::new(Gain { db: 0.0, linear: 1.0 });
        assert_eq!(modules(&plain), [""]);
    }

    #[test]
    fn text_to_value_reads_units() {
        let adapter = ClapAdapter::new(Gain { db: 0.0, linear: 1.0 });
        let plugin = adapter.as_plugin();
        unsafe {
            let params = plugin_extension(plugin, EXT_PARAMS.as_ptr() as *const c_char) as *const clap_plugin_params;
            let mut value = 0.0f64;
            assert!((*params).text_to_value.unwrap()(plugin, 0, c"+6.0 dB".as_ptr(), &mut value));
            assert_eq!(value, 6.0);
            assert!(!(*params).text_to_value.unwrap()(plugin, 0, c"loud".as_ptr(), &mut value));
            assert!(!(*params).text_to_value.unwrap()(plugin, 3, c"1".as_ptr(), &mut value));
        }
    }

    fn hz_text(v: f32) -> String {
        format!("{} Hz", v.round())
    }
    fn hz_parse(t: &str) -> Option<f32> {
        t.trim_end_matches("Hz").trim().parse().ok()
    }

    struct Normalized;

    static NORMALIZED_PARAMS: [ParamInfo; 2] = [
        ParamInfo::new("freq", "Freq", 20.0, 1000.0, 100.0, Unit::Hz)
            .with_taper(Taper::Log)
            .with_normalized_in(HostSpace::CLAP)
            .with_text(hz_text, hz_parse),
        ParamInfo::new("mode", "Mode", 0.0, 4.0, 1.0, Unit::Choice)
            .with_choices(&["A", "B", "C", "D", "E"])
            .with_normalized_in(HostSpace::CLAP),
    ];

    static NORMALIZED_INFO: PluginInfo = PluginInfo::new("com.opengrid.test.normalized", "Normalized", "OpenGrid", "0.1.0-beta.1", Category::Utility, &NORMALIZED_PARAMS);

    impl Plugin for Normalized {
        fn info(&self) -> &'static PluginInfo {
            &NORMALIZED_INFO
        }
        fn prepare(&mut self, _: f32, _: usize, _: usize) {}
        fn reset(&mut self) {}
        fn set_param(&mut self, id: &str, _: f32) -> bool {
            NORMALIZED_INFO.param(id).is_some()
        }
        fn param(&self, id: &str) -> Option<f32> {
            NORMALIZED_INFO.param(id).map(|p| p.default)
        }
        fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
    }

    #[test]
    fn a_parameter_shown_normalized_speaks_0_to_1_to_the_host() {
        let adapter = ClapAdapter::new(Normalized);
        let plugin = adapter.as_plugin();
        unsafe {
            let params = plugin_extension(plugin, EXT_PARAMS.as_ptr() as *const c_char) as *const clap_plugin_params;
            let mut info = std::mem::zeroed::<clap_param_info>();
            assert!((*params).get_info.unwrap()(plugin, 0, &mut info));
            assert_eq!((info.min_value, info.max_value), (0.0, 1.0));
            let expect = ((100.0f64 / 20.0).ln() / 50.0f64.ln()) as f32;
            assert!((info.default_value as f32 - expect).abs() < 1e-6);
            assert!((*params).get_info.unwrap()(plugin, 1, &mut info));
            assert_eq!((info.min_value, info.max_value, info.default_value), (0.0, 1.0, 0.25));
            assert_eq!(info.flags & PARAM_IS_STEPPED, 0, "continuous travel, as the source SDK showed it");

            // the plane holds plain units; the host reads and writes 0..1
            adapter.plane().unwrap().store(0, 1000.0);
            let mut value = 0.0f64;
            assert!((*params).get_value.unwrap()(plugin, 0, &mut value));
            assert!((value - 1.0).abs() < 1e-6);
            let mut text = [0 as c_char; 64];
            assert!((*params).value_to_text.unwrap()(plugin, 0, 0.0, text.as_mut_ptr(), 64));
            assert_eq!(CStr::from_ptr(text.as_ptr()).to_str().unwrap(), "20 Hz", "own text, from the host's value");
            assert!((*params).text_to_value.unwrap()(plugin, 0, c"1000 Hz".as_ptr(), &mut value));
            assert!((value - 1.0).abs() < 1e-6, "typed text comes back as the host's value");
            assert!((*params).value_to_text.unwrap()(plugin, 1, 0.5, text.as_mut_ptr(), 64));
            assert_eq!(CStr::from_ptr(text.as_ptr()).to_str().unwrap(), "C");
        }
    }

    #[test]
    fn no_gui_without_an_editor_factory() {
        // This test binary never installs an editor.
        let adapter = ClapAdapter::new(Gain { db: 0.0, linear: 1.0 });
        let ext = unsafe { plugin_extension(adapter.as_plugin(), EXT_GUI.as_ptr() as *const c_char) };
        assert!(ext.is_null());
    }

    #[test]
    fn an_effect_pairs_its_main_ports_in_place() {
        let adapter = ClapAdapter::new(Gain { db: 0.0, linear: 1.0 });
        let plugin = adapter.as_plugin();
        for is_input in [true, false] {
            let mut info = unsafe { std::mem::zeroed::<clap_audio_port_info>() };
            assert!(unsafe { audio_ports_get(plugin, 0, is_input, &mut info) });
            assert_eq!(info.in_place_pair, 0);
        }
    }

    #[test]
    fn no_voice_info_for_a_plugin_that_does_not_describe_its_voices() {
        let adapter = ClapAdapter::new(Gain { db: 0.0, linear: 1.0 });
        let ext = unsafe { plugin_extension(adapter.as_plugin(), EXT_VOICE_INFO.as_ptr() as *const c_char) };
        assert!(ext.is_null());
        // CLAP 1.2 `clap_voice_info`: two uint32 and a uint64.
        assert_eq!(std::mem::size_of::<clap_voice_info>(), 16);
    }

    /// Sizes measured with clang on this aarch64 macOS host against CLAP 1.2.
    #[test]
    fn clap_structs_match_the_host_abi() {
        assert_eq!(std::mem::size_of::<clap_plugin_gui>(), 15 * std::mem::size_of::<usize>());
        assert_eq!(std::mem::size_of::<clap_event_param_gesture>(), 20);
        assert_eq!(std::mem::size_of::<clap_window>(), 2 * std::mem::size_of::<usize>());
        assert_eq!(std::mem::size_of::<clap_gui_resize_hints>(), 12);
        assert_eq!(std::mem::size_of::<clap_host_gui>(), 5 * std::mem::size_of::<usize>());
        use crate::clap_abi::{clap_audio_ports_config, clap_event_transport};
        assert_eq!(std::mem::size_of::<clap_event_transport>(), 104);
        assert_eq!(std::mem::offset_of!(clap_event_transport, bar_number), 96);
        assert_eq!(std::mem::offset_of!(clap_event_transport, tsig_num), 100);
        assert_eq!(std::mem::size_of::<clap_audio_ports_config>(), 304);
        assert_eq!(std::mem::offset_of!(clap_audio_ports_config, has_main_input), 268);
        assert_eq!(std::mem::offset_of!(clap_audio_ports_config, main_input_channel_count), 272);
        assert_eq!(std::mem::offset_of!(clap_audio_ports_config, main_input_port_type), 280);
        assert_eq!(std::mem::offset_of!(clap_audio_ports_config, has_main_output), 288);
        assert_eq!(std::mem::offset_of!(clap_audio_ports_config, main_output_channel_count), 292);
        assert_eq!(std::mem::offset_of!(clap_audio_ports_config, main_output_port_type), 296);
    }

    macro_rules! overflow_param {
        ($id:literal) => {
            ParamInfo::new($id, $id, 0.0, 1.0, 0.0, Unit::None)
        };
    }

    static OVERFLOW_PARAMS: [ParamInfo; 32] = [
        overflow_param!("p0"),
        overflow_param!("p1"),
        overflow_param!("p2"),
        overflow_param!("p3"),
        overflow_param!("p4"),
        overflow_param!("p5"),
        overflow_param!("p6"),
        overflow_param!("p7"),
        overflow_param!("p8"),
        overflow_param!("p9"),
        overflow_param!("p10"),
        overflow_param!("p11"),
        overflow_param!("p12"),
        overflow_param!("p13"),
        overflow_param!("p14"),
        overflow_param!("p15"),
        overflow_param!("p16"),
        overflow_param!("p17"),
        overflow_param!("p18"),
        overflow_param!("p19"),
        overflow_param!("p20"),
        overflow_param!("p21"),
        overflow_param!("p22"),
        overflow_param!("p23"),
        overflow_param!("p24"),
        overflow_param!("p25"),
        overflow_param!("p26"),
        overflow_param!("p27"),
        overflow_param!("p28"),
        ParamInfo::new("p29", "p29", 0.0, 1.0, 0.0, Unit::None).with_flag(ParamFlags::BYPASS),
        ParamInfo::new("p30", "p30", 0.0, 256.0, 0.0, Unit::None).with_steps(257),
        overflow_param!("p31"),
    ];

    static OVERFLOW_INFO: PluginInfo =
        PluginInfo::new("com.opengrid.test.clap-overflow-params", "CLAP Overflow Params", "OpenGrid", "0.1.0", Category::Utility, &OVERFLOW_PARAMS);

    #[derive(Default)]
    struct OverflowLog {
        bypass: AtomicBool,
        bypass_calls: AtomicU32,
        resets: AtomicU32,
    }

    struct OverflowPlugin {
        values: [f32; 32],
        log: Arc<OverflowLog>,
    }

    impl OverflowPlugin {
        fn new(log: Arc<OverflowLog>) -> Self {
            Self { values: [0.0; 32], log }
        }

        fn index(id: &str) -> Option<usize> {
            OVERFLOW_PARAMS.iter().position(|param| param.id == id)
        }
    }

    impl Plugin for OverflowPlugin {
        fn info(&self) -> &'static PluginInfo {
            &OVERFLOW_INFO
        }
        fn prepare(&mut self, _: f32, _: usize, _: usize) {}
        fn reset(&mut self) {
            self.log.resets.fetch_add(1, Ordering::SeqCst);
            self.values.fill(0.0);
        }
        fn set_param(&mut self, id: &str, value: f32) -> bool {
            let Some(index) = Self::index(id) else { return false };
            self.values[index] = OVERFLOW_PARAMS[index].clamp(value);
            true
        }
        fn param(&self, id: &str) -> Option<f32> {
            Self::index(id).map(|index| self.values[index])
        }
        fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
        fn latency(&self) -> usize {
            self.values[30].round() as usize
        }
        fn set_host_bypass(&mut self, bypassed: bool) {
            self.log.bypass.store(bypassed, Ordering::SeqCst);
            self.log.bypass_calls.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[repr(C, align(8))]
    struct RawEvent([u8; 64]);

    impl RawEvent {
        fn from<T>(event: &T) -> Self {
            let mut bytes = [0u8; 64];
            assert!(std::mem::size_of::<T>() <= bytes.len());
            unsafe {
                std::ptr::copy_nonoverlapping(event as *const T as *const u8, bytes.as_mut_ptr(), std::mem::size_of::<T>());
            }
            Self(bytes)
        }

        fn param(time: u32, param_id: u32, value: f64) -> Self {
            Self::from(&clap_event_param_value {
                header: clap_event_header { size: std::mem::size_of::<clap_event_param_value>() as u32, time, space_id: 0, type_: EVENT_PARAM_VALUE, flags: 0 },
                param_id,
                cookie: std::ptr::null_mut(),
                note_id: -1,
                port_index: -1,
                channel: -1,
                key: -1,
                value,
            })
        }

        fn note_off(time: u32, channel: i16, key: i16) -> Self {
            Self::from(&clap_event_note {
                header: clap_event_header { size: std::mem::size_of::<clap_event_note>() as u32, time, space_id: 0, type_: EVENT_NOTE_OFF, flags: 0 },
                note_id: -1,
                port_index: 0,
                channel,
                key,
                velocity: 0.0,
            })
        }
    }

    struct OverflowEvents {
        events: Vec<RawEvent>,
    }

    unsafe extern "C" fn overflow_event_size(list: *const clap_input_events) -> u32 {
        unsafe { &*((*list).ctx as *const OverflowEvents) }.events.len() as u32
    }

    unsafe extern "C" fn overflow_event_get(list: *const clap_input_events, index: u32) -> *const clap_event_header {
        let events = unsafe { &*((*list).ctx as *const OverflowEvents) };
        events.events.get(index as usize).map(|event| event.0.as_ptr() as *const clap_event_header).unwrap_or(std::ptr::null())
    }

    unsafe fn overflow_process(plugin: *const clap_plugin, events: &OverflowEvents, frames: u32, outputs: u32) -> i32 {
        let input = clap_input_events { ctx: events as *const OverflowEvents as *mut c_void, size: Some(overflow_event_size), get: Some(overflow_event_get) };
        let mut out = [0.0f32; 64];
        let mut out_ptr = out.as_mut_ptr();
        let mut buffer = clap_audio_buffer { data32: &mut out_ptr, data64: std::ptr::null_mut(), channel_count: 1, latency: 0, constant_mask: 0 };
        let process = clap_process {
            steady_time: 0,
            frames_count: frames,
            transport: std::ptr::null(),
            audio_inputs: std::ptr::null(),
            audio_outputs: &mut buffer,
            audio_inputs_count: 0,
            audio_outputs_count: outputs,
            in_events: &input,
            out_events: std::ptr::null(),
        };
        unsafe { (*plugin).process.unwrap()(plugin, &process) }
    }

    unsafe fn overflow_flush(plugin: *const clap_plugin, events: &OverflowEvents) {
        let input = clap_input_events { ctx: events as *const OverflowEvents as *mut c_void, size: Some(overflow_event_size), get: Some(overflow_event_get) };
        let params = unsafe { plugin_extension(plugin, EXT_PARAMS.as_ptr() as *const c_char) } as *const clap_plugin_params;
        assert!(!params.is_null());
        unsafe { (*params).flush.unwrap()(plugin, &input, std::ptr::null()) };
    }

    unsafe fn overflow_host_value(plugin: *const clap_plugin, index: u32) -> f64 {
        let params = unsafe { plugin_extension(plugin, EXT_PARAMS.as_ptr() as *const c_char) } as *const clap_plugin_params;
        assert!(!params.is_null());
        let mut value = 0.0;
        assert!(unsafe { (*params).get_value.unwrap()(plugin, index, &mut value) });
        value
    }

    unsafe fn overflow_inner_param(plugin: *const clap_plugin, index: usize) -> f32 {
        let raw = unsafe { (*plugin).plugin_data as *const Instance };
        let value = unsafe { (*raw).inner.param(OVERFLOW_PARAMS[index].id) };
        value.unwrap_or_else(|| panic!("the plugin has no value for p{index}"))
    }

    fn assert_overflow_value(actual: f32, expected: f32, what: &str) {
        assert!((actual - expected).abs() < 1e-5, "{what}: {actual} != {expected}");
    }

    fn duplicate_overflow_events(count: usize, late: usize) -> Vec<RawEvent> {
        (0..count)
            .map(|index| match index {
                23 => RawEvent::param(0, 23, 0.0),
                index if index == late => RawEvent::param(0, 23, 1.0),
                _ => RawEvent::param(0, 0, 0.25),
            })
            .collect()
    }

    #[test]
    fn overflow_parameter_same_timestamp_last_write_wins_in_process() {
        for (count, late) in [(300usize, 260usize), (2500usize, 2400usize)] {
            let mut adapter = ClapAdapter::new(OverflowPlugin::new(Arc::new(OverflowLog::default())));
            let plugin = adapter.as_plugin();
            assert!(adapter.activate(48_000.0, 1, 64));
            let events = OverflowEvents { events: duplicate_overflow_events(count, late) };
            assert_eq!(unsafe { overflow_process(plugin, &events, 64, 1) }, PROCESS_CONTINUE);
            assert_overflow_value(unsafe { overflow_host_value(plugin, 23) } as f32, 1.0, "get_value p23");
            assert_overflow_value(unsafe { overflow_inner_param(plugin, 23) }, 1.0, "inner p23");
            assert_eq!(adapter.plane().unwrap().load(23), Some(1.0));
        }
    }

    #[test]
    fn overflow_parameter_increasing_timestamp_last_write_wins_in_process() {
        let mut adapter = ClapAdapter::new(OverflowPlugin::new(Arc::new(OverflowLog::default())));
        let plugin = adapter.as_plugin();
        assert!(adapter.activate(48_000.0, 1, 64));
        let events = OverflowEvents {
            events: (0..300)
                .map(|index| match index {
                    23 => RawEvent::param(16, 23, 0.0),
                    260 => RawEvent::param(32, 23, 1.0),
                    index if index < 23 => RawEvent::param(0, 0, 0.25),
                    index if index < 260 => RawEvent::param(16, 0, 0.25),
                    _ => RawEvent::param(32, 0, 0.25),
                })
                .collect(),
        };
        assert_eq!(unsafe { overflow_process(plugin, &events, 64, 1) }, PROCESS_CONTINUE);
        assert_overflow_value(unsafe { overflow_host_value(plugin, 23) } as f32, 1.0, "get_value p23");
        assert_overflow_value(unsafe { overflow_inner_param(plugin, 23) }, 1.0, "inner p23");
        assert_eq!(adapter.plane().unwrap().load(23), Some(1.0));
    }

    #[test]
    fn overflow_parameter_reaches_plane_and_plugin_in_params_flush() {
        let mut adapter = ClapAdapter::new(OverflowPlugin::new(Arc::new(OverflowLog::default())));
        let plugin = adapter.as_plugin();
        assert!(adapter.activate(48_000.0, 1, 64));
        let events = OverflowEvents { events: duplicate_overflow_events(300, 260) };
        unsafe { overflow_flush(plugin, &events) };
        assert_overflow_value(unsafe { overflow_host_value(plugin, 23) } as f32, 1.0, "get_value p23");
        assert_overflow_value(unsafe { overflow_inner_param(plugin, 23) }, 1.0, "inner p23");
        assert_eq!(adapter.plane().unwrap().load(23), Some(1.0));

        let mut unique = ClapAdapter::new(OverflowPlugin::new(Arc::new(OverflowLog::default())));
        let plugin = unique.as_plugin();
        assert!(unique.activate(48_000.0, 1, 64));
        let events = OverflowEvents { events: (0..300).map(|index| if index == 299 { RawEvent::param(0, 31, 0.75) } else { RawEvent::param(0, 0, 0.25) }).collect() };
        unsafe { overflow_flush(plugin, &events) };
        assert_overflow_value(unsafe { overflow_host_value(plugin, 31) } as f32, 0.75, "get_value p31");
        assert_overflow_value(unsafe { overflow_inner_param(plugin, 31) }, 0.75, "inner p31");
        assert_eq!(unique.plane().unwrap().load(31), Some(0.75));
    }

    #[test]
    fn overflow_parameter_reaches_plane_and_plugin_in_zero_frame_block() {
        let mut adapter = ClapAdapter::new(OverflowPlugin::new(Arc::new(OverflowLog::default())));
        let plugin = adapter.as_plugin();
        assert!(adapter.activate(48_000.0, 1, 64));
        let events = OverflowEvents { events: duplicate_overflow_events(300, 260) };
        assert_eq!(unsafe { overflow_process(plugin, &events, 0, 1) }, PROCESS_CONTINUE);
        assert_overflow_value(unsafe { overflow_host_value(plugin, 23) } as f32, 1.0, "get_value p23");
        assert_overflow_value(unsafe { overflow_inner_param(plugin, 23) }, 1.0, "inner p23");
        assert_eq!(adapter.plane().unwrap().load(23), Some(1.0));

        let mut unique = ClapAdapter::new(OverflowPlugin::new(Arc::new(OverflowLog::default())));
        let plugin = unique.as_plugin();
        assert!(unique.activate(48_000.0, 1, 64));
        let events = OverflowEvents { events: (0..300).map(|index| if index == 299 { RawEvent::param(0, 31, 0.75) } else { RawEvent::param(0, 0, 0.25) }).collect() };
        assert_eq!(unsafe { overflow_process(plugin, &events, 0, 1) }, PROCESS_CONTINUE);
        assert_overflow_value(unsafe { overflow_host_value(plugin, 31) } as f32, 0.75, "get_value p31");
        assert_overflow_value(unsafe { overflow_inner_param(plugin, 31) }, 0.75, "inner p31");
        assert_eq!(unique.plane().unwrap().load(31), Some(0.75));
    }

    /// Opted in to 64-bit audio; the audio itself is left alone.
    struct WidePlugin;
    impl Plugin for WidePlugin {
        fn info(&self) -> &'static PluginInfo {
            &OVERFLOW_INFO
        }
        fn prepare(&mut self, _: f32, _: usize, _: usize) {}
        fn reset(&mut self) {}
        fn set_param(&mut self, _: &str, _: f32) -> bool {
            true
        }
        fn param(&self, _: &str) -> Option<f32> {
            Some(0.0)
        }
        fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
        fn supports_f64(&self) -> bool {
            true
        }
        fn process_f64(&mut self, _: &mut [&mut [f64]], _: usize) {}
    }

    /// One stereo block of 8 frames: `data64` out, the input in `data64` or `data32`.
    unsafe fn wide_block(plugin: *const clap_plugin, narrow_input: bool) -> (i32, [[f64; 8]; 2]) {
        let x = 1.0 + 1.0 / (1u64 << 40) as f64;
        let mut in64 = [[x; 8]; 2];
        let mut in32 = [[0.375f32; 8]; 2];
        let mut out = [[9.0f64; 8]; 2];
        let mut in64_ptrs = in64.each_mut().map(|c| c.as_mut_ptr());
        let mut in32_ptrs = in32.each_mut().map(|c| c.as_mut_ptr());
        let mut out_ptrs = out.each_mut().map(|c| c.as_mut_ptr());
        let input = clap_audio_buffer {
            data32: if narrow_input { in32_ptrs.as_mut_ptr() } else { std::ptr::null_mut() },
            data64: if narrow_input { std::ptr::null_mut() } else { in64_ptrs.as_mut_ptr() },
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };
        let mut output = clap_audio_buffer { data32: std::ptr::null_mut(), data64: out_ptrs.as_mut_ptr(), channel_count: 2, latency: 0, constant_mask: 0 };
        let process = clap_process {
            steady_time: 0,
            frames_count: 8,
            transport: std::ptr::null(),
            audio_inputs: &input,
            audio_outputs: &mut output,
            audio_inputs_count: 1,
            audio_outputs_count: 1,
            in_events: std::ptr::null(),
            out_events: std::ptr::null(),
        };
        let result = unsafe { (*plugin).process.unwrap()(plugin, &process) };
        (result, out)
    }

    #[test]
    fn a_skipped_64_bit_block_is_the_dry_input_as_a_block_that_runs() {
        let x = 1.0 + 1.0 / (1u64 << 40) as f64;
        let mut adapter = ClapAdapter::new(WidePlugin);
        let plugin = adapter.as_plugin();
        assert!(adapter.activate(48_000.0, 1, 64));
        let raw = unsafe { (*plugin).plugin_data as *mut Instance };
        // What a block that runs gives, then the same block skipped by a state call.
        let ran = [unsafe { wide_block(plugin, false) }, unsafe { wide_block(plugin, true) }];
        let held = unsafe { &*std::ptr::addr_of!((*raw).gate) }.enter_state(Duration::from_secs(1)).expect("the idle gate is free");
        let skipped = [unsafe { wide_block(plugin, false) }, unsafe { wide_block(plugin, true) }];
        assert!(adapter.dry_blocks() >= 2, "the blocks must be skipped, not processed");
        drop(held);
        assert_eq!(ran[0], (PROCESS_CONTINUE, [[x; 8]; 2]));
        assert_eq!(ran[1], (PROCESS_CONTINUE, [[0.375; 8]; 2]), "a data32 input is widened");
        assert_eq!(skipped, ran);

        // A plugin that did not opt in refuses the block and writes nothing, skipped or not.
        let mut adapter = ClapAdapter::new(OverflowPlugin::new(Arc::new(OverflowLog::default())));
        let plugin = adapter.as_plugin();
        assert!(adapter.activate(48_000.0, 1, 64));
        let raw = unsafe { (*plugin).plugin_data as *mut Instance };
        assert_eq!(unsafe { wide_block(plugin, false) }, (PROCESS_ERROR, [[9.0; 8]; 2]));
        let held = unsafe { &*std::ptr::addr_of!((*raw).gate) }.enter_state(Duration::from_secs(1)).expect("the idle gate is free");
        assert_eq!(unsafe { wide_block(plugin, false) }, (PROCESS_ERROR, [[9.0; 8]; 2]));
        drop(held);
    }

    #[test]
    fn overflow_parameter_survives_a_skipped_block() {
        let mut adapter = ClapAdapter::new(OverflowPlugin::new(Arc::new(OverflowLog::default())));
        let plugin = adapter.as_plugin();
        assert!(adapter.activate(48_000.0, 1, 64));
        let raw = unsafe { (*plugin).plugin_data as *mut Instance };
        let held = unsafe { &*std::ptr::addr_of!((*raw).gate) }.enter_state(Duration::from_secs(1)).expect("the idle gate is free");
        let events = OverflowEvents { events: duplicate_overflow_events(300, 260) };
        assert_eq!(unsafe { overflow_process(plugin, &events, 64, 1) }, PROCESS_CONTINUE);
        assert!(adapter.dry_blocks() >= 1, "the block must be skipped, not processed");
        drop(held);
        let none = OverflowEvents { events: Vec::new() };
        assert_eq!(unsafe { overflow_process(plugin, &none, 64, 1) }, PROCESS_CONTINUE);
        assert_eq!(adapter.plane().unwrap().load(23), Some(1.0));
        assert_overflow_value(unsafe { overflow_host_value(plugin, 23) } as f32, 1.0, "get_value p23");
        assert_overflow_value(unsafe { overflow_inner_param(plugin, 23) }, 1.0, "inner p23");
    }

    #[test]
    fn skipped_block_note_off_eviction_keeps_queued_and_overflowed_parameters() {
        let mut adapter = ClapAdapter::new(OverflowPlugin::new(Arc::new(OverflowLog::default())));
        let plugin = adapter.as_plugin();
        assert!(adapter.activate(48_000.0, 1, 64));
        let raw = unsafe { (*plugin).plugin_data as *mut Instance };
        let held = unsafe { &*std::ptr::addr_of!((*raw).gate) }.enter_state(Duration::from_secs(1)).expect("the idle gate is free");
        // 254 note-offs, then two parameters fill the queue. The first overflowing
        // note-off evicts the p23 slot; the second evicts the p31 slot.
        let mut events: Vec<RawEvent> = (0..254).map(|index| RawEvent::note_off(0, 0, (index % 128) as i16)).collect();
        events.push(RawEvent::param(0, 31, 0.75));
        events.push(RawEvent::param(0, 23, 0.0));
        events.push(RawEvent::param(0, 23, 1.0));
        events.push(RawEvent::note_off(0, 1, 0));
        events.push(RawEvent::note_off(0, 1, 1));
        let events = OverflowEvents { events };
        assert_eq!(unsafe { overflow_process(plugin, &events, 64, 1) }, PROCESS_CONTINUE);
        assert!(adapter.dry_blocks() >= 1, "the block must be skipped, not processed");
        assert_eq!(adapter.plane().unwrap().load(23), Some(1.0));
        assert_eq!(adapter.plane().unwrap().load(31), Some(0.75));
        drop(held);
        let none = OverflowEvents { events: Vec::new() };
        assert_eq!(unsafe { overflow_process(plugin, &none, 64, 1) }, PROCESS_CONTINUE);
        assert_overflow_value(unsafe { overflow_inner_param(plugin, 23) }, 1.0, "inner p23");
        assert_overflow_value(unsafe { overflow_inner_param(plugin, 31) }, 0.75, "inner p31");
    }

    #[test]
    fn a_reset_and_a_flush_during_a_state_call_wait_for_the_next_block() {
        let log = Arc::new(OverflowLog::default());
        let mut adapter = ClapAdapter::new(OverflowPlugin::new(log.clone()));
        let plugin = adapter.as_plugin();
        assert!(adapter.activate(48_000.0, 1, 64));
        let raw = unsafe { (*plugin).plugin_data as *mut Instance };
        let resets = log.resets.load(Ordering::SeqCst);
        let held = unsafe { &*std::ptr::addr_of!((*raw).gate) }.enter_state(Duration::from_secs(1)).expect("the idle gate is free");
        let events = OverflowEvents { events: vec![RawEvent::param(0, 23, 1.0)] };
        unsafe {
            (*plugin).reset.unwrap()(plugin);
            overflow_flush(plugin, &events);
        }
        assert_eq!(log.resets.load(Ordering::SeqCst), resets, "the plugin belongs to the state call");
        assert_overflow_value(unsafe { overflow_inner_param(plugin, 23) }, 0.0, "inner p23 during the call");
        assert_eq!(adapter.plane().unwrap().load(23), Some(1.0), "the host reads its value back");
        drop(held);
        let none = OverflowEvents { events: Vec::new() };
        for _ in 0..2 {
            assert_eq!(unsafe { overflow_process(plugin, &none, 64, 1) }, PROCESS_CONTINUE);
        }
        assert_eq!(log.resets.load(Ordering::SeqCst), resets + 1, "once, by the next block");
        assert_overflow_value(unsafe { overflow_inner_param(plugin, 23) }, 1.0, "inner p23");
    }

    struct OverflowHost {
        restarts: AtomicU32,
    }

    unsafe extern "C" fn overflow_request_restart(host: *const clap_host) {
        let host = unsafe { &*((*host).host_data as *const OverflowHost) };
        host.restarts.fetch_add(1, Ordering::SeqCst);
    }

    fn overflow_host(host: &OverflowHost) -> clap_host {
        clap_host {
            clap_version: CLAP_VERSION,
            host_data: host as *const OverflowHost as *mut c_void,
            name: c"overflow host".as_ptr(),
            vendor: c"test".as_ptr(),
            url: c"".as_ptr(),
            version: c"1".as_ptr(),
            get_extension: None,
            request_restart: Some(overflow_request_restart),
            request_process: None,
            request_callback: None,
        }
    }

    fn control_overflow_events() -> Vec<RawEvent> {
        (0..300)
            .map(|index| match index {
                23 => RawEvent::param(0, 29, 0.0),
                24 => RawEvent::param(0, 30, 0.0),
                260 => RawEvent::param(0, 29, 1.0),
                261 => RawEvent::param(0, 30, 64.0),
                _ => RawEvent::param(0, 0, 0.25),
            })
            .collect()
    }

    #[test]
    fn overflow_bypass_and_latency_are_seen_in_process_and_params_flush() {
        // process
        let host = OverflowHost { restarts: AtomicU32::new(0) };
        let log = Arc::new(OverflowLog::default());
        let clap_host = overflow_host(&host);
        let mut adapter = unsafe { ClapAdapter::with_host(OverflowPlugin::new(log.clone()), &clap_host) };
        let plugin = adapter.as_plugin();
        assert!(adapter.activate(48_000.0, 1, 64));
        let events = OverflowEvents { events: control_overflow_events() };
        assert_eq!(unsafe { overflow_process(plugin, &events, 64, 1) }, PROCESS_CONTINUE);
        assert_overflow_value(unsafe { overflow_host_value(plugin, 29) } as f32, 1.0, "get_value p29");
        assert_overflow_value(unsafe { overflow_inner_param(plugin, 29) }, 1.0, "inner p29");
        assert!(log.bypass.load(Ordering::SeqCst), "sync_bypass did not see the overflowed bypass value");
        assert!(log.bypass_calls.load(Ordering::SeqCst) > 0);
        assert_overflow_value(unsafe { overflow_inner_param(plugin, 30) }, 64.0, "inner p30");
        assert_eq!(host.restarts.load(Ordering::SeqCst), 1, "watch_latency did not see the overflowed latency");

        // params.flush
        let host = OverflowHost { restarts: AtomicU32::new(0) };
        let log = Arc::new(OverflowLog::default());
        let clap_host = overflow_host(&host);
        let mut adapter = unsafe { ClapAdapter::with_host(OverflowPlugin::new(log.clone()), &clap_host) };
        let plugin = adapter.as_plugin();
        assert!(adapter.activate(48_000.0, 1, 64));
        let events = OverflowEvents { events: control_overflow_events() };
        unsafe { overflow_flush(plugin, &events) };
        assert_overflow_value(unsafe { overflow_host_value(plugin, 29) } as f32, 1.0, "get_value p29");
        assert_overflow_value(unsafe { overflow_inner_param(plugin, 29) }, 1.0, "inner p29");
        assert!(log.bypass.load(Ordering::SeqCst), "sync_bypass did not see the overflowed bypass value in flush");
        assert_overflow_value(unsafe { overflow_inner_param(plugin, 30) }, 64.0, "inner p30");
        assert_eq!(host.restarts.load(Ordering::SeqCst), 1, "watch_latency did not see the overflowed latency in flush");
    }
}

#[cfg(test)]
mod position_tests {
    use super::*;

    fn transport(flags: u32, seconds: f64) -> clap_event_transport {
        let mut t: clap_event_transport = unsafe { std::mem::zeroed() };
        t.flags = flags;
        t.song_pos_seconds = (seconds * (1i64 << 31) as f64) as i64;
        t
    }

    /// The plugin's transport and the ARA renderer take their position from this one function: the
    /// seconds timeline when there is one, else the steady counter; no transport: not playing.
    /// (Before, the renderer used 0 where the plugin used the steady counter.)
    #[test]
    fn one_position_for_the_plugin_and_the_renderer() {
        let seconds = transport(TRANSPORT_IS_PLAYING | TRANSPORT_HAS_SECONDS, 2.5);
        assert_eq!(block_position(&seconds, 7, 48_000.0), (true, 120_000));
        let beats = transport(TRANSPORT_IS_PLAYING | TRANSPORT_HAS_BEATS, 0.0);
        assert_eq!(block_position(&beats, 135, 48_000.0), (true, 135));
        assert_eq!(block_position(&beats, -5, 48_000.0), (true, 0));
        assert_eq!(block_position(std::ptr::null(), 199, 48_000.0), (false, 199));
    }
}
