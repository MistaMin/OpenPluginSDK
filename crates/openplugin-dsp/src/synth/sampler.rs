//! Key- and velocity-zoned sample playback on [`VoiceAllocator`].
//!
//! A [`SampleZone`] maps an inclusive key range and an inclusive velocity range
//! onto a slice (`start..end`) of a decoded [`Samples`] buffer, with a root key,
//! fine tune in cents, linear gain and an optional forward loop `ls..le`. The
//! sound data lives in an `Arc<Samples>` shared by every zone and voice that
//! uses it: no buffer is copied per zone or per voice. Buffers come from
//! [`crate::samples::decode`] (WAV, AIFF) or are built in code; this module does
//! no file access.
//!
//! A [`ZoneMap`] checks and indexes zones off the audio thread
//! ([`ZoneMap::new`]). It is handed to a running [`Sampler`] through
//! `openplugin_core::worker`'s `Loader`/`Slot` pair: the audio thread calls
//! `Slot::poll_held` at the top of each block, which never allocates, locks or
//! frees; replaced maps and their `Arc` buffers are dropped on the worker thread. See
//! [`Sampler::with_loader`] and [`Sampler::process`]. `Arc<Samples>` values can
//! also be shared across plugin instances with `openplugin_core::SharedCache`
//! (`SharedCache<Samples>::get_or_build` returns `Arc<Samples>` directly).
//!
//! # Rules a running voice follows
//!
//! * **Zones and notes:** `VoiceAllocator` decides which voice slot starts,
//!   retriggers or is stolen; its rules are unchanged. A note-on is matched
//!   against the live map first: a note or velocity outside every zone calls
//!   `VoiceAllocator` not at all, so it is silent and takes no voice.
//! * **Overlapping zones:** when several zones match one note, all of them
//!   sound together on the note's voices — one note from `VoiceAllocator`
//!   plays up to [`MAX_ZONES_PER_NOTE`] matching zones (in map order; further
//!   matches are ignored) mixed inside that voice's envelope. The polyphony
//!   limit for new notes is the allocator's voice count (`N`, or its
//!   `set_max_voices` limit); each note can sound at most `MAX_ZONES_PER_NOTE`
//!   zones.
//! * **Pitch:** a zone's read step in source frames per host sample is
//!   `2^((note_pitch - root + bend + fine_tune_cents/100) / 12) * file_rate / host_rate`,
//!   where `note_pitch` is [`crate::voice_alloc::Voice::pitch`] (the key, glide and per-note
//!   `Expression::Tuning`), `bend` is the MIDI channel pitch bend (`0xE0`,
//!   `bend_unit` scaled by the pitch-bend range, 2 semitones by default; notes
//!   without a channel use channel 0's bend) and `file_rate` is
//!   `Samples::sample_rate`. The step is clamped to `1/64..=16` (`resample`'s
//!   `MIN_RATIO..=MAX_RATIO`).
//! * **Interpolation:** band-limited windowed-sinc weights from the SDK's
//!   [`SincKernel`] (default [`DEFAULT_QUALITY`]), with kernel taps wrapped
//!   periodically into the loop so a sub-region loop is periodic at every seam
//!   once inside the loop (a short one-time crossfade smooths entry into the
//!   loop from the intro). When `step == 1.0` and the read position is an exact
//!   integer, the file sample is read directly: at root key, zero fine tune,
//!   zero bend and `file_rate == host_rate`, playback is bit-identical to the
//!   file samples apart from envelope, velocity and gain and the short start
//!   (32-sample) and non-loop end (32-source-frame) de-click fades.
//! * **Amplitude:** the note's layers are multiplied by [`crate::adsr::Adsr`]
//!   (`set_adsr`) and the note's velocity (`0..1` from `velocity / 127`).
//!   Note-off runs the ADSR release; a loop keeps looping throughout release.
//!   A voice is freed when its release ends (envelope idle) or when every layer
//!   has reached the end of its non-looped sample — in both cases only once its
//!   retiring tails have finished their fades. Stolen or retriggered voices keep
//!   their outgoing layers sounding through a short linear tail fade (64 samples,
//!   `TAIL_FADE_SAMPLES`) while the new note attacks, so steals do not click.
//!   Loops run until release ends.
//! * **Map swaps (finish-on-old-map rule):** a layer or tail that is already
//!   sounding when a new map arrives finishes on the map it started with. It
//!   keeps reading that old map's zones at its original `zone_index` and keeps
//!   its pitch and ratio rules until it ends or its envelope/tail finishes, so a
//!   held note never changes to a sound of the new map and does not click.
//!   Notes started after the swap match and play the new map immediately. Each
//!   playback head carries an index to its map (live map, or a `Slot` hold slot
//!   from `openplugin_core::worker`); replaced maps are kept
//!   in `Slot`'s preallocated hold slots (`Slot::poll_held`) while any head slot
//!   still references them and are handed back through the worker's return
//!   queue once unreferenced, so old maps and their `Arc<Samples>` buffers are
//!   freed only on the worker thread. Holding is bounded by `HELD_SLOTS`: if all
//!   hold slots are full, taking another map waits in the bounded queue for a
//!   later `process` call instead of allocating, locking or freeing.
//!
//! # Measured pitch-up aliasing and CPU load
//!
//! Measured on a Mac Studio (Apple M1 Max) at 48 kHz, source and host both 48 kHz
//! unless stated. Pitch-up tones are octave up (`note = root + 12`); folded
//! tones are out-of-band source sines that would fold below host Nyquist
//! without anti-alias filtering.
//!
//! Default kernel [`Quality::Medium`] (32 taps at ratios `<= 1`, 80 dB stopband
//! design, passband edge 16.47 kHz at 48 kHz) versus other `SincKernel` presets:
//!
//! - Source 9 kHz octave up -> 18 kHz: fundamental -0.37 dBFS, worst spurious
//!   peak -153.5 dB relative to fundamental (loop render THD+N -150.5 dB).
//! - Source 10 kHz octave up -> 20 kHz: fundamental -4.90 dBFS (in Medium's
//!   transition band above 16.47 kHz), worst spurious peak -143.7 dB. With
//!   [`Quality::High`] (64 taps, 100 dB) 20 kHz fundamental is -0.11 dBFS and
//!   14/15 kHz folded aliases are -107.3 / -109.7 dBFS instead of -94.5 / -82.3 dBFS.
//! - Source 14 kHz octave up (wanted 28 kHz, folds to 20 kHz): alias peak at
//!   20 kHz -94.51 dBFS (`Low` -79.11, `High` -107.29, `Best` -130.65).
//! - Source 15 kHz octave up (wanted 30 kHz, folds to 18 kHz): alias peak at
//!   18 kHz -82.28 dBFS (`Low` -64.64, `High` -109.69).
//!   `Low` also droops -4.50 dB at 18 kHz and -11.47 dB at 20 kHz; `Medium` is
//!   the default balance. `High` is available via [`Sampler::with_quality`].
//!
//! CPU load of 32 stereo voices at 48 kHz in release, blocks of 64: share of one
//! core from per-thread CPU time over audio duration, smallest of 8 runs after
//! warm-up blocks (`tests/sampler_bench.rs`, `cpu_load_32_stereo_voices`). Looping
//! stereo zone, sustain 1.0, pitch bend off; `thread_cpu_time` == wall minimum:
//!
//! - Default `Medium`: 4.01 % with all 32 voices at root key (ratio 1.0 exact
//!   unity reads), 12.05 % for fixed taps at ratios `<= 1` (root 90, notes 36..67),
//!   and 15.78 % for root 60 notes 48..79 (ratios ~0.5..3.0, stretched sinc).
//!   32 notes x 2 overlapping stereo zones on the wide spread costs 29.77 %.
//! - Comparison at fixed taps / wide spread: `Low` 8.60 % / 10.65 %, `High`
//!   21.18 % / 28.42 %, `Best` 35.98 % / 51.21 %.
//!
//! Limits by design: mono (1 channel) and stereo (2 channel) files; no SFZ, disk
//! streaming, round robin, zone filter or zone editor. Overlapping zones are
//! capped at [`MAX_ZONES_PER_NOTE`] layers per note voice.

use std::sync::Arc;
use std::time::Duration;

use openplugin_core::mpe::bend_unit;
use openplugin_core::worker::{loader, Loader, Slot, HELD_SLOTS};
use openplugin_core::{Expression, NoteRef};

use crate::adsr::Adsr;
use crate::resample::{Quality, SincKernel, MAX_RATIO, MIN_RATIO};
use crate::samples::Samples;
use crate::voice_alloc::{VoiceAllocator, VoiceMode, VoicePhase};

/// Most overlapping zones one note plays at once (in map order). Polyphony in
/// notes is the `VoiceAllocator` voice count `N`.
pub const MAX_ZONES_PER_NOTE: usize = 4;

/// Events queued for sample-offset application inside one `process` call.
/// When full, `push` applies the oldest queued event at once and queues the new
/// one, so older events are never overtaken and none are dropped.
pub const MAX_EVENTS: usize = 256;

/// Fading tail slots per voice for layers displaced by a steal or retrigger.
pub const TAIL_SLOTS: usize = 8;

/// Kernel preset used by [`Sampler::new`] and [`Sampler::with_loader`].
pub const DEFAULT_QUALITY: Quality = Quality::Medium;

const FADE_IN_SAMPLES: f32 = 32.0;
const TAIL_FADE_SAMPLES: f32 = 64.0;
const END_FADE_FRAMES: f64 = 32.0;
const LOOP_BLEND_SAMPLES: f32 = 64.0;
const MIN_RELEASE_S: f32 = 0.001;
/// `SampleVoice::map_ref` value (and index in the per-block map table) for the
/// live map (`Slot::get()`); hold slot `h` uses `map_ref == h + 1`.
const LIVE_MAP: usize = 0;
/// Power-of-two length of the per-block map table so a masked `map_ref` never
/// needs a bounds check on the audio thread.
const MAP_TABLE_LEN: usize = 32;
const _: () = assert!(HELD_SLOTS < MAP_TABLE_LEN);

/// Why a zone could not go into a [`ZoneMap`]. Checked off the audio thread by
/// [`SampleZone::validate`] and [`ZoneMap::new`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ZoneError {
    /// The sample has no frames or no channel buffers.
    NoSamples,
    /// More than 2 channels, or channels of different lengths.
    ChannelCount,
    /// The sample's rate is zero, negative, NaN or infinite.
    SampleRate,
    /// Key range is empty (`low > high`) or reaches past key 127.
    KeyRange,
    /// Velocity range is empty (`low > high`) or reaches past 127.
    VelocityRange,
    /// Root key is past 127.
    RootKey,
    /// Fine tune in cents is NaN or infinite.
    FineTune,
    /// Gain is NaN or infinite.
    Gain,
    /// Play range `start..end` is empty (`start >= end`) or `end` is past the sample's frames.
    SampleRange,
    /// Loop range is empty (`ls >= le`) or outside `start..end` (and so outside the sample).
    LoopRange,
    /// The map handover queue was full, so no map was submitted (current map unchanged).
    QueueFull,
}

impl std::fmt::Display for ZoneError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NoSamples => "sample has no samples",
            Self::ChannelCount => "sample must have 1 or 2 channels of equal length",
            Self::SampleRate => "sample rate must be finite and positive",
            Self::KeyRange => "key range must be non-empty within 0..=127",
            Self::VelocityRange => "velocity range must be non-empty within 0..=127",
            Self::RootKey => "root key must be in 0..=127",
            Self::FineTune => "fine tune must be finite",
            Self::Gain => "gain must be finite",
            Self::SampleRange => "sample start..end must be non-empty and inside the sample",
            Self::LoopRange => "loop range must be non-empty and inside start..end",
            Self::QueueFull => "map handover queue is full",
        })
    }
}

impl std::error::Error for ZoneError {}

/// One zone of a [`ZoneMap`]: key range, velocity range, root key, fine tune,
/// gain, sample `start..end` and an optional forward loop, pointing at shared
/// sound data. Ranges are inclusive for `keys` and `velocities`; `start`, `end`
/// and `loop_points` are sample frames with exclusive ends.
///
/// Fields are public so zones can be written down as data; [`ZoneMap::new`]
/// validates them all. Build with [`SampleZone::new`] and the `with_*` methods
/// or a struct literal.
#[derive(Clone, Debug)]
pub struct SampleZone {
    /// Lowest and highest MIDI key played, both in `0..=127`, `low <= high`.
    pub keys: (u8, u8),
    /// Lowest and highest velocity played, in `0..=127`, `low <= high`
    /// (MIDI note-on velocity 0 is a note-off and never triggers a zone).
    pub velocities: (u8, u8),
    /// Key at which the sample plays at its own rate (when `fine_tune_cents == 0`),
    /// in `0..=127`.
    pub root: u8,
    /// Fine tune in cents: `+100.0` shifts the zone up one semitone, `-100.0` down.
    pub fine_tune_cents: f32,
    /// Linear gain applied to this zone's samples (finite; negative flips polarity).
    pub gain: f32,
    /// First source frame played, inclusive.
    pub start: usize,
    /// Source frame where non-looped playback ends, exclusive (`start < end <= frames`).
    pub end: usize,
    /// Forward loop `loop_start..loop_end` (exclusive end) inside `start..end`,
    /// or `None` for one-shot playback.
    pub loop_points: Option<(usize, usize)>,
    /// Decoded sound data, shared by reference count and never copied per voice.
    pub sample: Arc<Samples>,
}

impl SampleZone {
    /// A zone covering all of `sample` (frame count 0 if the buffer is empty)
    /// for `keys` and `velocities`, root key `root`, gain 1, no fine tune and
    /// no loop. Check or use with [`ZoneMap::new`], which reports bad fields.
    pub fn new(sample: Arc<Samples>, keys: (u8, u8), velocities: (u8, u8), root: u8) -> Self {
        let frames = sample.channels.first().map_or(0, Vec::len);
        Self { keys, velocities, root, fine_tune_cents: 0.0, gain: 1.0, start: 0, end: frames, loop_points: None, sample }
    }

    /// Fine tune in cents (`with_fine_tune_cents`).
    #[must_use]
    pub fn with_fine_tune_cents(mut self, cents: f32) -> Self {
        self.fine_tune_cents = cents;
        self
    }

    /// Linear gain (`with_gain`).
    #[must_use]
    pub fn with_gain(mut self, gain: f32) -> Self {
        self.gain = gain;
        self
    }

    /// Sample `start..end` range (`with_range`).
    #[must_use]
    pub fn with_range(mut self, start: usize, end: usize) -> Self {
        self.start = start;
        self.end = end;
        self
    }

    /// Forward loop `loop_start..loop_end` (`with_loop`), inside `start..end`.
    #[must_use]
    pub fn with_loop(mut self, loop_start: usize, loop_end: usize) -> Self {
        self.loop_points = Some((loop_start, loop_end));
        self
    }

    /// Optional forward loop range (`with_loop_points`); `None` plays once.
    #[must_use]
    pub fn with_loop_points(mut self, loop_points: Option<(usize, usize)>) -> Self {
        self.loop_points = loop_points;
        self
    }

    /// Number of frames in `start..end` (0 if `end < start`).
    pub fn frames(&self) -> usize {
        self.end.saturating_sub(self.start)
    }

    /// Whether `(note, velocity)` falls in this zone's key and velocity ranges.
    /// Velocity 0 is false.
    pub fn matches(&self, note: u8, velocity: u8) -> bool {
        velocity > 0 && note <= 127 && note >= self.keys.0 && note <= self.keys.1 && velocity >= self.velocities.0 && velocity <= self.velocities.1
    }

    /// Checks every field against the sound data. Runs off the audio thread.
    pub fn validate(&self) -> Result<(), ZoneError> {
        if self.keys.0 > self.keys.1 || self.keys.1 > 127 {
            return Err(ZoneError::KeyRange);
        }
        if self.velocities.0 > self.velocities.1 || self.velocities.1 > 127 {
            return Err(ZoneError::VelocityRange);
        }
        if self.root > 127 {
            return Err(ZoneError::RootKey);
        }
        if !self.fine_tune_cents.is_finite() {
            return Err(ZoneError::FineTune);
        }
        if !self.gain.is_finite() {
            return Err(ZoneError::Gain);
        }
        let rate = self.sample.sample_rate;
        if !rate.is_finite() || rate <= 0.0 {
            return Err(ZoneError::SampleRate);
        }
        let channels = &self.sample.channels;
        if channels.is_empty() || channels[0].is_empty() {
            return Err(ZoneError::NoSamples);
        }
        if channels.len() > 2 || channels.iter().any(|c| c.len() != channels[0].len()) {
            return Err(ZoneError::ChannelCount);
        }
        let frames = channels[0].len();
        if self.start >= self.end || self.end > frames {
            return Err(ZoneError::SampleRange);
        }
        if let Some((ls, le)) = self.loop_points {
            if ls < self.start || ls >= le || le > self.end {
                return Err(ZoneError::LoopRange);
            }
        }
        Ok(())
    }
}

/// A checked, key-indexed set of zones. Build with [`ZoneMap::new`] off the
/// audio thread (it allocates) and hand to [`Sampler`] through `worker::loader`
/// (`Slot<ZoneMap>`). A [`ZoneMap`] is `Send`; dropping it or its `Arc` sample
/// buffers on the audio thread never happens inside `Sampler`.
#[derive(Clone, Debug)]
pub struct ZoneMap {
    zones: Vec<SampleZone>,
    key_zones: Vec<u32>,
    key_span: [(u32, u32); 128],
}

impl Default for ZoneMap {
    fn default() -> Self {
        Self { zones: Vec::new(), key_zones: Vec::new(), key_span: [(0, 0); 128] }
    }
}

impl ZoneMap {
    /// Validates every zone and builds a per-key index. Returns the first
    /// zone's error without keeping anything. An empty `zones` vector gives a
    /// valid silent map ([`ZoneMap::empty`]). Off the audio thread: allocates.
    pub fn new(zones: Vec<SampleZone>) -> Result<Self, ZoneError> {
        for z in &zones {
            z.validate()?;
        }
        let mut key_zones: Vec<u32> = Vec::new();
        let mut key_span = [(0u32, 0u32); 128];
        for (key, span) in key_span.iter_mut().enumerate() {
            let start = key_zones.len();
            for (index, z) in zones.iter().enumerate() {
                if key >= usize::from(z.keys.0) && key <= usize::from(z.keys.1) && index <= u32::MAX as usize {
                    key_zones.push(index as u32);
                }
            }
            *span = (start as u32, key_zones.len() as u32);
        }
        Ok(Self { zones, key_zones, key_span })
    }

    /// An empty map: matches no note, plays silence.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Zones in map order.
    pub fn zones(&self) -> &[SampleZone] {
        &self.zones
    }

    /// Number of zones.
    pub fn len(&self) -> usize {
        self.zones.len()
    }

    /// Whether the map holds no zones.
    pub fn is_empty(&self) -> bool {
        self.zones.is_empty()
    }

    /// Writes the zone indices that match `(note, velocity)` into `out`, in
    /// map order, up to `out.len()`, and returns how many were written.
    /// Velocity 0, key > 127 or an empty `out` returns 0. Allocates nothing.
    pub fn matching(&self, note: u8, velocity: u8, out: &mut [usize]) -> usize {
        if velocity == 0 || out.is_empty() || note > 127 {
            return 0;
        }
        let (s, e) = self.key_span[usize::from(note)];
        let mut count = 0;
        for &zi in &self.key_zones[s as usize..e as usize] {
            let index = zi as usize;
            let Some(z) = self.zones.get(index) else { continue };
            if z.matches(note, velocity) {
                if count == out.len() {
                    break;
                }
                out[count] = index;
                count += 1;
            }
        }
        count
    }
}

/// A single-zone sample playback head: reads one `start..end` span of a zone,
/// optionally looping `ls..le` forward, at a pitch ratio with band-limited
/// [`SincKernel`] interpolation and click-free de-click fades. Holds no `Arc`
/// and no reference, so it never frees memory when dropped. [`Sampler`] uses
/// one `SampleVoice` per matching zone inside each allocator voice; it can
/// also be driven directly for non-ADSR playback.
#[derive(Clone, Copy, Debug)]
pub struct SampleVoice {
    zone_index: usize,
    map_ref: usize,
    pos: f64,
    ratio: f64,
    level: f32,
    amp: f32,
    amp_step: f32,
    active: bool,
    tail: bool,
    loop_blend: f32,
    last_semis: f64,
    last_rate_ratio: f64,
}

impl Default for SampleVoice {
    fn default() -> Self {
        Self::new()
    }
}

impl SampleVoice {
    /// A stopped head.
    pub const fn new() -> Self {
        Self {
            zone_index: 0,
            map_ref: LIVE_MAP,
            pos: 0.0,
            ratio: 1.0,
            level: 1.0,
            amp: 0.0,
            amp_step: 0.0,
            active: false,
            tail: false,
            loop_blend: 0.0,
            last_semis: f64::NAN,
            last_rate_ratio: f64::NAN,
        }
    }

    /// Starts the zone at `zone_index` from `zone.start` at read step `ratio`
    /// (source frames per output sample). Starts with a 32-sample de-click
    /// fade-in from silence.
    pub fn start(&mut self, zone_index: usize, zone: &SampleZone, ratio: f64) {
        self.zone_index = zone_index;
        self.pos = zone.start as f64;
        self.level = if zone.gain.is_finite() { zone.gain } else { 0.0 };
        self.ratio = 1.0;
        self.set_ratio(ratio);
        self.amp = 0.0;
        self.amp_step = 1.0 / FADE_IN_SAMPLES;
        self.active = true;
        self.tail = false;
        self.loop_blend = 0.0;
        self.last_semis = f64::NAN;
        self.last_rate_ratio = f64::NAN;
    }

    /// Converts this sounding head into a retiring tail: its level keeps the
    /// head's gain times `extra_level` and its fade ramps linearly from its
    /// current fade value to 0 over `fade_samples` samples. Position and ratio
    /// continue unchanged, so the outgoing waveform is continuous. Call only
    /// on a head that was active and had `amp > 0` to avoid re-placing a tail.
    pub fn to_tail(&mut self, extra_level: f32, fade_samples: f32) {
        self.level *= if extra_level.is_finite() { extra_level } else { 0.0 };
        if !self.level.is_finite() {
            self.level = 0.0;
        }
        self.tail = true;
        self.amp_step = -self.amp / fade_samples.max(1.0);
        if !self.active || self.amp <= 0.0 || self.level == 0.0 {
            self.active = false;
            self.amp = 0.0;
        }
    }

    /// Stops the head at once (`is_active` becomes false).
    pub fn stop(&mut self) {
        self.active = false;
        self.amp = 0.0;
        self.amp_step = 0.0;
    }

    /// Sets the read step in source frames per output sample, clamped to
    /// `1/64..=16`. A non-finite or non-positive value is ignored.
    pub fn set_ratio(&mut self, ratio: f64) {
        if ratio.is_finite() && ratio > 0.0 {
            self.ratio = ratio.clamp(MIN_RATIO, MAX_RATIO);
        }
    }

    /// Sets pitch from a semitone offset relative to the zone's root and the
    /// file-to-host rate ratio (`file_rate / host_rate`): the step is
    /// `2^(semitones/12) * rate_ratio`. Recomputes `exp2` only when pitch or
    /// rate changed since the last call. Non-finite values are ignored.
    pub fn set_pitch(&mut self, semitones: f64, rate_ratio: f64) {
        if !semitones.is_finite() || !rate_ratio.is_finite() || rate_ratio <= 0.0 {
            return;
        }
        if (semitones - self.last_semis).abs() < 1e-7 && self.last_rate_ratio == rate_ratio {
            return;
        }
        self.last_semis = semitones;
        self.last_rate_ratio = rate_ratio;
        let ratio = (semitones / 12.0).exp2() * rate_ratio;
        self.set_ratio(ratio);
    }

    /// Whether the head is still producing samples.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Whether this head is a retiring tail (its caller should not apply the
    /// current note's envelope or velocity to it again).
    pub fn is_tail(&self) -> bool {
        self.tail
    }

    /// Current read position in source frames.
    pub fn position(&self) -> f64 {
        self.pos
    }

    /// Zone index this head reads.
    pub fn zone_index(&self) -> usize {
        self.zone_index
    }

    /// Current head fade multiplier (for choosing a quiet tail to reuse).
    pub fn current_gain(&self) -> f32 {
        (self.level * self.amp).abs()
    }

    /// Next stereo `(left, right)` sample: zone samples times zone gain times
    /// the head's de-click fade, without envelope or velocity. Returns `(0, 0)`
    /// once inactive. Mono zones produce identical left and right. `kernel`
    /// and `zone` are read only; nothing is allocated or freed.
    pub fn next(&mut self, kernel: &SincKernel, zone: &SampleZone) -> (f32, f32) {
        if !self.active {
            return (0.0, 0.0);
        }
        let channels = &zone.sample.channels;
        let Some(ch0) = channels.first() else {
            self.stop();
            return (0.0, 0.0);
        };
        let frames = match channels.get(1) {
            Some(ch1) if channels.len() == 2 => ch0.len().min(ch1.len()),
            _ => ch0.len(),
        };
        if frames == 0 {
            self.stop();
            return (0.0, 0.0);
        }
        let start = zone.start.min(frames - 1);
        let end = zone.end.clamp(start + 1, frames);
        let loop_pts = zone.loop_points.filter(|&(ls, le)| ls >= start && ls < le && le <= end && le <= frames);
        let mut pos = self.pos;
        if !pos.is_finite() || pos < start as f64 {
            pos = start as f64;
        }
        let ratio = self.ratio.clamp(MIN_RATIO, MAX_RATIO);
        if pos >= end as f64 {
            if let Some((ls, le)) = loop_pts {
                pos = wrap_loop_pos(pos, ls, le);
            } else {
                self.stop();
                return (0.0, 0.0);
            }
        }

        let ch1: Option<&[f32]> = if channels.len() == 2 { channels.get(1).map(|v| v.as_slice()) } else { None };
        let amp = self.level * self.amp;
        let (l, r) = match loop_pts {
            Some((ls, le)) => {
                let in_loop = pos >= ls as f64;
                let blend = if in_loop { self.loop_blend } else { 0.0 };
                let pair = if blend >= 1.0 {
                    interp_loop(kernel, ch0, ch1, pos, ratio, ls, le)
                } else if blend > 0.0 {
                    let plain = interp_plain(kernel, ch0, ch1, pos, ratio);
                    let wrapped = interp_loop(kernel, ch0, ch1, pos, ratio, ls, le);
                    let b = f64::from(blend);
                    (plain.0 + b * (wrapped.0 - plain.0), plain.1 + b * (wrapped.1 - plain.1))
                } else {
                    interp_plain(kernel, ch0, ch1, pos, ratio)
                };
                if in_loop {
                    self.loop_blend = (self.loop_blend + 1.0 / LOOP_BLEND_SAMPLES).min(1.0);
                }
                pair
            }
            None => interp_plain(kernel, ch0, ch1, pos, ratio),
        };
        let end_gain = if loop_pts.is_none() { ((end as f64 - pos) / END_FADE_FRAMES).clamp(0.0, 1.0) as f32 } else { 1.0 };
        let out_l = l as f32 * amp * end_gain;
        let out_r = r as f32 * amp * end_gain;

        let mut next_pos = pos + ratio;
        if let Some((ls, le)) = loop_pts {
            if next_pos >= le as f64 {
                let lsf = ls as f64;
                let over = next_pos - le as f64;
                next_pos = if over < (le - ls) as f64 { lsf + over } else { wrap_loop_pos(next_pos, ls, le) };
            }
            self.pos = next_pos;
        } else {
            self.pos = next_pos;
            if next_pos >= end as f64 || !next_pos.is_finite() {
                self.active = false;
            }
        }
        self.amp += self.amp_step;
        if self.amp_step < 0.0 {
            if self.amp <= 0.0 {
                self.amp = 0.0;
                self.active = false;
            }
        } else if self.amp > 1.0 {
            self.amp = 1.0;
        }
        let fl = if out_l.is_finite() && out_l.abs() >= 1e-30 { out_l } else { 0.0 };
        let fr = if out_r.is_finite() && out_r.abs() >= 1e-30 { out_r } else { 0.0 };
        (fl, fr)
    }
}

#[inline]
fn finite_sample(v: f32) -> f64 {
    if v.is_finite() { f64::from(v) } else { 0.0 }
}

fn interp_plain(kernel: &SincKernel, ch0: &[f32], ch1: Option<&[f32]>, pos: f64, ratio: f64) -> (f64, f64) {
    let Some(second) = ch1 else {
        let m = interp_one(kernel, ch0, pos, ratio);
        return (m, m);
    };
    let (l, r) = interp_stereo(kernel, ch0, second, pos, ratio, None);
    (l, r)
}

fn interp_loop(kernel: &SincKernel, ch0: &[f32], ch1: Option<&[f32]>, pos: f64, ratio: f64, ls: usize, le: usize) -> (f64, f64) {
    let Some(second) = ch1 else {
        let m = interp_one_loop(kernel, ch0, pos, ratio, ls, le);
        return (m, m);
    };
    interp_stereo(kernel, ch0, second, pos, ratio, Some((ls, le)))
}

fn interp_one(kernel: &SincKernel, ch: &[f32], pos: f64, ratio: f64) -> f64 {
    if ratio == 1.0 && pos.fract() == 0.0 {
        return pos_to_index(pos).and_then(|i| ch.get(i).copied()).map_or(0.0, finite_sample);
    }
    let scale = if ratio > 1.0 { 1.0 / ratio } else { 1.0 };
    let reach = kernel.half_width() as f64 / scale;
    let first = (pos - reach).ceil() as i64;
    let last = (pos + reach).floor() as i64;
    let i0 = first.max(0);
    let i1 = last.min(ch.len() as i64 - 1);
    if i1 < i0 {
        return 0.0;
    }
    let slice = &ch[i0 as usize..=i1 as usize];
    let (acc, wsum) = sum_kernel_mono(kernel, slice, i0 as f64 - pos, scale);
    if wsum.abs() > 1e-12 { acc / wsum } else { 0.0 }
}

fn interp_one_loop(kernel: &SincKernel, ch: &[f32], pos: f64, ratio: f64, ls: usize, le: usize) -> f64 {
    if ls >= le || le > ch.len() {
        return 0.0;
    }
    let li = ls as i64;
    let span = (le - ls) as i64;
    let span_usize = le - ls;
    let lsf = ls as f64;
    let p = if pos >= lsf && pos < lsf + span as f64 { pos } else { wrap_loop_pos(pos, ls, le) };
    if ratio == 1.0 && p.fract() == 0.0 {
        let n = if p >= lsf && (p as usize) < le {
            p as usize
        } else {
            (li + (p as i64 - li).rem_euclid(span)) as usize
        };
        return ch.get(n).copied().map_or(0.0, finite_sample);
    }
    let scale = if ratio > 1.0 { 1.0 / ratio } else { 1.0 };
    let reach = kernel.half_width() as f64 / scale;
    let first = (p - reach).ceil() as i64;
    let last = (p + reach).floor() as i64;
    let total = (last - first + 1).max(0) as usize;
    let lbuf = &ch[ls..le];
    let mut acc = 0.0f64;
    let mut wsum = 0.0f64;
    let mut off = ((first - li).rem_euclid(span)) as usize;
    let mut done = 0usize;
    while done < total {
        let chunk = (total - done).min(span_usize - off);
        let x0 = (first as f64 + done as f64) - p;
        let (a, w) = sum_kernel_mono(kernel, &lbuf[off..off + chunk], x0, scale);
        acc += a;
        wsum += w;
        done += chunk;
        off += chunk;
        if off == span_usize {
            off = 0;
        }
    }
    if wsum.abs() > 1e-12 { acc / wsum } else { 0.0 }
}

fn interp_stereo(kernel: &SincKernel, ch0: &[f32], ch1: &[f32], pos: f64, ratio: f64, looping: Option<(usize, usize)>) -> (f64, f64) {
    if let Some((ls, le)) = looping {
        if ls >= le || le > ch0.len() || le > ch1.len() {
            return (0.0, 0.0);
        }
        let li = ls as i64;
        let span = (le - ls) as i64;
        let span_usize = le - ls;
        let lsf = ls as f64;
        let p = if pos >= lsf && pos < lsf + span as f64 { pos } else { wrap_loop_pos(pos, ls, le) };
        if ratio == 1.0 && p.fract() == 0.0 {
            let n = if p >= lsf && (p as usize) < le {
                p as usize
            } else {
                (li + (p as i64 - li).rem_euclid(span)) as usize
            };
            return (ch0.get(n).copied().map_or(0.0, finite_sample), ch1.get(n).copied().map_or(0.0, finite_sample));
        }
        let scale = if ratio > 1.0 { 1.0 / ratio } else { 1.0 };
        let reach = kernel.half_width() as f64 / scale;
        let first = (p - reach).ceil() as i64;
        let last = (p + reach).floor() as i64;
        let total = (last - first + 1).max(0) as usize;
        let lbuf0 = &ch0[ls..le];
        let lbuf1 = &ch1[ls..le];
        let mut acc0 = 0.0f64;
        let mut acc1 = 0.0f64;
        let mut wsum = 0.0f64;
        let mut off = ((first - li).rem_euclid(span)) as usize;
        let mut done = 0usize;
        while done < total {
            let chunk = (total - done).min(span_usize - off);
            let x0 = (first as f64 + done as f64) - p;
            let (a0, a1, w) = sum_kernel_stereo(kernel, &lbuf0[off..off + chunk], &lbuf1[off..off + chunk], x0, scale);
            acc0 += a0;
            acc1 += a1;
            wsum += w;
            done += chunk;
            off += chunk;
            if off == span_usize {
                off = 0;
            }
        }
        return if wsum.abs() > 1e-12 { (acc0 / wsum, acc1 / wsum) } else { (0.0, 0.0) };
    }

    if ratio == 1.0 && pos.fract() == 0.0 {
        let idx = pos_to_index(pos);
        return (idx.and_then(|i| ch0.get(i).copied()).map_or(0.0, finite_sample), idx.and_then(|i| ch1.get(i).copied()).map_or(0.0, finite_sample));
    }
    let scale = if ratio > 1.0 { 1.0 / ratio } else { 1.0 };
    let reach = kernel.half_width() as f64 / scale;
    let first = (pos - reach).ceil() as i64;
    let last = (pos + reach).floor() as i64;
    let len = ch0.len().min(ch1.len()) as i64;
    let i0 = first.max(0);
    let i1 = last.min(len - 1);
    if i1 < i0 {
        return (0.0, 0.0);
    }
    let s0 = &ch0[i0 as usize..=i1 as usize];
    let s1 = &ch1[i0 as usize..=i1 as usize];
    let (acc0, acc1, wsum) = sum_kernel_stereo(kernel, s0, s1, i0 as f64 - pos, scale);
    if wsum.abs() > 1e-12 { (acc0 / wsum, acc1 / wsum) } else { (0.0, 0.0) }
}

#[inline]
fn wrap_loop_pos(pos: f64, ls: usize, le: usize) -> f64 {
    let lsf = ls as f64;
    let lef = le as f64;
    if pos < lsf || pos >= lef {
        let span = lef - lsf;
        if span > 0.0 && pos.is_finite() {
            let k = ((pos - lsf) / span).floor();
            let p = pos - k * span;
            return if p >= lsf && p < lef { p } else { lsf };
        }
        return lsf;
    }
    pos
}

fn sum_kernel_mono(kernel: &SincKernel, slice: &[f32], x_start: f64, scale: f64) -> (f64, f64) {
    let (table, phases) = kernel.table_and_phases();
    let step = scale * phases;
    let mut a = [0.0f32; 4];
    let mut w = [0.0f32; 4];
    let mut x = x_start;
    let mut chunks = slice.chunks_exact(4);
    for c in &mut chunks {
        let [c0, c1, c2, c3] = [c[0], c[1], c[2], c[3]];
        let w0 = weight_at(table, x.abs() * step);
        let w1 = weight_at(table, (x + 1.0).abs() * step);
        let w2 = weight_at(table, (x + 2.0).abs() * step);
        let w3 = weight_at(table, (x + 3.0).abs() * step);
        a[0] += c0 * w0;
        a[1] += c1 * w1;
        a[2] += c2 * w2;
        a[3] += c3 * w3;
        w[0] += w0;
        w[1] += w1;
        w[2] += w2;
        w[3] += w3;
        x += 4.0;
    }
    let mut acc = (a[0] + a[1]) + (a[2] + a[3]);
    let mut wsum = (w[0] + w[1]) + (w[2] + w[3]);
    for &v in chunks.remainder() {
        let wt = weight_at(table, x.abs() * step);
        acc += v * wt;
        wsum += wt;
        x += 1.0;
    }
    (f64::from(acc), f64::from(wsum))
}

fn sum_kernel_stereo(kernel: &SincKernel, s0: &[f32], s1: &[f32], x_start: f64, scale: f64) -> (f64, f64, f64) {
    let (table, phases) = kernel.table_and_phases();
    let step = scale * phases;
    let mut l = [0.0f32; 4];
    let mut r = [0.0f32; 4];
    let mut w = [0.0f32; 4];
    let mut x = x_start;
    let mut c0_iter = s0.chunks_exact(4);
    let mut c1_iter = s1.chunks_exact(4);
    for (p, q) in (&mut c0_iter).zip(&mut c1_iter) {
        let w0 = weight_at(table, x.abs() * step);
        let w1 = weight_at(table, (x + 1.0).abs() * step);
        let w2 = weight_at(table, (x + 2.0).abs() * step);
        let w3 = weight_at(table, (x + 3.0).abs() * step);
        l[0] += p[0] * w0;
        l[1] += p[1] * w1;
        l[2] += p[2] * w2;
        l[3] += p[3] * w3;
        r[0] += q[0] * w0;
        r[1] += q[1] * w1;
        r[2] += q[2] * w2;
        r[3] += q[3] * w3;
        w[0] += w0;
        w[1] += w1;
        w[2] += w2;
        w[3] += w3;
        x += 4.0;
    }
    let mut acc0 = (l[0] + l[1]) + (l[2] + l[3]);
    let mut acc1 = (r[0] + r[1]) + (r[2] + r[3]);
    let mut wsum = (w[0] + w[1]) + (w[2] + w[3]);
    for (&a, &b) in c0_iter.remainder().iter().zip(c1_iter.remainder().iter()) {
        let wt = weight_at(table, x.abs() * step);
        acc0 += a * wt;
        acc1 += b * wt;
        wsum += wt;
        x += 1.0;
    }
    (f64::from(acc0), f64::from(acc1), f64::from(wsum))
}

#[inline]
fn weight_at(table: &[f32], u: f64) -> f32 {
    if u.is_nan() {
        return 0.0;
    }
    let i = u as usize;
    let Some(pair) = table.get(i..i + 2) else { return 0.0 };
    pair[0] + (u - i as f64) as f32 * (pair[1] - pair[0])
}

#[inline]
fn pos_to_index(pos: f64) -> Option<usize> {
    if pos >= 0.0 && pos <= usize::MAX as f64 { Some(pos as usize) } else { None }
}

/// Per-note state carried by `VoiceAllocator` inside [`Sampler`]. Fields are
/// managed by `Sampler`; callers normally never touch it.
#[derive(Clone, Debug)]
pub struct SamplerVoiceState {
    layers: [SampleVoice; MAX_ZONES_PER_NOTE],
    tails: [SampleVoice; TAIL_SLOTS],
    layer_count: usize,
    env: Adsr,
    velocity: f32,
}

impl Default for SamplerVoiceState {
    fn default() -> Self {
        Self {
            layers: [SampleVoice::new(); MAX_ZONES_PER_NOTE],
            tails: [SampleVoice::new(); TAIL_SLOTS],
            layer_count: 0,
            env: Adsr::new(48_000.0),
            velocity: 0.0,
        }
    }
}

/// Changes a head slot's map reference while keeping `refs` (the per-hold-slot
/// count of head slots pointing at each held map) exact. Pure integer updates.
#[inline]
fn assign_map_ref(refs: &mut [usize], head: &mut SampleVoice, new_ref: usize) {
    let old = head.map_ref;
    if old == new_ref {
        return;
    }
    if old != LIVE_MAP {
        if let Some(r) = refs.get_mut(old) {
            *r = r.saturating_sub(1);
        }
    }
    if new_ref != LIVE_MAP {
        if let Some(r) = refs.get_mut(new_ref) {
            *r += 1;
        }
    }
    head.map_ref = new_ref;
}

#[inline]
fn stop_head(refs: &mut [usize], head: &mut SampleVoice) {
    assign_map_ref(refs, head, LIVE_MAP);
    head.stop();
}

/// Replaces tail slot `dst` with `src`, moving `dst`'s old map reference count
/// to `src`'s map (one reference per tail slot, active or not).
#[inline]
fn put_tail(refs: &mut [usize], dst: &mut SampleVoice, src: SampleVoice) {
    assign_map_ref(refs, dst, src.map_ref);
    *dst = src;
}

impl SamplerVoiceState {
    fn reset(&mut self, refs: &mut [usize]) {
        for l in &mut self.layers {
            stop_head(refs, l);
        }
        for t in &mut self.tails {
            stop_head(refs, t);
        }
        self.layer_count = 0;
        self.velocity = 0.0;
        self.env.kill();
    }

    /// The note's ADSR envelope.
    pub fn envelope(&self) -> &Adsr {
        &self.env
    }
}

#[derive(Clone, Copy, Debug)]
enum EventKind {
    On(NoteRef, u8),
    Off(NoteRef),
    Expression(NoteRef, Expression, f32),
    Midi([u8; 3]),
    AllNotesOff,
}

impl EventKind {
    const EMPTY: Self = Self::AllNotesOff;
}

#[derive(Clone, Copy, Debug)]
struct QueuedEvent {
    offset: u32,
    kind: EventKind,
}

/// Inputs for `Sampler::start_voice_layers` (voice slot and matching zones).
#[derive(Clone, Copy)]
struct LayerStart {
    voice: usize,
    reference: NoteRef,
    note: u8,
    velocity: u8,
    retrigger: bool,
    zidx: [usize; MAX_ZONES_PER_NOTE],
    count: usize,
}

impl QueuedEvent {
    const EMPTY: Self = Self { offset: 0, kind: EventKind::EMPTY };
}

/// Key- and velocity-zoned sampler over `VoiceAllocator<SamplerVoiceState, N>`.
///
/// `Sampler` is `Send` and owns the audio-thread half of map handover
/// (`Slot<ZoneMap>`). Build `ZoneMap` values off the audio thread and submit
/// them through the matching `Loader<ZoneMap>`; `process` picks them up at
/// block starts without allocating, locking or freeing. Sounding layers and
/// tails finish on the map they started with (module docs, "Map swaps"); new
/// notes play the new map at once. All note, MIDI, expression and `process`
/// calls are allocation-free and lock-free.
///
/// # Example
///
/// ```
/// use std::sync::Arc;
/// use openplugin_dsp::sampler::{SampleZone, Sampler, ZoneMap};
/// use openplugin_dsp::samples::Samples;
///
/// let sample = Arc::new(Samples {
///     sample_rate: 48_000.0,
///     channels: vec![(0..4_800).map(|i| (i as f32 * 0.1).sin()).collect()],
/// });
/// let zone = SampleZone::new(sample, (36, 84), (1, 127), 60).with_loop(1000, 3000);
/// let map = ZoneMap::new(vec![zone]).unwrap();
/// let (mut sampler, mut maps): (Sampler<8>, _) = Sampler::with_loader(48_000.0, map, 4);
/// maps.submit(move || ZoneMap::empty()).unwrap(); // a later map swap
/// sampler.note_on(0, 60, 100);
/// let mut l = [0.0f32; 64];
/// let mut r = [0.0f32; 64];
/// sampler.process(&mut [&mut l, &mut r], 64);
/// assert!(l.iter().any(|s| *s != 0.0));
/// assert_eq!(l, r); // mono zone: both channels match
/// ```
pub struct Sampler<const N: usize> {
    voices: VoiceAllocator<SamplerVoiceState, N>,
    slot: Slot<ZoneMap>,
    kernel: SincKernel,
    sample_rate: f64,
    gain: f32,
    adsr: [f32; 4],
    bend_range: f32,
    bend: [f32; 16],
    offline: bool,
    queue: [QueuedEvent; MAX_EVENTS],
    queued: usize,
    /// Indexed by `SampleVoice::map_ref`: `held_refs[h + 1]` is the number of
    /// head slots (`layers` and `tails` across all voices) pointing at `Slot`
    /// hold slot `h` (`held_refs[0]` stays 0 for `LIVE_MAP`). Maintained through
    /// `assign_map_ref`; a hold slot with count 0 is returned to the worker.
    held_refs: [usize; HELD_SLOTS + 1],
}

impl<const N: usize> Sampler<N> {
    /// A sampler at `sample_rate` (Hz) starting with `slot`'s map and
    /// [`DEFAULT_QUALITY`] interpolation. Use with `worker::loader` or
    /// [`Sampler::with_loader`] to keep the `Loader` half on a non-audio thread.
    pub fn new(sample_rate: f32, slot: Slot<ZoneMap>) -> Self {
        Self::with_quality(sample_rate, slot, DEFAULT_QUALITY)
    }

    /// Like [`Sampler::new`] with an explicit [`SincKernel`] quality preset.
    pub fn with_quality(sample_rate: f32, slot: Slot<ZoneMap>, quality: Quality) -> Self {
        let rate = sane_rate(sample_rate);
        let mut s = Self {
            voices: VoiceAllocator::new(rate as f32),
            slot,
            kernel: SincKernel::new(quality),
            sample_rate: rate,
            gain: 1.0,
            adsr: [0.005, 0.05, 1.0, 0.2],
            bend_range: 2.0,
            bend: [0.0; 16],
            offline: false,
            queue: [QueuedEvent::EMPTY; MAX_EVENTS],
            queued: 0,
            held_refs: [0; HELD_SLOTS + 1],
        };
        s.voices.set_sample_rate(rate as f32);
        for v in s.voices.voices_mut() {
            v.state.env.set_sample_rate(rate as f32);
            v.state.env.set_adsr(s.adsr[0], s.adsr[1], s.adsr[2], s.adsr[3]);
        }
        s.poll_maps();
        s
    }

    /// Creates `worker::loader(initial, capacity)` (capacity at least 1) and
    /// returns the `Sampler` holding `Slot` plus the `Loader` to submit maps
    /// from any non-audio thread. Allocates and starts a worker thread; call
    /// off the audio thread.
    pub fn with_loader(sample_rate: f32, initial: ZoneMap, capacity: usize) -> (Self, Loader<ZoneMap>) {
        Self::with_quality_and_loader(sample_rate, initial, capacity, DEFAULT_QUALITY)
    }

    /// [`Sampler::with_loader`] with an explicit `Quality` preset.
    pub fn with_quality_and_loader(sample_rate: f32, initial: ZoneMap, capacity: usize, quality: Quality) -> (Self, Loader<ZoneMap>) {
        let (loader, slot) = loader(initial, capacity.max(1));
        (Self::with_quality(sample_rate, slot, quality), loader)
    }

    /// Replaces the interpolation kernel. Allocates nothing itself (takes a
    /// built `SincKernel`), so call it off the audio thread (`prepare` or main
    /// thread while stopped).
    pub fn set_kernel(&mut self, kernel: SincKernel) {
        self.kernel = kernel;
    }

    /// Updates host sample rate (Hz) for the envelope, allocator glide and
    /// pitch ratios. Non-finite or non-positive rates are ignored. Polls for
    /// pending maps once. Call from `prepare` (off the audio thread).
    pub fn prepare(&mut self, sample_rate: f32) {
        if sample_rate.is_finite() && sample_rate > 0.0 {
            self.sample_rate = f64::from(sample_rate);
            self.voices.set_sample_rate(sample_rate);
            for v in self.voices.voices_mut() {
                v.state.env.set_sample_rate(sample_rate);
            }
        }
        self.poll_maps();
    }

    /// Marks offline rendering. While offline, `process` waits (bounded, 500 ms)
    /// for submitted maps through `Slot::poll_held`; otherwise it only polls.
    pub fn set_offline(&mut self, offline: bool) {
        self.offline = offline;
    }

    /// Master linear gain on the summed output (default 1.0). NaN, infinite or
    /// negative values are ignored.
    pub fn set_gain(&mut self, linear: f32) {
        if linear.is_finite() && linear >= 0.0 {
            self.gain = linear;
        }
    }

    /// Master linear gain.
    pub fn gain(&self) -> f32 {
        self.gain
    }

    /// ADSR for every voice: attack, decay, release in seconds and sustain
    /// `0..=1`. Release is clamped to at least 1 ms so note-off never steps to
    /// zero. Non-finite values are ignored. Allocation-free.
    pub fn set_adsr(&mut self, attack: f32, decay: f32, sustain: f32, release: f32) {
        if !attack.is_finite() || !decay.is_finite() || !sustain.is_finite() || !release.is_finite() {
            return;
        }
        self.adsr = [attack.clamp(0.0, 30.0), decay.clamp(0.0, 30.0), sustain.clamp(0.0, 1.0), release.clamp(MIN_RELEASE_S, 30.0)];
        for v in self.voices.voices_mut() {
            v.state.env.set_adsr(self.adsr[0], self.adsr[1], self.adsr[2], self.adsr[3]);
        }
    }

    /// Current ADSR settings `(attack, decay, sustain, release)`.
    pub fn adsr(&self) -> [f32; 4] {
        self.adsr
    }

    /// Release stage length in seconds.
    pub fn release_seconds(&self) -> f32 {
        self.adsr[3]
    }

    /// MIDI pitch bend wheel range in semitones (default 2.0; 0..=48).
    pub fn set_pitch_bend_range(&mut self, semitones: f32) {
        if semitones.is_finite() {
            self.bend_range = semitones.clamp(0.0, 48.0);
        }
    }

    /// MIDI pitch bend range in semitones.
    pub fn pitch_bend_range(&self) -> f32 {
        self.bend_range
    }

    /// The allocator (policies, mode, voice count, levels, voice info).
    pub fn allocator(&self) -> &VoiceAllocator<SamplerVoiceState, N> {
        &self.voices
    }

    /// The allocator mutably. Use `Sampler`'s `note_on*`/`note_off*` methods
    /// for notes so zone matching and envelopes stay in step.
    pub fn allocator_mut(&mut self) -> &mut VoiceAllocator<SamplerVoiceState, N> {
        &mut self.voices
    }

    /// Number of voices not free.
    pub fn active_voices(&self) -> usize {
        self.voices.active()
    }

    /// The map currently live on the audio side.
    pub fn map(&self) -> &ZoneMap {
        self.slot.get()
    }

    /// Pops the oldest ended note's `NoteRef` (`CLAP_EVENT_NOTE_END` via
    /// `Plugin::pull_note_end`).
    pub fn pop_ended(&mut self) -> Option<NoteRef> {
        self.voices.pop_ended()
    }

    /// Queues a MIDI note-on at block sample `offset`. Velocity 0 behaves as a
    /// note-off. A note or velocity outside every zone in the live map at
    /// application time is silent and takes no voice.
    pub fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        self.note_on_ref(offset, NoteRef::key(note), velocity);
    }

    /// [`Self::note_on`] with note id, port and channel (`NoteRef`).
    pub fn note_on_ref(&mut self, offset: usize, note: NoteRef, velocity: u8) {
        self.push(offset, EventKind::On(note, velocity));
    }

    /// Queues a MIDI note-off (key only) at block sample `offset`.
    pub fn note_off(&mut self, offset: usize, note: u8) {
        self.push(offset, EventKind::Off(NoteRef::key(note)));
    }

    /// Queues a note-off by `NoteRef` (wildcards release every match) at block
    /// sample `offset`.
    pub fn note_off_ref(&mut self, offset: usize, note: NoteRef) {
        self.push(offset, EventKind::Off(note));
    }

    /// Queues a per-note expression at block sample `offset`. Routed through
    /// `VoiceAllocator::note_expression` (`Expression::Tuning` bends pitch).
    pub fn note_expression(&mut self, offset: usize, note: NoteRef, expression: Expression, value: f32) {
        self.push(offset, EventKind::Expression(note, expression, value));
    }

    /// Queues a raw MIDI message at block sample `offset`: note-on `0x90`,
    /// note-off `0x80` (and velocity-0 `0x90`), pitch bend `0xE0`, sustain CC 64
    /// and all-notes-off/all-sound-off CC 123/120.
    pub fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        self.push(offset, EventKind::Midi(msg));
    }

    /// Queues all-notes-off at offset 0 of the next block.
    pub fn all_notes_off(&mut self) {
        self.push(0, EventKind::AllNotesOff);
    }

    /// Sets sustain pedal (CC 64) immediately (off-queue control-rate call).
    /// Voices released by lifting it enter ADSR release.
    pub fn set_sustain_pedal(&mut self, down: bool) {
        Self::sustain_now(&mut self.voices, down);
    }

    /// Frees every voice, kills envelopes and clears queued events, pitch bend
    /// and the allocator's ended list. Parameters and current map are kept.
    /// Held old maps are handed back to the worker thread, never freed here.
    pub fn reset(&mut self) {
        self.voices.reset();
        for v in self.voices.voices_mut() {
            v.state.reset(&mut self.held_refs);
        }
        self.release_unused_maps();
        self.queued = 0;
        self.bend = [0.0; 16];
    }

    /// Renders `frames` samples of summed active voices into `io` (channel 0 =
    /// left, channel 1 = right, or the average into a single channel). Queued
    /// events apply at their exact sample offset inside `0..frames` (offsets at
    /// or past `frames` apply at block end). Subnormal and non-finite outputs
    /// are written as exact 0.0. Never allocates, locks or frees. Short slices,
    /// 0 channels or `frames == 0` do not panic; queued events stay pending if
    /// no sample is produced.
    pub fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        if self.offline {
            let start = std::time::Instant::now();
            let timeout = Duration::from_millis(500);
            loop {
                self.poll_maps();
                if self.slot.all_applied() || start.elapsed() >= timeout {
                    break;
                }
                std::thread::sleep(Duration::from_micros(200));
            }
        } else {
            self.poll_maps();
        }
        if frames == 0 {
            return;
        }
        let limit = if io.is_empty() { frames } else { io.iter().fold(frames, |m, c| m.min(c.len())) };
        if limit == 0 {
            return;
        }

        let Self { voices, slot, kernel, sample_rate, gain, adsr, bend_range, bend, queue, queued, held_refs, .. } = self;
        let sr = *sample_rate;
        let live_map: &ZoneMap = slot.get();
        let mut maps: [&ZoneMap; MAP_TABLE_LEN] = [live_map; MAP_TABLE_LEN];
        for i in 0..HELD_SLOTS {
            if let Some(m) = slot.held(i) {
                maps[i + 1] = m;
            }
        }
        let mut next_event = 0usize;

        for i in 0..limit {
            while next_event < *queued && (queue[next_event].offset as usize) <= i {
                let ev = queue[next_event].kind;
                next_event += 1;
                Self::apply_event((voices, held_refs), live_map, bend, adsr, *bend_range, sr, ev);
            }

            let mut mix_l = 0.0f32;
            let mut mix_r = 0.0f32;
            for vi in 0..N {
                let mut level = None;
                let mut done = false;
                if let Some(v) = voices.voice_mut(vi) {
                    if !v.is_free() {
                        let pitch = v.pitch();
                        let ch = v.note_ref().channel;
                        let note_amp;
                        {
                            let state = &mut v.state;
                            let env_level = state.env.next();
                            note_amp = env_level * state.velocity;
                            let b_semi = if ch >= 0 && (ch as usize) < 16 { bend[ch as usize] } else { bend[0] };
                            let mut main_l = 0.0f32;
                            let mut main_r = 0.0f32;
                            let mut any_main = false;

                            for k in 0..state.layer_count.min(MAX_ZONES_PER_NOTE) {
                                let head = &mut state.layers[k];
                                if !head.is_active() {
                                    continue;
                                }
                                let m = maps[head.map_ref & (MAP_TABLE_LEN - 1)];
                                let Some(zone) = m.zones().get(head.zone_index()) else {
                                    stop_head(held_refs, head);
                                    continue;
                                };
                                let semis = f64::from(pitch) - f64::from(zone.root) + f64::from(zone.fine_tune_cents) * 0.01 + f64::from(b_semi);
                                head.set_pitch(semis, zone.sample.sample_rate / sr);
                                let (l, r) = head.next(kernel, zone);
                                main_l += l;
                                main_r += r;
                                if head.is_active() {
                                    any_main = true;
                                }
                            }

                            let mut tail_l = 0.0f32;
                            let mut tail_r = 0.0f32;
                            let mut any_tail = false;
                            for tail in &mut state.tails {
                                if !tail.is_active() {
                                    continue;
                                }
                                let m = maps[tail.map_ref & (MAP_TABLE_LEN - 1)];
                                let Some(zone) = m.zones().get(tail.zone_index()) else {
                                    stop_head(held_refs, tail);
                                    continue;
                                };
                                let (l, r) = tail.next(kernel, zone);
                                tail_l += l;
                                tail_r += r;
                                if tail.is_active() {
                                    any_tail = true;
                                }
                            }

                            // Tails carry the old note's envelope and velocity in their level.
                            mix_l += main_l * note_amp + tail_l;
                            mix_r += main_r * note_amp + tail_r;
                            done = (!state.env.is_active() || !any_main) && !any_tail;
                            if done {
                                for layer in &mut state.layers {
                                    stop_head(held_refs, layer);
                                }
                                for tail in &mut state.tails {
                                    stop_head(held_refs, tail);
                                }
                                state.layer_count = 0;
                            }
                        }
                        v.advance(1);
                        level = Some(if note_amp.is_finite() { note_amp.abs() } else { 0.0 });
                    }
                }
                if let Some(l) = level {
                    voices.set_level(vi, l);
                }
                if done {
                    voices.free(vi);
                }
            }

            let l = flush_out(mix_l * *gain);
            let r = flush_out(mix_r * *gain);
            match io.len() {
                0 => {}
                1 => {
                    if let Some(dst) = io[0].get_mut(i) {
                        *dst = flush_out((l + r) * 0.5);
                    }
                }
                _ => {
                    if let Some(dst) = io[0].get_mut(i) {
                        *dst = l;
                    }
                    if let Some(dst) = io[1].get_mut(i) {
                        *dst = r;
                    }
                }
            }
        }

        // Events past the block end run at its end.
        {
            let map_end = slot.get();
            while next_event < *queued {
                let ev = queue[next_event].kind;
                next_event += 1;
                Self::apply_event((voices, held_refs), map_end, bend, adsr, *bend_range, sr, ev);
            }
        }
        *queued = 0;
        for i in 0..HELD_SLOTS {
            if held_refs[i + 1] == 0 {
                slot.release_held(i);
            }
        }
    }

    fn poll_maps(&mut self) {
        // Inactive head slots never read a map and must not pin an old map.
        // Sweep only while at least one head slot references a held map.
        if self.held_refs[1..].iter().any(|&r| r != 0) {
            for v in self.voices.voices_mut() {
                for head in v.state.layers.iter_mut().chain(v.state.tails.iter_mut()) {
                    if !head.is_active() {
                        assign_map_ref(&mut self.held_refs, head, LIVE_MAP);
                    }
                }
            }
        }
        self.release_unused_maps();
        for _ in 0..HELD_SLOTS {
            let Some(h) = self.slot.poll_held() else { break };
            // Sounding heads that pointed at the previous live map now read it
            // from hold slot `h` (`map_ref = h + 1`); heads already on older held
            // maps keep their own slot.
            for v in self.voices.voices_mut() {
                for head in v.state.layers.iter_mut().chain(v.state.tails.iter_mut()) {
                    if head.is_active() && head.map_ref == LIVE_MAP {
                        assign_map_ref(&mut self.held_refs, head, h + 1);
                    }
                }
            }
            self.release_unused_maps();
        }
    }

    fn release_unused_maps(&mut self) {
        for i in 0..HELD_SLOTS {
            if self.held_refs[i + 1] == 0 {
                self.slot.release_held(i);
            }
        }
    }

    fn push(&mut self, offset: usize, kind: EventKind) {
        let off = offset.min(u32::MAX as usize) as u32;
        if self.queued == MAX_EVENTS {
            let oldest = self.queue[0].kind;
            self.queue.copy_within(1.., 0);
            self.queued = MAX_EVENTS - 1;
            self.apply_now(oldest);
        }
        let mut at = self.queued;
        while at > 0 && self.queue[at - 1].offset > off {
            self.queue[at] = self.queue[at - 1];
            at -= 1;
        }
        self.queue[at] = QueuedEvent { offset: off, kind };
        self.queued += 1;
    }

    fn apply_now(&mut self, kind: EventKind) {
        let Self { voices, slot, bend, adsr, bend_range, sample_rate, held_refs, .. } = self;
        let map = slot.get();
        Self::apply_event((voices, held_refs), map, bend, adsr, *bend_range, *sample_rate, kind);
    }

    fn apply_event(
        target: (&mut VoiceAllocator<SamplerVoiceState, N>, &mut [usize]),
        map: &ZoneMap,
        bend: &mut [f32; 16],
        adsr: &[f32; 4],
        bend_range: f32,
        host_rate: f64,
        kind: EventKind,
    ) {
        let (voices, held_refs) = target;
        match kind {
            EventKind::On(reference, velocity) => Self::note_on_now((voices, held_refs), map, bend, adsr, host_rate, reference, velocity),
            EventKind::Off(target) => Self::note_off_now((voices, held_refs), map, bend, adsr, host_rate, target),
            EventKind::Expression(target, expr, value) => {
                voices.note_expression(target, expr, value);
            }
            EventKind::Midi(msg) => Self::midi_now((voices, held_refs), map, bend, adsr, bend_range, host_rate, msg),
            EventKind::AllNotesOff => Self::all_notes_off_now(voices),
        }
    }

    fn note_on_now(
        target: (&mut VoiceAllocator<SamplerVoiceState, N>, &mut [usize]),
        map: &ZoneMap,
        bend: &[f32; 16],
        adsr: &[f32; 4],
        host_rate: f64,
        reference: NoteRef,
        velocity: u8,
    ) {
        let (voices, held_refs) = target;
        let Ok(note) = u8::try_from(reference.key) else { return };
        if note > 127 {
            return;
        }
        if velocity == 0 {
            Self::note_off_now((voices, held_refs), map, bend, adsr, host_rate, reference);
            return;
        }
        let mut zidx = [0usize; MAX_ZONES_PER_NOTE];
        let count = map.matching(note, velocity, &mut zidx);
        if count == 0 {
            return;
        }
        let Some(a) = voices.note_on_ref(reference, velocity) else { return };
        Self::start_voice_layers(
            (voices, held_refs),
            map,
            bend,
            adsr,
            host_rate,
            LayerStart { voice: a.voice, reference, note, velocity, retrigger: a.retrigger, zidx, count },
        );
    }

    /// Layer and envelope start on a voice the allocator has already assigned
    /// (`start.voice`). Shared by `note_on_now` and `resume_now` so both retire
    /// old layers into tails and start matching zones the same way.
    fn start_voice_layers(
        target: (&mut VoiceAllocator<SamplerVoiceState, N>, &mut [usize]),
        map: &ZoneMap,
        bend: &[f32; 16],
        adsr: &[f32; 4],
        host_rate: f64,
        start: LayerStart,
    ) {
        let (voices, held_refs) = target;
        let Some(v) = voices.voice_mut(start.voice) else { return };
        let state = &mut v.state;

        // Retire sounding layers of a stolen, retriggered or resumed voice into linear tail fades.
        let old_env = state.env.level();
        let old_vel = state.velocity;
        let old_layers = state.layer_count.min(MAX_ZONES_PER_NOTE);
        for k in 0..old_layers {
            if !state.layers[k].is_active() {
                continue;
            }
            let mut best = 0usize;
            let mut best_gain = f32::MAX;
            let mut free_slot = None;
            for (t, tail) in state.tails.iter().enumerate() {
                if !tail.is_active() {
                    free_slot = Some(t);
                    break;
                }
                let g = tail.current_gain();
                if g < best_gain {
                    best_gain = g;
                    best = t;
                }
            }
            let slot_index = free_slot.unwrap_or(best);
            let mut head = state.layers[k];
            if head.amp > 0.0 {
                head.to_tail(old_env * old_vel, TAIL_FADE_SAMPLES);
                put_tail(held_refs, &mut state.tails[slot_index], head);
            }
        }
        for layer in &mut state.layers {
            stop_head(held_refs, layer);
        }

        state.layer_count = start.count;
        state.velocity = f32::from(start.velocity.min(127)) / 127.0;
        let ch = start.reference.channel;
        let b_semi = if ch >= 0 && (ch as usize) < 16 { bend[ch as usize] } else { bend[0] };
        for (layer, &zi) in state.layers.iter_mut().zip(start.zidx.iter()).take(start.count) {
            if let Some(zone) = map.zones().get(zi) {
                let semis = f64::from(start.note) - f64::from(zone.root) + f64::from(zone.fine_tune_cents) * 0.01 + f64::from(b_semi);
                let ratio = (semis / 12.0).exp2() * (zone.sample.sample_rate / host_rate);
                layer.start(zi, zone, ratio);
            }
        }

        // A held voice whose envelope was let go (no zone for a resumed key) starts it again.
        if start.retrigger || !state.env.is_gated() {
            state.env.set_adsr(adsr[0], adsr[1], adsr[2], adsr[3]);
            state.env.kill();
            state.env.gate_on();
        }
    }

    /// Mono/legato return to an older held key after the allocator's `mono_off`
    /// set voice `voice` back to that key: start the live map's zones for the
    /// voice's note and velocity through `start_voice_layers` (retriggering the
    /// envelope in `Mono`, leaving it running in `Legato`). If the live map has
    /// no matching zone, let the voice end with its release.
    fn resume_now(target: (&mut VoiceAllocator<SamplerVoiceState, N>, &mut [usize]), map: &ZoneMap, bend: &[f32; 16], adsr: &[f32; 4], host_rate: f64, voice: usize) {
        let (voices, held_refs) = target;
        let Some(v) = voices.voice(voice) else { return };
        // In legato the allocator leaves an ended or released voice as it is:
        // layers started there would never be rendered and would pin their map.
        if v.phase() != VoicePhase::Held {
            return;
        }
        let note = v.note();
        let vel_u8 = (v.velocity() * 127.0).round().clamp(0.0, 127.0) as u8;
        let reference = v.note_ref();
        let retrigger = matches!(voices.mode(), VoiceMode::Mono);

        let mut zidx = [0usize; MAX_ZONES_PER_NOTE];
        let count = map.matching(note, vel_u8, &mut zidx);
        if count == 0 {
            if let Some(v) = voices.voice_mut(voice) {
                v.state.env.gate_off();
            }
            return;
        }
        Self::start_voice_layers((voices, held_refs), map, bend, adsr, host_rate, LayerStart { voice, reference, note, velocity: vel_u8, retrigger, zidx, count });
    }

    fn note_off_now(
        target: (&mut VoiceAllocator<SamplerVoiceState, N>, &mut [usize]),
        map: &ZoneMap,
        bend: &[f32; 16],
        adsr: &[f32; 4],
        host_rate: f64,
        reference: NoteRef,
    ) {
        let (voices, held_refs) = target;
        // One call lets go of one voice, and a voice held by the pedal reports
        // nothing, so ask `N` times: a target with wildcards can name them all.
        // Going back to an older held key (mono, legato) does not count as a
        // pass, since more keys than voices can be held.
        let mut resumed = None;
        let mut passes = 0;
        while passes < N.max(1) {
            let r = voices.note_off_ref(reference);
            if r.resumed.is_some() {
                resumed = r.resumed;
                // A note id names one note: the older key that took over stays down.
                if reference.id >= 0 {
                    break;
                }
                continue;
            }
            passes += 1;
            if let Some(i) = r.released {
                resumed = None;
                if let Some(v) = voices.voice_mut(i) {
                    v.state.env.gate_off();
                }
            }
        }
        if let Some(i) = resumed {
            Self::resume_now((voices, held_refs), map, bend, adsr, host_rate, i);
        }
    }

    fn sustain_now(voices: &mut VoiceAllocator<SamplerVoiceState, N>, down: bool) {
        let mut released = [usize::MAX; N];
        let mut count = 0usize;
        voices.set_sustain_pedal(down, |i| {
            if count < N {
                released[count] = i;
                count += 1;
            }
        });
        for &i in &released[..count] {
            if let Some(v) = voices.voice_mut(i) {
                v.state.env.gate_off();
            }
        }
    }

    fn all_notes_off_now(voices: &mut VoiceAllocator<SamplerVoiceState, N>) {
        let mut released = [usize::MAX; N];
        let mut count = 0usize;
        voices.all_notes_off(|i| {
            if count < N {
                released[count] = i;
                count += 1;
            }
        });
        for &i in &released[..count] {
            if let Some(v) = voices.voice_mut(i) {
                v.state.env.gate_off();
            }
        }
    }

    fn midi_now(
        target: (&mut VoiceAllocator<SamplerVoiceState, N>, &mut [usize]),
        map: &ZoneMap,
        bend: &mut [f32; 16],
        adsr: &[f32; 4],
        bend_range: f32,
        host_rate: f64,
        msg: [u8; 3],
    ) {
        let (voices, held_refs) = target;
        let status = msg[0] & 0xF0;
        let channel = msg[0] & 0x0F;
        let data1 = msg[1] & 0x7F;
        let data2 = msg[2] & 0x7F;
        match status {
            0x80 => Self::note_off_now((voices, held_refs), map, bend, adsr, host_rate, NoteRef::midi(channel, data1)),
            0x90 => {
                if data2 == 0 {
                    Self::note_off_now((voices, held_refs), map, bend, adsr, host_rate, NoteRef::midi(channel, data1));
                } else {
                    Self::note_on_now((voices, held_refs), map, bend, adsr, host_rate, NoteRef::midi(channel, data1), data2);
                }
            }
            0xB0 if data1 == 64 => Self::sustain_now(voices, data2 >= 64),
            0xB0 if data1 == 120 || data1 == 123 => Self::all_notes_off_now(voices),
            0xE0 => {
                let raw = u16::from(data1) | (u16::from(data2) << 7);
                bend[usize::from(channel)] = bend_unit(raw) * bend_range;
            }
            _ => {}
        }
    }
}

fn sane_rate(rate: f32) -> f64 {
    if rate.is_finite() && rate > 0.0 { f64::from(rate) } else { 48_000.0 }
}

#[inline]
fn flush_out(x: f32) -> f32 {
    if x.is_finite() && x.abs() >= 1e-25 { x } else { 0.0 }
}
