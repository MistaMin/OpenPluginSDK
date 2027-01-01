//! Core `Plugin` trait, sample-rate bounds, and momentary parameter helper.

use crate::editor::EditorState;
use crate::expression::{Expression, ExpressionSet, NoteRef, VoiceInfo};
use crate::foreign_state;
use crate::identity::{AuIds, Vst3Ids};
use crate::layout::{AuxIo, BusList, BusMeters, IoConfig, NotePorts, ParamFlags, Tail, MAX_AUDIO_CHANNELS, STEREO_LAYOUTS};
use crate::mpe::MpeZones;
use crate::notify::HostNotifier;
use crate::{ara, AaxIds, MeterFrame, PluginInfo, SessionData, TrackInfo, Transport};

/// Lowest sample rate a format bridge accepts, in hertz.
///
/// Every DSP block in `openplugin-dsp` computes its coefficients for the real
/// rate down to this floor (`openplugin_dsp::effective_rate`), and
/// `openplugin-dsp/tests/low_rates.rs` checks their time constants at 1 kHz.
/// `clap-validator`'s varying-sample-rates test runs at 1234.5678 Hz, so the
/// old 8 kHz floor failed validation.
pub const MIN_SAMPLE_RATE: f32 = 1_000.0;

/// Highest sample rate a format bridge accepts, in hertz: 16 x 48 kHz.
///
/// That is the top rate `clap-validator` tries and higher than any PCM host rate.
pub const MAX_SAMPLE_RATE: f32 = 768_000.0;

/// Whether `sample_rate` is a finite rate in [`MIN_SAMPLE_RATE`]..=[`MAX_SAMPLE_RATE`].
///
/// A sample rate is an `f32` everywhere a plugin or a DSP block sees one.
/// This check alone takes an `f64`, because it runs on what the host hands
/// over (CLAP, LV2 and the shell ABI pass an `f64`) before the value is
/// narrowed: a rate just outside the range must not round into it.
/// [`Plugin::accepts_sample_rate`] is the plugin's own predicate, which
/// defaults to this range. A format bridge checks this range first, so a
/// plugin can narrow the decision but not widen it.
pub fn sample_rate_supported(sample_rate: f64) -> bool {
    sample_rate.is_finite() && sample_rate >= f64::from(MIN_SAMPLE_RATE) && sample_rate <= f64::from(MAX_SAMPLE_RATE)
}

/// Core Plugin Trait.
///
/// Six methods are required: `info`, `prepare`, `reset`, `set_param`, `param`
/// and `process`. Every other one has a default, and every method added after
/// 1.0 will have one.
///
/// Call order: the host picks a layout while the plugin is deactivated
/// ([`Self::supported_layouts`], then [`Self::set_layout`]), activates with
/// [`Self::prepare_layout`] (which calls [`Self::prepare`] by default), then
/// calls [`Self::process_buses`] (which calls [`Self::process`] by default)
/// for every block.
///
/// Guaranteed contracts:
/// - Realtime safety: `process` never allocates heap memory or panics.
/// - Unaltered channels: if `io` provides more channels than configured in `prepare`,
///   extra channels are untouched.
///
/// Threads: `process`, `process_buses`, `set_param_index`, the note, MIDI
/// and expression calls, `set_transport`, `meters` and `pull_*` run on the
/// audio thread and must not allocate, lock or panic. `prepare`, `reset`,
/// the layout calls, state, presets, identities and the other queries run on
/// the host's main (message) thread, between blocks, and may allocate.
/// `reset` is also called on the audio thread by CLAP: keep it allocation-free.
///
/// A new method must also be forwarded by `openplugin_dsp::SurroundAdapter`,
/// or every wrapped plugin silently answers with the default.
///
/// ```
/// use openplugin_core::{Category, ParamInfo, Plugin, PluginInfo, Unit};
///
/// static PARAMS: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db)];
/// static INFO: PluginInfo =
///     PluginInfo::new("com.example.gain", "Gain", "Example", "1.0.0", Category::Utility, &PARAMS);
///
/// struct Gain { db: f32, linear: f32 }
///
/// impl Plugin for Gain {
///     fn info(&self) -> &'static PluginInfo { &INFO }
///     fn prepare(&mut self, _sample_rate: f32, _max_block: usize, _channels: usize) {}
///     fn reset(&mut self) {}
///     fn set_param(&mut self, id: &str, value: f32) -> bool {
///         if id != "gain" { return false; }
///         self.db = PARAMS[0].clamp(value);
///         self.linear = 10f32.powf(self.db / 20.0);
///         true
///     }
///     fn param(&self, id: &str) -> Option<f32> { (id == "gain").then_some(self.db) }
///     fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
///         for channel in io.iter_mut() {
///             for sample in &mut channel[..frames] { *sample *= self.linear; }
///         }
///     }
/// }
///
/// let mut plugin = Gain { db: 0.0, linear: 1.0 };
/// plugin.prepare(48_000.0, 64, 2);
/// assert!(plugin.set_param("gain", -6.0));
/// let (mut left, mut right) = ([1.0f32; 64], [1.0f32; 64]);
/// plugin.process(&mut [&mut left[..], &mut right[..]], 64);
/// assert!((left[0] - 0.501).abs() < 1e-3);
/// ```
pub trait Plugin: Send + 'static {
    /// The plugin's static descriptor. Any thread; must return the same
    /// `static` every time, and must not allocate.
    fn info(&self) -> &'static PluginInfo;

    /// Configures audio stream parameters before processing begins. CLAP and VST3 load the session's
    /// state and values first; for a session that comes after this but before the first block (REAPER
    /// with CLAP) CLAP calls it once more. LV2, Audio Unit and AAX set the values after it (the last
    /// two then call [`Self::reset`]), so settle in `reset`, too, what follows a parameter. When this
    /// returns, [`Self::latency`] must be the one of the values the plugin holds: a value set before
    /// it counts at once, and does not wait for [`Self::process`].
    fn prepare(&mut self, sample_rate: f32, max_block: usize, channels: usize);

    /// Informs the plugin if the host is rendering offline (e.g. bounce/export) rather than realtime playback.
    /// Plugins can use this to engage higher-order oversampling or non-realtime precision modes.
    fn set_offline(&mut self, _offline: bool) {}

    /// Resets internal filter history, delay lines, and voice states, and puts every running
    /// change at its target: a smoothed parameter continues with the value set last, without a
    /// glide from the one before.
    fn reset(&mut self);

    /// Sets parameter value by ID. Returns false if ID is unrecognized. The
    /// bridges call [`Self::set_param_index`] on the audio thread; its
    /// default looks the id up and calls this, so compare ids cheaply or
    /// override the index form.
    fn set_param(&mut self, id: &str, value: f32) -> bool;

    /// Index form of [`Self::set_param`]. Hosts call this after reading a [`crate::ParamPlane`].
    fn set_param_index(&mut self, index: usize, value: f32) -> bool {
        match self.info().params.get(index) {
            Some(param) => self.set_param(param.id, value),
            None => false,
        }
    }

    /// Retrieves current parameter value. A string lookup: for tests, state
    /// and editors, not for every sample.
    fn param(&self, id: &str) -> Option<f32>;

    /// Editor-facing levels, gain reduction included
    /// ([`MeterFrame::reduction_db`]). The bridges read it after each block
    /// and pass it to the open editor
    /// ([`Editor::meters_changed`](crate::Editor::meters_changed)), about 30
    /// times a second, with the highest peaks since the last time. An LV2 host
    /// that gives the editor no access to the instance shows none.
    /// [`Levels`](crate::Levels) fills the frame.
    fn meters(&self) -> MeterFrame {
        MeterFrame::SILENT
    }

    /// In-place planar audio processing: one slice per channel, each at
    /// least `frames` long.
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize);

    /// Whether this plug-in implements [`Self::process_f64`] itself.
    ///
    /// The default is false: the SDK converts the host's f64 block to f32,
    /// calls [`Self::process`] or [`Self::process_buses`], and converts the
    /// result back, so an existing plug-in works unchanged. A plug-in that
    /// overrides [`Self::process_f64`] returns true so a caller knows the
    /// f64 block reaches it without conversion. The VST3, Audio Unit and
    /// CLAP entries offer their host 64-bit buffers only when this is true.
    fn supports_f64(&self) -> bool {
        false
    }

    /// In-place planar 64-bit audio processing: one slice per channel, each
    /// at least `frames` long.
    ///
    /// The default converts the f64 input to f32 in the same allocation,
    /// calls [`Self::process`], and expands the f32 result back to f64. It
    /// does not allocate and is bit-exact for input that is exact in f32.
    /// A plug-in that returns true from [`Self::supports_f64`] overrides
    /// this method and receives the host's f64 samples directly.
    fn process_f64(&mut self, io: &mut [&mut [f64]], frames: usize) {
        crate::f64_path::process_via_f32(self, io, frames);
    }

    /// Main bus plus an optional sidechain at 64 bits, the counterpart of
    /// [`Self::process_buses`].
    ///
    /// The default drops the sidechain and calls [`Self::process_f64`], just
    /// as [`Self::process_buses`] drops it and calls [`Self::process`].
    /// `openplugin_host::HostSession` converts a non-native plug-in through
    /// its prepared scratch and calls [`Self::process_buses`] directly, so an
    /// existing sidechain plug-in keeps its sidechain through the f64 call.
    /// A native 64-bit plug-in that needs the sidechain overrides this
    /// method.
    fn process_buses_f64(&mut self, io: &mut [&mut [f64]], sidechain: Option<&[&[f64]]>, frames: usize) {
        let _ = sidechain;
        self.process_f64(io, frames);
    }

    /// Latency in samples introduced by DSP buffers (for Delay Compensation).
    fn latency(&self) -> usize {
        0
    }

    /// The largest latency, in samples, this plugin may report through
    /// [`Self::latency`] at the sample rate and block size of the last
    /// `prepare`. Read on the message thread after `prepare`, never on the
    /// audio thread. The Audio Unit and AAX shells size their bypass delay
    /// for it, so their bypassed signal follows a latency that changes at run
    /// time without allocating on the render thread. `None` (the default):
    /// the latency right after `prepare` is the largest; a later, larger
    /// latency then delays the bypassed signal by that first value only.
    fn max_latency(&self) -> Option<usize> {
        None
    }

    /// Tail duration in samples after input ceases (e.g. reverb decay).
    #[deprecated(since = "1.0.0", note = "override `tail` instead; `Tail::from_samples` converts a count")]
    fn tail_samples(&self) -> usize {
        0
    }

    /// Decay after the input stops, as a host property. The default is the
    /// deprecated [`Self::tail_samples`] through [`Tail::from_samples`], so
    /// [`Tail::None`] unless that is overridden.
    fn tail(&self) -> Tail {
        #[allow(deprecated)]
        Tail::from_samples(self.tail_samples())
    }

    /// Layouts the host may select while the plugin is deactivated.
    /// The default is stereo in, stereo out, and no sidechain.
    fn supported_layouts(&self) -> &'static [IoConfig] {
        STEREO_LAYOUTS
    }

    /// Apply a layout from [`Self::supported_layouts`]. Called while deactivated.
    fn set_layout(&mut self, layout: IoConfig) -> bool {
        self.supported_layouts().contains(&layout)
    }

    /// `prepare` for a chosen layout. The default passes the wider main bus
    /// and ignores the sidechain width.
    fn prepare_layout(&mut self, sample_rate: f32, max_block: usize, layout: IoConfig) {
        let channels = layout.main_channels().clamp(1, MAX_AUDIO_CHANNELS);
        self.prepare(sample_rate, max_block, channels);
    }

    /// Main bus plus an optional sidechain. The sidechain is detector input.
    /// The default drops it and calls [`Self::process`].
    fn process_buses(&mut self, io: &mut [&mut [f32]], sidechain: Option<&[&[f32]]>, frames: usize) {
        let _ = sidechain;
        self.process(io, frames);
    }

    /// The buses besides the main input and output: several sidechains, aux
    /// inputs and aux outputs. The default is `None`: the buses are the ones
    /// of [`Self::supported_layouts`], a main pair and at most one sidechain.
    /// With a list the host can enable those buses and no others, and audio
    /// arrives through [`Self::process_aux`].
    fn bus_list(&self) -> Option<&'static BusList> {
        None
    }

    /// Main bus plus every bus of [`Self::bus_list`]. Called in place of
    /// [`Self::process_buses`] when the plugin has a list. The default passes
    /// the first further input on as the sidechain and leaves the further
    /// outputs silent.
    fn process_aux(&mut self, io: &mut [&mut [f32]], aux: &mut AuxIo<'_, '_>, frames: usize) {
        let side = aux.input(0);
        self.process_buses(io, (!side.is_empty()).then_some(side), frames);
    }

    /// Note ports. The default keeps a MIDI input so existing instruments and
    /// MIDI effects still receive notes. An audio effect that does not read
    /// MIDI should return both flags false.
    fn note_ports(&self) -> NotePorts {
        NotePorts { input: true, output: false }
    }

    /// Same as [`Self::note_on`] with a MIDI channel 0..15. The bridges call
    /// [`Self::note_on_ref`] and [`Self::note_off_ref`]; those default to
    /// this and to [`Self::note_off`], so a plugin overrides the form that
    /// carries what it needs: `note_on`/`note_off` (key only), this one (key
    /// and channel), or the `_ref` pair (note id, port, channel, key).
    fn note_on_channel(&mut self, offset: usize, _channel: u8, note: u8, velocity: u8) {
        self.note_on(offset, note, velocity);
    }

    /// One queued MIDI output event, in block-sample order. `None` ends the drain.
    /// The offset counts from the start of the `process` call before the drain.
    fn pull_midi(&mut self) -> Option<(u32, [u8; 3])> {
        None
    }

    /// One queued long MIDI output message (a whole SysEx, `F0` to `F7`
    /// included), in block-sample order. `None` ends the drain. The bytes are
    /// copied before the next call into the plugin. A message that is not a
    /// whole SysEx, or is longer than [`crate::midi::LONG_MAX`], is dropped
    /// whole. At one offset a host gets the three-byte messages of
    /// [`Self::pull_midi`] first. Audio thread: return bytes the plugin
    /// already holds ([`crate::midi::LongQueue`] is one way).
    fn pull_midi_long(&mut self) -> Option<(u32, &[u8])> {
        None
    }

    /// Host bypass, separate from a power parameter inside the processor.
    fn set_host_bypass(&mut self, _bypassed: bool) {}

    /// Soft bypass keeps the reported latency and the dry path delayed by it.
    /// Hard bypass may drop the reported latency on the next activate.
    fn keeps_latency_when_bypassed(&self) -> bool {
        true
    }

    /// Peaks and gain reduction past the stereo [`MeterFrame`].
    fn bus_meters(&self) -> BusMeters {
        BusMeters::SILENT
    }

    /// False rejects the rate at activate. The default accepts
    /// [`MIN_SAMPLE_RATE`] through [`MAX_SAMPLE_RATE`], the range every format
    /// bridge enforces. A plugin may narrow it.
    fn accepts_sample_rate(&self, sample_rate: f32) -> bool {
        sample_rate_supported(f64::from(sample_rate))
    }

    /// Updates transport info prior to each block.
    fn set_transport(&mut self, _transport: &Transport) {}

    /// MIDI Note-On event at block sample offset.
    fn note_on(&mut self, _offset: usize, _note: u8, _velocity: u8) {}

    /// MIDI Note-Off event at block sample offset.
    fn note_off(&mut self, _offset: usize, _note: u8) {}

    /// Raw MIDI 1.0 message (CC, pitch bend, etc.).
    fn midi(&mut self, _offset: usize, _msg: [u8; 3]) {}

    /// A whole SysEx at block sample offset: `F0`, data bytes below `0x80`,
    /// `F7`, at most [`crate::midi::LONG_MAX`] bytes in all. Every SysEx
    /// comes here, also one of two or three bytes; a format entry never
    /// hands one to [`Self::midi`] itself. The default passes a SysEx of two
    /// or three bytes on to [`Self::midi`] (`F0 F7` as `F0 F7 00`) and ignores
    /// a longer one. A longer or malformed one is dropped whole by the format
    /// entry. `msg` is only valid during the call.
    fn midi_long(&mut self, offset: usize, msg: &[u8]) {
        if let [first, second] | [first, second, _] = *msg {
            self.midi(offset, [first, second, msg.get(2).copied().unwrap_or(0)]);
        }
    }

    /// Panic / All Notes Off.
    fn all_notes_off(&mut self) {}

    /// The per-note expressions the plugin reacts to ([`crate::expression`]). The
    /// default is none, and [`Self::note_expression`] is then never called
    /// by CLAP or VST3; the VST3 controller offers `INoteExpressionController`
    /// only for a plugin that lists some. Read once when an instance is made.
    fn note_expressions(&self) -> ExpressionSet {
        ExpressionSet::NONE
    }

    /// MPE over MIDI ([`crate::mpe`]). `Some(zones)` turns the plugin's MIDI input
    /// into per-note events through an [`crate::MpeReceiver`] starting with these
    /// zones (an MPE Configuration Message from the controller changes them):
    /// notes arrive through [`Self::note_on_ref`] and [`Self::note_off_ref`]
    /// with their channel, and pitch bend, channel pressure and CC 74 as
    /// [`Expression::Tuning`], [`Expression::Pressure`] and
    /// [`Expression::Brightness`] through [`Self::note_expression`] (whatever
    /// [`Self::note_expressions`] says). The default `None` is plain MIDI, as
    /// before. Read once when an instance is made.
    fn mpe_input(&self) -> Option<MpeZones> {
        None
    }

    /// A note-on with the host's note id where it has one ([`NoteRef`]: id,
    /// port, channel and key; the port, channel and key are 0 or more). The
    /// default calls [`Self::note_on_channel`] with the channel (clamped to
    /// 0..=15) and the key as the entries passed it before note ids existed,
    /// so a plugin that does not override it sees what it saw before.
    fn note_on_ref(&mut self, offset: usize, note: NoteRef, velocity: u8) {
        let channel = note.channel.clamp(0, 15) as u8;
        self.note_on_channel(offset, channel, note.key as u8, velocity);
    }

    /// A note-off for a note started by [`Self::note_on_ref`], with its
    /// release velocity (0..=127). `note` may hold wildcards (`-1`), as a
    /// CLAP host may send. The default calls [`Self::note_off`] with the key
    /// as the entries did before (a wildcard key arrives there as 255).
    fn note_off_ref(&mut self, offset: usize, note: NoteRef, velocity: u8) {
        let _ = velocity;
        self.note_off(offset, note.key as u8);
    }

    /// A per-note expression for the notes `note` names
    /// ([`NoteRef::matches`]; wildcards reach several), in the units of
    /// [`Expression::range`], already clamped and never NaN. The value is a
    /// statement, not a step: it replaces the last one of that expression.
    /// Called only for expressions in [`Self::note_expressions`] (or the MPE
    /// three, with [`Self::mpe_input`]). `openplugin_dsp::voice_alloc` routes
    /// it to the matching voices.
    fn note_expression(&mut self, _offset: usize, _note: NoteRef, _expression: Expression, _value: f32) {}

    /// Modulation of parameter `index` by `amount` in plain units, added to
    /// the parameter's value for the notes `note` names (CLAP
    /// `CLAP_EVENT_PARAM_MOD`). Called only for a parameter with
    /// [`ParamFlags::MODULATABLE`] (then `note` is [`NoteRef::ALL`]: the whole
    /// plugin) or [`ParamFlags::POLY_MODULATION`] (any `note`). A new amount
    /// replaces the last one for those notes; `amount` is finite and at most
    /// the parameter's range either way. Modulation is not saved and does not
    /// move the parameter's value.
    fn param_modulation(&mut self, _offset: usize, _index: usize, _note: NoteRef, _amount: f32) {}

    /// The plugin's voices, for a host that asks (CLAP `voice-info`). The
    /// default `None` offers nothing, as before. Called on the main thread,
    /// each time the host asks, like [`Self::latency`]; `openplugin_dsp`'s
    /// `VoiceAllocator::voice_info` gives the answer for its voices.
    fn voice_info(&self) -> Option<VoiceInfo> {
        None
    }

    /// One voice that has finished since the last call, as the [`NoteRef`]
    /// its note-on carried (note id, port, channel, key); `None` ends the
    /// drain. The CLAP entry calls it after every block (audio thread, so it
    /// must not allocate) and sends each as `CLAP_EVENT_NOTE_END`, which
    /// tells the host it can stop modulating that note. A voice ends when its
    /// release is over, or when it is taken for another note.
    /// `openplugin_dsp`'s `VoiceAllocator::pop_ended` keeps that list for its
    /// voices. The default `None` sends nothing, as before.
    fn pull_note_end(&mut self) -> Option<NoteRef> {
        None
    }

    /// Whether the format entries run the plugin with denormals flushed. The
    /// default `true` sets flush-to-zero (FZ on Arm, FTZ and DAZ on x86) for
    /// the duration of every audio-thread call into the plugin (CLAP
    /// `process`, `params.flush` and `reset`; LV2 `run`; the shell ABI's
    /// `process`, `process_events`, `reset` and `midi_out`, which the VST3,
    /// Audio Unit and AAX shells call) and restores the host's own mode
    /// afterwards, also after a panic ([`crate::DenormalGuard`]). Return `false`
    /// only for a plugin whose arithmetic needs subnormal numbers, which is
    /// very unusual: the entries then leave the host's mode as it is, and
    /// the plugin's state can decay through the slow subnormal range on x86.
    /// Read once, when an instance is made.
    fn flush_denormals(&self) -> bool {
        true
    }

    /// Factory programs. `0` means the host shows no program list. A
    /// [`crate::PresetBank`] answers all three methods from preset text files.
    /// [`Self::preset_values`] is plain values in descriptor order and must
    /// not touch DSP state: a message thread can read it during playback.
    fn preset_count(&self) -> usize {
        0
    }

    /// Name of factory program `index` (`0..preset_count()`). Main thread.
    /// Out of range should return `""`, as the default does.
    fn preset_name(&self, _index: usize) -> &'static str {
        ""
    }

    /// Plain values of factory program `index`, one per parameter in
    /// [`PluginInfo::params`] order; `None` when `index` is out of range
    /// (the default). Main thread, possibly during playback.
    fn preset_values(&self, _index: usize) -> Option<&'static [f32]> {
        None
    }

    /// The host told the plugin about its track: name, colour and kind
    /// ([`TrackInfo`]). Called on the message thread, never inside `process`
    /// (the bridges take the plugin between blocks, as for a state call), once
    /// when the host first knows and again whenever it changes. The default
    /// ignores it. A plugin typically keeps the value for its editor or
    /// starts a return track with wet 100%.
    fn track_info_changed(&mut self, _info: &TrackInfo) {}

    /// The handle through which the plugin tells its host that its latency, its
    /// parameter info or its saved state changed ([`crate::notify`]). Called once on the message
    /// thread right after the plugin is made, before any audio. The default
    /// drops it: the format entries still compare [`Self::latency`] after
    /// every block, so a plugin that only changes its latency inside
    /// `process` need not keep it. Keep it to report a change made outside
    /// `process`, a change of parameter names or value text, or a change of
    /// saved state that is not a parameter ([`HostNotifier::state_changed`]).
    fn set_host_notifier(&mut self, _notifier: HostNotifier) {}

    /// This instance's ARA binding ([`ara`]): the document an ARA host bound it
    /// to, its roles, the regions of each role, and the plugin's archive data.
    /// Called on the message thread, never inside `process` (the bridges take
    /// the plugin between blocks, as for a state call), when the host binds the
    /// instance and again for each engine a shell makes for it later; every call
    /// hands a clone of the same link. A plugin built without ARA, or used by a
    /// host without it, never gets one. The default drops it.
    fn set_ara(&mut self, _link: ara::Link) {}

    /// The SDK's copy of this instance's session data ([`crate::session_data`]): a few bytes the plugin
    /// keeps with the host's session beside its parameters, set and read from the main thread or
    /// a worker, saved and loaded without calling the plugin and without skipping a block. Called
    /// on the message thread for every plugin object a format entry builds for the instance (the
    /// VST3 and Audio Unit shells build one at each activation), before its first block: after
    /// `prepare` in the Audio Unit and AAX shells (they build and prepare an engine first), before
    /// it in CLAP, LV2 and VST3. Every call hands a clone of the same handle, already holding the data. Keep the [`crate::session_data::OnLoad`]
    /// of a listener registered here in the object, so the listener goes with it. This first
    /// version saves the data for parameters-only plugins only. The default drops it.
    fn set_session_data(&mut self, _data: SessionData) {}

    /// What this engine shares with its editor ([`crate::editor`]). Called once on
    /// the message thread right after the plugin is made, before any audio.
    /// The default shares nothing, and the editor shows host values alone.
    fn editor_state(&self) -> Option<EditorState> {
        None
    }

    /// The CLAP plugin id, when it is not [`PluginInfo::id`]. A CLAP host
    /// finds the plugin in a project by it, so once released it never
    /// changes. `None` uses [`PluginInfo::id`], which also seeds the derived
    /// VST3 and AAX ids; pin this to keep a released CLAP id while those stay
    /// derived from another `PluginInfo::id`, or the reverse. An empty id or
    /// one with a NUL is ignored.
    fn clap_id(&self) -> Option<&'static str> {
        None
    }

    /// Fixed VST3 class ids: the audio processor's and the edit
    /// controller's. A VST3 host finds the plugin in a project by the
    /// processor id, so once released they never change. `None` derives both
    /// from [`PluginInfo::id`]. Ids that fail [`Vst3Ids::is_valid`] are
    /// ignored.
    fn vst3_ids(&self) -> Option<Vst3Ids> {
        None
    }

    /// Fixed Audio Unit subtype and manufacturer codes. `None` leaves them
    /// to the build (`--au-subtype`, `--au-manufacturer`). The codes reach a
    /// host through the bundle's `Info.plist`, which the build writes: a
    /// build that is given no codes takes these, and one that is given
    /// different codes stops. Codes that fail [`AuIds::is_valid`] are
    /// ignored.
    fn au_ids(&self) -> Option<AuIds> {
        None
    }

    /// Fixed AAX identifiers. Pro Tools finds a plugin in a session by them,
    /// so once released they never change. `None` uses development IDs
    /// hashed from the plugin id, which cannot go in an AAX page table.
    fn aax_ids(&self) -> Option<AaxIds> {
        None
    }

    /// The LV2 URI. Saved LV2 sessions find the plugin by it, so once
    /// released it never changes. `None` uses [`PluginInfo::id`].
    fn lv2_uri(&self) -> Option<&'static str> {
        None
    }

    /// Whether the plugin's whole state lives in its parameters.
    ///
    /// Return `true` only when [`Plugin::save_state`] always returns `None`
    /// and [`Plugin::load_state`] is never needed: nothing outside the
    /// parameter values has to be saved or restored. A plugin that keeps the
    /// default `save_state` need not override this: the SDK also treats a
    /// plugin as parameters-only when its `save_state` returns `None` on the
    /// fresh instance ([`crate::has_state_chunk`]).
    ///
    /// The format entries save and load state from a host thread while the
    /// audio thread may be running. A plugin with a chunk has its state
    /// methods called on the plugin object, so a block that starts during a
    /// save or load is passed through unprocessed (a dry block; its notes and
    /// MIDI are delivered at the start of the next block). A parameters-only
    /// plugin is never touched by a save or load: the SDK reads and writes
    /// the parameter values it already shares with the audio thread, so no
    /// block is skipped. The engine picks up loaded values on its next block.
    ///
    /// With `true`, a chunk found in a saved session is ignored; the
    /// parameter values are still restored. The answer must not change
    /// during the plugin's life: it is read once, when the instance is built.
    fn state_is_parameters_only(&self) -> bool {
        false
    }

    /// Serializes plugin state into an opaque byte buffer. The SDK saves the
    /// parameter values beside it, so the chunk need not hold them.
    ///
    /// A plugin that ever saves a chunk must return `Some` from a newly
    /// constructed instance, before `prepare`: the format entries call this
    /// once at creation, and a plugin that answers `None` then is treated as
    /// parameters-only for its whole life. Its `save_state` and `load_state`
    /// are not called again.
    fn save_state(&mut self) -> Option<Vec<u8>> {
        None
    }

    /// Deserializes and restores state from an opaque byte buffer.
    fn load_state(&mut self, _data: &[u8]) -> bool {
        false
    }

    /// The containers [`Self::load_foreign_state`] reads. The shells ask once, before any instance
    /// exists, and offer a state the shell did not write only for a kind listed here; a plugin that
    /// lists none costs a host nothing. The default lists none.
    fn foreign_state_kinds(&self) -> &'static [foreign_state::ForeignStateKind] {
        &[]
    }

    /// Restores a state the plugin this one replaces saved, in that plugin's own container
    /// (`kind` says which). The VST3, Audio Unit and AAX shells call it when the bytes a host
    /// hands them are not a state the shell wrote. Return true only when `data` was recognised,
    /// read whole and applied; return false, having changed nothing, for anything else. The
    /// parameter values the plugin holds afterwards are the ones the host sees. The default
    /// refuses every foreign state. See docs/PORTING.md, "Foreign state import".
    fn load_foreign_state(&mut self, _kind: foreign_state::ForeignStateKind, _data: &[u8]) -> bool {
        false
    }
}

/// Set every momentary parameter back to its default. An offline render calls
/// this so listen, delta, and solo buttons do not stay down.
pub fn release_momentary(plugin: &mut dyn Plugin) {
    let params = plugin.info().params;
    for (index, param) in params.iter().enumerate() {
        if param.flags.contains(ParamFlags::MOMENTARY) {
            let _ = plugin.set_param_index(index, param.default);
        }
    }
}
