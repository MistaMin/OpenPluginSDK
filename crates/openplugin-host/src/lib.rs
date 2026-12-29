//! Module: openplugin-host
//! Purpose: In-process Rust host session managing parameter plane, scratch buffers, state gating, and audio rendering.
//! Dependencies: openplugin-core.
//! Entry: `HostSession`, `UnsupportedRate`, `STATE_WAIT`, `Plugin`.
//! Audio thread: `process_*`, `store_param`, `load_param`, `apply_preset`, and `meters` are allocation-free and wait-free; `prepare`/state calls are main-thread.
//!
//! Rust host session for one [`Plugin`].
//!
//! A host builds its parameter list from [`HostSession::param_info`], writes the plane with
//! [`HostSession::store_param`], and renders with [`HostSession::process_stereo`],
//! [`HostSession::process_planar`], or [`HostSession::process_interleaved`].
//! Those calls copy through scratch allocated in [`HostSession::prepare`], so
//! the same slices may be the input and the output.
//!
//! `store_param`, `load_param`, `apply_preset`, and `meters` do not enter the
//! plugin object and do not allocate. The audio thread applies the plane
//! inside `process_*`. `prepare` stays exclusive with `process`.
//!
//! # Session state and the audio thread
//!
//! [`HostSession::save_bytes`] and [`HostSession::load_bytes`] need `&mut` access to the plugin object, which the audio
//! thread uses inside `process_*`. A one-word gate
//! ([`openplugin_core::PluginGate`], the one the CLAP entry uses) arbitrates.
//! The audio thread waits on it only as the gate's documentation says: in real
//! time a few microseconds ([`openplugin_core::gate::AUDIO_SPIN`], at most
//! about twice that), offline ([`HostSession::set_offline`]) for the call, at
//! most [`openplugin_core::gate::OFFLINE_WAIT`]:
//!
//! - `process_*` take the gate per block ([`openplugin_core::PluginGate::enter_block`]).
//!   A block that meets a state call holding the plugin longer than that (or,
//!   at the gate's cap, loses its final attempt to a call's soft bit with the
//!   plugin free) is **skipped**: the input is copied to the output (dry), the plugin is not
//!   entered, the call still returns success, and [`HostSession::dry_blocks`]
//!   counts it. The skipped block's parameter events go to the plane and its
//!   notes and MIDI are delivered at the start of the next block. `reset`
//!   takes the gate only if it is free; one that cannot enter is remembered
//!   and runs at the start of the next block that can.
//! - A state call (message thread) serialises with other state calls on a
//!   mutex and takes the plugin in a gap between blocks (in real time early
//!   in one, so that it is over before the next block), or announces itself
//!   after [`openplugin_core::gate::GAP_WAIT`] and waits for the block in
//!   flight. The wait is bounded by [`STATE_WAIT`]; on timeout the call fails
//!   and changes nothing.
//!
//! The audio side allocates nothing. A plugin without a chunk
//! ([`openplugin_core::has_state_chunk`]) saves and loads through the
//! parameter plane and never takes the gate, so none of its blocks is skipped.
//!
//! # Example
//!
//! ```
//! use openplugin_core::{Category, ParamInfo, PluginInfo, Unit};
//! use openplugin_host::{HostSession, Plugin};
//!
//! static PARAMS: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db)];
//! static INFO: PluginInfo =
//!     PluginInfo::new("com.example.gain", "Gain", "Example", "1.0.0", Category::Utility, &PARAMS);
//!
//! #[derive(Default)]
//! struct Gain { db: f32 }
//!
//! impl Plugin for Gain {
//!     fn info(&self) -> &'static PluginInfo { &INFO }
//!     fn prepare(&mut self, _rate: f32, _max_block: usize, _channels: usize) {}
//!     fn reset(&mut self) {}
//!     fn set_param(&mut self, id: &str, value: f32) -> bool {
//!         if id != "gain" { return false; }
//!         self.db = PARAMS[0].clamp(value);
//!         true
//!     }
//!     fn param(&self, id: &str) -> Option<f32> { (id == "gain").then_some(self.db) }
//!     fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
//!         let linear = 10f32.powf(self.db / 20.0);
//!         for channel in io {
//!             channel[..frames].iter_mut().for_each(|sample| *sample *= linear);
//!         }
//!     }
//! }
//!
//! // 48 kHz, blocks of up to 64 frames, stereo.
//! let session = HostSession::new(Box::new(Gain::default()), 48_000.0, 64, 2).unwrap();
//! assert!(session.store_param(0, -6.0)); // plain units: dB
//!
//! let mut left = [1.0f32; 64];
//! let mut right = [1.0f32; 64];
//! assert!(session.process_stereo(&mut left, &mut right)); // the plane is applied here
//! assert!((left[0] - 0.501).abs() < 1e-3);
//!
//! let saved = session.save_bytes().unwrap();
//! assert!(session.store_param(0, 0.0));
//! assert!(session.load_bytes(&saved));
//! assert_eq!(session.load_param(0), -6.0);
//! ```
#![allow(unsafe_code)]
#![deny(missing_docs)]

use std::cell::UnsafeCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{fence, AtomicBool, AtomicI32, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use openplugin_core::{
    decode_session, encode_session, has_state_chunk, release_momentary, sample_rate_supported, AudioHold, BusMeters, Channels, ChannelsMut, DenormalGuard, EditorState,
    HostNotifier, HostSpace, MeterFrame, MeterRelay, ParamCursor, ParamFlags, ParamInfo, ParamPlane, PluginGate, PluginInfo, Seqlock, SessionData, Tail,
    MAX_AUDIO_CHANNELS,
};
use openplugin_core::session_data::decode_record;

pub use openplugin_core::Plugin;

#[doc(hidden)]
pub mod block;
/// The Rust side of the `op_shell_*` C ABI, for `export_shell!`. The C ABI
/// (`native/include/op_shell.h`, versioned by `OP_SHELL_ABI`) is the
/// contract; these Rust items are not part of the frozen API.
#[doc(hidden)]
pub mod shell;
/// The ARA calls of the C ABI (shell ABI 11), for `export_shell!` and the CLAP
/// entry. Like [`shell`], not part of the frozen API.
#[doc(hidden)]
pub mod ara;

pub(crate) struct PresetEntry {
    pub(crate) name: &'static str,
    pub(crate) values: &'static [f32],
}

/// [`HostSession::new`] was given a sample rate outside
/// [`openplugin_core::MIN_SAMPLE_RATE`]..=[`openplugin_core::MAX_SAMPLE_RATE`],
/// or one the plugin refuses. The field is the rate that was refused, in Hz.
///
/// ```
/// use openplugin_host::UnsupportedRate;
///
/// let error = UnsupportedRate(1.0);
/// assert_eq!(error.to_string(), "sample rate 1 Hz is not supported");
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnsupportedRate(pub f64);

impl std::fmt::Display for UnsupportedRate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "sample rate {} Hz is not supported", self.0)
    }
}

impl std::error::Error for UnsupportedRate {}

pub(crate) fn collect_presets(plugin: &dyn Plugin) -> Vec<PresetEntry> {
    (0..plugin.preset_count())
        .filter_map(|index| plugin.preset_values(index).map(|values| PresetEntry { name: plugin.preset_name(index), values }))
        .collect()
}

struct Audio {
    inner: Box<dyn Plugin>,
    buffers: Vec<Vec<f32>>,
    sidechain: Vec<Vec<f32>>,
    /// With a `Plugin::bus_list`: `sidechain` holds every further input and this every further output.
    aux_out: Vec<Vec<f32>>,
    bus_list: Option<&'static openplugin_core::BusList>,
    /// f64 scratch for the 64-bit calls, allocated in `new`/`prepare` so the
    /// f64 path never allocates on the audio thread.
    buffers64: Vec<Vec<f64>>,
    sidechain64: Vec<Vec<f64>>,
    cursor: ParamCursor,
    applied_offline: Option<bool>,
    /// The plugin was told of an offline render before a block: the next block still releases the
    /// momentary parameters ([`HostSession::apply_offline`]).
    release_due: bool,
    /// False from [`HostSession::new_unprepared`] to [`HostSession::prepare_held`]: no block runs.
    prepared: bool,
    channels: usize,
    side_channels: usize,
    max_block: usize,
    rate: f32,
    /// Events of the block in flight, sorted by offset. Capacity fixed at creation.
    events: Vec<block::OpEvent>,
    /// MIDI the plugin produced in the last block. Capacity fixed at creation.
    midi_out: Vec<block::OpMidiEvent>,
    /// Entries of `midi_out` already handed to the host.
    midi_read: usize,
    /// Long MIDI the plugin produced in the last block. Made at creation.
    long_out: openplugin_core::midi::LongQueue,
    /// Index into `supported_layouts` last selected.
    layout_index: u32,
    /// The layout selected before the session was prepared ([`HostSession::prepare_held`]).
    layout: Option<openplugin_core::IoConfig>,
    /// The plugin's own state loaded before the session was prepared, for its second load
    /// ([`HostSession::prepare_held`]).
    chunk: Vec<u8>,
    /// [`Plugin::note_expressions`], read once at creation.
    expressions: openplugin_core::ExpressionSet,
    /// The MPE receiver of a plugin that asked for MPE ([`Plugin::mpe_input`]):
    /// note and raw MIDI events go through it.
    mpe: Option<openplugin_core::MpeReceiver>,
}

/// A tail in seconds: infinity for an endless tail, zero for none or unknown.
/// [`Plugin::max_latency`] as a `u32` (0 for none).
fn declared_max(plugin: &dyn Plugin) -> u32 {
    plugin.max_latency().unwrap_or(0).min(u32::MAX as usize) as u32
}

fn tail_seconds_of(tail: Tail, rate: f32) -> f64 {
    match tail {
        Tail::Infinite => f64::INFINITY,
        Tail::Finite(samples) => f64::from(samples) / f64::from(rate.max(1.0)),
        _ => 0.0,
    }
}

/// Longest a state call waits for a block in flight before it gives up. Two
/// seconds, and part of the API: the native shells document the same bound.
pub const STATE_WAIT: Duration = Duration::from_secs(2);

/// The audio side of the gate for one block (or reset). While it lives the
/// thread runs with denormals flushed ([`Plugin::flush_denormals`]); the
/// host's mode comes back when it drops, at the end of the call or while a
/// panic unwinds out of the plugin.
struct AudioGuard<'a> {
    _hold: AudioHold<'a>,
    _flush: DenormalGuard,
}

/// One host instance of one plugin: the parameter plane, the meters, and the plugin object
/// behind the gate described in the [crate docs](crate).
///
/// It is `Send + Sync`: share it (`Arc<HostSession>`) between the message thread and the
/// audio thread. Message-thread calls use the plane and the atomics; only one thread at a
/// time may call the `process_*` methods and [`HostSession::reset`] (the audio thread), and
/// [`HostSession::prepare`] must not run beside them. The [crate docs](crate) have a full
/// example.
///
/// ```
/// # use openplugin_core::{Category, ParamInfo, PluginInfo, Unit};
/// # use openplugin_host::{HostSession, Plugin};
/// # static INFO: PluginInfo = PluginInfo::new("com.example.thru", "Thru", "Example", "1", Category::Utility, &[]);
/// # struct Thru;
/// # impl Plugin for Thru {
/// #     fn info(&self) -> &'static PluginInfo { &INFO }
/// #     fn prepare(&mut self, _: f32, _: usize, _: usize) {}
/// #     fn reset(&mut self) {}
/// #     fn set_param(&mut self, _: &str, _: f32) -> bool { false }
/// #     fn param(&self, _: &str) -> Option<f32> { None }
/// #     fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
/// # }
/// use std::sync::Arc;
///
/// let session = Arc::new(HostSession::new(Box::new(Thru), 44_100.0, 256, 2).unwrap());
/// let audio = Arc::clone(&session);
/// std::thread::spawn(move || {
///     let mut planar = [[0.25f32; 256]; 2];
///     let [left, right] = &mut planar;
///     assert!(audio.process_planar(&mut [&mut left[..], &mut right[..]]));
/// })
/// .join()
/// .unwrap();
/// assert_eq!(session.latency(), 0);
/// ```
pub struct HostSession {
    audio: UnsafeCell<Audio>,
    plane: ParamPlane,
    /// The audio thread's consistent copy of `plane` while `plane_epoch` is even.
    plane_snapshot: ParamPlane,
    /// Odd while a whole-set store (a preset) writes `plane`, even after.
    plane_epoch: AtomicU32,
    meters: Seqlock<MeterFrame>,
    /// The same frames on their way to the open editor.
    levels: Arc<MeterRelay>,
    bus_meters: Seqlock<BusMeters>,
    latency: AtomicU32,
    /// The latency [`HostSession::latency`] last returned: what the host knows.
    told_latency: AtomicU32,
    /// Set when a block, a reset or a state call saw [`Plugin::latency`] move.
    latency_moved: AtomicBool,
    /// The plugin's [`HostNotifier`] (a clone of the one it was given).
    notifier: HostNotifier,
    /// [`Plugin::max_latency`] as of the last `prepare` (0 when the plugin
    /// declares none): what [`HostSession::max_latency`] adds to the latency.
    declared_max_latency: AtomicU32,
    /// The table [`Plugin::info`] returned the last time the plugin object was
    /// reached (after every block, a reset, a state or track call): the names
    /// and text a host should show now. `info` stays the table of creation,
    /// which fixes the ids, ranges and order.
    current_info: AtomicPtr<PluginInfo>,
    /// The plugin raised [`HostNotifier::PARAM_INFO`] (or `current_info`
    /// moved) and the host has not been told yet: it is told once
    /// `current_info` has been read after the change.
    info_pending: AtomicBool,
    offline: AtomicU32,
    extras: block::PendingExtras,
    preset: AtomicI32,
    info: &'static PluginInfo,
    presets: Vec<PresetEntry>,
    /// [`Plugin::editor_state`], taken once at creation.
    editor_state: Option<EditorState>,
    /// The plugin has no chunk (`!has_state_chunk`, asked once): save and load
    /// then use the parameter plane alone and never take the gate.
    state_in_params: bool,
    /// The instance's session data ([`Self::set_session_data`]), saved and loaded in the chunk
    /// field of a parameters-only plugin's state. Message thread only.
    session_data: Mutex<Option<SessionData>>,
    /// Seconds of tail as `f64` bits, refreshed after every block.
    tail: AtomicU64,
    /// Who is inside the plugin object: a block, or a state call.
    gate: PluginGate,
    /// Notes and MIDI of blocks a state call made the audio thread skip, for
    /// the next block. Audio thread only; capacity fixed at creation.
    carry: UnsafeCell<Vec<block::OpEvent>>,
    /// Long MIDI the shell handed in for the next block that runs, addressed
    /// by `EVENT_MIDI_LONG` events. Audio thread only; made at creation.
    long_in: UnsafeCell<openplugin_core::midi::LongQueue>,
    /// Set by a block that a state call skipped: `Audio::long_out` is the block before's.
    long_stale: std::sync::atomic::AtomicBool,
    /// Serialises state calls with each other (message thread only).
    state_lock: Mutex<()>,
    /// A `reset` that found the gate busy; the next block performs it.
    reset_pending: AtomicBool,
    /// MIDI output events lost to a full buffer since the last read.
    midi_dropped: AtomicU32,
    /// [`Plugin::flush_denormals`], read once at creation: every call that
    /// enters the audio side (blocks, `reset`, MIDI out) runs flushed.
    flush_denormals: bool,
}

unsafe impl Send for HostSession {}
unsafe impl Sync for HostSession {}

impl HostSession {
    /// Builds a host session and prepares the plugin once. `sample_rate` is in Hz, `max_block`
    /// is the largest block in frames, `channels` the main-bus channel count. The rate is
    /// checked as [`HostSession::prepare`] checks it ([`UnsupportedRate`] otherwise);
    /// `max_block` and `channels` are clamped to 1..=65536 and 1..=[`MAX_AUDIO_CHANNELS`].
    ///
    /// Message thread. Allocates the scratch buffers and event queues the audio side then uses.
    pub fn new(plugin: Box<dyn Plugin>, sample_rate: f64, max_block: usize, channels: usize) -> Result<Self, UnsupportedRate> {
        Self::build(plugin, sample_rate, max_block, channels, true)
    }

    /// [`Self::new`] without the `prepare`, for a shell that has the host's layout, state and values
    /// for the plugin first: select, load and store them, then call [`Self::prepare_held`]. No block
    /// runs before that.
    pub(crate) fn new_unprepared(plugin: Box<dyn Plugin>, sample_rate: f64, max_block: usize, channels: usize) -> Result<Self, UnsupportedRate> {
        Self::build(plugin, sample_rate, max_block, channels, false)
    }

    fn build(mut plugin: Box<dyn Plugin>, sample_rate: f64, max_block: usize, channels: usize, prepare: bool) -> Result<Self, UnsupportedRate> {
        if !sample_rate_supported(sample_rate) || !plugin.accepts_sample_rate(sample_rate as f32) {
            return Err(UnsupportedRate(sample_rate));
        }
        let notifier = HostNotifier::new();
        plugin.set_host_notifier(notifier.clone());
        let info = plugin.info();
        let presets = collect_presets(plugin.as_ref());
        let editor_state = plugin.editor_state();
        let state_in_params = !has_state_chunk(plugin.as_mut());
        let flush_denormals = plugin.flush_denormals();
        let plane = ParamPlane::new(info);
        plane.seed_from(plugin.as_ref());
        let plane_snapshot = ParamPlane::new(info);
        let max_block = max_block.clamp(1, 65_536);
        let channels = channels.clamp(1, MAX_AUDIO_CHANNELS);
        let side_channels = side_width(plugin.as_ref());
        let bus_list = plugin.bus_list();
        let aux_out_channels = bus_list.map_or(0, |list| list.output_channels().min(MAX_AUDIO_CHANNELS));
        let rate = sample_rate as f32;
        let mut cursor = ParamCursor::new(plane.len());
        if prepare {
            plugin.prepare(rate, max_block, channels);
            cursor.pull(&plane, plugin.as_mut());
        }
        let latency = plugin.latency() as u32;
        let declared_max_latency = declared_max(plugin.as_ref());
        let tail = tail_seconds_of(plugin.tail(), rate);
        let expressions = plugin.note_expressions();
        let mpe = openplugin_core::MpeReceiver::for_plugin(plugin.as_ref());
        // What the plugin set while it was made and prepared is no change of the project.
        notifier.take_some(HostNotifier::STATE);
        Ok(Self {
            audio: UnsafeCell::new(Audio {
                inner: plugin,
                buffers: (0..channels).map(|_| vec![0.0; max_block]).collect(),
                sidechain: (0..side_channels).map(|_| vec![0.0; max_block]).collect(),
                aux_out: (0..aux_out_channels).map(|_| vec![0.0; max_block]).collect(),
                bus_list,
                buffers64: (0..channels).map(|_| vec![0.0; max_block]).collect(),
                sidechain64: (0..side_channels).map(|_| vec![0.0; max_block]).collect(),
                cursor,
                applied_offline: None,
                release_due: false,
                prepared: prepare,
                channels,
                side_channels,
                max_block,
                rate,
                // A block's own events plus the ones carried from skipped blocks.
                events: Vec::with_capacity(2 * block::MAX_EVENTS),
                midi_out: Vec::with_capacity(block::MAX_MIDI_OUT),
                midi_read: 0,
                long_out: openplugin_core::midi::LongQueue::new(),
                layout_index: 0,
                layout: None,
                chunk: Vec::new(),
                expressions,
                mpe,
            }),
            plane,
            plane_snapshot,
            plane_epoch: AtomicU32::new(0),
            meters: Seqlock::new(MeterFrame::SILENT),
            levels: Arc::new(MeterRelay::new()),
            bus_meters: Seqlock::new(BusMeters::SILENT),
            latency: AtomicU32::new(latency),
            told_latency: AtomicU32::new(latency),
            latency_moved: AtomicBool::new(false),
            notifier,
            declared_max_latency: AtomicU32::new(declared_max_latency),
            current_info: AtomicPtr::new(info as *const PluginInfo as *mut PluginInfo),
            info_pending: AtomicBool::new(false),
            offline: AtomicU32::new(0),
            extras: block::PendingExtras::default(),
            preset: AtomicI32::new(-1),
            info,
            presets,
            editor_state,
            state_in_params,
            session_data: Mutex::new(None),
            tail: AtomicU64::new(tail.to_bits()),
            gate: PluginGate::new(),
            carry: UnsafeCell::new(Vec::with_capacity(block::MAX_EVENTS)),
            long_in: UnsafeCell::new(openplugin_core::midi::LongQueue::new()),
            long_stale: std::sync::atomic::AtomicBool::new(false),
            state_lock: Mutex::new(()),
            reset_pending: AtomicBool::new(false),
            midi_dropped: AtomicU32::new(0),
            flush_denormals,
        })
    }

    /// Audio side of the gate for one block (`PluginGate::enter_block`): `None` when the block
    /// is skipped (a state call holds the plugin longer than the gate's spin in real time, or
    /// longer than its offline wait). Never allocates. Sets flush-to-zero for as long as the guard
    /// lives. Runs a deferred reset first.
    fn enter_block(&self) -> Option<AudioGuard<'_>> {
        self.audio_guard(self.gate.enter_block()?)
    }

    /// The same without waiting (`PluginGate::enter_audio`), for what is not a block: a reset
    /// asked from the render thread, MIDI taken after a block.
    fn enter_audio(&self) -> Option<AudioGuard<'_>> {
        self.audio_guard(self.gate.enter_audio()?)
    }

    fn audio_guard<'a>(&'a self, hold: openplugin_core::gate::AudioHold<'a>) -> Option<AudioGuard<'a>> {
        let guard = AudioGuard { _hold: hold, _flush: DenormalGuard::new_if(self.flush_denormals) };
        if self.reset_pending.swap(false, Ordering::AcqRel) {
            let audio = unsafe { &mut *self.audio.get() };
            audio.inner.reset();
            for buffer in &mut audio.buffers {
                buffer.fill(0.0);
            }
            for buffer in &mut audio.buffers64 {
                buffer.fill(0.0);
            }
            for buffer in &mut audio.sidechain64 {
                buffer.fill(0.0);
            }
        }
        Some(guard)
    }

    /// Blocks passed through dry since the engine was made, because a state call held the plugin
    /// ([`openplugin_core::gate`]: in real time a call that held it longer than the spin, offline
    /// calls that held it for the offline wait, and a wait that reached its cap from the block's
    /// entry; the gate's documentation has the cases). Any thread.
    pub fn dry_blocks(&self) -> u64 {
        self.gate.dry_blocks()
    }

    /// Blocks whose first compare-exchange at the gate failed, whether they then ran or were
    /// passed dry ([`openplugin_core::PluginGate::waited_blocks`]): a call held the plugin, had
    /// announced itself or only raised its soft bit (which a request that clears at once also
    /// does). A test reads here that its blocks met its calls. Any thread.
    pub fn waited_blocks(&self) -> u64 {
        self.gate.waited_blocks()
    }

    /// Run `f` with exclusive access to the audio state. Message thread.
    /// `None` when no block finished within [`STATE_WAIT`]; `f` did not run.
    fn with_exclusive<T>(&self, f: impl FnOnce(&mut Audio) -> T) -> Option<T> {
        let _serial = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
        let _held = self.gate.enter_state(STATE_WAIT)?;
        Some(f(unsafe { &mut *self.audio.get() }))
    }

    /// What the engine shares with its editor ([`Plugin::editor_state`]).
    pub fn editor_state(&self) -> Option<EditorState> {
        self.editor_state.clone()
    }

    /// How long the output rings after the input stops, in seconds, as of
    /// the last block. Infinity for an endless tail. Any thread; never blocks.
    pub fn tail_seconds(&self) -> f64 {
        f64::from_bits(self.tail.load(Ordering::Acquire))
    }

    /// The plugin's display name ([`PluginInfo::name`]). Any thread; never blocks, never allocates.
    pub fn name(&self) -> &'static str {
        self.info.name
    }

    /// How many parameters the plugin has; valid indices are `0..param_count()`. Fixed for the
    /// session's life. Any thread; never blocks, never allocates.
    pub fn param_count(&self) -> usize {
        self.info.params.len()
    }

    /// The descriptor of parameter `index`, from the table of creation (ids, ranges and order
    /// never change; see [`HostSession::current_info`] for names that may). `None` for an
    /// index at or past [`HostSession::param_count`]. Any thread; never allocates.
    pub fn param_info(&self, index: usize) -> Option<&'static ParamInfo> {
        self.info.params.get(index)
    }

    /// How many factory presets [`HostSession::apply_preset`] accepts: those for which
    /// [`Plugin::preset_values`] returned values at creation. Any thread; never allocates.
    pub fn preset_count(&self) -> usize {
        self.presets.len()
    }

    /// The name of factory preset `index`, or `""` for an index at or past
    /// [`HostSession::preset_count`]. Any thread; never allocates.
    pub fn preset_name(&self, index: usize) -> &'static str {
        self.presets.get(index).map(|entry| entry.name).unwrap_or("")
    }

    /// Write a plain value (the parameter's own units, such as dB or Hz) onto the parameter
    /// plane ([`ParamPlane::store`]); the audio thread applies it on the next `process_*`.
    /// `store`/`load` name the plane, where [`Plugin::set_param`]/`param` name the plugin.
    ///
    /// The value is clamped to the parameter's range; NaN becomes the default. Returns false,
    /// and stores nothing, for an index at or past [`HostSession::param_count`]. Any thread;
    /// never blocks, never allocates.
    pub fn store_param(&self, index: usize, value: f32) -> bool {
        self.plane.store(index, value)
    }

    /// The plain value last stored on the plane for parameter `index` (by the host, a preset,
    /// a state load, or the plugin's own values at creation). `0.0` for an index at or past
    /// [`HostSession::param_count`]. Any thread; never blocks, never allocates.
    pub fn load_param(&self, index: usize) -> f32 {
        self.plane.load(index).unwrap_or(0.0)
    }

    /// Stores the value a VST3, Audio Unit or AAX host sees ([`HostSpace::SHELLS`]): plain units,
    /// or normalized travel for a parameter shown normalized there. Returns false for an index
    /// at or past [`HostSession::param_count`]. Any thread; never blocks, does not allocate.
    pub fn store_host(&self, index: usize, value: f32) -> bool {
        let Some(param) = self.info.params.get(index) else {
            return false;
        };
        self.plane.store(index, param.from_host(HostSpace::SHELLS, value))
    }

    /// The value a VST3, Audio Unit or AAX host sees ([`HostSession::store_host`]). For an index
    /// at or past [`HostSession::param_count`], `0.0`. Any thread; never blocks, never allocates.
    pub fn load_host(&self, index: usize) -> f32 {
        let value = self.load_param(index);
        self.info.params.get(index).map_or(value, |param| param.to_host(HostSpace::SHELLS, value))
    }

    /// Plain value from normalized 0..1 travel, using the parameter taper.
    /// The audio thread applies it on the next `process_*`. A non-finite `normalized` stores
    /// the default; values outside 0..1 are clamped to the range. Returns false for an index
    /// at or past [`HostSession::param_count`]. Any thread; never blocks, does not allocate.
    pub fn store_normalized(&self, index: usize, normalized: f32) -> bool {
        let Some(param) = self.info.params.get(index) else {
            return false;
        };
        let travel = if normalized.is_finite() { normalized } else { param.to_normalized(param.default) };
        self.plane.store(index, param.from_normalized(travel))
    }

    /// Parameter `index` as normalized 0..1 travel through its taper ([`ParamInfo::to_normalized`]).
    /// `0.0` for an index at or past [`HostSession::param_count`]. Any thread; never allocates.
    pub fn load_normalized(&self, index: usize) -> f32 {
        let Some(param) = self.info.params.get(index) else {
            return 0.0;
        };
        param.to_normalized(self.load_param(index))
    }

    /// The latency as of the last block (or `prepare`, `reset`, a state
    /// load). This is the host's read: the value is remembered as the one the
    /// host knows, so [`HostSession::take_changes`] does not report it again.
    /// Any thread; never blocks.
    pub fn latency(&self) -> u32 {
        let now = self.latency.load(Ordering::Acquire);
        self.told_latency.store(now, Ordering::Release);
        now
    }

    /// What changed since the last call, as [`HostNotifier`] bits: the
    /// plugin's own [`HostNotifier`] calls, plus [`HostNotifier::LATENCY`]
    /// when a block saw [`Plugin::latency`] move. A latency equal to the one
    /// the host last read through [`HostSession::latency`] is not reported,
    /// so a new engine that comes up with the latency the host already
    /// knows is quiet. Each change is reported once. Any thread (the shells
    /// call it on their main thread); never blocks, never allocates.
    ///
    /// [`HostNotifier::PARAM_INFO`] is reported only once the table the
    /// plugin now returns has been read ([`HostSession::current_info`]): at the
    /// end of a block, or here when no block is running (taken in one
    /// non-blocking step; a block that starts in that instant is passed
    /// through dry). A change raised while a block runs waits for the next
    /// call, so a host that reads the names at once reads the new ones.
    pub fn take_changes(&self) -> u32 {
        let mut flags = self.notifier.take();
        if self.latency_moved.swap(false, Ordering::AcqRel) {
            flags |= HostNotifier::LATENCY;
        }
        if flags & HostNotifier::PARAM_INFO != 0 {
            self.info_pending.store(true, Ordering::Release);
        }
        flags &= !HostNotifier::PARAM_INFO;
        if self.info_pending.load(Ordering::Acquire) && self.try_read_info() {
            self.info_pending.store(false, Ordering::Release);
            flags |= HostNotifier::PARAM_INFO;
        }
        if flags & HostNotifier::LATENCY != 0 && self.latency.load(Ordering::Acquire) == self.told_latency.load(Ordering::Acquire) {
            flags &= !HostNotifier::LATENCY;
        }
        flags
    }

    /// The largest latency this instance may report until the next
    /// `prepare`: [`Plugin::max_latency`], or the latency, whichever is
    /// larger. Any thread; never blocks, never allocates.
    pub fn max_latency(&self) -> u32 {
        self.declared_max_latency.load(Ordering::Acquire).max(self.latency.load(Ordering::Acquire))
    }

    /// The latency as of the last block, without counting as the host's read
    /// (unlike [`HostSession::latency`]). Any thread, the audio thread
    /// included; never blocks, never allocates.
    pub fn latency_now(&self) -> u32 {
        self.latency.load(Ordering::Acquire)
    }

    /// The parameter table the host should show now: what [`Plugin::info`]
    /// returned the last time the plugin object was reached. Its parameters
    /// are those of [`HostSession::param_info`], in the same order, with the
    /// same ids and ranges; only names, units and value text may differ.
    /// Any thread; never blocks.
    pub fn current_info(&self) -> &'static PluginInfo {
        // Only ever set from a `&'static PluginInfo`.
        unsafe { &*self.current_info.load(Ordering::Acquire) }
    }

    /// Remember the table the plugin returns now, with the plugin object in
    /// hand (a block, a reset, a state or track call). A table that moved is
    /// reported as [`HostNotifier::PARAM_INFO`] at the next
    /// [`HostSession::take_changes`]. A table whose parameter count differs
    /// from the first is ignored: parameters cannot be added or removed at
    /// run time. No allocation.
    fn note_info(&self, info: &'static PluginInfo) {
        if info.params.len() != self.info.params.len() {
            return;
        }
        let next = info as *const PluginInfo as *mut PluginInfo;
        if self.current_info.swap(next, Ordering::AcqRel) != next {
            self.info_pending.store(true, Ordering::Release);
        }
    }

    /// Read the plugin's table now if no block or state call has the plugin
    /// object, without waiting. True when it was read. Message thread.
    fn try_read_info(&self) -> bool {
        // Only from an idle gate: no block, no state call holds or wants the
        // plugin object. A state call that asks meanwhile waits for this read.
        // Held as a block holds it: one call long, and a state call waits for it.
        let Some(_release) = self.gate.enter_audio() else { return false };
        let audio = unsafe { &*self.audio.get() };
        if let Ok(info) = catch_unwind(AssertUnwindSafe(|| audio.inner.info())) {
            self.note_info(info);
        }
        true
    }

    /// Store the plugin's latency and note whether it moved. No allocation.
    fn note_latency(&self, latency: usize) {
        let latency = latency.min(u32::MAX as usize) as u32;
        if self.latency.swap(latency, Ordering::AcqRel) != latency {
            self.latency_moved.store(true, Ordering::Release);
        }
    }

    /// The meter frame the plugin published at the end of the last block ([`Plugin::meters`]);
    /// [`MeterFrame::SILENT`] before the first. A seqlock read: any thread, never blocks the
    /// audio thread, never allocates.
    pub fn meters(&self) -> MeterFrame {
        self.meters.read()
    }

    /// The levels on their way to the open editor, for the shells' editor bridge.
    #[doc(hidden)]
    pub fn meter_relay(&self) -> Arc<MeterRelay> {
        self.levels.clone()
    }

    /// The per-bus meters the plugin published at the end of the last block
    /// ([`Plugin::bus_meters`]); [`BusMeters::SILENT`] before the first. Any thread; never
    /// blocks the audio thread, never allocates.
    pub fn bus_meters(&self) -> BusMeters {
        self.bus_meters.read()
    }

    /// The factory preset last applied with [`HostSession::apply_preset`], or `-1` when none has
    /// been. Storing a parameter afterwards does not clear it. Any thread; never allocates.
    pub fn preset_index(&self) -> i32 {
        self.preset.load(Ordering::Acquire)
    }

    /// Publish a factory preset onto the plane. The audio thread applies the whole set on
    /// its next pull after the write ends (at most one span per writer overlaps).
    /// Returns false, and changes nothing, for an index at or past [`HostSession::preset_count`]
    /// or a preset whose value count differs from the parameter count. Any thread; never
    /// blocks, never allocates. The slots are written inside one versioned window, so the
    /// audio thread pulls either the set before it or this whole set, never half of one.
    pub fn apply_preset(&self, index: usize) -> bool {
        let Some(entry) = self.presets.get(index) else {
            return false;
        };
        if !self.store_plane_values(entry.values) {
            return false;
        }
        self.preset.store(index as i32, Ordering::Release);
        true
    }

    /// Stores `values` (plain descriptor-order values) into `plane` inside an odd/even
    /// `plane_epoch` window (`ParamPlane::store` clamps each value: NaN to the default,
    /// out of range to the bounds and steps). Concurrent writers take turns on the odd
    /// epoch by compare-and-swap, so they never interleave their slots. Refuses a wrong
    /// value count before touching a slot or the epoch. Never locks or allocates.
    fn store_plane_values(&self, values: &[f32]) -> bool {
        if values.len() != self.plane.len() {
            return false;
        }
        let mut epoch = self.plane_epoch.load(Ordering::Acquire);
        loop {
            if epoch & 1 != 0 {
                std::hint::spin_loop();
                epoch = self.plane_epoch.load(Ordering::Acquire);
                continue;
            }
            match self.plane_epoch.compare_exchange_weak(epoch, epoch.wrapping_add(1), Ordering::Acquire, Ordering::Relaxed) {
                Ok(_) => break,
                Err(seen) => epoch = seen,
            }
        }
        fence(Ordering::Release);
        for (index, value) in values.iter().enumerate() {
            self.plane.store(index, *value);
        }
        self.plane_epoch.store(epoch.wrapping_add(2), Ordering::Release);
        true
    }

    /// Pulls a consistent copy of `plane` through `audio.cursor` (audio pull paths and
    /// pre-block prepare/state paths). While a whole-set write is in progress, or when one starts during
    /// the copy, pulls nothing this span and leaves the cursor's bits alone, so the next
    /// span applies the set whole. Never locks, never allocates.
    fn pull_plane(&self, audio: &mut Audio) {
        let before = self.plane_epoch.load(Ordering::Acquire);
        if before & 1 != 0 {
            return;
        }
        let revision = self.plane.revision();
        if audio.cursor.pulled(revision) {
            return;
        }
        for index in 0..self.plane.len() {
            self.plane_snapshot.store(index, self.plane.load(index).unwrap_or(0.0));
        }
        fence(Ordering::Acquire);
        if self.plane_epoch.load(Ordering::Relaxed) != before {
            return;
        }
        audio.cursor.pull(&self.plane_snapshot, audio.inner.as_mut());
        audio.cursor.mark_pulled(revision);
    }

    /// Tell the plugin about the host's track ([`Plugin::track_info_changed`]).
    /// Message thread. The plugin object is taken in a gap between blocks
    /// ([`openplugin_core::gate`]), so no block is passed dry for it unless the
    /// plugin's method holds it longer than the gate's spin; the call waits at
    /// most [`STATE_WAIT`]. Returns
    /// false when it gave up (nothing was delivered) or the plugin panicked.
    pub fn set_track_info(&self, info: &openplugin_core::TrackInfo) -> bool {
        catch_unwind(AssertUnwindSafe(|| {
            self.with_exclusive(|audio| {
                audio.inner.track_info_changed(info);
                self.note_latency(audio.inner.latency());
                self.note_info(audio.inner.info());
            })
            .is_some()
        }))
        .unwrap_or(false)
    }

    /// Give the plugin its ARA link ([`Plugin::set_ara`]). Message thread. The
    /// plugin object is taken between blocks, as for [`Self::set_track_info`].
    /// Returns false when it gave up (nothing was delivered) or the plugin
    /// panicked.
    pub fn set_ara(&self, link: openplugin_core::ara::Link) -> bool {
        catch_unwind(AssertUnwindSafe(|| {
            self.with_exclusive(move |audio| {
                audio.inner.set_ara(link);
                self.note_latency(audio.inner.latency());
                self.note_info(audio.inner.info());
            })
            .is_some()
        }))
        .unwrap_or(false)
    }

    /// Give the plugin its instance's session data ([`Plugin::set_session_data`]), and save and
    /// load that data with this engine's state from then on. Message thread, before the engine's
    /// first block: the plugin object is taken as for [`Self::set_ara`], and before the first block
    /// nothing waits. The data is attached even when the plugin could not be given it (false: it
    /// panicked, or a block did not end in time).
    pub fn set_session_data(&self, data: SessionData) -> bool {
        data.set_parameters_only(self.state_in_params);
        *self.session_data.lock().unwrap_or_else(|e| e.into_inner()) = Some(data.clone());
        let give = || self.with_exclusive(move |audio| audio.inner.set_session_data(data)).is_some();
        self.notifier.quiet(|| catch_unwind(AssertUnwindSafe(give))).unwrap_or(false)
    }

    /// The session data attached to this engine, if any.
    pub fn session_data(&self) -> Option<SessionData> {
        self.session_data.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Offline rendering on or off ([`Plugin::set_offline`]); the audio
    /// thread applies it to the plugin at the start of the next block, and the
    /// gate at a waiting block's next look. One setter at a time (the host's
    /// signal, in its order): two at once can leave the plugin and the gate
    /// with different modes until the next call.
    pub fn set_offline(&self, offline: bool) {
        // Offline a block waits for a state call instead of passing dry.
        self.gate.set_offline(offline);
        self.offline.store(if offline { 2 } else { 1 }, Ordering::Release);
    }

    /// Prepares the plugin again for a new sample rate (Hz), largest block (frames) and
    /// main-bus channel count, and reallocates the scratch buffers to match.
    ///
    /// Exclusive with `process`: the caller must make sure no `process_*` or `reset` call runs
    /// meanwhile (this call does not take the gate). Message thread; allocates.
    ///
    /// Returns false for a sample rate outside
    /// [`openplugin_core::MIN_SAMPLE_RATE`]..=[`openplugin_core::MAX_SAMPLE_RATE`],
    /// for a rate the plugin refuses, or for an out-of-range block size or
    /// channel count. It does not substitute a rate.
    pub fn prepare(&self, sample_rate: f64, max_block: usize, channels: usize) -> bool {
        if max_block == 0 || max_block > 65_536 || !(1..=MAX_AUDIO_CHANNELS).contains(&channels) {
            return false;
        }
        if !sample_rate_supported(sample_rate) {
            return false;
        }
        let audio = unsafe { &mut *self.audio.get() };
        let rate = sample_rate as f32;
        if !audio.inner.accepts_sample_rate(rate) {
            return false;
        }
        let side_channels = side_width(audio.inner.as_ref());
        self.notifier.quiet(|| audio.inner.prepare(rate, max_block, channels));
        audio.buffers = (0..channels).map(|_| vec![0.0; max_block]).collect();
        audio.sidechain = (0..side_channels).map(|_| vec![0.0; max_block]).collect();
        audio.aux_out = (0..audio.aux_out.len()).map(|_| vec![0.0; max_block]).collect();
        audio.buffers64 = (0..channels).map(|_| vec![0.0; max_block]).collect();
        audio.sidechain64 = (0..side_channels).map(|_| vec![0.0; max_block]).collect();
        audio.channels = channels;
        audio.side_channels = side_channels;
        audio.max_block = max_block;
        audio.rate = rate;
        audio.cursor.invalidate();
        self.pull_plane(audio);
        self.latency.store(audio.inner.latency() as u32, Ordering::Release);
        self.declared_max_latency.store(declared_max(audio.inner.as_ref()), Ordering::Release);
        self.tail.store(tail_seconds_of(audio.inner.tail(), rate).to_bits(), Ordering::Release);
        true
    }

    /// Prepares a session made by [`Self::new_unprepared`], once, as a CLAP host's `activate` does:
    /// the plugin first hears of an offline render and gets the values stored so far, so what it
    /// settles only in `prepare` settles on them, and [`Self::latency`] is theirs. A session that
    /// is prepared stays as it is.
    ///
    /// The plugin's own state is loaded again after the `prepare`: a plugin may work its latency
    /// out only in a `load_state` that finds it prepared. Without that a VST3 host would read a
    /// wrong latency, hear of the change in the first block, restart the plugin, and so on.
    ///
    /// False when a state call did not end within [`STATE_WAIT`].
    /// Message thread; allocates.
    pub(crate) fn prepare_held(&self) -> bool {
        self.with_exclusive(|audio| {
            if !audio.prepared {
                self.prepare_exclusive(audio);
            }
        })
        .is_some()
    }

    /// Prepares a prepared session once more, on the state, the values and the render mode it holds
    /// now: for a shell whose host hands these over only after the engine was made. The plugin's own
    /// state goes through `save_state` and is loaded again after the `prepare`, as in
    /// [`Self::prepare_held`].
    ///
    /// False, with nothing changed, for a session that is not prepared or when a state call did not
    /// end within [`STATE_WAIT`]. After a panic in the plugin's `prepare` the session is no longer
    /// prepared, so it makes no block.
    /// Message thread; allocates.
    pub(crate) fn prepare_again(&self) -> bool {
        self.with_exclusive(|audio| {
            if !audio.prepared {
                return false;
            }
            if !self.state_in_params {
                // The state should describe the values the plane holds now.
                self.pull_plane(audio);
                audio.chunk = catch_unwind(AssertUnwindSafe(|| audio.inner.save_state())).ok().flatten().unwrap_or_default();
            }
            audio.prepared = false;
            self.prepare_exclusive(audio);
            true
        })
        .unwrap_or(false)
    }

    /// The `prepare` of [`Self::prepare_held`] and [`Self::prepare_again`].
    fn prepare_exclusive(&self, audio: &mut Audio) {
        self.tell_offline(audio);
        self.pull_plane(audio);
        self.notifier.quiet(|| {
            match audio.layout {
                Some(layout) => audio.inner.prepare_layout(audio.rate, audio.max_block, layout),
                None => audio.inner.prepare(audio.rate, audio.max_block, audio.channels),
            }
            audio.prepared = true;
            let chunk = std::mem::take(&mut audio.chunk);
            if !chunk.is_empty() {
                audio.inner.load_state(&chunk);
            }
        });
        // As after every `prepare`: it may have rebuilt the DSP from other values.
        audio.cursor.invalidate();
        self.pull_plane(audio);
        self.note_latency(audio.inner.latency());
        self.note_info(audio.inner.info());
        self.declared_max_latency.store(declared_max(audio.inner.as_ref()), Ordering::Release);
        self.tail.store(tail_seconds_of(audio.inner.tail(), audio.rate).to_bits(), Ordering::Release);
    }

    /// Resets the plugin now, or, when a state call holds the gate, at the
    /// start of the next block. The Audio Unit shell calls this from its
    /// render thread, so it never waits.
    pub fn reset(&self) {
        match self.enter_audio() {
            Some(_gate) => {
                let audio = unsafe { &mut *self.audio.get() };
                // The values stored so far apply first, so the latency read
                // after a reset is the one the next block will have.
                self.pull_plane(audio);
                audio.inner.reset();
                for buffer in &mut audio.buffers {
                    buffer.fill(0.0);
                }
                for buffer in &mut audio.buffers64 {
                    buffer.fill(0.0);
                }
                for buffer in &mut audio.sidechain64 {
                    buffer.fill(0.0);
                }
                self.note_latency(audio.inner.latency());
                self.note_info(audio.inner.info());
            }
            None => self.reset_pending.store(true, Ordering::Release),
        }
    }

    /// OPCH session: the parameter plane plus `Plugin::save_state` when the plugin has one.
    /// A bare OPST plane still loads.
    ///
    /// `None` when a block did not finish within [`STATE_WAIT`] or the
    /// plugin's `save_state` panicked. Message thread; allocates; blocks at
    /// most [`STATE_WAIT`]. Safe beside the audio thread: for a plugin
    /// with a chunk, a block that starts meanwhile waits for the save, and in
    /// real time is skipped (dry) if that takes longer than the gate's spin.
    pub fn save_bytes(&self) -> Option<Vec<u8>> {
        if self.state_in_params {
            // The whole state is the plane, which the audio thread only reads, and the session
            // data the SDK holds: no gate, so no block is skipped. The data rides in the chunk
            // field, which every build of a parameters-only plugin skips on load.
            let values: Vec<f32> = (0..self.plane.len()).map(|index| self.load_param(index)).collect();
            let record = self.session_data().map(|data| data.record()).unwrap_or_default();
            return Some(encode_session(self.info, &values, &record));
        }
        self.with_exclusive(|audio| {
            catch_unwind(AssertUnwindSafe(|| {
                // The chunk should describe the values the plane holds now.
                self.pull_plane(audio);
                let chunk = audio.inner.save_state().unwrap_or_default();
                let values: Vec<f32> = (0..self.plane.len()).map(|index| self.load_param(index)).collect();
                encode_session(self.info, &values, &chunk)
            }))
            .ok()
        })
        .flatten()
    }

    /// Restores a session (OPCH, or a bare OPST plane). All or nothing: the
    /// envelope is checked before the plugin is touched, a refused or
    /// panicking `load_state` leaves the plane as it was. Returns false for a
    /// corrupt or foreign blob, a refused chunk, or a gate timeout. Message
    /// thread; blocks at most [`STATE_WAIT`]; safe beside the audio thread.
    ///
    /// A plugin whose `load_state` returns false must itself have changed
    /// nothing; the SDK cannot undo a plugin's partial write.
    pub fn load_bytes(&self, bytes: &[u8]) -> bool {
        let Some(session) = decode_session(self.info, bytes) else {
            return false;
        };
        if self.state_in_params {
            // Validated whole above; the engine pulls the new values on its
            // next block. The chunk field holds the session data, or nothing the
            // plugin uses (it declared it has no chunk): a session without a
            // record, or with one that is damaged, leaves the data empty.
            for (index, value) in session.values.iter().enumerate() {
                self.plane.store(index, *value);
            }
            if let Some(data) = self.session_data() {
                data.load(decode_record(&session.chunk).unwrap_or(&[]));
            }
            return true;
        }
        // A chunk field that holds a session data record was written by an earlier build of this
        // plugin that had no chunk: its parameters load, and the record goes to the SDK's copy, not
        // to `load_state`, which would refuse it and the whole session with it.
        let record = decode_record(&session.chunk);
        let chunk: &[u8] = if record.is_some() { &[] } else { &session.chunk };
        let loaded = self
            .with_exclusive(|audio| {
                let applied = self.notifier.quiet(|| catch_unwind(AssertUnwindSafe(|| chunk.is_empty() || audio.inner.load_state(chunk))));
                if !matches!(applied, Ok(true)) {
                    return false;
                }
                if !audio.prepared {
                    audio.chunk = chunk.to_vec();
                }
                for (index, value) in session.values.iter().enumerate() {
                    self.plane.store(index, *value);
                }
                // The chunk may have moved plugin parameters; push the plane again.
                audio.cursor.invalidate();
                self.note_latency(audio.inner.latency());
                self.note_info(audio.inner.info());
                true
            })
            .unwrap_or(false);
        if let (true, Some(record), Some(data)) = (loaded, record, self.session_data()) {
            data.load(record);
        }
        loaded
    }

    /// Restore a state the plugin this one replaces saved ([`Plugin::load_foreign_state`]).
    /// All or nothing: false changes no parameter. The plugin's own values after a success are
    /// the ones the host reads. Main thread; blocks at most [`STATE_WAIT`]; safe beside the audio thread.
    pub fn load_foreign(&self, kind: openplugin_core::foreign_state::ForeignStateKind, bytes: &[u8]) -> bool {
        if bytes.is_empty() {
            return false;
        }
        self.with_exclusive(|audio| {
            let applied = self.notifier.quiet(|| catch_unwind(AssertUnwindSafe(|| audio.inner.load_foreign_state(kind, bytes))));
            if !matches!(applied, Ok(true)) {
                return false;
            }
            for (index, info) in self.info.params.iter().enumerate() {
                if let Some(value) = audio.inner.param(info.id) {
                    self.plane.store(index, value);
                }
            }
            if !audio.prepared && !self.state_in_params {
                // The plugin's own form of what it read, for the load after the `prepare`.
                audio.chunk = catch_unwind(AssertUnwindSafe(|| audio.inner.save_state())).ok().flatten().unwrap_or_default();
            }
            audio.cursor.invalidate();
            self.note_latency(audio.inner.latency());
            self.note_info(audio.inner.info());
            true
        })
        .unwrap_or(false)
    }

    /// In-place stereo: [`HostSession::process_planar`] for two slices.
    /// Copies through scratch, so `left` and `right` are both the input and the output.
    /// A session prepared for one channel processes `left` and copies it to `right`.
    ///
    /// Returns false, and leaves the audio as it was, when the slices differ in length or
    /// are longer than the prepared `max_block`. Returns true for a block skipped while a
    /// state call holds the plugin (the audio passes through dry). Audio thread; never
    /// blocks, never allocates. Non-finite input samples are read as zero.
    pub fn process_stereo(&self, left: &mut [f32], right: &mut [f32]) -> bool {
        if left.len() != right.len() {
            return false;
        }
        let frames = left.len();
        let Some(_gate) = self.enter_block() else {
            return true;
        };
        let audio = unsafe { &mut *self.audio.get() };
        if frames > audio.max_block || audio.channels == 0 {
            return false;
        }
        if frames == 0 {
            return true;
        }
        copy_in(left, &mut audio.buffers[0][..frames]);
        if audio.channels > 1 {
            copy_in(right, &mut audio.buffers[1][..frames]);
        }
        let width = audio.channels.min(2);
        self.render(audio, width, frames, false);
        left.copy_from_slice(&audio.buffers[0][..frames]);
        let right_index = if audio.channels > 1 { 1 } else { 0 };
        right.copy_from_slice(&audio.buffers[right_index][..frames]);
        true
    }

    /// In-place 64-bit stereo: [`HostSession::process_stereo`] on f64
    /// samples. A native 64-bit plug-in receives the f64 samples directly;
    /// every other plug-in is converted through the scratch prepared in
    /// [`HostSession::new`] or [`HostSession::prepare`].
    ///
    /// The block rules are those of [`HostSession::process_stereo`]. Audio
    /// thread; never blocks, never allocates. Non-finite input samples are
    /// read as zero.
    pub fn process_stereo_f64(&self, left: &mut [f64], right: &mut [f64]) -> bool {
        if left.len() != right.len() {
            return false;
        }
        let frames = left.len();
        let Some(_gate) = self.enter_block() else {
            return true;
        };
        let audio = unsafe { &mut *self.audio.get() };
        if frames > audio.max_block || audio.channels == 0 {
            return false;
        }
        if frames == 0 {
            return true;
        }
        copy_in_f64(left, &mut audio.buffers64[0][..frames]);
        if audio.channels > 1 {
            copy_in_f64(right, &mut audio.buffers64[1][..frames]);
        }
        let width = audio.channels.min(2);
        self.render_f64(audio, width, frames, false);
        left.copy_from_slice(&audio.buffers64[0][..frames]);
        let right_index = if audio.channels > 1 { 1 } else { 0 };
        right.copy_from_slice(&audio.buffers64[right_index][..frames]);
        true
    }

    /// In-place planar 64-bit audio, the main form. Each channel slice is
    /// the same length. The rules are those of
    /// [`HostSession::process_planar`].
    ///
    /// Audio thread; never blocks, never allocates. Non-finite input samples
    /// are read as zero.
    pub fn process_planar_f64(&self, channels: &mut [&mut [f64]]) -> bool {
        if channels.is_empty() || channels.iter().any(|channel| channel.len() != channels[0].len()) {
            return false;
        }
        let frames = channels[0].len();
        let count = channels.len();
        let Some(_gate) = self.enter_block() else {
            return true;
        };
        let audio = unsafe { &mut *self.audio.get() };
        if count > audio.channels || frames > audio.max_block {
            return false;
        }
        if frames == 0 {
            return true;
        }
        for (index, channel) in channels.iter().enumerate() {
            copy_in_f64(channel, &mut audio.buffers64[index][..frames]);
        }
        self.render_f64(audio, count, frames, false);
        for (index, channel) in channels.iter_mut().enumerate() {
            channel.copy_from_slice(&audio.buffers64[index][..frames]);
        }
        true
    }

    /// [`HostSession::process_interleaved`] for f64 samples.
    ///
    /// Audio thread; never blocks, never allocates. Non-finite input samples
    /// are read as zero.
    pub fn process_interleaved_f64(&self, samples: &mut [f64], channels: usize) -> bool {
        if channels == 0 || samples.len() % channels != 0 {
            return false;
        }
        let frames = samples.len() / channels;
        let Some(_gate) = self.enter_block() else {
            return true;
        };
        let audio = unsafe { &mut *self.audio.get() };
        if channels > audio.channels || frames > audio.max_block {
            return false;
        }
        if frames == 0 {
            return true;
        }
        for frame in 0..frames {
            for channel in 0..channels {
                let sample = samples[frame * channels + channel];
                audio.buffers64[channel][frame] = if sample.is_finite() { sample } else { 0.0 };
            }
        }
        self.render_f64(audio, channels, frames, false);
        for frame in 0..frames {
            for channel in 0..channels {
                samples[frame * channels + channel] = audio.buffers64[channel][frame];
            }
        }
        true
    }

    /// 64-bit main bus plus a sidechain. The sidechain is copied into
    /// scratch and is not written back; channels the caller does not pass
    /// are silent. The rules are those of
    /// [`HostSession::process_with_sidechain`].
    ///
    /// Audio thread; never blocks, never allocates. Non-finite input samples
    /// are read as zero.
    pub fn process_with_sidechain_f64(&self, main: &mut [&mut [f64]], sidechain: &[&[f64]]) -> bool {
        if main.is_empty() || main.iter().any(|channel| channel.len() != main[0].len()) {
            return false;
        }
        if sidechain.iter().any(|channel| channel.len() != main[0].len()) {
            return false;
        }
        let frames = main[0].len();
        let count = main.len();
        let Some(_gate) = self.enter_block() else {
            return true;
        };
        let audio = unsafe { &mut *self.audio.get() };
        if count > audio.channels || sidechain.len() > audio.side_channels || frames > audio.max_block {
            return false;
        }
        if frames == 0 {
            return true;
        }
        for (index, channel) in main.iter().enumerate() {
            copy_in_f64(channel, &mut audio.buffers64[index][..frames]);
        }
        for (index, channel) in audio.sidechain64.iter_mut().enumerate() {
            if let Some(source) = sidechain.get(index) {
                copy_in_f64(source, &mut channel[..frames]);
            } else {
                channel[..frames].fill(0.0);
            }
        }
        self.render_f64(audio, count, frames, true);
        for (index, channel) in main.iter_mut().enumerate() {
            channel.copy_from_slice(&audio.buffers64[index][..frames]);
        }
        true
    }

    /// In-place planar audio, the main form. Each channel slice is the same length (the
    /// block's frame count); the plugin is given as many channels as `channels` holds.
    ///
    /// Returns false, and leaves the audio as it was, for no channels, slices of different
    /// lengths, more channels than prepared, or more frames than the prepared `max_block`.
    /// Returns true for a block skipped while a state call holds the plugin (dry). Audio
    /// thread; never blocks, never allocates. Non-finite input samples are read as zero.
    pub fn process_planar(&self, channels: &mut [&mut [f32]]) -> bool {
        if channels.is_empty() || channels.iter().any(|channel| channel.len() != channels[0].len()) {
            return false;
        }
        let frames = channels[0].len();
        let count = channels.len();
        let Some(_gate) = self.enter_block() else {
            return true;
        };
        let audio = unsafe { &mut *self.audio.get() };
        if count > audio.channels || frames > audio.max_block {
            return false;
        }
        if frames == 0 {
            return true;
        }
        for (index, channel) in channels.iter().enumerate() {
            copy_in(channel, &mut audio.buffers[index][..frames]);
        }
        self.render(audio, count, frames, false);
        for (index, channel) in channels.iter_mut().enumerate() {
            channel.copy_from_slice(&audio.buffers[index][..frames]);
        }
        true
    }

    /// [`HostSession::process_planar`] for interleaved audio, frame-major.
    /// `samples.len()` is `channels * frames`.
    ///
    /// Returns false, and leaves the audio as it was, for `channels == 0`, a length that is
    /// not a multiple of `channels`, more channels than prepared, or more frames than the
    /// prepared `max_block`. Audio thread; never blocks, never allocates.
    pub fn process_interleaved(&self, samples: &mut [f32], channels: usize) -> bool {
        if channels == 0 || samples.len() % channels != 0 {
            return false;
        }
        let frames = samples.len() / channels;
        let Some(_gate) = self.enter_block() else {
            return true;
        };
        let audio = unsafe { &mut *self.audio.get() };
        if channels > audio.channels || frames > audio.max_block {
            return false;
        }
        if frames == 0 {
            return true;
        }
        for frame in 0..frames {
            for channel in 0..channels {
                let sample = samples[frame * channels + channel];
                audio.buffers[channel][frame] = if sample.is_finite() { sample } else { 0.0 };
            }
        }
        self.render(audio, channels, frames, false);
        for frame in 0..frames {
            for channel in 0..channels {
                samples[frame * channels + channel] = audio.buffers[channel][frame];
            }
        }
        true
    }

    /// Main bus plus a sidechain. The sidechain is copied into scratch and is not written back;
    /// sidechain channels the caller does not pass are silent.
    ///
    /// Returns false, and leaves the audio as it was, for an empty or ragged `main`, a
    /// sidechain channel of a different length, more channels than prepared on either bus
    /// (the sidechain width is the widest of [`Plugin::supported_layouts`]), or more frames
    /// than the prepared `max_block`. Audio thread; never blocks, never allocates.
    pub fn process_with_sidechain(&self, main: &mut [&mut [f32]], sidechain: &[&[f32]]) -> bool {
        self.process_listed(main, sidechain, &mut [])
    }

    fn process_listed(&self, main: &mut [&mut [f32]], sidechain: &[&[f32]], aux_out: &mut [&mut [f32]]) -> bool {
        if main.is_empty() || main.iter().any(|channel| channel.len() != main[0].len()) {
            return false;
        }
        if sidechain.iter().any(|channel| channel.len() != main[0].len()) || aux_out.iter().any(|channel| channel.len() != main[0].len()) {
            return false;
        }
        let frames = main[0].len();
        let count = main.len();
        let Some(_gate) = self.enter_block() else {
            // A dry block: nothing was rendered for the further outputs.
            for channel in aux_out.iter_mut() {
                channel.fill(0.0);
            }
            return true;
        };
        let audio = unsafe { &mut *self.audio.get() };
        if count > audio.channels || sidechain.len() > audio.side_channels || aux_out.len() > audio.aux_out.len() || frames > audio.max_block {
            return false;
        }
        if frames == 0 {
            return true;
        }
        for (index, channel) in main.iter().enumerate() {
            copy_in(channel, &mut audio.buffers[index][..frames]);
        }
        for (index, channel) in audio.sidechain.iter_mut().enumerate() {
            if let Some(source) = sidechain.get(index) {
                copy_in(source, &mut channel[..frames]);
            } else {
                channel[..frames].fill(0.0);
            }
        }
        self.render(audio, count, frames, true);
        for (index, channel) in main.iter_mut().enumerate() {
            channel.copy_from_slice(&audio.buffers[index][..frames]);
        }
        for (dst, src) in aux_out.iter_mut().zip(&audio.aux_out) {
            dst.copy_from_slice(&src[..frames]);
        }
        true
    }

    /// Main bus plus the further buses of [`Plugin::bus_list`]: `aux_in` and `aux_out` hold the
    /// channels of all further inputs and outputs one after the other, in list order. Input
    /// channels the caller does not pass are silent; output channels it does not pass are
    /// thrown away. Refuses what [`HostSession::process_with_sidechain`] refuses, and an
    /// `aux_out` channel of another length or past the list. Audio thread; never allocates.
    pub fn process_with_aux(&self, main: &mut [&mut [f32]], aux_in: &[&[f32]], aux_out: &mut [&mut [f32]]) -> bool {
        self.process_listed(main, aux_in, aux_out)
    }

    fn apply_offline(&self, audio: &mut Audio) {
        self.tell_offline(audio);
        if std::mem::take(&mut audio.release_due) {
            let params = audio.inner.info().params;
            for (index, param) in params.iter().enumerate() {
                if param.flags.contains(ParamFlags::MOMENTARY) {
                    self.plane.store(index, param.default);
                }
            }
            release_momentary(audio.inner.as_mut());
        }
    }

    /// Tells the plugin the mode the host set, once per change.
    fn tell_offline(&self, audio: &mut Audio) {
        let flag = self.offline.load(Ordering::Acquire);
        let offline = match flag {
            1 => Some(false),
            2 => Some(true),
            _ => None,
        };
        if let Some(offline) = offline {
            if audio.applied_offline != Some(offline) {
                audio.inner.set_offline(offline);
                audio.release_due = offline;
                audio.applied_offline = Some(offline);
            }
        }
    }

    fn publish(&self, audio: &mut Audio) {
        let (latency, meters, bus) = (audio.inner.latency(), audio.inner.meters(), audio.inner.bus_meters());
        let tail = tail_seconds_of(audio.inner.tail(), audio.rate);
        self.tail.store(tail.to_bits(), Ordering::Release);
        self.note_latency(latency);
        self.note_info(audio.inner.info());
        self.meters.publish(meters);
        self.levels.push(meters);
        self.bus_meters.publish(bus);
    }

    fn render(&self, audio: &mut Audio, channels: usize, frames: usize, with_sidechain: bool) {
        self.apply_offline(audio);
        self.pull_plane(audio);
        {
            run_buses(audio, channels, frames, with_sidechain);
        }
        self.publish(audio);
    }

    /// The 64-bit render. A native plug-in gets the f64 scratch directly.
    /// Any other plug-in is converted into the existing f32 scratch, run
    /// through its normal `process_buses` (sidechain included), and converted
    /// back; the parameter pull, offline flag, gate and publish are the same
    /// as [`HostSession::render`].
    fn render_f64(&self, audio: &mut Audio, channels: usize, frames: usize, with_sidechain: bool) {
        self.apply_offline(audio);
        self.pull_plane(audio);
        Self::run_f64(audio, channels, frames, with_sidechain);
        self.publish(audio);
    }

    /// The plugin's part of [`HostSession::render_f64`], on the f64 scratch.
    pub(crate) fn run_f64(audio: &mut Audio, channels: usize, frames: usize, with_sidechain: bool) {
        // shortcut: a plugin with a bus list runs in f32, an f64 aux call when 64-bit aux audio is asked for.
        if audio.inner.supports_f64() && audio.bus_list.is_none() {
            let Audio { inner, buffers64, sidechain64, .. } = audio;
            let mut main: [&mut [f64]; MAX_AUDIO_CHANNELS] = std::array::from_fn(|_| Default::default());
            for (slot, buffer) in main.iter_mut().zip(buffers64.iter_mut()).take(channels) {
                *slot = &mut buffer[..frames];
            }
            let mut side: [&[f64]; MAX_AUDIO_CHANNELS] = [&[]; MAX_AUDIO_CHANNELS];
            let side_len = if with_sidechain { sidechain64.len().min(MAX_AUDIO_CHANNELS) } else { 0 };
            for (slot, buffer) in side.iter_mut().zip(sidechain64.iter()).take(side_len) {
                *slot = &buffer[..frames];
            }
            let side = (side_len > 0).then_some(&side[..side_len]);
            inner.process_buses_f64(&mut main[..channels], side, frames);
        } else {
            let Audio { buffers, sidechain, buffers64, sidechain64, .. } = audio;
            for (dst, src) in buffers.iter_mut().zip(buffers64.iter()).take(channels) {
                f64_to_f32(&src[..frames], &mut dst[..frames]);
            }
            for (dst, src) in sidechain.iter_mut().zip(sidechain64.iter()) {
                if with_sidechain {
                    f64_to_f32(&src[..frames], &mut dst[..frames]);
                } else {
                    dst[..frames].fill(0.0);
                }
            }
            run_buses(audio, channels, frames, with_sidechain);
            let Audio { buffers, buffers64, .. } = audio;
            for (dst, src) in buffers64.iter_mut().zip(buffers.iter()).take(channels) {
                f32_to_f64(&src[..frames], &mut dst[..frames]);
            }
        }
    }
}

/// Sidechain scratch width: every further input of the bus list, else the widest sidechain.
fn side_width(plugin: &dyn Plugin) -> usize {
    let side = match plugin.bus_list() {
        Some(list) => list.input_channels(),
        None => plugin.supported_layouts().iter().map(|layout| layout.sidechain_channels()).max().unwrap_or(0),
    };
    side.min(MAX_AUDIO_CHANNELS)
}

/// The plugin's block from the scratch: `process_aux` with a bus list (further outputs land in
/// `aux_out`), else `process_buses`.
fn run_buses(audio: &mut Audio, channels: usize, frames: usize, with_sidechain: bool) {
    let Audio { inner, buffers, sidechain, aux_out, bus_list, .. } = audio;
    let mut main = ChannelsMut::new(&mut buffers[..channels]);
    if let Some(list) = *bus_list {
        if !with_sidechain {
            for channel in sidechain.iter_mut() {
                channel[..frames].fill(0.0);
            }
        }
        openplugin_core::AuxIo::run(inner.as_mut(), list, &mut main, sidechain, aux_out, frames);
        return;
    }
    let side = Channels::new(sidechain);
    let side = (with_sidechain && !side.is_empty()).then_some(&*side);
    inner.process_buses(&mut main, side, frames);
}

fn copy_in(src: &[f32], dst: &mut [f32]) {
    for (out, sample) in dst.iter_mut().zip(src) {
        *out = if sample.is_finite() { *sample } else { 0.0 };
    }
}

fn copy_in_f64(src: &[f64], dst: &mut [f64]) {
    for (out, sample) in dst.iter_mut().zip(src) {
        *out = if sample.is_finite() { *sample } else { 0.0 };
    }
}

fn f64_to_f32(src: &[f64], dst: &mut [f32]) {
    for (out, sample) in dst.iter_mut().zip(src) {
        *out = if sample.is_finite() { *sample as f32 } else { 0.0 };
    }
}

fn f32_to_f64(src: &[f32], dst: &mut [f64]) {
    for (out, sample) in dst.iter_mut().zip(src) {
        *out = f64::from(*sample);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openplugin_core::{Category, Unit};

    struct Gain {
        db: f32,
        linear: f32,
        offline: bool,
    }

    static PARAMS: [ParamInfo; 2] = [
        ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db),
        ParamInfo::new("mode", "Mode", 0.0, 2.0, 0.0, Unit::None).with_steps(3),
    ];
    static PRESET_FLAT: [f32; 2] = [0.0, 0.0];
    static PRESET_HOT: [f32; 2] = [6.0, 2.0];

    static INFO: PluginInfo = PluginInfo::new("com.example.ffi-gain", "FFI Gain", "Test", "0", Category::Utility, &PARAMS)
        .with_url("https://example.com")
        .with_email("a@b.c");

    impl Plugin for Gain {
        fn info(&self) -> &'static PluginInfo {
            &INFO
        }
        fn prepare(&mut self, _: f32, _: usize, _: usize) {
            self.linear = 10f32.powf(self.db / 20.0);
        }
        fn reset(&mut self) {}
        fn set_offline(&mut self, offline: bool) {
            self.offline = offline;
        }
        fn set_param(&mut self, id: &str, value: f32) -> bool {
            match id {
                "gain" => {
                    self.db = PARAMS[0].clamp(value);
                    self.linear = 10f32.powf(self.db / 20.0);
                    true
                }
                "mode" => {
                    let _ = PARAMS[1].clamp(value);
                    true
                }
                _ => false,
            }
        }
        fn param(&self, id: &str) -> Option<f32> {
            match id {
                "gain" => Some(self.db),
                "mode" => Some(0.0),
                _ => None,
            }
        }
        fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
            for channel in io {
                for sample in &mut channel[..frames] {
                    *sample *= self.linear;
                }
            }
        }
        fn preset_count(&self) -> usize {
            2
        }
        fn preset_name(&self, index: usize) -> &'static str {
            ["Flat", "Hot"][index]
        }
        fn preset_values(&self, index: usize) -> Option<&'static [f32]> {
            match index {
                0 => Some(&PRESET_FLAT),
                1 => Some(&PRESET_HOT),
                _ => None,
            }
        }
    }

    fn gain() -> Box<dyn Plugin> {
        Box::new(Gain { db: 0.0, linear: 1.0, offline: false })
    }

    #[test]
    fn spec_reports_steps_and_log_for_the_host() {
        let instance = HostSession::new(gain(), 48_000.0, 8, 2).unwrap();
        assert_eq!(instance.param_count(), 2);
        let spec = instance.param_info(0).unwrap();
        assert_eq!(spec.taper, openplugin_core::Taper::Linear);
        assert_eq!(spec.unit, Unit::Db);
        let spec = instance.param_info(1).unwrap();
        assert_eq!(spec.steps, 3);
        assert!(spec.name.starts_with("Mode"));
        assert_eq!(instance.name(), "FFI Gain");
        assert_eq!(instance.preset_count(), 2);
        assert_eq!(instance.preset_name(1), "Hot");
    }

    #[test]
    fn inplace_stereo_uses_the_plane_and_rejects_an_oversized_block() {
        let instance = HostSession::new(gain(), 48_000.0, 8, 2).unwrap();
        assert!(instance.store_param(0, 6.0));
        assert!((instance.load_param(0) - 6.0).abs() < 1e-6);
        let mut left = [0.5f32; 4];
        let mut right = [0.25f32; 4];
        assert!(instance.process_stereo(&mut left, &mut right));
        let expected = 0.5 * 10f32.powf(6.0 / 20.0);
        assert!((left[0] - expected).abs() < 1e-4);
        assert!((right[0] - expected * 0.5).abs() < 1e-4);
        let mut long_left = [0.5f32; 9];
        let mut long_right = [0.25f32; 9];
        assert!(!instance.process_stereo(&mut long_left, &mut long_right));
        let mut interleaved = [0.5f32, -0.5, f32::NAN, 0.0];
        assert!(instance.process_interleaved(&mut interleaved, 2));
        assert!(interleaved.iter().all(|sample| sample.is_finite()));
    }

    #[test]
    fn preset_and_state_round_trip_without_touching_audio_early() {
        let instance = HostSession::new(gain(), 48_000.0, 16, 2).unwrap();
        assert!(instance.apply_preset(1));
        assert_eq!(instance.preset_index(), 1);
        assert!((instance.load_param(0) - 6.0).abs() < 1e-4);
        assert!((instance.load_param(1) - 2.0).abs() < 1e-4);
        let bytes = instance.save_bytes().unwrap();
        assert!(instance.store_param(0, -3.0));
        assert!(instance.load_bytes(&bytes));
        assert!((instance.load_param(0) - 6.0).abs() < 1e-4);
        instance.set_offline(true);
        let mut left = [0.2f32; 4];
        let mut right = [0.2f32; 4];
        assert!(instance.process_stereo(&mut left, &mut right));
        let expected = 0.2 * 10f32.powf(6.0 / 20.0);
        assert!((left[3] - expected).abs() < 1e-4);
    }

    #[test]
    fn prepare_accepts_twelve_channels_and_rejects_sixty_five() {
        let instance = HostSession::new(gain(), 48_000.0, 32, 2).unwrap();
        assert!(instance.prepare(48_000.0, 32, 12));
        assert!(!instance.prepare(48_000.0, 32, 65));
        assert!(!instance.prepare(48_000.0, 32, 0));
    }

    #[test]
    fn an_old_opst_plane_still_loads() {
        let instance = HostSession::new(gain(), 48_000.0, 8, 2).unwrap();
        let bytes = openplugin_core::encode_params(&INFO, &[6.0, 1.0]);
        assert!(bytes.starts_with(b"OPST"));
        assert!(instance.load_bytes(&bytes));
        assert!((instance.load_param(0) - 6.0).abs() < 1e-4);
        let saved = instance.save_bytes().unwrap();
        assert!(saved.starts_with(b"OPCH"));
    }
}
