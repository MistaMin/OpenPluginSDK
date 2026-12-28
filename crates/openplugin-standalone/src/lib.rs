//! Module: openplugin-standalone
//! Purpose: Standalone target: a Player around HostSession, a MIDI input queue, a headless device stand-in, and the window that plays.
//! Dependencies: openplugin-core, openplugin-host, openplugin-device, openplugin-dri.
//! Entry: `run`, `Player`, `MidiHandle`, `StandIn`.
//! Audio thread: `Player::process` is allocation-free, lock-free and panic-free; everything else is main-thread.
//!
//! Audio engine for the standalone target. [`Player`] owns an
//! [`openplugin_host::HostSession`] and renders one audio callback at a time:
//! interleaved `f32` output of any number of frames and device channels, and
//! optional interleaved `f32` input with its own channel count. [`MidiHandle`]
//! queues three-byte MIDI messages from another thread, and [`StandIn`] is a
//! headless device stand-in for tests.
//!
//! [`run`] is the whole standalone: it opens the machine's default output
//! and its first MIDI input through `openplugin-device`, plays the plugin
//! there, and shows the editor in a window. With no device the window still
//! opens, and the audio is silent.
//!
//! # Channel rule
//!
//! Plugin channel `n` goes to device channel `n`. A mono plugin plays on the
//! first two device channels. Further device channels are silent. Missing
//! input channels are silence.
//!
//! # Example
//!
//! ```
//! use openplugin_core::{Category, Plugin, PluginInfo};
//! use openplugin_standalone::Player;
//!
//! static INFO: PluginInfo = PluginInfo::new("com.example.thru", "Thru", "Example", "1.0.0", Category::Utility, &[]);
//!
//! struct Thru;
//!
//! impl Plugin for Thru {
//!     fn info(&self) -> &'static PluginInfo { &INFO }
//!     fn prepare(&mut self, _: f32, _: usize, _: usize) {}
//!     fn reset(&mut self) {}
//!     fn set_param(&mut self, _: &str, _: f32) -> bool { false }
//!     fn param(&self, _: &str) -> Option<f32> { None }
//!     fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
//!         for channel in io { for sample in &mut channel[..frames] { *sample *= 0.5; } }
//!     }
//! }
//!
//! let mut player = Player::new(Box::new(Thru), 48_000.0, 64).unwrap();
//! let input = [1.0f32; 8]; // stereo interleaved: 4 frames
//! let mut output = [0.0f32; 8];
//! player.process(&mut output, 2, Some((&input, 2)));
//! assert_eq!(output[0], 0.5);
//! ```
#![deny(missing_docs)]

use std::panic::{catch_unwind, AssertUnwindSafe};

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use openplugin_core::spsc::{self, Consumer, Producer};
use openplugin_core::{DenormalGuard, Plugin, MAX_AUDIO_CHANNELS};
use openplugin_host::block::{OpEvent, OpProcess, OpTransport, EVENT_MIDI};
use openplugin_host::{HostSession, UnsupportedRate};

#[cfg(any(target_os = "macos", windows, target_os = "linux"))]
mod sys;
mod window;

#[cfg(any(target_os = "macos", windows, target_os = "linux"))]
pub use window::run;
pub use window::{editor_for, engine, Callback, Engine, Poll};

/// How many MIDI messages may wait for the audio callback.
const MIDI_QUEUE: usize = 256;

/// The standalone audio callback: one plugin, its scratch buffers and the MIDI
/// queue.
///
/// Build it on the main thread with [`Player::new`], take the MIDI sending
/// end with [`Player::midi_handle`], then move it to the audio thread and call
/// [`Player::process`] once per device callback.
pub struct Player {
    session: Arc<HostSession>,
    notes_off: Arc<AtomicBool>,
    channels: usize,
    max_block: usize,
    scratch_in: Vec<Vec<f32>>,
    scratch_out: Vec<Vec<f32>>,
    midi: Consumer<[u8; 3]>,
    midi_tx: Option<Producer<[u8; 3]>>,
    midi_events: Vec<OpEvent>,
    transport: OpTransport,
}

impl Player {
    /// Builds a player and prepares the plugin for `sample_rate` and
    /// `max_block`. Allocates; call off the audio thread.
    ///
    /// The plugin's main channel count is the first of its
    /// [`Plugin::supported_layouts`], clamped to 1..=64 (2 when it lists none).
    /// `max_block` is clamped to 1..=65_536 like [`HostSession::new`]. The
    /// transport is stopped with no tempo. Returns [`UnsupportedRate`] for a
    /// rate outside the SDK's range or one the plugin refuses.
    ///
    /// ```
    /// use openplugin_core::{Category, Plugin, PluginInfo};
    /// use openplugin_standalone::Player;
    ///
    /// static INFO: PluginInfo = PluginInfo::new("com.example.thru", "Thru", "Example", "1.0.0", Category::Utility, &[]);
    ///
    /// struct Thru;
    /// impl Plugin for Thru {
    ///     fn info(&self) -> &'static PluginInfo { &INFO }
    ///     fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    ///     fn reset(&mut self) {}
    ///     fn set_param(&mut self, _: &str, _: f32) -> bool { false }
    ///     fn param(&self, _: &str) -> Option<f32> { None }
    ///     fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
    /// }
    ///
    /// let mut player = Player::new(Box::new(Thru), 48_000.0, 64).unwrap();
    /// let mut output = [0.0f32; 4];
    /// player.process(&mut output, 2, None);
    /// ```
    pub fn new(plugin: Box<dyn Plugin>, sample_rate: f64, max_block: usize) -> Result<Self, UnsupportedRate> {
        let channels = plugin.supported_layouts().first().map(|layout| layout.main_channels()).unwrap_or(2).clamp(1, MAX_AUDIO_CHANNELS);
        let max_block = max_block.clamp(1, 65_536);
        let session = Arc::new(HostSession::new(plugin, sample_rate, max_block, channels)?);
        Ok(Self::around(session, channels, max_block))
    }

    /// A new player for the session of an earlier one, prepared again for
    /// another `sample_rate` and `max_block`, and reset: for a device that was
    /// opened again. Parameter values stay; held notes end. Allocates; call off the audio thread,
    /// and only when the earlier player no longer runs. The MIDI queue and
    /// [`Player::notes_off`] are new.
    pub fn with_session(session: Arc<HostSession>, sample_rate: f64, max_block: usize) -> Result<Self, UnsupportedRate> {
        let channels = session.layout().map(|layout| layout.main_channels()).unwrap_or(2).clamp(1, MAX_AUDIO_CHANNELS);
        let max_block = max_block.clamp(1, 65_536);
        if !session.prepare(sample_rate, max_block, channels) {
            return Err(UnsupportedRate(sample_rate));
        }
        // The MIDI input was closed meanwhile: a note-off may be lost, so no note may stay held.
        session.reset();
        Ok(Self::around(session, channels, max_block))
    }

    fn around(session: Arc<HostSession>, channels: usize, max_block: usize) -> Self {
        let (tx, rx) = spsc::channel(MIDI_QUEUE);
        Self {
            session,
            notes_off: Arc::new(AtomicBool::new(false)),
            channels,
            max_block,
            scratch_in: (0..channels).map(|_| vec![0.0; max_block]).collect(),
            scratch_out: (0..channels).map(|_| vec![0.0; max_block]).collect(),
            midi: rx,
            midi_tx: Some(tx),
            midi_events: Vec::with_capacity(MIDI_QUEUE + 32),
            transport: OpTransport::default(),
        }
    }

    /// The sending end of the MIDI queue, for another thread. `None` once it
    /// has been taken.
    pub fn midi_handle(&mut self) -> Option<MidiHandle> {
        self.midi_tx.take().map(|tx| MidiHandle { tx, dropped: 0 })
    }

    /// The session, shared: the editor's side stores parameters, reads
    /// meters and saves state through it while the callback runs. The plugin
    /// lives until the player and every copy of this are dropped.
    pub fn session(&self) -> Arc<HostSession> {
        Arc::clone(&self.session)
    }

    /// Set it to `true` from any thread, and the next block gets sustain
    /// pedal up (controller 64, value 0) and All Notes Off (controller 123)
    /// on all 16 channels: for a MIDI input that went away with a key or the
    /// pedal held.
    pub fn notes_off(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.notes_off)
    }

    /// Renders one audio callback. Audio thread; never blocks, never
    /// allocates, never panics into the caller.
    ///
    /// `output` is interleaved with `output_channels` device channels;
    /// `frames = output.len() / output_channels` (0 when there are no
    /// channels). Trailing samples that do not fill a frame are zeroed.
    /// `input` is optional interleaved `f32` with its own channel count; a
    /// channel or frame it does not provide is silence.
    ///
    /// The callback is cut into blocks of at most the prepared largest block.
    /// Each block goes to the session with the MIDI messages queued so far
    /// delivered at offset 0. Plugin channel `n` goes to device channel `n`;
    /// a mono plugin plays on the first two device channels; further device
    /// channels are silent; missing input channels are silence. A block the
    /// session refuses, or a plugin panic, writes silence for that block; a
    /// non-finite output sample becomes `0.0`. Denormals are flushed for the
    /// call.
    pub fn process(&mut self, output: &mut [f32], output_channels: usize, input: Option<(&[f32], usize)>) {
        if output_channels == 0 {
            output.fill(0.0);
            return;
        }
        let frames = output.len() / output_channels;
        let used = frames * output_channels;
        if used < output.len() {
            output[used..].fill(0.0);
        }
        if frames == 0 {
            return;
        }

        let _denormals = DenormalGuard::new();
        let (in_samples, in_channels) = match input {
            Some((samples, channels)) if channels > 0 => (samples, channels),
            _ => (&[][..], 0),
        };
        let mut done = 0usize;
        while done < frames {
            let n = (frames - done).min(self.max_block);
            let in_start = done.saturating_mul(in_channels);
            let in_chunk: &[f32] = if in_channels > 0 && in_start < in_samples.len() {
                let in_end = in_start.saturating_add(n.saturating_mul(in_channels)).min(in_samples.len());
                &in_samples[in_start..in_end]
            } else {
                &[]
            };

            // Every channel slot is valid for `n` frames in both scratch sets.
            for frame in 0..n {
                for c in 0..self.channels {
                    let sample = if c < in_channels {
                        frame.checked_mul(in_channels).and_then(|base| base.checked_add(c)).and_then(|index| in_chunk.get(index)).copied().unwrap_or(0.0)
                    } else {
                        0.0
                    };
                    self.scratch_in[c][frame] = if sample.is_finite() { sample } else { 0.0 };
                }
            }

            let midi_events = &mut self.midi_events;
            let midi = &mut self.midi;
            drain_midi(midi_events, || midi.pop());
            if self.notes_off.swap(false, Ordering::AcqRel) {
                // Room for these 32 is kept beyond MIDI_QUEUE.
                for channel in 0..16u8 {
                    for controller in [64, 123] {
                        midi_events.push(OpEvent { offset: 0, kind: EVENT_MIDI, midi: [0xB0 | channel, controller, 0, 0], ..OpEvent::default() });
                    }
                }
            }

            let mut inputs = [std::ptr::null::<f32>(); MAX_AUDIO_CHANNELS];
            let mut outputs = [std::ptr::null_mut::<f32>(); MAX_AUDIO_CHANNELS];
            for c in 0..self.channels {
                inputs[c] = self.scratch_in[c].as_ptr();
                outputs[c] = self.scratch_out[c].as_mut_ptr();
            }
            let args = OpProcess {
                struct_size: std::mem::size_of::<OpProcess>() as u32,
                frames: n as u32,
                inputs: inputs.as_ptr(),
                input_channels: self.channels as u32,
                output_channels: self.channels as u32,
                outputs: outputs.as_ptr(),
                sidechain: std::ptr::null(),
                sidechain_channels: 0,
                event_count: self.midi_events.len() as u32,
                events: if self.midi_events.is_empty() { std::ptr::null() } else { self.midi_events.as_ptr() },
                transport: &self.transport as *const OpTransport,
            };
            let ran = catch_unwind(AssertUnwindSafe(|| unsafe {
                // SAFETY: `args` points to `n` finite floats in each of the
                // `channels` scratch buffers on both sides, its event list is
                // the preallocated MIDI list, and the transport is alive for
                // the call.
                self.session.process_block(&args)
            }));

            let out_start = done * output_channels;
            let out_end = out_start + n * output_channels;
            let out_chunk = &mut output[out_start..out_end];
            match ran {
                Ok(true) => {
                    for frame in 0..n {
                        for device in 0..output_channels {
                            let plugin_channel = if device < self.channels {
                                Some(device)
                            } else if self.channels == 1 && device == 1 {
                                Some(0)
                            } else {
                                None
                            };
                            let sample = match plugin_channel {
                                Some(channel) => self.scratch_out[channel][frame],
                                None => 0.0,
                            };
                            out_chunk[frame * output_channels + device] = if sample.is_finite() { sample } else { 0.0 };
                        }
                    }
                }
                Ok(false) => out_chunk.fill(0.0),
                Err(_) => {
                    output[out_start..].fill(0.0);
                    break;
                }
            }
            done += n;
        }
    }
}

/// Moves at most `MIDI_QUEUE` queued messages into `midi_events`, leaving the
/// rest in the source for the next block. Never allocates: the list is
/// preallocated to `MIDI_QUEUE`.
fn drain_midi(midi_events: &mut Vec<OpEvent>, mut next: impl FnMut() -> Option<[u8; 3]>) {
    midi_events.clear();
    while midi_events.len() < MIDI_QUEUE {
        let Some(message) = next() else { break };
        midi_events.push(OpEvent { offset: 0, kind: EVENT_MIDI, midi: [message[0], message[1], message[2], 0], ..OpEvent::default() });
    }
}

/// The sending end of the MIDI queue. `Send` for another thread; not `Sync`.
///
/// It queues three-byte MIDI messages. The audio callback takes them and
/// gives them to the plugin before the next block.
pub struct MidiHandle {
    tx: Producer<[u8; 3]>,
    dropped: u64,
}

impl MidiHandle {
    /// Queues a three-byte MIDI message for the audio callback. Returns
    /// `true` when queued; a full queue refuses the message, returns `false`,
    /// and counts it in [`MidiHandle::dropped`].
    pub fn send(&mut self, message: [u8; 3]) -> bool {
        match self.tx.push(message) {
            Ok(()) => true,
            Err(_) => {
                self.dropped += 1;
                false
            }
        }
    }

    /// Messages refused because the queue was full.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }
}

/// A headless device stand-in for tests. It opens no device.
///
/// It calls [`Player::process`] with callback sizes that vary by a fixed seed,
/// collects the interleaved output, and runs a hook before and after each
/// callback so a test can count allocations there.
pub struct StandIn {
    seed: u64,
    max_callback: usize,
}

impl StandIn {
    /// Creates a stand-in with `seed` for the varying callback sizes and
    /// `max_callback` as their largest size in frames (at least 1).
    pub fn new(seed: u64, max_callback: usize) -> Self {
        Self { seed, max_callback: max_callback.max(1) }
    }

    fn next_size(&mut self) -> usize {
        self.seed = self.seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        let least = (self.max_callback / 4).max(1);
        let span = self.max_callback - least + 1;
        least + (self.seed >> 33) as usize % span
    }

    /// Runs `frames` frames through `player`, with `output_channels` device
    /// channels and optional interleaved input and its channel count, and
    /// returns the collected interleaved output. Callback sizes vary by the
    /// fixed seed, from a quarter of `max_callback` (at least 1) to
    /// `max_callback`.
    ///
    /// `hook` runs with `true` before each callback and `false` after it.
    pub fn run(&mut self, player: &mut Player, input: Option<(&[f32], usize)>, output_channels: usize, frames: usize, mut hook: impl FnMut(bool)) -> Vec<f32> {
        let mut output = vec![0.0f32; frames.saturating_mul(output_channels)];
        let mut done = 0usize;
        while done < frames {
            let n = self.next_size().min(frames - done);
            let out_start = done * output_channels;
            let out_end = out_start + n * output_channels;
            let out_chunk = &mut output[out_start..out_end];
            let in_chunk = match input {
                Some((samples, channels)) if channels > 0 => {
                    let start = done.saturating_mul(channels);
                    if start < samples.len() {
                        let end = start.saturating_add(n.saturating_mul(channels)).min(samples.len());
                        &samples[start..end]
                    } else {
                        &[][..]
                    }
                }
                _ => &[][..],
            };
            let in_arg = input.map(|(_, channels)| (in_chunk, channels));
            hook(true);
            player.process(out_chunk, output_channels, in_arg);
            hook(false);
            done += n;
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midi_drain_stops_at_the_limit_without_losing_messages() {
        let mut events = Vec::with_capacity(MIDI_QUEUE);
        let mut calls = 0usize;
        drain_midi(&mut events, || {
            calls += 1;
            assert!(calls <= MIDI_QUEUE, "drain asked for more than MIDI_QUEUE messages");
            Some([0xB0, 1, (calls & 0x7f) as u8])
        });
        assert_eq!(events.len(), MIDI_QUEUE);
        assert_eq!(calls, MIDI_QUEUE);
        assert_eq!(events.capacity(), MIDI_QUEUE);

        let mut source = (0..MIDI_QUEUE + 5).map(|i| [0xB0, 1, (i & 0x7f) as u8]);
        drain_midi(&mut events, || source.next());
        assert_eq!(events.len(), MIDI_QUEUE);
        assert_eq!(source.len(), 5);
        for (i, event) in events.iter().enumerate() {
            assert_eq!(event.kind, EVENT_MIDI);
            assert_eq!(event.offset, 0);
            assert_eq!(event.midi, [0xB0, 1, (i & 0x7f) as u8, 0]);
        }
        drain_midi(&mut events, || source.next());
        assert_eq!(events.len(), 5);
        assert_eq!(source.len(), 0);
        for (i, event) in events.iter().enumerate() {
            assert_eq!(event.midi, [0xB0, 1, ((MIDI_QUEUE + i) & 0x7f) as u8, 0]);
        }
    }
}
