//! Voice allocator: `N` voices, note stealing, release tails, glide, mono and legato.
//!
//! The allocator decides *which voice plays which note*; it does not make
//! sound. Each voice carries a user state `S` (oscillators, envelope, filter,
//! whatever the instrument needs) and the allocator hands back an
//! [`Allocation`] saying which voice to start and whether its envelope should
//! restart. The structure follows common synthesiser practice (for the
//! mono/legato last-note-priority note stack, see the MIDI 1.0 specification's
//! description of mono mode, and Pirkle, *Designing Software Synthesizer Plug-Ins
//! in C++*, Focal Press 2015, ch. 7, on voice management); the code is written
//! from that behaviour.
//!
//! # Rules
//!
//! 1. A note-on for a note that is already *held* retriggers the voice that
//!    holds it. At most one held voice per note.
//! 2. With [`StealPolicy::SameNote`], a *released* voice still playing the same
//!    note (its tail) is reused as well.
//! 3. Otherwise a free voice is used (the lowest index).
//! 4. Otherwise a voice is stolen. Voices in their **release tail** go first,
//!    since they are on the way out; among them, and among held voices if there
//!    is no tail, the policy picks:
//!    * [`StealPolicy::Oldest`]: the voice that started first;
//!    * [`StealPolicy::Quietest`]: the lowest level set with
//!      [`VoiceAllocator::set_level`] (call it from the voice's envelope each
//!      block; ties go to the oldest);
//!    * [`StealPolicy::SameNote`]: reuse as in 1-2, else the oldest.
//!
//! The caller frees a voice with [`VoiceAllocator::free`] when its release has
//! ended (envelope idle).
//!
//! # Mono and legato
//!
//! [`VoiceMode::Mono`] and [`VoiceMode::Legato`] use voice 0 only and a stack of
//! held notes with last-note priority: releasing the sounding key while an older
//! one is still down returns to the older note. Mono retriggers the envelope on
//! each note change; Legato does not while a key is held (the pitch just glides).
//! The stack keeps each key's whole identity (note id, port, channel, velocity),
//! so a key that comes back sounds as itself. In Legato its per-note expression
//! targets are kept with it: at a hand-over the voice ramps to the incoming
//! note's targets (neutral for a new key) over the expression smoothing, with
//! no jump within one sample;
//! in Mono a resumed key retriggers, so its expressions start neutral, as at a
//! note-on.
//!
//! # Glide
//!
//! With glide on, a voice's pitch moves in a straight line in semitones from
//! the previous pitch to the new note, taking exactly `glide_time * sample_rate`
//! samples (rounded), whatever the interval. Read it each sample with
//! [`Voice::pitch`] after [`Voice::advance`], or advance by a block.
//!
//! # Real time
//!
//! No allocation after construction, no panics for any byte value, and
//! velocity or time arguments that are NaN are sanitised.
//!
//! # Per-note expression and polyphonic modulation
//!
//! Each voice remembers the [`NoteRef`] of its note (host note id, port,
//! channel, key; [`VoiceAllocator::note_on_ref`]) and keeps a
//! [`NoteExpressions`]. [`VoiceAllocator::note_expression`] and
//! [`VoiceAllocator::poly_modulation`] apply a value to the sounding voices
//! whose note the event names and to no other: by note id when both sides
//! have one, else by port, channel and key with `-1` as a wildcard (the CLAP
//! rule; [`NoteRef::matches`]). A host that sends no note id (MIDI, MPE, the
//! Audio Unit, AAX, LV2) is matched by channel and key: MPE gives each note
//! its own channel. Values ramp over [`VoiceAllocator::set_expression_smoothing`]
//! (5 ms by default) as [`Voice::advance`] runs, like the glide; a value sent
//! before the voice's first sample is taken at once. [`Voice::pitch`] and
//! [`Voice::hz`] include the voice's [`Expression::Tuning`].
//!
//! # Ended notes
//!
//! The allocator keeps the [`NoteRef`] of every note whose voice has ended,
//! in order, for [`VoiceAllocator::pop_ended`] (CLAP `CLAP_EVENT_NOTE_END`,
//! through `Plugin::pull_note_end`). A note ends when its voice is freed
//! ([`VoiceAllocator::free`]) or taken for a different note (a steal, a
//! same-note tail reused, a held key retriggered with a new note id). In the
//! mono modes a held key under the sounding one has not ended: it ends when
//! it is let go (at the hand-over back to an older key if it was sounding,
//! at once if it was not), when the stack drops or forgets it (more held
//! keys than the stack holds, `all_notes_off`, a mode change), with its own
//! note id, exactly once. A voice freed while its key is still down (its
//! sound ended by itself) reports its note then; in Mono the key starts
//! again when the top key is let go and is not reported a second time, in
//! Legato it does not attack again — [`NoteOff::resumed`] is only ever a
//! voice that sounds — and the key ends when it goes up. A key retriggered
//! with the same note does not end it. [`VoiceAllocator::reset`] forgets
//! voices and the list alike. Up to `N`
//! plus [`ENDED_CAPACITY`] wait, so every voice can end in one block; drain
//! them every block. Ends beyond that are dropped and counted
//! ([`VoiceAllocator::ended_dropped`]). [`VoiceAllocator::voice_info`]
//! is the matching CLAP `voice-info`.

use openplugin_core::{Expression, NoteRef, VoiceInfo};

use crate::pitch::hz_from_midi;
use crate::voice::{NoteExpressions, RAMPS};

/// Which voice to take when all are busy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum StealPolicy {
    /// The voice that started first.
    Oldest,
    /// The voice with the lowest level set by [`VoiceAllocator::set_level`];
    /// ties go to the oldest.
    Quietest,
    /// Reuse a voice already playing the same note, else the oldest.
    SameNote,
}

/// Polyphonic, or monophonic with or without envelope retrigger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum VoiceMode {
    /// One voice per note.
    Poly,
    /// Voice 0 only, last-note priority; every note change retriggers the envelope.
    Mono,
    /// Voice 0 only, last-note priority; a note change while a key is held does
    /// not retrigger.
    Legato,
}

/// When glide applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum GlideMode {
    /// No glide: a new note starts at its own pitch.
    Off,
    /// Every new note glides from the previous pitch.
    Always,
    /// Only a note played while another key is still down glides.
    LegatoOnly,
}

/// Life cycle of a voice slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum VoicePhase {
    /// Not playing; available for a new note.
    Free,
    /// Key down (or held by the sustain pedal).
    Held,
    /// Key up (or stolen into release); the tail is still sounding.
    Released,
}

/// One voice slot with the user's state `S`.
#[derive(Clone, Debug)]
pub struct Voice<S> {
    /// The instrument's per-voice state. The allocator never touches it after construction.
    pub state: S,
    phase: VoicePhase,
    note: u8,
    velocity: f32,
    level: f32,
    age: u64,
    sustained: bool,
    pitch: f32,
    target: f32,
    glide_step: f32,
    glide_left: u32,
    reference: NoteRef,
    expressions: NoteExpressions,
    /// The voice's current note was already reported as ended (it sounds
    /// again after ending by itself while its key stayed down).
    ended: bool,
}

impl<S> Voice<S> {
    fn new(state: S) -> Self {
        Self {
            state,
            phase: VoicePhase::Free,
            note: 0,
            velocity: 0.0,
            level: 0.0,
            age: 0,
            sustained: false,
            pitch: 0.0,
            target: 0.0,
            glide_step: 0.0,
            glide_left: 0,
            reference: NoteRef::ALL,
            expressions: NoteExpressions::new(),
            ended: false,
        }
    }

    /// Free, held or released.
    pub fn phase(&self) -> VoicePhase {
        self.phase
    }

    /// Whether the voice is free for a new note.
    pub fn is_free(&self) -> bool {
        self.phase == VoicePhase::Free
    }

    /// MIDI note that started this voice (the key, not the glided pitch).
    pub fn note(&self) -> u8 {
        self.note
    }

    /// Velocity 0..1.
    pub fn velocity(&self) -> f32 {
        self.velocity
    }

    /// Current pitch as a (fractional) MIDI note, after glide, plus the
    /// note's [`Expression::Tuning`] (0 unless a host sent one).
    pub fn pitch(&self) -> f32 {
        self.pitch + self.expressions.get(Expression::Tuning)
    }

    /// The note this voice plays: host note id, port, channel and key, as
    /// given to [`VoiceAllocator::note_on_ref`] (a plain `note_on` has no id,
    /// port or channel).
    pub fn note_ref(&self) -> NoteRef {
        self.reference
    }

    /// The current (ramped) value of a per-note expression.
    pub fn expression(&self, expression: Expression) -> f32 {
        self.expressions.get(expression)
    }

    /// The current amount of polyphonic modulation slot `slot`.
    pub fn modulation(&self, slot: usize) -> f32 {
        self.expressions.modulation(slot)
    }

    /// Every expression and modulation value of the voice.
    pub fn expressions(&self) -> &NoteExpressions {
        &self.expressions
    }

    /// Current pitch in Hz.
    pub fn hz(&self) -> f32 {
        hz_from_midi(self.pitch)
    }

    /// Whether the pitch is still gliding.
    pub fn is_gliding(&self) -> bool {
        self.glide_left > 0
    }

    /// Move the glide and the expression ramps forward by `samples`; the
    /// glide lands exactly on the note.
    pub fn advance(&mut self, samples: u32) {
        self.expressions.advance(samples);
        if self.glide_left == 0 {
            return;
        }
        if samples >= self.glide_left {
            self.glide_left = 0;
            self.pitch = self.target;
        } else {
            self.glide_left -= samples;
            // Closed form from the target: no drift from repeated addition.
            self.pitch = self.target - self.glide_step * self.glide_left as f32;
        }
    }

    fn start(&mut self, note: u8, velocity: f32, age: u64, from: Option<f32>, glide_samples: u32) {
        self.phase = VoicePhase::Held;
        self.note = note;
        self.velocity = velocity;
        self.level = velocity;
        self.age = age;
        self.sustained = false;
        self.ended = false;
        self.expressions.start();
        self.retarget(note, from, glide_samples);
    }

    /// Ramp to a held note's stored expression targets (a legato hand-over),
    /// from the values reached now, over this voice's ramp length.
    fn glide_expressions(&mut self, targets: &[f32; RAMPS]) {
        self.expressions.glide_to(targets);
    }

    fn retarget(&mut self, note: u8, from: Option<f32>, glide_samples: u32) {
        let target = f32::from(note);
        self.target = target;
        match from {
            Some(f) if glide_samples > 0 && (f - target).abs() > 1e-6 => {
                self.pitch = f;
                self.glide_left = glide_samples;
                self.glide_step = (target - f) / glide_samples as f32;
            }
            _ => {
                self.pitch = target;
                self.glide_left = 0;
                self.glide_step = 0.0;
            }
        }
    }
}

/// What to do after a `note_on` or a mono return-to-previous-note.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Allocation {
    /// The voice to play the note.
    pub voice: usize,
    /// Restart the envelope (and, usually, the oscillator phase). False for a legato change.
    pub retrigger: bool,
    /// The note that was cut off to make room, if a sounding voice was stolen.
    pub stolen: Option<u8>,
}

/// Result of a `note_off`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct NoteOff {
    /// The voice to send into its release stage now.
    pub released: Option<usize>,
    /// Mono modes: an older held key takes over (the voice stays held).
    pub resumed: Option<usize>,
}

const MAX_HELD: usize = 32;

/// One key on the mono/legato held stack: everything the note needs to come
/// back as itself (its note id, port, channel and key, its velocity, and, for
/// legato, the expression state it had when it last sounded).
#[derive(Clone, Copy, Debug)]
struct HeldNote {
    reference: NoteRef,
    velocity: f32,
    /// The targets of its expressions.
    expressions: [f32; RAMPS],
    /// Its note was already reported as ended (its voice ended by itself
    /// while the key stayed down); it must not be reported again.
    ended: bool,
}

impl HeldNote {
    const EMPTY: Self = Self { reference: NoteRef::ALL, velocity: 0.0, expressions: [0.0; RAMPS], ended: false };

    fn key(&self) -> u8 {
        self.reference.key as u8
    }
}

/// The same physical key (for the held stack and retriggering): the same key
/// on the same channel, a channel of -1 on either side matching any, as in
/// rule 1 of [`VoiceAllocator::note_on_ref`].
fn same_physical_key(a: NoteRef, b: NoteRef) -> bool {
    a.key == b.key && (a.channel < 0 || b.channel < 0 || a.channel == b.channel)
}

/// Ended notes that can wait for [`VoiceAllocator::pop_ended`] beyond the
/// voice count `N` (steals can end more notes than there are voices); more
/// are dropped and counted.
pub const ENDED_CAPACITY: usize = 64;

/// Expression ramp when none is set: 5 ms.
const DEFAULT_SMOOTHING: f32 = 0.005;

/// `N` voices with state `S`. See the module documentation.
/// `new` and `with_state` allocate the held-key and ended-note lists once; every note,
/// pedal and expression call after that is allocation-free and realtime-safe.
///
/// # Example
///
/// ```
/// use openplugin_dsp::{StealPolicy, VoiceAllocator};
///
/// #[derive(Default)]
/// struct Osc {
///     phase: f32,
/// }
///
/// let mut alloc: VoiceAllocator<Osc, 2> = VoiceAllocator::new(48_000.0);
/// alloc.set_policy(StealPolicy::Oldest);
///
/// let a = alloc.note_on(60, 100).unwrap();
/// let b = alloc.note_on(64, 100).unwrap();
/// assert_ne!(a.voice, b.voice);
/// alloc.voice_mut(a.voice).unwrap().state.phase = 0.0; // the caller restarts its own state
///
/// // A third note steals the oldest voice.
/// let c = alloc.note_on(67, 100).unwrap();
/// assert_eq!(c.voice, a.voice);
/// assert_eq!(c.stolen, Some(60));
///
/// // Key up sends the voice into release; free it when its envelope is idle.
/// let off = alloc.note_off(64);
/// alloc.free(off.released.unwrap());
/// assert_eq!(alloc.active(), 1);
/// ```
#[derive(Clone, Debug)]
pub struct VoiceAllocator<S, const N: usize> {
    voices: [Voice<S>; N],
    mode: VoiceMode,
    policy: StealPolicy,
    glide_mode: GlideMode,
    glide_seconds: f32,
    sample_rate: f32,
    limit: usize,
    clock: u64,
    last_pitch: Option<f32>,
    /// Held keys of the mono modes, `held_len` of `MAX_HELD`, the sounding one last.
    held: Vec<HeldNote>,
    held_len: usize,
    pedal: bool,
    smoothing: f32,
    /// Ended notes, a ring of `ended_len` from `ended_head`; `N + ENDED_CAPACITY` long.
    ended: Vec<NoteRef>,
    ended_head: usize,
    ended_len: usize,
    ended_dropped: u64,
    /// The note of the voice `allocate` or `mono_on` just took, if it was sounding.
    displaced: Option<NoteRef>,
}

impl<S: Default, const N: usize> Default for VoiceAllocator<S, N> {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl<S: Default, const N: usize> VoiceAllocator<S, N> {
    /// All voices free, `S::default()` in each, polyphonic, oldest-first stealing.
    pub fn new(sample_rate: f32) -> Self {
        Self::with_state(sample_rate, |_| S::default())
    }
}

impl<S, const N: usize> VoiceAllocator<S, N> {
    /// Like [`VoiceAllocator::new`] with a state built per voice index.
    pub fn with_state(sample_rate: f32, mut make: impl FnMut(usize) -> S) -> Self {
        let sr = if sample_rate.is_finite() && sample_rate > 0.0 { sample_rate } else { 48_000.0 };
        let mut this = Self {
            voices: std::array::from_fn(|i| Voice::new(make(i))),
            mode: VoiceMode::Poly,
            policy: StealPolicy::Oldest,
            glide_mode: GlideMode::Off,
            glide_seconds: 0.0,
            sample_rate: sr,
            limit: N,
            clock: 0,
            last_pitch: None,
            held: vec![HeldNote::EMPTY; MAX_HELD],
            held_len: 0,
            pedal: false,
            smoothing: DEFAULT_SMOOTHING,
            ended: vec![NoteRef::ALL; N + ENDED_CAPACITY],
            ended_head: 0,
            ended_len: 0,
            ended_dropped: 0,
            displaced: None,
        };
        this.apply_smoothing();
        this
    }

    /// Sets the sample rate in Hz, used for glide and expression ramps. A rate
    /// that is not finite and positive is ignored.
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        if sample_rate.is_finite() && sample_rate > 0.0 {
            self.sample_rate = sample_rate;
            self.apply_smoothing();
        }
    }

    /// How long a per-note expression or modulation takes to reach a new
    /// value, in seconds (0 to 1; 0 jumps). 5 ms by default.
    pub fn set_expression_smoothing(&mut self, seconds: f32) {
        self.smoothing = if seconds.is_finite() { seconds.clamp(0.0, 1.0) } else { DEFAULT_SMOOTHING };
        self.apply_smoothing();
    }

    fn apply_smoothing(&mut self) {
        let samples = (f64::from(self.smoothing) * f64::from(self.sample_rate)).round() as u32;
        for v in &mut self.voices {
            v.expressions.set_ramp(samples);
        }
    }

    /// The sounding voices (held or in their release) whose note `target`
    /// names ([`NoteRef::matches`]), by index. Allocates nothing.
    pub fn matching(&self, target: NoteRef) -> impl Iterator<Item = usize> + '_ {
        self.voices.iter().enumerate().filter(move |(_, v)| !v.is_free() && target.matches(v.reference)).map(|(i, _)| i)
    }

    /// Set a per-note expression on every sounding voice whose note `target`
    /// names, and on no other. Returns how many voices took it: 0 for a
    /// target no voice matches (an unknown note id) or a NaN or infinite
    /// value. The value is clamped to [`Expression::range`].
    pub fn note_expression(&mut self, target: NoteRef, expression: Expression, value: f32) -> usize {
        if !value.is_finite() {
            return 0;
        }
        let mut count = 0;
        for v in self.voices.iter_mut() {
            if !v.is_free() && target.matches(v.reference) && v.expressions.set(expression, value) {
                count += 1;
            }
        }
        count
    }

    /// Set polyphonic modulation slot `slot` (below
    /// [`crate::voice::MOD_SLOTS`]) to `amount` on every sounding voice whose
    /// note `target` names. Returns how many voices took it; 0 for a bad slot,
    /// a non-finite amount or no match. [`NoteRef::ALL`] reaches every voice
    /// (monophonic modulation).
    pub fn poly_modulation(&mut self, target: NoteRef, slot: usize, amount: f32) -> usize {
        let mut count = 0;
        for v in self.voices.iter_mut() {
            if !v.is_free() && target.matches(v.reference) && v.expressions.set_modulation(slot, amount) {
                count += 1;
            }
        }
        count
    }

    /// Sets which voice to steal when every voice is busy.
    pub fn set_policy(&mut self, policy: StealPolicy) {
        self.policy = policy;
    }

    /// The steal policy in use.
    pub fn policy(&self) -> StealPolicy {
        self.policy
    }

    /// Changing mode forgets the held-note stack (the forgotten notes end,
    /// the sounding voice is untouched); call `all_notes_off` first if
    /// voices sound.
    pub fn set_mode(&mut self, mode: VoiceMode) {
        if mode != self.mode {
            self.mode = mode;
            self.forget_held();
        }
    }

    /// Forget every held key: each ends now, except the note voice 0 sounds
    /// (it ends through its voice, as before).
    fn forget_held(&mut self) {
        if self.held_len == 0 {
            return;
        }
        let sounding = (N > 0).then_some(self.voices[0].reference);
        for i in 0..self.held_len {
            let entry = self.held[i];
            if !entry.ended && Some(entry.reference) != sounding {
                self.push_ended(entry.reference);
            }
        }
        self.held_len = 0;
    }

    /// Poly, mono or legato.
    pub fn mode(&self) -> VoiceMode {
        self.mode
    }

    /// Glide time in seconds (0 to 60) and when it applies.
    pub fn set_glide(&mut self, seconds: f32, mode: GlideMode) {
        self.glide_seconds = if seconds.is_finite() { seconds.clamp(0.0, 60.0) } else { 0.0 };
        self.glide_mode = mode;
    }

    /// Use only the first `n` voices for new notes (1..=N).
    pub fn set_max_voices(&mut self, n: usize) {
        self.limit = n.clamp(1, N.max(1));
    }

    /// Voice `i`, or `None` past the last voice.
    pub fn voice(&self, i: usize) -> Option<&Voice<S>> {
        self.voices.get(i)
    }

    /// Voice `i` for changing its state, or `None` past the last voice.
    pub fn voice_mut(&mut self, i: usize) -> Option<&mut Voice<S>> {
        self.voices.get_mut(i)
    }

    /// Every voice, in index order.
    pub fn voices(&self) -> &[Voice<S>; N] {
        &self.voices
    }

    /// Every voice, in index order, for changing their states.
    pub fn voices_mut(&mut self) -> &mut [Voice<S>; N] {
        &mut self.voices
    }

    /// Number of voices that are not free.
    pub fn active(&self) -> usize {
        self.voices.iter().filter(|v| !v.is_free()).count()
    }

    /// Record the voice's current loudness (envelope level times velocity) for [`StealPolicy::Quietest`].
    pub fn set_level(&mut self, voice: usize, level: f32) {
        if let Some(v) = self.voices.get_mut(voice) {
            v.level = if level.is_finite() { level.max(0.0) } else { 0.0 };
        }
    }

    /// Mark a voice free (its release has ended). A voice that was sounding
    /// adds its note to the ended list ([`Self::pop_ended`]).
    pub fn free(&mut self, voice: usize) {
        let Some(v) = self.voices.get_mut(voice) else { return };
        // A note already reported (it sounds again after ending by itself
        // while its key stayed down) is not reported a second time.
        let ended = (!v.is_free() && !v.ended).then_some(v.reference);
        if ended.is_some() {
            v.ended = true;
        }
        v.phase = VoicePhase::Free;
        v.sustained = false;
        v.level = 0.0;
        if let Some(note) = ended {
            // Its key may still be down (mono modes): mark its stack entry,
            // so a later hand-over or forget does not report it again.
            if self.mode != VoiceMode::Poly && voice == 0 {
                if let Some(e) = self.held[..self.held_len].iter_mut().find(|e| e.reference == note) {
                    e.ended = true;
                }
            }
            self.push_ended(note);
        }
    }

    /// The oldest note whose voice has ended and was not popped yet, as its
    /// note-on named it (note id, port, channel, key). Allocates nothing.
    pub fn pop_ended(&mut self) -> Option<NoteRef> {
        if self.ended_len == 0 {
            return None;
        }
        let note = self.ended[self.ended_head];
        self.ended_head = (self.ended_head + 1) % self.ended.len();
        self.ended_len -= 1;
        Some(note)
    }

    /// Ended notes waiting for [`Self::pop_ended`].
    pub fn ended_len(&self) -> usize {
        self.ended_len
    }

    /// Ended notes dropped because the list was full, since the last reset.
    pub fn ended_dropped(&self) -> u64 {
        self.ended_dropped
    }

    fn push_ended(&mut self, note: NoteRef) {
        let cap = self.ended.len();
        if self.ended_len < cap {
            self.ended[(self.ended_head + self.ended_len) % cap] = note;
            self.ended_len += 1;
        } else {
            self.ended_dropped += 1;
        }
    }

    /// CLAP `voice-info` for these voices: the count is the voices new notes
    /// may use ([`Self::set_max_voices`]; 1 in the mono modes), the capacity
    /// `N`. Notes do not overlap: a key held again on the same channel
    /// retriggers its voice whatever its note id.
    pub fn voice_info(&self) -> VoiceInfo {
        let count = if self.mode == VoiceMode::Poly { self.limit.min(N) } else { N.min(1) };
        VoiceInfo::new(count as u32, N as u32)
    }

    fn glide_samples(&self) -> u32 {
        (f64::from(self.glide_seconds) * f64::from(self.sample_rate)).round() as u32
    }

    fn top_held(&self) -> Option<HeldNote> {
        self.held_len.checked_sub(1).map(|i| self.held[i])
    }

    /// Push a struck key on top of the stack. Returns the entry it replaced
    /// (the same physical key struck again) and the oldest entry dropped
    /// when the stack was full; the caller ends notes that will never sound
    /// again.
    fn push_held(&mut self, entry: HeldNote) -> (Option<HeldNote>, Option<HeldNote>) {
        let mut replaced = None;
        if let Some(at) = self.held[..self.held_len].iter().position(|e| same_physical_key(e.reference, entry.reference)) {
            replaced = Some(self.held[at]);
            self.remove_held_at(at);
        }
        let mut dropped = None;
        if self.held_len == MAX_HELD {
            dropped = Some(self.held[0]);
            self.remove_held_at(0);
        }
        self.held[self.held_len] = entry;
        self.held_len += 1;
        (replaced, dropped)
    }

    fn remove_held_at(&mut self, at: usize) {
        self.held.copy_within(at + 1..self.held_len, at);
        self.held_len -= 1;
    }

    /// Start `note` at MIDI `velocity` (0..=127; 0 counts as a note-off and returns `None`).
    pub fn note_on(&mut self, note: u8, velocity: u8) -> Option<Allocation> {
        self.note_on_ref(NoteRef::key(note), velocity)
    }

    /// [`Self::note_on`] for a note with its host note id, port and channel,
    /// which the voice remembers for routing ([`Self::note_expression`],
    /// [`Self::note_off_ref`]). Its expressions start neutral. Rule 1 (the
    /// same note held) needs the same key on the same channel (a voice or
    /// note without a channel matches any), so MPE notes of one key on two
    /// channels get two voices. A key outside 0..=127 starts nothing.
    pub fn note_on_ref(&mut self, reference: NoteRef, velocity: u8) -> Option<Allocation> {
        if N == 0 {
            return None;
        }
        let Ok(note) = u8::try_from(reference.key) else {
            return None;
        };
        if note > 127 {
            return None;
        }
        if velocity == 0 {
            self.note_off_ref(reference);
            return None;
        }
        self.displaced = None;
        let allocation = self.allocate(note, velocity, reference);
        if let Some(a) = allocation {
            self.voices[a.voice].reference = reference;
        }
        if let Some(old) = self.displaced.take().filter(|old| *old != reference) {
            self.push_ended(old);
        }
        allocation
    }

    fn allocate(&mut self, note: u8, velocity: u8, reference: NoteRef) -> Option<Allocation> {
        let channel = reference.channel;
        let same_channel = |v: &Voice<S>| channel < 0 || v.reference.channel < 0 || v.reference.channel == channel;
        let vel = f32::from(velocity.min(127)) / 127.0;
        self.clock = self.clock.wrapping_add(1);
        let age = self.clock;
        let glide = self.glide_samples();

        if self.mode != VoiceMode::Poly {
            return Some(self.mono_on(note, vel, reference, age, glide));
        }

        let limit = self.limit.min(N);
        let overlapped = self.voices[..limit].iter().any(|v| v.phase == VoicePhase::Held);
        let from_glide = |this: &Self, own: Option<f32>| -> Option<f32> {
            match this.glide_mode {
                GlideMode::Off => None,
                GlideMode::Always => own.or(this.last_pitch),
                GlideMode::LegatoOnly => {
                    if overlapped {
                        own.or(this.last_pitch)
                    } else {
                        None
                    }
                }
            }
        };

        // Rule 1: the same note already held.
        let mut index = self.voices.iter().position(|v| v.phase == VoicePhase::Held && v.note == note && same_channel(v));
        let mut stolen = None;
        // Rule 2: same-note tail.
        if index.is_none() && self.policy == StealPolicy::SameNote {
            index = self.voices.iter().position(|v| v.phase == VoicePhase::Released && v.note == note && same_channel(v));
        }
        // Rule 3: a free voice.
        if index.is_none() {
            index = self.voices[..limit].iter().position(|v| v.is_free());
        }
        // Rule 4: steal.
        if index.is_none() {
            let i = self.pick_victim(limit);
            stolen = (self.voices[i].phase == VoicePhase::Held).then_some(self.voices[i].note);
            index = Some(i);
        }
        let i = index.unwrap_or(0);
        self.displaced = (!self.voices[i].is_free() && !self.voices[i].ended).then_some(self.voices[i].reference);
        let from = from_glide(self, None);
        self.voices[i].start(note, vel, age, from, glide);
        self.last_pitch = Some(f32::from(note));
        Some(Allocation { voice: i, retrigger: true, stolen })
    }

    fn pick_victim(&self, limit: usize) -> usize {
        let pool = &self.voices[..limit];
        let any_released = pool.iter().any(|v| v.phase == VoicePhase::Released);
        let eligible = |v: &Voice<S>| -> bool { if any_released { v.phase == VoicePhase::Released } else { v.phase == VoicePhase::Held } };
        let mut best: Option<usize> = None;
        for (i, v) in pool.iter().enumerate() {
            if !eligible(v) {
                continue;
            }
            best = match best {
                None => Some(i),
                Some(b) => {
                    let w = &pool[b];
                    let better = match self.policy {
                        StealPolicy::Quietest => v.level < w.level || (v.level == w.level && v.age < w.age),
                        _ => v.age < w.age,
                    };
                    if better { Some(i) } else { Some(b) }
                }
            };
        }
        best.unwrap_or(0)
    }

    fn mono_on(&mut self, note: u8, vel: f32, reference: NoteRef, age: u64, glide: u32) -> Allocation {
        let was_held = self.held_len > 0;
        let v = &self.voices[0];
        let sounding = v.phase != VoicePhase::Free;
        let prev_ref = sounding.then_some(v.reference);
        let prev_ended = v.ended;
        let prev_expressions = v.expressions.targets();
        let legato_change = self.mode == VoiceMode::Legato && v.phase == VoicePhase::Held;
        // The struck key goes on top of the stack with its own identity. A key
        // struck again under exactly the same note keeps the expressions it
        // stored when it last sounded; a new note starts neutral.
        let (replaced, dropped) = self.push_held(HeldNote { reference, velocity: vel, expressions: NoteExpressions::new().targets(), ended: false });
        if let Some(old) = replaced.filter(|old| old.reference == reference) {
            self.held[self.held_len - 1].expressions = old.expressions;
        }
        // Notes that will never sound again end now: one replaced by a new
        // note on the same physical key, and the oldest dropped from a full
        // stack. The note sounding until now is handled by `displaced`, and
        // only if it is no longer held (a held key under the new top has not
        // ended: it comes back when the top key is let go).
        if let Some(old) = replaced.filter(|old| !old.ended && old.reference != reference && Some(old.reference) != prev_ref) {
            self.push_ended(old.reference);
        }
        if let Some(old) = dropped.filter(|old| !old.ended && Some(old.reference) != prev_ref) {
            self.push_ended(old.reference);
        }
        self.displaced = prev_ref.filter(|prev| !prev_ended && !self.held[..self.held_len].iter().any(|e| e.reference == *prev));
        let v = &self.voices[0];
        let own = if sounding { Some(v.pitch) } else { None };
        let from = match self.glide_mode {
            GlideMode::Off => None,
            GlideMode::Always => own.or(self.last_pitch),
            GlideMode::LegatoOnly => {
                if was_held {
                    own.or(self.last_pitch)
                } else {
                    None
                }
            }
        };
        let stolen = (v.phase == VoicePhase::Held && !legato_change).then_some(v.note);
        if legato_change && Some(reference) != prev_ref {
            // The note giving up the voice keeps its expressions in its stack
            // entry for when it comes back; the new note starts from its own.
            if let Some(prev) = prev_ref {
                if let Some(e) = self.held[..self.held_len].iter_mut().find(|e| e.reference == prev) {
                    e.expressions = prev_expressions;
                }
            }
        }
        let top = self.held[self.held_len - 1];
        let voice = &mut self.voices[0];
        if legato_change {
            voice.note = note;
            voice.velocity = vel;
            voice.age = age;
            // The key is down: sustain held over from the previous note (its
            // key up under the pedal) must not end this one at pedal-up.
            voice.sustained = false;
            // Struck now, so it ends once more, also if it is the same note.
            voice.ended = false;
            if Some(reference) != prev_ref {
                voice.glide_expressions(&top.expressions);
            }
            voice.retarget(note, from, glide);
        } else {
            voice.start(note, vel, age, from, glide);
        }
        voice.reference = reference;
        self.last_pitch = Some(f32::from(note));
        Allocation { voice: 0, retrigger: !legato_change, stolen: if stolen == Some(note) { None } else { stolen } }
    }

    /// Key up. Poly: the held voice for `note` is released (or flagged, with the
    /// sustain pedal down). Mono modes: see [`NoteOff`].
    pub fn note_off(&mut self, note: u8) -> NoteOff {
        self.note_off_ref(NoteRef::key(note))
    }

    /// Key up for the first held voice whose note `target` names
    /// ([`NoteRef::matches`]: the note id, else port, channel and key). A
    /// target with wildcards releases one voice per call; call again until
    /// `released` is `None` to release them all.
    pub fn note_off_ref(&mut self, target: NoteRef) -> NoteOff {
        if self.mode != VoiceMode::Poly {
            if N == 0 {
                return NoteOff::default();
            }
            return self.mono_off(target);
        }
        let pedal = self.pedal;
        for (i, v) in self.voices.iter_mut().enumerate() {
            if v.phase == VoicePhase::Held && target.matches(v.reference) && !v.sustained {
                if pedal {
                    v.sustained = true;
                    return NoteOff::default();
                }
                v.phase = VoicePhase::Released;
                return NoteOff { released: Some(i), resumed: None };
            }
        }
        NoteOff::default()
    }

    fn mono_off(&mut self, target: NoteRef) -> NoteOff {
        // The topmost held key the target names (by note id, else port,
        // channel and key), so an off by id alone finds a key under the top.
        let Some(at) = (0..self.held_len).rev().find(|&i| target.matches(self.held[i].reference)) else {
            // No held key matches: a voice left sounding without a stack
            // entry (the mode changed under it) still ends by its note.
            let v = &mut self.voices[0];
            if v.phase != VoicePhase::Held || v.sustained || !target.matches(v.reference) {
                return NoteOff::default();
            }
            if self.pedal {
                v.sustained = true;
                return NoteOff::default();
            }
            v.phase = VoicePhase::Released;
            return NoteOff { released: Some(0), resumed: None };
        };
        let entry = self.held[at];
        let was_top = at + 1 == self.held_len;
        self.remove_held_at(at);
        if !was_top {
            // A key under the sounding one is up: it will never sound again.
            if !entry.ended {
                self.push_ended(entry.reference);
            }
            return NoteOff::default();
        }
        if let Some(prev) = self.top_held() {
            // Return to the previous key, as itself: its own velocity,
            // channel and note id. The note just let go ends at the hand-over
            // (its voice is taken at once), unless it was already reported
            // when its voice ended by itself while the key stayed down.
            if !entry.ended {
                self.push_ended(entry.reference);
                if self.voices[0].reference == entry.reference {
                    self.voices[0].ended = true;
                }
            }
            if self.mode == VoiceMode::Legato && self.voices[0].phase != VoicePhase::Held {
                // The voice ended by itself while both keys were down (a
                // one-shot ran out, an envelope reached zero). Legato does
                // not attack again, and `resumed` is only ever a voice that
                // sounds, so nothing resumes: the older key stays held on
                // the stack, silent. It ends when its own key goes up (the
                // no-previous-key path below on a later call), or sounds
                // again if a newer key sounds first and is let go.
                return NoteOff::default();
            }
            // A release tail the resume discards ends now, with its own id.
            let tail = self.voices[0].reference;
            if self.voices[0].phase == VoicePhase::Released && !self.voices[0].ended && tail != entry.reference && tail != prev.reference {
                self.push_ended(tail);
            }
            let glide = self.glide_samples();
            let v = &mut self.voices[0];
            let from = match self.glide_mode {
                GlideMode::Off => None,
                _ => Some(v.pitch),
            };
            if self.mode == VoiceMode::Mono {
                self.clock = self.clock.wrapping_add(1);
                let age = self.clock;
                v.start(prev.key(), prev.velocity, age, from, glide);
            } else {
                v.note = prev.key();
                v.velocity = prev.velocity;
                v.sustained = false;
                v.glide_expressions(&prev.expressions);
                v.retarget(prev.key(), from, glide);
            }
            v.ended = prev.ended;
            v.reference = prev.reference;
            self.last_pitch = Some(f32::from(prev.key()));
            return NoteOff { released: None, resumed: Some(0) };
        }
        let v = &mut self.voices[0];
        if v.phase != VoicePhase::Held {
            // No voice sounds for this key (it ended by itself, and a legato
            // return to it was declined): the note ends here, once, instead
            // of never being reported. A release tail still ends at `free`.
            if v.phase == VoicePhase::Free && !entry.ended {
                self.push_ended(entry.reference);
            }
            return NoteOff::default();
        }
        if self.pedal {
            v.sustained = true;
            return NoteOff::default();
        }
        v.phase = VoicePhase::Released;
        NoteOff { released: Some(0), resumed: None }
    }

    /// Sustain pedal (CC 64). Lifting it releases every voice whose key is up;
    /// `on_release` is called with each voice index.
    pub fn set_sustain_pedal(&mut self, down: bool, mut on_release: impl FnMut(usize)) {
        self.pedal = down;
        if down {
            return;
        }
        for (i, v) in self.voices.iter_mut().enumerate() {
            if v.sustained && v.phase == VoicePhase::Held {
                v.sustained = false;
                v.phase = VoicePhase::Released;
                on_release(i);
            }
        }
    }

    /// Release every held voice (MIDI "all notes off"); `on_release` gets each index.
    pub fn all_notes_off(&mut self, mut on_release: impl FnMut(usize)) {
        self.forget_held();
        self.pedal = false;
        for (i, v) in self.voices.iter_mut().enumerate() {
            if v.phase == VoicePhase::Held {
                v.sustained = false;
                v.phase = VoicePhase::Released;
                on_release(i);
            }
        }
    }

    /// Free every voice at once and forget held keys (transport reset). The
    /// ended list is cleared too: a host that resets the plugin forgets its
    /// notes itself (CLAP `reset` kills every voice).
    pub fn reset(&mut self) {
        for v in &mut self.voices {
            v.phase = VoicePhase::Free;
            v.sustained = false;
            v.ended = false;
            v.level = 0.0;
            v.glide_left = 0;
        }
        self.held_len = 0;
        self.pedal = false;
        self.last_pitch = None;
        self.ended_head = 0;
        self.ended_len = 0;
        self.ended_dropped = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Alloc4 = VoiceAllocator<u32, 4>;

    fn fill(a: &mut Alloc4) {
        for n in [60, 62, 64, 65] {
            a.note_on(n, 100).unwrap();
        }
    }

    #[test]
    fn free_voices_go_first_in_index_order_and_note_off_releases() {
        let mut a = Alloc4::new(48_000.0);
        for (k, n) in [60u8, 62, 64].into_iter().enumerate() {
            let r = a.note_on(n, 100).unwrap();
            assert_eq!((r.voice, r.stolen, r.retrigger), (k, None, true));
        }
        assert_eq!(a.active(), 3);
        let off = a.note_off(62);
        assert_eq!(off.released, Some(1));
        assert_eq!(a.voice(1).unwrap().phase(), VoicePhase::Released);
        a.free(1);
        assert_eq!(a.note_on(70, 90).unwrap().voice, 1);
        assert_eq!(a.note_off(99), NoteOff::default());
    }

    #[test]
    fn oldest_policy_steals_the_oldest_held_voice() {
        let mut a = Alloc4::new(48_000.0);
        fill(&mut a);
        let r = a.note_on(72, 100).unwrap();
        assert_eq!((r.voice, r.stolen), (0, Some(60)));
        let r = a.note_on(73, 100).unwrap();
        assert_eq!((r.voice, r.stolen), (1, Some(62)));
    }

    #[test]
    fn quietest_policy_steals_the_lowest_level() {
        let mut a = Alloc4::new(48_000.0);
        a.set_policy(StealPolicy::Quietest);
        fill(&mut a);
        for (i, l) in [0.8, 0.6, 0.1, 0.5].into_iter().enumerate() {
            a.set_level(i, l);
        }
        let r = a.note_on(72, 100).unwrap();
        assert_eq!((r.voice, r.stolen), (2, Some(64)));
        // A tie on level goes to the older voice.
        for i in 0..4 {
            a.set_level(i, 0.3);
        }
        let r = a.note_on(73, 100).unwrap();
        assert_eq!(r.voice, 0);
    }

    #[test]
    fn same_note_policy_reuses_the_voice_playing_that_note() {
        let mut a = Alloc4::new(48_000.0);
        a.set_policy(StealPolicy::SameNote);
        fill(&mut a);
        // Repeated held note: same voice, no steal.
        let r = a.note_on(64, 80).unwrap();
        assert_eq!((r.voice, r.stolen, r.retrigger), (2, None, true));
        // A released tail of the same note is reused over a free/steal choice.
        a.note_off(65);
        let r = a.note_on(65, 80).unwrap();
        assert_eq!((r.voice, r.stolen), (3, None));
        // No same note: falls back to oldest.
        let r = a.note_on(90, 80).unwrap();
        assert_eq!((r.voice, r.stolen), (0, Some(60)));
    }

    #[test]
    fn same_held_note_retriggers_under_every_policy() {
        for p in [StealPolicy::Oldest, StealPolicy::Quietest, StealPolicy::SameNote] {
            let mut a = Alloc4::new(48_000.0);
            a.set_policy(p);
            fill(&mut a);
            let r = a.note_on(62, 100).unwrap();
            assert_eq!(r.voice, 1);
            assert_eq!(a.active(), 4);
        }
    }

    #[test]
    fn release_tails_are_stolen_before_held_voices() {
        for p in [StealPolicy::Oldest, StealPolicy::Quietest, StealPolicy::SameNote] {
            let mut a = Alloc4::new(48_000.0);
            a.set_policy(p);
            fill(&mut a);
            a.note_off(64); // voice 2 now a tail, younger than voice 0
            let r = a.note_on(80, 100).unwrap();
            assert_eq!((r.voice, r.stolen), (2, None), "{p:?}");
        }
    }

    #[test]
    fn sustain_pedal_defers_release() {
        let mut a = Alloc4::new(48_000.0);
        a.note_on(60, 100);
        a.set_sustain_pedal(true, |_| panic!());
        assert_eq!(a.note_off(60), NoteOff::default());
        assert_eq!(a.voice(0).unwrap().phase(), VoicePhase::Held);
        let mut got = Vec::new();
        a.set_sustain_pedal(false, |i| got.push(i));
        assert_eq!(got, vec![0]);
        assert_eq!(a.voice(0).unwrap().phase(), VoicePhase::Released);
    }

    #[test]
    fn mono_uses_last_note_priority_and_returns_to_the_older_key() {
        let mut a = Alloc4::new(48_000.0);
        a.set_mode(VoiceMode::Mono);
        let r = a.note_on(60, 100).unwrap();
        assert_eq!((r.voice, r.retrigger), (0, true));
        let r = a.note_on(64, 100).unwrap();
        assert_eq!((r.voice, r.retrigger, r.stolen), (0, true, Some(60)));
        assert_eq!(a.voice(0).unwrap().note(), 64);
        let off = a.note_off(64);
        assert_eq!((off.released, off.resumed), (None, Some(0)));
        assert_eq!(a.voice(0).unwrap().note(), 60);
        assert_eq!(a.note_off(60).released, Some(0));
        assert_eq!(a.active(), 1);
        assert_eq!(a.voice(1).unwrap().phase(), VoicePhase::Free);
    }

    #[test]
    fn legato_changes_pitch_without_retrigger_while_a_key_is_held() {
        let mut a = Alloc4::new(48_000.0);
        a.set_mode(VoiceMode::Legato);
        assert!(a.note_on(60, 100).unwrap().retrigger);
        let r = a.note_on(67, 100).unwrap();
        assert!(!r.retrigger);
        assert_eq!(a.voice(0).unwrap().pitch(), 67.0);
        a.note_off(67);
        assert_eq!(a.voice(0).unwrap().note(), 60);
        a.note_off(60);
        assert_eq!(a.voice(0).unwrap().phase(), VoicePhase::Released);
        assert!(a.note_on(62, 100).unwrap().retrigger, "new phrase after release retriggers");
    }

    #[test]
    fn glide_takes_exactly_the_set_time_and_lands_on_the_note() {
        let mut a = Alloc4::new(48_000.0);
        a.set_mode(VoiceMode::Legato);
        a.set_glide(0.1, GlideMode::Always);
        a.note_on(60, 100);
        assert_eq!(a.voice(0).unwrap().pitch(), 60.0);
        a.note_on(72, 100);
        let n = 4800;
        let v = a.voice_mut(0).unwrap();
        assert!(v.is_gliding());
        let mut last = v.pitch();
        for k in 1..=n {
            v.advance(1);
            assert!(v.pitch() >= last);
            last = v.pitch();
            if k < n {
                assert!(v.is_gliding() && v.pitch() < 72.0, "ended early at {k}");
            }
        }
        assert!(!v.is_gliding());
        assert_eq!(v.pitch(), 72.0);
        // Block advance matches.
        a.note_on(60, 100);
        let v = a.voice_mut(0).unwrap();
        v.advance(2400);
        assert!((v.pitch() - 66.0).abs() < 1e-3);
        v.advance(10_000);
        assert_eq!(v.pitch(), 60.0);
    }

    #[test]
    fn legato_only_glide_skips_the_first_note_of_a_phrase() {
        let mut a = Alloc4::new(48_000.0);
        a.set_mode(VoiceMode::Legato);
        a.set_glide(0.05, GlideMode::LegatoOnly);
        a.note_on(60, 100);
        a.note_off(60);
        a.free(0);
        a.note_on(72, 100);
        assert!(!a.voice(0).unwrap().is_gliding());
        a.note_on(79, 100);
        assert!(a.voice(0).unwrap().is_gliding());
    }

    #[test]
    fn velocity_zero_is_note_off_and_hostile_input_is_safe() {
        let mut a = Alloc4::new(f32::NAN);
        a.set_glide(f32::NAN, GlideMode::Always);
        a.note_on(60, 100);
        assert!(a.note_on(60, 0).is_none());
        assert_eq!(a.voice(0).unwrap().phase(), VoicePhase::Released);
        a.set_level(0, f32::NAN);
        a.set_level(99, 1.0);
        a.free(99);
        for n in 0..=255u8 {
            a.note_on(n, 255);
            a.note_off(n.wrapping_mul(3));
        }
        a.all_notes_off(|_| {});
        a.reset();
        assert_eq!(a.active(), 0);
        let mut z = VoiceAllocator::<(), 0>::new(48_000.0);
        assert!(z.note_on(60, 100).is_none());
        z.all_notes_off(|_| {});
    }

    #[test]
    fn per_voice_state_is_generic_and_untouched() {
        let mut a = VoiceAllocator::<Vec<f32>, 2>::with_state(48_000.0, |i| vec![i as f32; 3]);
        a.note_on(60, 100);
        a.voice_mut(0).unwrap().state.push(9.0);
        assert_eq!(a.voice(0).unwrap().state.len(), 4);
        assert_eq!(a.voice(1).unwrap().state, vec![1.0; 3]);
    }

    fn snapshot(a: &Alloc4, i: usize) -> [f32; 4] {
        let v = a.voice(i).unwrap();
        [v.pitch(), v.expression(Expression::Pressure), v.expression(Expression::Brightness), v.modulation(0)]
    }

    #[test]
    fn an_expression_for_one_note_id_changes_that_voice_only() {
        let mut a = Alloc4::new(48_000.0);
        a.set_expression_smoothing(0.0);
        let x = a.note_on_ref(NoteRef::new(101, 0, 0, 60), 100).unwrap().voice;
        let y = a.note_on_ref(NoteRef::new(102, 0, 0, 64), 100).unwrap().voice;
        let before = snapshot(&a, y);
        let target = NoteRef::new(101, -1, -1, -1);
        assert_eq!(a.note_expression(target, Expression::Tuning, 2.0), 1);
        assert_eq!(a.note_expression(target, Expression::Pressure, 0.75), 1);
        assert_eq!(a.note_expression(target, Expression::Brightness, 0.25), 1);
        assert_eq!(a.poly_modulation(target, 0, 3.0), 1);
        assert_eq!(snapshot(&a, x), [62.0, 0.75, 0.25, 3.0]);
        assert_eq!(snapshot(&a, y), before, "the other voice is untouched");
        // Negative control: an id no voice has changes nothing.
        let all = [snapshot(&a, x), snapshot(&a, y)];
        assert_eq!(a.note_expression(NoteRef::new(999, -1, -1, -1), Expression::Tuning, -7.0), 0);
        assert_eq!(a.poly_modulation(NoteRef::new(999, -1, -1, -1), 0, 9.0), 0);
        assert_eq!([snapshot(&a, x), snapshot(&a, y)], all);
        // Hostile values are refused.
        assert_eq!(a.note_expression(target, Expression::Pressure, f32::NAN), 0);
        assert_eq!(a.poly_modulation(target, 99, 1.0), 0);
        assert_eq!(a.note_expression(target, Expression::Tuning, 1.0e9), 1);
        assert_eq!(a.voice(x).unwrap().pitch(), 180.0, "clamped to +120 semitones");
        // Monophonic: NoteRef::ALL reaches every voice.
        assert_eq!(a.poly_modulation(NoteRef::ALL, 1, 0.5), 2);
        // The note-off by id releases its own voice.
        assert_eq!(a.note_off_ref(NoteRef::new(102, -1, -1, -1)).released, Some(y));
        assert_eq!(a.voice(x).unwrap().phase(), VoicePhase::Held);
    }

    #[test]
    fn without_note_ids_channel_and_key_route_and_mpe_channels_get_their_own_voices() {
        let mut a = Alloc4::new(48_000.0);
        a.set_expression_smoothing(0.0);
        // Two MPE notes of the same key on two member channels: two voices.
        let x = a.note_on_ref(NoteRef::midi(1, 60), 100).unwrap().voice;
        let y = a.note_on_ref(NoteRef::midi(2, 60), 100).unwrap().voice;
        assert_ne!(x, y);
        assert_eq!(a.note_expression(NoteRef::on_channel(2), Expression::Tuning, -1.0), 1);
        assert_eq!(a.voice(y).unwrap().pitch(), 59.0);
        assert_eq!(a.voice(x).unwrap().pitch(), 60.0);
        assert_eq!(a.note_expression(NoteRef::on_channel(5), Expression::Tuning, 4.0), 0);
        // A plain note-on (no channel) is still found by a plain note-off.
        let z = a.note_on(72, 90).unwrap().voice;
        assert_eq!(a.note_off(72).released, Some(z));
        assert_eq!(a.note_off_ref(NoteRef::midi(1, 60)).released, Some(x));
    }

    #[test]
    fn expressions_ramp_with_advance_and_reset_at_the_next_note() {
        let mut a = Alloc4::new(1_000.0);
        a.set_expression_smoothing(0.004);
        let v = a.note_on_ref(NoteRef::new(1, 0, 0, 60), 100).unwrap().voice;
        // Sent before the first sample: taken at once.
        a.note_expression(NoteRef::new(1, -1, -1, -1), Expression::Pressure, 0.5);
        assert_eq!(a.voice(v).unwrap().expression(Expression::Pressure), 0.5);
        a.voice_mut(v).unwrap().advance(1);
        a.note_expression(NoteRef::new(1, -1, -1, -1), Expression::Pressure, 1.0);
        assert_eq!(a.voice(v).unwrap().expression(Expression::Pressure), 0.5);
        a.voice_mut(v).unwrap().advance(2);
        assert_eq!(a.voice(v).unwrap().expression(Expression::Pressure), 0.75);
        a.voice_mut(v).unwrap().advance(2);
        assert_eq!(a.voice(v).unwrap().expression(Expression::Pressure), 1.0);
        a.note_off_ref(NoteRef::new(1, -1, -1, -1));
        a.free(v);
        let w = a.note_on_ref(NoteRef::new(2, 0, 0, 62), 100).unwrap().voice;
        assert_eq!(a.voice(w).unwrap().expression(Expression::Pressure), 0.0);
        assert_eq!(a.voice(w).unwrap().note_ref(), NoteRef::new(2, 0, 0, 62));
    }

    fn drain(a: &mut Alloc4) -> Vec<NoteRef> {
        std::iter::from_fn(|| a.pop_ended()).collect()
    }

    #[test]
    fn a_freed_voice_ends_its_note_once_and_a_held_one_does_not() {
        let mut a = Alloc4::new(48_000.0);
        let x = a.note_on_ref(NoteRef::new(11, 0, 3, 60), 100).unwrap().voice;
        let y = a.note_on_ref(NoteRef::new(12, 1, 4, 64), 100).unwrap().voice;
        // Negative control: held and released voices have not ended.
        assert!(drain(&mut a).is_empty());
        a.note_off_ref(NoteRef::new(11, -1, -1, -1));
        assert!(drain(&mut a).is_empty(), "a release tail has not ended");
        a.free(x);
        a.free(x);
        assert_eq!(drain(&mut a), vec![NoteRef::new(11, 0, 3, 60)], "id, port, channel and key, once");
        assert_eq!(a.voice(y).unwrap().phase(), VoicePhase::Held);
        assert!(drain(&mut a).is_empty());
        // reset forgets the list as well as the voices.
        a.free(y);
        a.reset();
        assert_eq!(a.ended_len(), 0);
    }

    #[test]
    fn a_stolen_or_retaken_voice_ends_the_note_it_played() {
        let mut a = Alloc4::new(48_000.0);
        for (id, key) in [(1, 60), (2, 62), (3, 64), (4, 65)] {
            a.note_on_ref(NoteRef::new(id, 0, 0, key), 100);
        }
        a.note_on_ref(NoteRef::new(5, 0, 0, 67), 100);
        assert_eq!(drain(&mut a), vec![NoteRef::new(1, 0, 0, 60)], "the oldest was stolen");
        // The same key and channel again with a new id retriggers the voice: the old id ends.
        a.note_on_ref(NoteRef::new(6, 0, 0, 67), 100);
        assert_eq!(drain(&mut a), vec![NoteRef::new(5, 0, 0, 67)]);
        // The same note again (no ids, same key): nothing ends.
        a.note_on(40, 100);
        drain(&mut a);
        a.note_on(40, 100);
        assert!(drain(&mut a).is_empty());
        // Mono: a new key takes voice 0 from the old one, but the old key is
        // still down: it has not ended. It ends when it is let go under the
        // top, and the top ends at the hand-over when it is let go.
        let mut m = Alloc4::new(48_000.0);
        m.set_mode(VoiceMode::Legato);
        m.note_on_ref(NoteRef::new(7, 0, 0, 60), 100);
        m.note_on_ref(NoteRef::new(8, 0, 0, 62), 100);
        assert!(drain(&mut m).is_empty(), "key 60 is held under key 62");
        m.note_off_ref(NoteRef::new(8, -1, -1, -1));
        assert_eq!(drain(&mut m), vec![NoteRef::new(8, 0, 0, 62)], "let go at the hand-over back to key 60");
        m.note_off_ref(NoteRef::new(7, -1, -1, -1));
        m.free(0);
        assert_eq!(drain(&mut m), vec![NoteRef::new(7, 0, 0, 60)]);
        assert_eq!(m.voice_info(), VoiceInfo::new(1, 4));
    }

    #[test]
    fn the_ended_list_is_bounded_and_voice_info_follows_the_limit() {
        let mut a = Alloc4::new(48_000.0);
        for n in 0..(4 + ENDED_CAPACITY as i32 + 10) {
            a.note_on_ref(NoteRef::new(n, 0, 0, 60), 100);
            a.free(0);
        }
        assert_eq!(a.ended_len(), 4 + ENDED_CAPACITY);
        assert_eq!(a.ended_dropped(), 10, "drops are counted");
        assert_eq!(a.pop_ended(), Some(NoteRef::new(0, 0, 0, 60)), "oldest first; the newest are dropped");
        assert_eq!(a.voice_info(), VoiceInfo::new(4, 4));
        a.set_max_voices(2);
        assert_eq!(a.voice_info(), VoiceInfo::new(2, 4));
    }

    fn id_only(id: i32) -> NoteRef {
        NoteRef::new(id, -1, -1, -1)
    }

    #[test]
    fn a_resumed_key_keeps_its_own_velocity_channel_id_and_pitch() {
        for mode in [VoiceMode::Mono, VoiceMode::Legato] {
            let mut a = Alloc4::new(48_000.0);
            a.set_mode(mode);
            let older = NoteRef::new(4, 0, 1, 60);
            let newer = NoteRef::new(5, 0, 2, 62);
            a.note_on_ref(older, 20);
            a.note_on_ref(newer, 120);
            let v = a.voice(0).unwrap();
            assert_eq!((v.note(), v.note_ref()), (62, newer), "{mode:?}");
            assert_eq!(a.note_off_ref(id_only(5)).resumed, Some(0), "{mode:?}");
            let v = a.voice(0).unwrap();
            assert_eq!(v.note(), 60, "{mode:?}");
            assert_eq!(v.note_ref(), older, "{mode:?}: the older key keeps its id and channel");
            assert_eq!(v.velocity(), 20.0 / 127.0, "{mode:?}: the older key keeps its velocity");
            assert_eq!(v.pitch(), 60.0, "{mode:?}");
            // The note that was let go ended at the hand-over, with its own id, once.
            assert_eq!(drain(&mut a), vec![newer], "{mode:?}");
            // A note-off by id alone ends the resumed key: no hang.
            assert_eq!(a.note_off_ref(id_only(4)).released, Some(0), "{mode:?}");
            a.free(0);
            assert_eq!(drain(&mut a), vec![older], "{mode:?}");
            assert_eq!(a.active(), 0, "{mode:?}");
        }
    }

    #[test]
    fn three_keys_deep_and_a_middle_key_let_go_first() {
        for mode in [VoiceMode::Mono, VoiceMode::Legato] {
            let mut a = Alloc4::new(48_000.0);
            a.set_mode(mode);
            let k1 = NoteRef::new(1, 0, 0, 60);
            let k2 = NoteRef::new(2, 0, 1, 62);
            let k3 = NoteRef::new(3, 0, 2, 64);
            a.note_on_ref(k1, 10);
            a.note_on_ref(k2, 20);
            a.note_on_ref(k3, 30);
            // The middle key up by key and channel: it ends, the top keeps sounding.
            assert_eq!(a.note_off_ref(NoteRef::midi(1, 62)), NoteOff::default(), "{mode:?}");
            assert_eq!(a.voice(0).unwrap().note_ref(), k3, "{mode:?}");
            assert_eq!(drain(&mut a), vec![k2], "{mode:?}");
            // The top key up by key alone: the oldest comes back as itself.
            assert_eq!(a.note_off(64).resumed, Some(0), "{mode:?}");
            let v = a.voice(0).unwrap();
            assert_eq!((v.note_ref(), v.velocity()), (k1, 10.0 / 127.0), "{mode:?}");
            assert_eq!(drain(&mut a), vec![k3], "{mode:?}");
            assert_eq!(a.note_off_ref(id_only(1)).released, Some(0), "{mode:?}");
            a.free(0);
            assert_eq!(drain(&mut a), vec![k1], "{mode:?}: every note ended once, with its own id");
        }
    }

    #[test]
    fn legato_with_the_pedal_a_key_still_down_keeps_sounding() {
        let mut a = Alloc4::new(48_000.0);
        a.set_mode(VoiceMode::Legato);
        a.set_sustain_pedal(true, |_| panic!());
        a.note_on(60, 100);
        assert_eq!(a.note_off(60), NoteOff::default(), "held by the pedal");
        a.note_on(62, 100); // legato change while the pedal holds the first note
        let mut released = Vec::new();
        a.set_sustain_pedal(false, |i| released.push(i));
        assert!(released.is_empty(), "key 62 is still down when the pedal lifts");
        assert_eq!(a.voice(0).unwrap().phase(), VoicePhase::Held);
        assert_eq!(a.voice(0).unwrap().note(), 62);
        assert_eq!(a.note_off(62).released, Some(0), "a key that is up ends");
        // And plain pedal holding still works in mono modes.
        let mut m = Alloc4::new(48_000.0);
        m.set_mode(VoiceMode::Mono);
        m.set_sustain_pedal(true, |_| panic!());
        m.note_on(60, 100);
        m.note_off(60);
        let mut got = Vec::new();
        m.set_sustain_pedal(false, |i| got.push(i));
        assert_eq!(got, vec![0]);
    }

    #[test]
    fn the_same_key_on_two_channels_is_two_held_keys_in_mono() {
        let mut a = Alloc4::new(48_000.0);
        a.set_mode(VoiceMode::Mono);
        a.note_on_ref(NoteRef::midi(1, 60), 30);
        a.note_on_ref(NoteRef::midi(2, 60), 90);
        assert_eq!(a.voice(0).unwrap().note_ref(), NoteRef::midi(2, 60));
        assert_eq!(a.note_off_ref(NoteRef::midi(2, 60)).resumed, Some(0));
        let v = a.voice(0).unwrap();
        assert_eq!(v.note_ref(), NoteRef::midi(1, 60), "the channel 1 key comes back");
        assert_eq!(v.velocity(), 30.0 / 127.0);
        assert_eq!(a.note_off(60).released, Some(0), "by key alone");
    }

    #[test]
    fn more_keys_than_the_stack_holds_drop_the_oldest_and_end_them_once() {
        let mut a = Alloc4::new(48_000.0);
        a.set_mode(VoiceMode::Mono);
        for n in 0..40i32 {
            a.note_on_ref(NoteRef::new(n, 0, 0, n as i16), 100);
        }
        assert_eq!(a.voice(0).unwrap().note(), 39);
        // The eight oldest were dropped from the 32-deep stack and ended, in order.
        assert_eq!(drain(&mut a), (0..8).map(|n| NoteRef::new(n, 0, 0, n as i16)).collect::<Vec<_>>());
        assert_eq!(a.note_off_ref(id_only(39)).resumed, Some(0));
        assert_eq!(a.voice(0).unwrap().note_ref(), NoteRef::new(38, 0, 0, 38));
        // A dropped key's later note-off matches nothing and hangs nothing.
        assert_eq!(a.note_off_ref(id_only(0)), NoteOff::default());
        let mut released = Vec::new();
        a.all_notes_off(|i| released.push(i));
        assert_eq!(released, vec![0]);
        a.free(0);
        let mut ended = drain(&mut a);
        ended.sort_by_key(|r| r.id);
        assert_eq!(ended, (8..40).map(|n| NoteRef::new(n, 0, 0, n as i16)).collect::<Vec<_>>(), "each kept note ends once");
        assert_eq!(a.active(), 0);
    }

    #[test]
    fn retriggering_a_held_key_replaces_it_and_ends_the_old_note() {
        let mut a = Alloc4::new(48_000.0);
        a.set_mode(VoiceMode::Legato);
        a.note_on_ref(NoteRef::new(1, 0, 0, 60), 40);
        a.note_on_ref(NoteRef::new(2, 0, 0, 62), 50);
        // Key 60 struck again under a new id while 62 sounds: 60 takes over as the new note.
        a.note_on_ref(NoteRef::new(3, 0, 0, 60), 90);
        let v = a.voice(0).unwrap();
        assert_eq!((v.note_ref(), v.velocity()), (NoteRef::new(3, 0, 0, 60), 90.0 / 127.0));
        assert_eq!(drain(&mut a), vec![NoteRef::new(1, 0, 0, 60)], "the replaced note ends; key 62 is still held");
        assert_eq!(a.note_off_ref(id_only(3)).resumed, Some(0));
        assert_eq!(a.voice(0).unwrap().note_ref(), NoteRef::new(2, 0, 0, 62));
        assert_eq!(a.voice(0).unwrap().velocity(), 50.0 / 127.0);
    }

    #[test]
    fn changing_mode_while_keys_are_held_ends_the_forgotten_ones_once() {
        let mut a = Alloc4::new(48_000.0);
        a.set_mode(VoiceMode::Mono);
        a.note_on_ref(NoteRef::new(1, 0, 0, 60), 100);
        a.note_on_ref(NoteRef::new(2, 0, 0, 62), 100);
        a.set_mode(VoiceMode::Poly);
        assert_eq!(drain(&mut a), vec![NoteRef::new(1, 0, 0, 60)], "the key under the sounding one is forgotten and ends");
        assert_eq!(a.voice(0).unwrap().phase(), VoicePhase::Held, "the sounding voice is untouched");
        assert_eq!(a.note_off_ref(id_only(2)).released, Some(0), "and its note-off still works");
        a.free(0);
        assert_eq!(drain(&mut a), vec![NoteRef::new(2, 0, 0, 62)]);
        // Poly to mono with a voice sounding on voice 0: its note-off still ends it.
        a.note_on_ref(NoteRef::new(3, 0, 0, 65), 100);
        a.set_mode(VoiceMode::Mono);
        assert_eq!(a.note_off_ref(id_only(3)).released, Some(0));
    }

    #[test]
    fn expressions_follow_the_sounding_note_across_a_legato_resume() {
        let mut a = Alloc4::new(48_000.0);
        a.set_expression_smoothing(0.0);
        a.set_mode(VoiceMode::Legato);
        a.note_on_ref(NoteRef::new(1, 0, 0, 60), 100);
        assert_eq!(a.note_expression(id_only(1), Expression::Pressure, 0.7), 1);
        assert_eq!(a.note_expression(id_only(1), Expression::Tuning, 2.0), 1);
        assert_eq!(a.poly_modulation(id_only(1), 0, 0.4), 1);
        a.note_on_ref(NoteRef::new(2, 0, 0, 62), 100);
        let v = a.voice(0).unwrap();
        assert_eq!(v.expression(Expression::Pressure), 0.0, "the new note starts neutral");
        assert_eq!(v.pitch(), 62.0, "without the older note's tuning");
        assert_eq!(a.note_expression(id_only(1), Expression::Pressure, 0.1), 0, "the held note is not sounding");
        assert_eq!(a.note_expression(id_only(2), Expression::Pressure, 0.3), 1);
        a.note_off_ref(id_only(2));
        let v = a.voice(0).unwrap();
        assert_eq!(v.expression(Expression::Pressure), 0.7, "the resumed note has its own pressure back");
        assert_eq!(v.modulation(0), 0.4);
        assert_eq!(v.pitch(), 62.0, "60 plus its own tuning");
        // Mono retriggers instead: a resumed key starts neutral, like a note-on.
        let mut m = Alloc4::new(48_000.0);
        m.set_expression_smoothing(0.0);
        m.set_mode(VoiceMode::Mono);
        m.note_on_ref(NoteRef::new(1, 0, 0, 60), 100);
        m.note_expression(id_only(1), Expression::Pressure, 0.7);
        m.note_on_ref(NoteRef::new(2, 0, 0, 62), 100);
        m.note_off_ref(id_only(2));
        assert_eq!(m.voice(0).unwrap().expression(Expression::Pressure), 0.0);
    }

    #[test]
    fn legato_hand_over_ramps_expressions_instead_of_jumping() {
        // 4 samples of smoothing at 1 kHz, as in expressions_ramp_with_advance.
        let mut a = Alloc4::new(1_000.0);
        a.set_expression_smoothing(0.004);
        a.set_mode(VoiceMode::Legato);
        a.note_on_ref(NoteRef::new(1, 0, 0, 60), 100);
        // Before the first sample: taken at once. Volume's neutral is 1.
        a.note_expression(id_only(1), Expression::Pressure, 1.0);
        a.note_expression(id_only(1), Expression::Volume, 0.25);
        a.poly_modulation(id_only(1), 0, 1.0);
        a.voice_mut(0).unwrap().advance(4);
        assert_eq!(a.voice(0).unwrap().expression(Expression::Pressure), 1.0);
        // Legato change: the new note is neutral, reached by ramp, not by jump.
        a.note_on_ref(NoteRef::new(2, 0, 0, 62), 100);
        let steps: Vec<[f32; 3]> = (0..4)
            .map(|_| {
                a.voice_mut(0).unwrap().advance(1);
                let v = a.voice(0).unwrap();
                [v.expression(Expression::Pressure), v.expression(Expression::Volume), v.modulation(0)]
            })
            .collect();
        assert_eq!(steps, vec![[0.75, 0.4375, 0.75], [0.5, 0.625, 0.5], [0.25, 0.8125, 0.25], [0.0, 1.0, 0.0]]);
        // Resume: back to the older note's targets, again by ramp.
        a.note_off_ref(id_only(2));
        let steps: Vec<f32> = (0..4)
            .map(|_| {
                a.voice_mut(0).unwrap().advance(1);
                a.voice(0).unwrap().expression(Expression::Pressure)
            })
            .collect();
        assert_eq!(steps, vec![0.25, 0.5, 0.75, 1.0]);
        assert_eq!(a.voice(0).unwrap().expression(Expression::Volume), 0.25);
        // Mid-ramp: start a ramp to 0, change legato halfway. What is stored
        // for the older key is its target (0), and the new key ramps from the
        // value reached, not from 1 and not by a jump.
        a.note_expression(id_only(1), Expression::Pressure, 0.0);
        a.voice_mut(0).unwrap().advance(2);
        assert_eq!(a.voice(0).unwrap().expression(Expression::Pressure), 0.5);
        a.note_on_ref(NoteRef::new(3, 0, 0, 64), 100);
        a.voice_mut(0).unwrap().advance(2);
        assert_eq!(a.voice(0).unwrap().expression(Expression::Pressure), 0.25, "halfway from 0.5 to neutral 0");
        a.voice_mut(0).unwrap().advance(2);
        assert_eq!(a.voice(0).unwrap().expression(Expression::Pressure), 0.0);
        // Smoothing 0: at once, as any expression change then.
        let mut z = Alloc4::new(48_000.0);
        z.set_expression_smoothing(0.0);
        z.set_mode(VoiceMode::Legato);
        z.note_on_ref(NoteRef::new(1, 0, 0, 60), 100);
        z.note_expression(id_only(1), Expression::Pressure, 0.7);
        z.note_on_ref(NoteRef::new(2, 0, 0, 62), 100);
        assert_eq!(z.voice(0).unwrap().expression(Expression::Pressure), 0.0);
        z.note_off_ref(id_only(2));
        assert_eq!(z.voice(0).unwrap().expression(Expression::Pressure), 0.7);
    }

    #[test]
    fn a_voice_freed_while_its_key_is_down_reports_each_note_once() {
        // Mono: the older key starts again after the top key, as before, but
        // is not reported a second time.
        let mut a = Alloc4::new(48_000.0);
        a.set_mode(VoiceMode::Mono);
        let ka = NoteRef::new(1, 0, 0, 60);
        let kb = NoteRef::new(2, 0, 0, 62);
        a.note_on_ref(ka, 100);
        a.free(0); // the sound ended by itself (a one-shot, an idle envelope)
        assert_eq!(drain(&mut a), vec![ka]);
        a.note_on_ref(kb, 100);
        assert_eq!(a.note_off_ref(id_only(2)).resumed, Some(0));
        assert_eq!(a.voice(0).unwrap().phase(), VoicePhase::Held, "the older key starts again");
        assert_eq!(a.voice(0).unwrap().note_ref(), ka);
        assert_eq!(drain(&mut a), vec![kb]);
        assert_eq!(a.note_off_ref(id_only(1)).released, Some(0));
        a.free(0);
        assert!(drain(&mut a).is_empty(), "key 60 was already reported when its voice ended by itself");
        assert_eq!(a.active(), 0);

        // Legato: no new attack on a voice that ended by itself, and never
        // `resumed` for a silent voice. The older key stays held, silent,
        // and is reported when its own key goes up.
        let mut a = Alloc4::new(48_000.0);
        a.set_mode(VoiceMode::Legato);
        a.note_on_ref(ka, 80);
        a.note_on_ref(kb, 90);
        a.free(0);
        assert_eq!(drain(&mut a), vec![kb]);
        assert_eq!(a.note_off_ref(id_only(2)), NoteOff::default(), "no resume on a silent voice");
        assert_eq!(a.voice(0).unwrap().phase(), VoicePhase::Free);
        assert!(drain(&mut a).is_empty());
        assert_eq!(a.note_off_ref(id_only(1)), NoteOff::default());
        assert_eq!(drain(&mut a), vec![ka], "the older key is reported, once, when its key goes up");
        a.free(0);
        assert!(drain(&mut a).is_empty());
        // But if a newer key sounds first, letting it go resumes the older
        // key on the sounding voice as usual.
        let mut a = Alloc4::new(48_000.0);
        a.set_mode(VoiceMode::Legato);
        a.note_on_ref(ka, 80);
        a.note_on_ref(kb, 90);
        a.free(0);
        assert_eq!(drain(&mut a), vec![kb]);
        a.note_off_ref(id_only(2));
        let kc = NoteRef::new(3, 0, 0, 64);
        a.note_on_ref(kc, 70);
        assert_eq!(a.note_off_ref(id_only(3)).resumed, Some(0));
        let v = a.voice(0).unwrap();
        assert_eq!(v.phase(), VoicePhase::Held);
        assert_eq!((v.note_ref(), v.velocity()), (ka, 80.0 / 127.0));
        assert_eq!(drain(&mut a), vec![kc]);
    }

    #[test]
    fn random_mono_legato_sequences_report_every_started_note_exactly_once() {
        // A fixed-seed xorshift: the same sequences every run, no dependency.
        let mut rng = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        for seq in 0..200 {
            let mut a = Alloc4::new(48_000.0);
            a.set_mode(VoiceMode::Mono);
            let mut started: Vec<NoteRef> = Vec::new();
            let mut reported: Vec<NoteRef> = Vec::new();
            let drain_into = |a: &mut Alloc4, reported: &mut Vec<NoteRef>| {
                while let Some(n) = a.pop_ended() {
                    assert!(!reported.contains(&n), "seq {seq}: {n:?} reported twice");
                    reported.push(n);
                }
            };
            for _ in 0..40 {
                match next() % 10 {
                    0..=3 => {
                        let id = started.len() as i32;
                        let channel = (next() % 3) as i16;
                        let key = [60i16, 62, 64][(next() % 3) as usize];
                        let r = NoteRef::new(id, 0, channel, key);
                        if a.note_on_ref(r, 100).is_some() {
                            started.push(r);
                        }
                    }
                    4 if !started.is_empty() => {
                        let r = started[(next() % started.len() as u64) as usize];
                        let off = a.note_off_ref(id_only(r.id));
                        if off.resumed.is_some() {
                            assert_eq!(a.voice(0).unwrap().phase(), VoicePhase::Held, "seq {seq}: resumed a silent voice");
                        }
                    }
                    5 if !started.is_empty() => {
                        let r = started[(next() % started.len() as u64) as usize];
                        a.note_off_ref(NoteRef::midi(r.channel.max(0) as u8, r.key as u8));
                    }
                    6 => {
                        a.note_off([60u8, 62, 64][(next() % 3) as usize]);
                    }
                    7 => a.set_sustain_pedal(next() % 2 == 0, |_| {}),
                    8 => match next() % 3 {
                        0 => a.free(0),
                        1 => a.all_notes_off(|_| {}),
                        _ => a.set_mode(if a.mode() == VoiceMode::Mono { VoiceMode::Legato } else { VoiceMode::Mono }),
                    },
                    _ => a.voice_mut(0).unwrap().advance(8),
                }
                drain_into(&mut a, &mut reported);
            }
            // Let go of everything, lift the pedal, free the voice.
            for r in &started {
                a.note_off_ref(id_only(r.id));
            }
            a.set_sustain_pedal(false, |_| {});
            a.all_notes_off(|_| {});
            a.free(0);
            drain_into(&mut a, &mut reported);
            assert_eq!(a.voice(0).unwrap().phase(), VoicePhase::Free, "seq {seq}: a voice hangs");
            reported.sort_by_key(|r| r.id);
            let mut want = started.clone();
            want.sort_by_key(|r| r.id);
            assert_eq!(reported, want, "seq {seq}: every started note reported exactly once, nothing else");
        }
    }

    #[test]
    fn notes_without_ids_struck_again_still_end() {
        // MIDI has no note ids: the same key struck again is the same `NoteRef`.
        // In any order, a note ends at most as often as it was struck, and at
        // least once after it was struck last.
        const MODES: [VoiceMode; 3] = [VoiceMode::Mono, VoiceMode::Legato, VoiceMode::Poly];
        let mut rng = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move |n: u64| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng >> 16) % n
        };
        for seq in 0..2_000 {
            let mut a = Alloc4::new(48_000.0);
            a.set_mode(MODES[seq % 3]);
            let (mut struck, mut ended, mut open) = ([0u32; 3], [0u32; 3], [false; 3]);
            for step in 0..60 {
                let k = next(3) as usize;
                let key = NoteRef::midi(0, [60u8, 62, 64][k]);
                match if step < 50 { next(10) } else { 10 } {
                    0..=3 => {
                        a.note_on_ref(key, 100);
                        (struck[k], open[k]) = (struck[k] + 1, true);
                    }
                    4..=6 => {
                        a.note_off_ref(key);
                    }
                    7 => a.set_sustain_pedal(next(2) == 0, |_| {}),
                    8 => a.free(next(4) as usize),
                    9 => a.set_mode(MODES[next(3) as usize]),
                    _ => {
                        a.set_sustain_pedal(false, |_| {});
                        a.all_notes_off(|_| {});
                        (0..4).for_each(|v| a.free(v));
                    }
                }
                while let Some(n) = a.pop_ended() {
                    let i = [60i16, 62, 64].iter().position(|&x| x == n.key).unwrap();
                    (ended[i], open[i]) = (ended[i] + 1, false);
                    assert!(ended[i] <= struck[i], "seq {seq} step {step}: {n:?} ended more often than it was struck");
                }
            }
            assert_eq!(open, [false; 3], "seq {seq}: a struck note never ended");
        }
    }

    #[test]
    fn every_voice_of_a_large_allocator_can_end_in_one_block() {
        // 128 voices released together: a 64-entry list lost half the NOTE_ENDs.
        let mut a = VoiceAllocator::<(), 128>::new(48_000.0);
        for n in 0..128 {
            a.note_on_ref(NoteRef::new(n, 0, 0, n as i16), 100);
        }
        for v in 0..128 {
            a.free(v);
        }
        assert_eq!(a.ended_len(), 128);
        assert_eq!(a.ended_dropped(), 0);
    }
}
