# `openplugin-core`: RT primitives, MIDI, and MPE

## Purpose

Real-time primitives (`ParamPlane`/`ParamCursor`, `Seqlock`, `spsc`, `worker`, `OnePole`, `SampleRamp`, `Channels`/`ChannelsMut`, `DenormalGuard`), MIDI 1.0/MPE parsing and delivery, Standard MIDI file reading and writing (`midi_file`), per-note `Expression`/`NoteRef`, and `HostNotifier`.

**Crate / feature:** `openplugin-core` (always on). The separate `automation` feature is optional and outside the 1.0 API guarantee.

## Example

```rust
use openplugin_core::worker::loader;
use openplugin_core::{MeterFrame, Seqlock};
use std::sync::Arc;

// 1. Audio thread publishes a Copy snapshot; editor thread reads without locking.
let meters = Arc::new(Seqlock::new(MeterFrame::SILENT));
let mut frame = MeterFrame::SILENT;
frame.output_db = [-6.0, -6.0];
meters.publish(frame); // audio thread: lock-free, no alloc
let shown = meters.read(); // editor thread: may spin during publish
assert_eq!(shown.output_db, [-6.0, -6.0]);

// 2. Heavy assets load off the audio thread; Slot swaps pointers and retires old values.
let (mut loader, mut slot) = loader::<Vec<f32>>(vec![0.0; 4], 4);
loader.submit(|| vec![1.0, 2.0, 3.0, 4.0]).unwrap(); // main thread
loader.wait_idle(std::time::Duration::from_secs(5));
if slot.poll() {
    // audio thread: lock-free, no alloc, no drop
    assert_eq!(slot.get(), &[1.0, 2.0, 3.0, 4.0]);
}
// Drop `slot` on the main thread when the plugin instance is destroyed.
```

## Pitfalls

- **`ParamPlane::store` vs `ParamCursor::pull`:** Editor/host threads write clamped bits with `ParamPlane::store` (or `store_id`); only the audio thread calls `ParamCursor::pull` to apply changed slots via `Plugin::set_param_index`. Call `ParamCursor::invalidate` after `prepare` so DSP rebuilds pick up current values.
- **`Seqlock` rules:** Single-writer only (two concurrent `publish` calls can tear data) and `T: Copy`. `publish` never blocks or allocates; `read` spins while a write is in progress, so call `read` only from the editor/non-RT thread.
- **`worker::Slot` & `QueueFull`:** `Slot::poll` never allocates, locks, parks, or drops values on the audio thread—if the return queue is full it keeps the old value and retries next block. `Slot::poll_held`/`held`/`release_held` keep a replaced value in one of `HELD_SLOTS` preallocated hold slots for audio-side readers before its return to the worker (none free on the audio side; full hold slots defer the next swap). Drop `Slot` on the main thread (dropping it drops the live `T` and any held values). Every queue is bounded: `Loader::submit` returns `Err(QueueFull)` instead of blocking.
- **`DenormalGuard` scope:** Format entries already hold a `DenormalGuard` around audio callbacks (unless `Plugin::flush_denormals` opts out). It is `!Send` and restores the previous FP register on drop (including during unwind).
- **`note_on_ref` vs `note_on_channel`:** Bridges call `Plugin::note_on_ref` / `note_off_ref`. By default, `note_on_ref` delegates to `note_on_channel` (clamped channel `0..=15`) which delegates to `note_on`; `note_off_ref` delegates directly to `note_off` (ignoring release velocity; wildcard key `-1` becomes `255`).
- **`MpeReceiver` running status & velocity 0:** `MpeReceiver::receive` expects a complete `[u8; 3]` message and silently drops bytes with status `< 0x80` (no running status—parse raw byte streams with `midi::Parser` first). On zone channels, note-on velocity `0` becomes `MpeEvent::NoteOff { velocity: 64 }`; on non-zone channels (and in `midi::Parser`), it stays `NoteOn` with `velocity: 0`.
- **Long MIDI (`midi_long`, `pull_midi_long`):** a whole SysEx (`F0`, data bytes below `0x80`, `F7`) of at most `midi::LONG_MAX` = 8192 bytes, both ends counted; a longer or malformed one is dropped whole, never cut. Every SysEx goes this way, also one of two or three bytes (`midi::deliver` sends those to `midi_long`); the default `midi_long` passes those on to `midi`, so override it to keep them apart. The slice `midi_long` gets is only valid during the call. `pull_midi_long` returns bytes the plugin already holds; `midi::LongQueue` keeps them without allocating after `new`. See [../FORMATS.md](../FORMATS.md#long-midi).
- **ARA 2 (`ara`):** `Plugin::set_ara` receives the host's document link for random-access audio sources, playback regions, and archive data; see [../ARA.md](../ARA.md).
- **MIDI files (`midi_file`):** `read` and `write` handle format 0 and 1 files off the audio thread and keep the file's own format, division, and absolute ticks; they allocate, so never call them from `process`. After the declared number of tracks, fewer than 8 trailing bytes are ignored; 8 or more are read as another chunk. Format 2, truncated files, a header track count that does not match the tracks present, tracks without End of Track, and other malformed input are refused; writing refuses a tick step over `0x0FFFFFFF`, format 0 with more than one track, and events the format cannot hold. Tempo and time signature with their specification lengths of 3 and 4 bytes get their own variants; a wrong-length tempo or time signature, and every other meta event including key signature, is kept as `EventKind::Meta` with its type and bytes, never dropped.

## API

<!-- BEGIN:GENERATED api -->
### `plane`
Lock-free parameter plane

- `ParamPlane` (struct) — Shared parameter bits
- `ParamCursor` (struct) — Remembers the bits last applied to the plugin

### `seqlock`
Single-writer seqlock for a `Copy` snapshot

- `Seqlock` (struct) — A `Copy` snapshot one thread publishes and any number read, without a lock: how a plugin hands…

### `spsc`
Fixed-capacity single-producer, single-consumer queue

- `Producer` (struct) — The sending end of a `channel`
- `Consumer` (struct) — The receiving end of a `channel`
- Functions: `channel`

### `worker`
Load heavy things off the audio thread

- `QueueFull` (struct) — A job could not be queued because the queue is full
- `Step` (enum) — What one call of `Task::work` did
- `Task` (trait) — A loader's background half, for an `Executor` to run on its own thread
  - Required: `work`
- `Waker` (trait) — Wakes a task
  - Required: `wake`, `detach`
- `Executor` (trait) — A way to run loader tasks other than on a thread of their own
  - Required: `spawn`
- `Loader` (struct) — The main-thread half: submits jobs to the background worker
- `Slot` (struct) — The audio-thread half: owns the live value and picks up new ones
- Functions: `with_executor`, `loader`
- Constants: `HELD_SLOTS`

### `smooth`
One-pole parameter smoother

- `OnePole` (struct) — A one-pole low-pass on a control value: each sample moves a fixed share of the way to the target

### `ramp`
Sample-accurate parameter ramp

- `SampleRamp` (struct) — One parameter across one block

### `channels`
Channel slices over buffers a host owns, for `crate::Plugin::process`

- `ChannelsMut` (struct) — One mutable slice per buffer, at most `MAX_AUDIO_CHANNELS` of them (the rest are left out)
- `Channels` (struct) — One shared slice per buffer, at most `MAX_AUDIO_CHANNELS` of them

### `denormal`
Flush-to-zero for the current thread: `DenormalGuard`

- `DenormalGuard` (struct) — Flush-to-zero for the lifetime of the value, on the current thread

### `midi`
MIDI 1.0 byte parser

- `U7` (struct) — 7-bit data value
- `Channel` (struct) — Channel index 0..15
- `LongQueue` (struct) — Long messages with their block offsets, in a buffer made once: `push`, `get` and `clear` never…
- `Message` (enum) — One decoded message
- `MidiError` (enum) — Why `Parser::pull` rejected a buffer
- `Parser` (struct) — Running-status cursor
- Functions: `is_long`, `deliver`
- Constants: `PITCH_BEND_CENTER`, `LONG_MAX`, `LONG_QUEUE_BYTES`, `LONG_QUEUE_MESSAGES`

### `midi_file`
Standard MIDI Files (SMF formats 0 and 1), read and written off the audio thread

- `Division` (enum) — SMF time division: ticks per quarter note, or SMPTE frames per second
- `Event` (struct) — An event in a track, at an absolute tick from the start of the track
- `EventKind` (enum) — What one event holds
- `Track` (struct) — One track of a Standard MIDI File
- `MidiFile` (struct) — A Standard MIDI File: format 0 or 1, its time division, and its tracks
- `MidiFileError` (enum) — Why `read` or `write` refused a MIDI file
- Functions: `read`, `write`

### `mpe`
MPE (MIDI Polyphonic Expression) over MIDI 1.0, turned into per-note events

- `MpeZones` (struct) — Member channel counts of the two zones (2.1.1)
- `Zone` (enum) — Lower (master channel 1) or Upper (master channel 16)
- `ZoneChannel` (struct) — Where a channel sits in a zone
- `MpeEvent` (enum) — What the receiver hands on, in order
- `MpeReceiver` (struct) — Turns an MPE MIDI stream into note and expression events
- Functions: `bend_unit`, `deliver`, `receive_into`, `receive_note_into`
- Constants: `MEMBER_BEND_RANGE`, `MASTER_BEND_RANGE`, `MAX_BEND_RANGE`, `TIMBRE_REST`

### `expression`
Per-note expression and polyphonic modulation

- `NoteRef` (struct) — Which note an event is for
- `Expression` (enum) — One per-note expression
- `ExpressionSet` (struct) — A set of `Expression`s, one bit per CLAP id
- `VoiceInfo` (struct) — What a plugin tells a host about its voices (CLAP `voice-info`)

### `notify`
Telling the host that something it read from the plugin has changed

- `HostNotifier` (struct) — The plugin's handle for telling its host about changes

### `ara`
ARA 2 (Audio Random Access): what an ARA host tells a plugin about its audio, and the plugin's own…

- `DocumentKey` (struct) — A document, as the format entry numbers it: unique in the process while it runs, not stored anywhere
- `SourceKey` (struct) — An audio source, as the format entry numbers it: unique in the process while it runs, not stored…
- `RegionKey` (struct) — A playback region, as the format entry numbers it: unique in the process while it runs, not stored…
- `SequenceKey` (struct) — A region sequence (a track lane of the host), as the format entry numbers it
- `Source` (struct) — One audio source of the document
- `Region` (struct) — One playback region: a stretch of a source placed on the song timeline
- `Role` (enum) — A role the host binds an instance to
- `Roles` (struct) — The roles an instance holds
- `Event` (enum) — What changed
- `Document` (struct) — A snapshot of one document: its sources, regions and the plugin's archive data, as they were when…
- `Link` (struct) — One instance's view of ARA: the document it is bound to, its roles, the regions of each role, and…
- Functions: `sample_at`
- Constants: `MAX_ARCHIVE`, `MAX_DATA`
<!-- END:GENERATED -->
