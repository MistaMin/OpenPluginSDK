//! A block with events, transport, a sidechain and MIDI output: the engine
//! side of `op_shell_process_events`.
//!
//! Events are copied into a list allocated at creation, stably sorted by
//! offset, and delivered the way the CLAP bridge does: the block is cut at
//! each distinct offset, the events at that offset are applied (notes and raw
//! MIDI to the plugin at sample 0 of the next span, parameters to the plane),
//! and the following span is processed. Nothing here allocates or panics on
//! the audio path; a plugin panic is caught by the caller.
//!
//! Channels cross this boundary in the SDK's canonical order. The shells
//! reorder from the host's order at their own edge.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use openplugin_core::{mpe, Expression, FrameRate, IoConfig, NoteRef, Transport, MAX_AUDIO_CHANNELS};

use crate::{Audio, HostSession};
use openplugin_core::midi::LONG_QUEUE_MESSAGES;

/// Most events one block may carry. A longer list is refused whole.
pub const MAX_EVENTS: usize = 1024;
/// MIDI output events kept per block. Later ones are dropped and counted.
pub const MAX_MIDI_OUT: usize = 1024;

pub const EVENT_NOTE_ON: u32 = 1;
pub const EVENT_NOTE_OFF: u32 = 2;
pub const EVENT_MIDI: u32 = 3;
pub const EVENT_PARAM_PLAIN: u32 = 4;
pub const EVENT_PARAM_NORMALIZED: u32 = 5;
// ---- ABI 7: per-note expression ----
/// A note-on with the host's note id in `index` (the bits of an `i32`; -1,
/// `0xFFFF_FFFF`, for none), `channel`, `note` and `velocity` as
/// [`EVENT_NOTE_ON`]. Delivered to `Plugin::note_on_ref`; a note without an id
/// goes through MPE for a plugin that asked for it, one with an id never does.
pub const EVENT_NOTE_ON_ID: u32 = 6;
/// A note-off with the host's note id in `index`, as [`EVENT_NOTE_ON_ID`];
/// `velocity` is the release velocity.
pub const EVENT_NOTE_OFF_ID: u32 = 7;
/// A per-note expression: `index` the note id (or -1), `midi[0]` the
/// expression (`OP_EXPRESSION_*`, the CLAP ids), `channel` and `note` the
/// channel and key ([`NOTE_ANY`] for any), `value` in the expression's units
/// ([`Expression::range`]). Delivered to `Plugin::note_expression` when the
/// plugin lists the expression, clamped; NaN is skipped.
pub const EVENT_NOTE_EXPRESSION: u32 = 8;
// ---- ABI 15: long MIDI ----
/// A whole SysEx: `index` is what [`HostSession::push_midi_long`] returned
/// for it since the last block that ran. Delivered to `Plugin::midi_long`.
pub const EVENT_MIDI_LONG: u32 = 9;
/// `op_shell_midi_long_in` refused the message.
pub const MIDI_LONG_REFUSED: u32 = u32::MAX;
/// `channel` or `note` of an [`EVENT_NOTE_EXPRESSION`]: any.
pub const NOTE_ANY: u8 = 0xFF;

/// One sample-offset event. Fields not used by `kind` are ignored.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OpEvent {
    /// Sample offset inside the block, below `frames`.
    pub offset: u32,
    pub kind: u32,
    /// Parameter index for the two parameter kinds.
    pub index: u32,
    /// Plain value as the shells' hosts see it ([`HostSession::store_host`]), or normalized
    /// travel, for the parameter kinds.
    pub value: f32,
    /// MIDI channel 0..15 for note events.
    pub channel: u8,
    pub note: u8,
    pub velocity: u8,
    pub reserved: u8,
    /// Status and two data bytes for `EVENT_MIDI`; the fourth byte is unused.
    pub midi: [u8; 4],
}

/// One MIDI output event: block offset and three bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OpMidiEvent {
    pub offset: u32,
    pub data: [u8; 4],
}

pub const TRANSPORT_PLAYING: u32 = 1;
pub const TRANSPORT_RECORDING: u32 = 2;
pub const TRANSPORT_HAS_TEMPO: u32 = 4;
pub const TRANSPORT_HAS_SIGNATURE: u32 = 8;
pub const TRANSPORT_HAS_BEATS: u32 = 16;
pub const TRANSPORT_HAS_SECONDS: u32 = 32;

/// Host transport. A field whose `HAS_` flag is clear is taken as the
/// [`Transport`] default.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OpTransport {
    pub flags: u32,
    pub numerator: u32,
    pub denominator: u32,
    pub reserved: u32,
    pub tempo: f64,
    pub sample_pos: i64,
    pub seconds: f64,
    pub quarter_notes: f64,
    pub bar_start: f64,
    pub bar_number: i64,
}

impl OpTransport {
    pub fn to_transport(&self) -> Transport {
        let mut out = Transport::default();
        out.playing = self.flags & TRANSPORT_PLAYING != 0;
        out.recording = self.flags & TRANSPORT_RECORDING != 0;
        out.sample_pos = self.sample_pos.max(0);
        if self.flags & TRANSPORT_HAS_TEMPO != 0 && self.tempo.is_finite() {
            out.tempo = self.tempo;
        }
        if self.flags & TRANSPORT_HAS_SIGNATURE != 0 {
            out.numerator = self.numerator;
            out.denominator = self.denominator;
        }
        if self.flags & TRANSPORT_HAS_BEATS != 0 {
            if self.quarter_notes.is_finite() {
                out.quarter_notes = self.quarter_notes;
            }
            if self.bar_start.is_finite() {
                out.bar_start = self.bar_start;
            }
            out.bar_number = self.bar_number;
        }
        if self.flags & TRANSPORT_HAS_SECONDS != 0 && self.seconds.is_finite() {
            out.seconds = self.seconds;
        }
        out
    }
}

pub const EXTRA_LOOP: u32 = 1;
pub const EXTRA_TIMECODE: u32 = 2;
pub const EXTRA_HOST_TIME: u32 = 4;
pub const EXTRA_EDIT_ORIGIN: u32 = 8;
pub const TIMECODE_DROP: u32 = 1;
pub const TIMECODE_PULL_DOWN: u32 = 2;

/// What `OpTransport` has no room for (ABI 15): loop, timecode rate, host
/// clock and edit origin. A value whose `EXTRA_` flag is clear is absent.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OpTransportExtras {
    pub struct_size: u32,
    pub flags: u32,
    pub loop_start: f64,
    pub loop_end: f64,
    pub timecode_base: u32,
    pub timecode_flags: u32,
    pub host_time_ns: u64,
    pub edit_origin: f64,
}

/// The extras the shell gave for the next block. Written and taken on the
/// audio thread only; atomics because the session is shared.
#[derive(Default)]
pub(crate) struct PendingExtras {
    flags: AtomicU32,
    timecode: AtomicU32,
    loop_start: AtomicU64,
    loop_end: AtomicU64,
    host_time_ns: AtomicU64,
    edit_origin: AtomicU64,
}

impl PendingExtras {
    fn set(&self, e: &OpTransportExtras) {
        self.timecode.store(e.timecode_base.min(0x00FF_FFFF) | (e.timecode_flags & 3) << 24, Ordering::Relaxed);
        self.loop_start.store(e.loop_start.to_bits(), Ordering::Relaxed);
        self.loop_end.store(e.loop_end.to_bits(), Ordering::Relaxed);
        self.host_time_ns.store(e.host_time_ns, Ordering::Relaxed);
        self.edit_origin.store(e.edit_origin.to_bits(), Ordering::Relaxed);
        self.flags.store(e.flags, Ordering::Relaxed);
    }

    /// Moves the pending values into `out` and leaves none pending. A loop that
    /// is not finite or not longer than zero, a rate of 0 and an origin that is
    /// not finite are absent.
    fn take(&self, out: &mut Transport) {
        let flags = self.flags.swap(0, Ordering::Relaxed);
        if flags & EXTRA_LOOP != 0 {
            let start = f64::from_bits(self.loop_start.load(Ordering::Relaxed));
            let end = f64::from_bits(self.loop_end.load(Ordering::Relaxed));
            if start.is_finite() && end.is_finite() && end > start {
                out.loop_range = Some((start, end));
            }
        }
        let timecode = self.timecode.load(Ordering::Relaxed);
        if flags & EXTRA_TIMECODE != 0 && timecode & 0x00FF_FFFF != 0 {
            out.timecode = Some(FrameRate::new(timecode & 0x00FF_FFFF, timecode >> 24 & TIMECODE_DROP != 0, timecode >> 24 & TIMECODE_PULL_DOWN != 0));
        }
        if flags & EXTRA_HOST_TIME != 0 {
            out.host_time_ns = Some(self.host_time_ns.load(Ordering::Relaxed));
        }
        let origin = f64::from_bits(self.edit_origin.load(Ordering::Relaxed));
        if flags & EXTRA_EDIT_ORIGIN != 0 && origin.is_finite() {
            out.edit_origin = Some(origin);
        }
    }
}

/// Everything one block needs. `struct_size` is `sizeof(OpProcess)` as the
/// caller compiled it; a smaller value is refused, so the struct can grow at
/// the end.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OpProcess {
    pub struct_size: u32,
    pub frames: u32,
    /// `input_channels` pointers to `frames` floats; may be null when the
    /// count is 0 (an instrument). A null channel pointer reads as silence.
    pub inputs: *const *const f32,
    pub input_channels: u32,
    pub output_channels: u32,
    pub outputs: *const *mut f32,
    /// Optional sidechain, `sidechain_channels` pointers; null and 0 for none.
    pub sidechain: *const *const f32,
    pub sidechain_channels: u32,
    pub event_count: u32,
    pub events: *const OpEvent,
    /// Null leaves the plugin's transport as it was.
    pub transport: *const OpTransport,
}

/// [`OpProcess`] with 64-bit samples (ABI 15, `op_shell_process_events_f64`): the same fields
/// in the same places, the three audio arrays pointing at doubles.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OpProcess64 {
    pub struct_size: u32,
    pub frames: u32,
    pub inputs: *const *const f64,
    pub input_channels: u32,
    pub output_channels: u32,
    pub outputs: *const *mut f64,
    pub sidechain: *const *const f64,
    pub sidechain_channels: u32,
    pub event_count: u32,
    pub events: *const OpEvent,
    pub transport: *const OpTransport,
}

/// The further buses of one block, for `op_shell_process_aux` (ABI 15): the
/// channels of every bus of `Plugin::bus_list`, one after the other in list
/// order. A null channel pointer is a bus the host switched off: an input
/// reads as silence, an output is not written.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OpAux {
    /// `sizeof(OpAux)` as the caller compiled it; a smaller value is refused.
    pub struct_size: u32,
    pub input_channels: u32,
    pub inputs: *const *const f32,
    pub output_channels: u32,
    pub outputs: *const *mut f32,
}

/// The engine channel an output channel reads from.
fn engine_channel(index: usize, channels: usize) -> usize {
    index.min(channels.saturating_sub(1))
}

/// Input pointer feeding engine channel `index`: its own channel, or channel
/// 0 when the caller has exactly one input (mono into stereo), else none.
///
/// # Safety
/// `inputs` addresses `count` pointers.
unsafe fn input_for<T>(inputs: *const *const T, count: usize, index: usize) -> *const T {
    if inputs.is_null() || count == 0 {
        return std::ptr::null();
    }
    if index < count {
        unsafe { *inputs.add(index) }
    } else if count == 1 {
        unsafe { *inputs }
    } else {
        std::ptr::null()
    }
}

/// # Safety
/// `src` is null or addresses `start + dst.len()` floats.
unsafe fn read_span(src: *const f32, start: usize, dst: &mut [f32]) {
    if src.is_null() {
        dst.fill(0.0);
        return;
    }
    for (i, out) in dst.iter_mut().enumerate() {
        let sample = unsafe { *src.add(start + i) };
        *out = if sample.is_finite() { sample } else { 0.0 };
    }
}

/// [`read_span`] for doubles.
///
/// # Safety
/// `src` is null or addresses `start + dst.len()` doubles.
unsafe fn read_span_f64(src: *const f64, start: usize, dst: &mut [f64]) {
    if src.is_null() {
        dst.fill(0.0);
        return;
    }
    for (i, out) in dst.iter_mut().enumerate() {
        let sample = unsafe { *src.add(start + i) };
        *out = if sample.is_finite() { sample } else { 0.0 };
    }
}

/// The note id an ABI 7 event carries in `index`; `None` below -1.
fn event_note_id(event: &OpEvent) -> Option<i32> {
    let id = event.index as i32;
    (id >= -1).then_some(id)
}

fn valid_event(event: &OpEvent, frames: usize) -> bool {
    if event.offset as usize >= frames {
        return false;
    }
    match event.kind {
        EVENT_NOTE_ON | EVENT_NOTE_OFF => event.channel < 16 && event.note < 128 && event.velocity < 128,
        EVENT_NOTE_ON_ID | EVENT_NOTE_OFF_ID => event.channel < 16 && event.note < 128 && event.velocity < 128 && event_note_id(event).is_some(),
        EVENT_NOTE_EXPRESSION => {
            event_note_id(event).is_some()
                && Expression::from_id(i64::from(event.midi[0])).is_some()
                && (event.channel < 16 || event.channel == NOTE_ANY)
                && (event.note < 128 || event.note == NOTE_ANY)
                && event.value.is_finite()
        }
        EVENT_MIDI => event.midi[0] & 0x80 != 0 && event.midi[1] < 0x80 && event.midi[2] < 0x80,
        EVENT_PARAM_PLAIN | EVENT_PARAM_NORMALIZED => event.value.is_finite(),
        // A handle that names no message is skipped at delivery.
        EVENT_MIDI_LONG => true,
        _ => false,
    }
}

/// Adds `event` to `list` by offset, after the events already at that offset
/// and never before index `from`. The caller has checked the capacity.
fn insert_by_offset(list: &mut Vec<OpEvent>, from: usize, event: OpEvent) {
    let mut at = list.len();
    while at > from && list[at - 1].offset > event.offset {
        at -= 1;
    }
    list.insert(at, event);
}

impl HostSession {
    /// The events of a block a state call made the audio thread skip:
    /// parameters go to the plane, notes and MIDI wait in `carry` (in offset
    /// order) for the start of the next block. Never touches the plugin.
    ///
    /// # Safety
    /// `args.events` addresses `args.event_count` events.
    unsafe fn carry_events(&self, args: &OpProcess) {
        let carry = unsafe { &mut *self.carry.get() };
        let base = carry.len();
        for i in 0..args.event_count as usize {
            let event = unsafe { *args.events.add(i) };
            if !valid_event(&event, args.frames as usize) {
                continue;
            }
            match event.kind {
                EVENT_PARAM_PLAIN => {
                    self.store_host(event.index as usize, event.value);
                }
                EVENT_PARAM_NORMALIZED => {
                    self.store_normalized(event.index as usize, event.value);
                }
                _ if carry.len() < MAX_EVENTS => insert_by_offset(carry, base, event),
                _ => {}
            }
        }
        for event in &mut carry[base..] {
            event.offset = 0;
        }
    }

    fn apply_events(&self, audio: &mut Audio, start: usize, end: usize) {
        for index in start..end {
            let event = audio.events[index];
            if let Some(receiver) = audio.mpe.as_mut() {
                // MPE: notes without a host note id and raw MIDI go through
                // the receiver. A note with an id (VST3) does not: the host
                // addresses it with its own per-note expressions.
                let no_id = event_note_id(&event).is_none_or(|id| id < 0);
                let bytes = match event.kind {
                    EVENT_NOTE_ON => Some([0x90 | event.channel, event.note, event.velocity]),
                    EVENT_NOTE_OFF => Some([0x80 | event.channel, event.note, event.velocity]),
                    EVENT_NOTE_ON_ID if no_id => Some([0x90 | event.channel, event.note, event.velocity]),
                    EVENT_NOTE_OFF_ID if no_id => Some([0x80 | event.channel, event.note, event.velocity]),
                    EVENT_MIDI => Some([event.midi[0], event.midi[1], event.midi[2]]),
                    _ => None,
                };
                if let Some(bytes) = bytes {
                    mpe::receive_into(receiver, audio.inner.as_mut(), 0, bytes);
                    continue;
                }
            }
            match event.kind {
                EVENT_NOTE_ON => audio.inner.note_on_channel(0, event.channel, event.note, event.velocity),
                EVENT_NOTE_OFF => audio.inner.note_off(0, event.note),
                EVENT_NOTE_ON_ID | EVENT_NOTE_OFF_ID => {
                    let id = event_note_id(&event).unwrap_or(-1);
                    let note = NoteRef::new(id, 0, i16::from(event.channel), i16::from(event.note));
                    if event.kind == EVENT_NOTE_ON_ID {
                        audio.inner.note_on_ref(0, note, event.velocity);
                    } else {
                        audio.inner.note_off_ref(0, note, event.velocity);
                    }
                }
                EVENT_NOTE_EXPRESSION => {
                    let Some(expression) = Expression::from_id(i64::from(event.midi[0])) else { continue };
                    if !audio.expressions.contains(expression) {
                        continue;
                    }
                    let Some(value) = expression.sanitize(f64::from(event.value)) else { continue };
                    let any = |v: u8| if v == NOTE_ANY { -1 } else { i16::from(v) };
                    let id = event_note_id(&event).unwrap_or(-1);
                    let note = NoteRef::new(id, -1, any(event.channel), any(event.note));
                    audio.inner.note_expression(0, note, expression, value);
                }
                EVENT_MIDI => match event.midi[0] & 0xF0 {
                    0x90 => audio.inner.note_on_channel(0, event.midi[0] & 0x0F, event.midi[1], event.midi[2]),
                    0x80 => audio.inner.note_off(0, event.midi[1]),
                    _ => audio.inner.midi(0, [event.midi[0], event.midi[1], event.midi[2]]),
                },
                EVENT_MIDI_LONG => {
                    if let Some((_, msg)) = unsafe { &*self.long_in.get() }.get(event.index as usize) {
                        audio.inner.midi_long(0, msg);
                    }
                }
                EVENT_PARAM_PLAIN => {
                    self.store_host(event.index as usize, event.value);
                }
                EVENT_PARAM_NORMALIZED => {
                    self.store_normalized(event.index as usize, event.value);
                }
                _ => {}
            }
        }
    }

    /// Process `span` of the block from the caller's buffers.
    ///
    /// # Safety
    /// Pointers in `args` are valid for `frames` floats per channel.
    unsafe fn run_span(&self, audio: &mut Audio, args: &OpProcess, aux: Option<&OpAux>, span: std::ops::Range<usize>, side: bool, wide: bool) {
        let (start, n) = (span.start, span.len());
        if n == 0 {
            return;
        }
        if wide {
            return unsafe { self.run_span_f64(audio, &*(args as *const OpProcess as *const OpProcess64), start, n, side) };
        }
        let channels = audio.channels;
        for (c, buffer) in audio.buffers.iter_mut().enumerate().take(channels) {
            let src = unsafe { input_for(args.inputs, args.input_channels as usize, c) };
            unsafe { read_span(src, start, &mut buffer[..n]) };
        }
        for (c, channel) in audio.sidechain.iter_mut().enumerate() {
            let src = if let Some(aux) = aux {
                unsafe { *aux.inputs.add(c) }
            } else if side && c < args.sidechain_channels as usize {
                unsafe { *args.sidechain.add(c) }
            } else {
                std::ptr::null()
            };
            unsafe { read_span(src, start, &mut channel[..n]) };
        }
        self.pull_plane(audio);
        // With a bus list the scratch was just filled (silence where the host gave nothing).
        crate::run_buses(audio, channels, n, side || audio.bus_list.is_some());
        self.drain_midi(audio, start, n);
        for c in 0..args.output_channels as usize {
            let dst = unsafe { *args.outputs.add(c) };
            if dst.is_null() {
                continue;
            }
            let src = &audio.buffers[engine_channel(c, channels)][..n];
            for (i, sample) in src.iter().enumerate() {
                unsafe { *dst.add(start + i) = *sample };
            }
        }
        if let Some(aux) = aux {
            for (c, src) in audio.aux_out.iter().enumerate().take(aux.output_channels as usize) {
                let dst = unsafe { *aux.outputs.add(c) };
                if dst.is_null() {
                    continue;
                }
                for (i, sample) in src[..n].iter().enumerate() {
                    unsafe { *dst.add(start + i) = *sample };
                }
            }
        }
    }

    /// The plugin's MIDI output of the span `[start, start + n)`, into the block's lists.
    fn drain_midi(&self, audio: &mut Audio, start: usize, n: usize) {
        // Short messages, then long ones; both bounded so a plugin that never stops cannot hang the block.
        let mut budget = MAX_MIDI_OUT * 2;
        while budget > 0 {
            budget -= 1;
            let Some((time, data)) = audio.inner.pull_midi() else { break };
            if audio.midi_out.len() < MAX_MIDI_OUT {
                let offset = (start as u32).saturating_add(time.min(n.saturating_sub(1) as u32));
                audio.midi_out.push(OpMidiEvent { offset, data: [data[0], data[1], data[2], 0] });
            } else {
                self.midi_dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
        let mut budget = LONG_QUEUE_MESSAGES * 2;
        while budget > 0 {
            budget -= 1;
            let Some((time, msg)) = audio.inner.pull_midi_long() else { break };
            let offset = (start as u32).saturating_add(time.min(n.saturating_sub(1) as u32));
            if !audio.long_out.push(offset, msg) {
                self.midi_dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// [`Self::run_span`] on doubles: the samples never pass through `f32` for a plugin with
    /// `supports_f64`; any other plugin is converted as in `HostSession::render_f64`.
    ///
    /// # Safety
    /// Pointers in `args` are valid for `frames` doubles per channel.
    unsafe fn run_span_f64(&self, audio: &mut Audio, args: &OpProcess64, start: usize, n: usize, side: bool) {
        let channels = audio.channels;
        for (c, buffer) in audio.buffers64.iter_mut().enumerate().take(channels) {
            let src = unsafe { input_for(args.inputs, args.input_channels as usize, c) };
            unsafe { read_span_f64(src, start, &mut buffer[..n]) };
        }
        for (c, channel) in audio.sidechain64.iter_mut().enumerate() {
            let src = if side && c < args.sidechain_channels as usize {
                unsafe { *args.sidechain.add(c) }
            } else {
                std::ptr::null()
            };
            unsafe { read_span_f64(src, start, &mut channel[..n]) };
        }
        self.pull_plane(audio);
        Self::run_f64(audio, channels, n, side);
        self.drain_midi(audio, start, n);
        for c in 0..args.output_channels as usize {
            let dst = unsafe { *args.outputs.add(c) };
            if dst.is_null() {
                continue;
            }
            let src = &audio.buffers64[engine_channel(c, channels)][..n];
            for (i, sample) in src.iter().enumerate() {
                unsafe { *dst.add(start + i) = *sample };
            }
        }
    }

    /// Dry block: the input (or silence) goes to the output.
    ///
    /// # Safety
    /// Pointers in `args` are valid for `frames` floats per channel (doubles when `wide`).
    unsafe fn dry(args: &OpProcess, wide: bool) {
        let frames = args.frames as usize;
        if wide {
            let args = unsafe { &*(args as *const OpProcess as *const OpProcess64) };
            for c in 0..args.output_channels as usize {
                let dst = unsafe { *args.outputs.add(c) };
                if dst.is_null() {
                    continue;
                }
                let src = unsafe { input_for(args.inputs, args.input_channels as usize, c) };
                for i in 0..frames {
                    let sample = if src.is_null() { 0.0 } else { unsafe { *src.add(i) } };
                    unsafe { *dst.add(i) = if sample.is_finite() { sample } else { 0.0 } };
                }
            }
            return;
        }
        for c in 0..args.output_channels as usize {
            let dst = unsafe { *args.outputs.add(c) };
            if dst.is_null() {
                continue;
            }
            let src = unsafe { input_for(args.inputs, args.input_channels as usize, c) };
            for i in 0..frames {
                let sample = if src.is_null() { 0.0 } else { unsafe { *src.add(i) } };
                unsafe { *dst.add(i) = if sample.is_finite() { sample } else { 0.0 } };
            }
        }
    }

    /// `op_shell_set_transport_extras`: the loop, timecode rate, host clock and
    /// edit origin of the next [`Self::process_block`], which hands them to the
    /// plugin with its transport and forgets them. `None` or a struct that is
    /// too small leaves none pending and returns false. Audio thread.
    #[doc(hidden)] // takes the C ABI's own struct; `op_shell_*` is the contract
    pub fn set_transport_extras(&self, extras: Option<&OpTransportExtras>) -> bool {
        match extras {
            Some(e) if e.struct_size as usize >= std::mem::size_of::<OpTransportExtras>() => {
                self.extras.set(e);
                true
            }
            _ => {
                self.extras.set(&OpTransportExtras::default());
                false
            }
        }
    }

    /// One block with events, transport and sidechain.
    ///
    /// Returns false, touching no audio and no plugin state, for a struct
    /// that is too small, a null array with a non-zero count, more than
    /// [`MAX_EVENTS`] events, more than [`MAX_AUDIO_CHANNELS`] channels in
    /// any bus, or a block longer than the prepared size. An individual event
    /// with an offset at or past `frames`, an unknown kind or an out-of-range
    /// value is ignored. A state call that holds the plugin for longer than the
    /// gate waits makes the block dry and still returns true: its parameter
    /// events reach the plane, and its notes and MIDI are delivered at offset 0
    /// of the next block.
    ///
    /// # Safety
    /// Every pointer in `args` is null (where allowed) or valid for the count
    /// and `frames` it states; an input may alias an output.
    #[doc(hidden)] // takes the C ABI's own struct; `op_shell_*` is the contract
    pub unsafe fn process_block(&self, args: &OpProcess) -> bool {
        unsafe { self.block(args, None, false) }
    }

    /// [`Self::process_block`] on 64-bit samples. A plugin with `supports_f64` gets them in
    /// `process_buses_f64`; any other plugin is converted to `f32` and back.
    ///
    /// # Safety
    /// As [`Self::process_block`], with `frames` doubles per channel.
    #[doc(hidden)]
    pub unsafe fn process_block_f64(&self, args: &OpProcess64) -> bool {
        // Same layout: only the sample type behind the three audio arrays differs.
        unsafe { self.block(&*(args as *const OpProcess64 as *const OpProcess), None, true) }
    }

    /// [`Self::process_block`] with the further buses of `Plugin::bus_list`.
    /// Also false, touching nothing, when the plugin has no list, when `aux`
    /// is too small, or when its channel counts are not the list's totals
    /// (each cut at [`MAX_AUDIO_CHANNELS`]): the host can use listed buses
    /// only. Without `aux`, the block's sidechain feeds the first further
    /// input and the further outputs are thrown away. On a dry block the
    /// further outputs are silent.
    ///
    /// # Safety
    /// As [`Self::process_block`]; `aux` pointers are null or valid likewise.
    /// Every input is read before an output is written, span by span.
    #[doc(hidden)]
    pub unsafe fn process_block_aux(&self, args: &OpProcess, aux: Option<&OpAux>) -> bool {
        unsafe { self.block(args, aux, false) }
    }

    /// # Safety
    /// As [`Self::process_block`]; `wide` says `args` is an [`OpProcess64`] (then without `aux`).
    unsafe fn block(&self, args: &OpProcess, aux: Option<&OpAux>, wide: bool) -> bool {
        // Taken before any early return, so a refused or dry block's extras never reach a later one.
        let mut extras = Transport::default();
        self.extras.take(&mut extras);
        if (args.struct_size as usize) < std::mem::size_of::<OpProcess>() {
            return false;
        }
        let max = MAX_AUDIO_CHANNELS as u32;
        // Only what the caller gave is checked here; the list's widths are read inside the gate.
        if let Some(aux) = aux {
            if (aux.struct_size as usize) < std::mem::size_of::<OpAux>()
                || aux.input_channels > max
                || aux.output_channels > max
                || (aux.input_channels > 0 && aux.inputs.is_null())
                || (aux.output_channels > 0 && aux.outputs.is_null())
            {
                return false;
            }
        }
        if args.input_channels > max || args.output_channels > max || args.sidechain_channels > max {
            return false;
        }
        if (args.input_channels > 0 && args.inputs.is_null())
            || (args.output_channels > 0 && args.outputs.is_null())
            || (args.sidechain_channels > 0 && args.sidechain.is_null())
            || (args.event_count > 0 && args.events.is_null())
            || args.event_count as usize > MAX_EVENTS
        {
            return false;
        }
        let frames = args.frames as usize;
        if frames == 0 {
            return true;
        }
        let Some(_gate) = self.enter_block() else {
            unsafe {
                self.carry_events(args);
                // The long output still in the queue is the block before's: sent already.
                self.long_stale.store(true, Ordering::Release);
                Self::dry(args, wide);
                if let Some(aux) = aux {
                    for c in 0..aux.output_channels as usize {
                        let dst = *aux.outputs.add(c);
                        if !dst.is_null() {
                            std::slice::from_raw_parts_mut(dst, frames).fill(0.0);
                        }
                    }
                }
            }
            return true;
        };
        let audio = unsafe { &mut *self.audio.get() };
        if frames > audio.max_block || audio.channels == 0 || !audio.prepared {
            return false;
        }
        if aux.is_some_and(|aux| (aux.input_channels as usize, aux.output_channels as usize) != Self::aux_widths(audio)) {
            return false;
        }
        if !args.transport.is_null() {
            let mut transport = unsafe { &*args.transport }.to_transport();
            transport.loop_range = extras.loop_range;
            transport.timecode = extras.timecode;
            transport.host_time_ns = extras.host_time_ns;
            transport.edit_origin = extras.edit_origin;
            audio.inner.set_transport(&transport);
        }
        self.apply_offline(audio);
        audio.midi_out.clear();
        audio.midi_read = 0;
        audio.long_out.clear();
        self.long_stale.store(false, Ordering::Release);

        // What skipped blocks left (offset 0), then this block's valid events,
        // stably sorted by offset, in the list made at creation.
        audio.events.clear();
        let carry = unsafe { &mut *self.carry.get() };
        // rt-lint: allow(RT-1) created with room for 2 * MAX_EVENTS; `carry` holds at most MAX_EVENTS.
        audio.events.extend_from_slice(carry);
        carry.clear();
        for i in 0..args.event_count as usize {
            let event = unsafe { *args.events.add(i) };
            if valid_event(&event, frames) {
                insert_by_offset(&mut audio.events, 0, event);
            }
        }

        let side = args.sidechain_channels > 0 && audio.side_channels > 0 && !args.sidechain.is_null();
        let total = audio.events.len();
        let mut cursor = 0usize;
        let mut next = 0usize;
        while next < total {
            let at = audio.events[next].offset as usize;
            let mut group_end = next;
            while group_end < total && audio.events[group_end].offset as usize == at {
                group_end += 1;
            }
            if at > cursor {
                unsafe { self.run_span(audio, args, aux, cursor..at, side, wide) };
                cursor = at;
            }
            self.apply_events(audio, next, group_end);
            next = group_end;
        }
        unsafe { self.run_span(audio, args, aux, cursor..frames, side, wide) };
        // Every handle of this block and of the skipped ones before it is used up.
        unsafe { &mut *self.long_in.get() }.clear();
        self.publish(audio);
        true
    }

    /// Copy one long MIDI message in for the next block: the handle an
    /// [`EVENT_MIDI_LONG`] event of that block carries in `index`. `None`,
    /// with nothing kept, for a message that is not a whole SysEx of at most
    /// `midi::LONG_MAX` bytes, or when the block's storage is full. No
    /// allocation.
    ///
    /// # Safety
    /// The caller is the audio thread, between blocks.
    #[doc(hidden)] // `op_shell_midi_long_in` is the contract
    pub unsafe fn push_midi_long(&self, msg: &[u8]) -> Option<u32> {
        let queue = unsafe { &mut *self.long_in.get() };
        queue.push(0, msg).then(|| queue.len() as u32 - 1)
    }

    /// Long MIDI message `index` of the last block: its offset, bytes and
    /// length. The bytes stay until the next block. `None` past the last one,
    /// while a state call holds the gate, and after a block that a state call
    /// skipped (the messages before it were read already).
    #[doc(hidden)] // `op_shell_midi_long_out` is the contract
    pub fn midi_long_out(&self, index: u32) -> Option<(u32, *const u8, u32)> {
        let _gate = self.enter_audio()?;
        let audio = unsafe { &*self.audio.get() };
        if self.long_stale.load(Ordering::Acquire) {
            return None;
        }
        audio.long_out.get(index as usize).map(|(offset, msg)| (offset, msg.as_ptr(), msg.len() as u32))
    }

    /// Channels of all further inputs and of all further outputs, as the scratch holds them;
    /// `(usize::MAX, usize::MAX)` without a bus list, which no caller's counts match.
    /// Under the gate: a layout or prepare call writes these fields.
    fn aux_widths(audio: &Audio) -> (usize, usize) {
        match audio.bus_list {
            Some(_) => (audio.sidechain.len(), audio.aux_out.len()),
            None => (usize::MAX, usize::MAX),
        }
    }

    /// Copy up to `capacity` pending MIDI output events to `out`; later calls
    /// continue where this one stopped. Returns the count copied. Zero when a
    /// state call holds the gate. The list is cleared by the next block.
    ///
    /// # Safety
    /// `out` is null or writable for `capacity` events.
    #[doc(hidden)] // takes the C ABI's own struct; `op_shell_*` is the contract
    pub unsafe fn pull_midi_out(&self, out: *mut OpMidiEvent, capacity: u32) -> u32 {
        if out.is_null() || capacity == 0 {
            return 0;
        }
        let Some(_gate) = self.enter_audio() else { return 0 };
        let audio = unsafe { &mut *self.audio.get() };
        let pending = audio.midi_out.len().saturating_sub(audio.midi_read);
        let count = pending.min(capacity as usize);
        for i in 0..count {
            unsafe { *out.add(i) = audio.midi_out[audio.midi_read + i] };
        }
        audio.midi_read += count;
        count as u32
    }

    /// MIDI output events lost to a full buffer since the last call.
    pub fn take_midi_dropped(&self) -> u32 {
        self.midi_dropped.swap(0, Ordering::Relaxed)
    }

    /// Select `supported_layouts()[index]` and re-prepare for it (a session that is not
    /// prepared yet only keeps it for its `prepare`): the main
    /// bus width and the sidechain width follow the layout. Allocates; call
    /// while no block runs (a running block makes it wait, at most
    /// [`crate::STATE_WAIT`]). False for an index past the list, a refused
    /// layout, or a timeout; nothing changes then.
    pub fn select_layout(&self, index: u32) -> bool {
        self.with_exclusive(|audio| {
            let Some(layout) = audio.inner.supported_layouts().get(index as usize).copied() else {
                return false;
            };
            if !audio.inner.set_layout(layout) {
                return false;
            }
            let main = layout.main_channels().clamp(1, MAX_AUDIO_CHANNELS);
            let side = layout.sidechain_channels().min(MAX_AUDIO_CHANNELS);
            audio.layout = Some(layout);
            if audio.prepared {
                self.notifier.quiet(|| audio.inner.prepare_layout(audio.rate, audio.max_block, layout));
            }
            audio.buffers = (0..main).map(|_| vec![0.0; audio.max_block]).collect();
            let side = if audio.bus_list.is_some() { audio.side_channels } else { side };
            audio.sidechain = (0..side).map(|_| vec![0.0; audio.max_block]).collect();
            audio.buffers64 = (0..main).map(|_| vec![0.0; audio.max_block]).collect();
            audio.sidechain64 = (0..side).map(|_| vec![0.0; audio.max_block]).collect();
            audio.channels = main;
            audio.side_channels = side;
            audio.layout_index = index;
            if !audio.prepared {
                return true;
            }
            audio.cursor.invalidate();
            self.pull_plane(audio);
            self.latency.store(audio.inner.latency() as u32, Ordering::Release);
            self.declared_max_latency.store(crate::declared_max(audio.inner.as_ref()), Ordering::Release);
            true
        })
        .unwrap_or(false)
    }

    /// Index last given to [`Self::select_layout`], 0 at creation.
    pub fn layout_index(&self) -> u32 {
        self.with_exclusive(|audio| audio.layout_index).unwrap_or(0)
    }

    /// The layout in force, for a caller that wants its channel counts.
    pub fn layout(&self) -> Option<IoConfig> {
        self.with_exclusive(|audio| audio.inner.supported_layouts().get(audio.layout_index as usize).copied()).flatten()
    }
}
