# `openplugin-dsp`: Synthesis

## Purpose

ADSR/AHDSR envelopes, PolyBLEP/BLAMP band-limited oscillators, mip-mapped wavetables, voice allocation with stealing, glide, mono/legato and per-note expression, and a key- and velocity-zoned sampler (`sampler`).

**Cargo feature:** `synth` on `openplugin-dsp` (pulls `fft`); via `openplugin`: `dsp-synth`. The sampler module has its own feature `sampler` (`synth` + `oversampling` + `samples`); via `openplugin`: `dsp-sampler` (also in `full` / `dsp-full`).

## Example

```rust
use openplugin_dsp::{Adsr, BandlimitedOsc, BlWave, VoiceAllocator};

struct SynthVoice {
    osc: BandlimitedOsc,
    env: Adsr,
}

let sr = 48_000.0;
let mut alloc: VoiceAllocator<SynthVoice, 8> = VoiceAllocator::with_state(sr, |_| {
    let mut env = Adsr::new(sr);
    env.set_adsr(0.01, 0.1, 0.7, 0.2);
    SynthVoice { osc: BandlimitedOsc::new(BlWave::Saw), env }
});

// Note-on: trigger envelope (reset oscillator phase if desired).
if let Some(a) = alloc.note_on(60, 100) {
    if a.retrigger {
        let v = alloc.voice_mut(a.voice).unwrap();
        v.state.env.gate_on();
        v.state.osc.reset();
    }
}

// Per-sample render loop: advance glide/expressions, sum active voices, free idle tails.
let mut out = [0.0f32; 64];
for s in &mut out {
    for i in 0..8 {
        let (sample, idle) = {
            let v = alloc.voice_mut(i).unwrap();
            if v.is_free() {
                continue;
            }
            v.advance(1);
            let level = v.state.env.next();
            let sample = v.state.osc.next(v.hz(), sr) * level * v.velocity();
            (sample, !v.state.env.is_active())
        };
        *s += sample;
        if idle {
            alloc.free(i);
        }
    }
}

// Note-off: enter release stage; free when envelope reaches Idle.
if let Some(i) = alloc.note_off(60).released {
    alloc.voice_mut(i).unwrap().state.env.gate_off();
}

// Drain ended notes each block (forward through `Plugin::pull_note_end`).
while let Some(_note) = alloc.pop_ended() {}
```

## Pitfalls

- **Avoid deprecated types:** use `BandlimitedOsc`, `WavetableOsc`, and `VoiceAllocator` — not the deprecated `Oscillator`, `Wave`, `SampleVoice`, or `Polyphony` (kept only for 1.x compatibility).
- **Pre-build wavetables off the audio thread:** `WavetableSet::from_cycle` (and preset constructors) allocate and run FFTs. Build in `prepare` or on a background worker via `openplugin_core::worker::loader`; `WavetableOsc::next` is allocation-free.
- **Drain ended notes every block:** pop finished `NoteRef`s via `VoiceAllocator::pop_ended` and forward them through `Plugin::pull_note_end` for CLAP `CLAP_EVENT_NOTE_END`.
- **Check `ended_dropped`:** the ended-note ring holds `N + ENDED_CAPACITY` entries. If bursts of steals/releases exceed capacity before draining, extras are dropped and counted by `VoiceAllocator::ended_dropped`.
- **Per-note expression routing:** `VoiceAllocator::note_expression` and `poly_modulation` match sounding voices by `NoteRef` (host note id when both sides have one, otherwise port/channel/key with `-1` wildcards).
- **RT allocation:** `VoiceAllocator::new`/`with_state` allocates the ended-note ring once; all note, expression, and `Adsr`/`BandlimitedOsc` calls are allocation-free and sanitize NaN/infinity.
- **Sampler maps and buffers:** build `ZoneMap::new(zones)` and decode `samples::decode` off the audio thread (`ZoneError` for bad key/velocity/sample/loop ranges or empty samples). `SampleZone` holds `Arc<Samples>` (e.g. from a `SharedCache<Samples>`), so buffers are shared, never copied per voice. Hand maps to a running `Sampler` through `worker::loader` + `Slot`: `process` polls without allocating or freeing; retired maps are dropped on the worker thread. At a map swap, sounding layers and tails finish on the map they started with (pitch unchanged, no click); notes started after the swap play the new map. Old maps stay in `Slot` hold slots (`HELD_SLOTS` at most) until unreferenced, then go back to the worker; a full hold pool defers taking the next map to a later `process`.
- **Sampler limits and loops:** `VoiceAllocator` still decides starts, steals and releases; notes or velocities outside every zone take no voice. Overlapping zones on one note sound together up to `MAX_ZONES_PER_NOTE` (4) layers per note voice. Loops loop through ADSR release; a non-looped sample ends and frees its voice. Stolen voices crossfade through 64-sample tail fades and the voice is kept until those tails finish. Past `MAX_EVENTS` (256) queued events in a block, the oldest queued event applies at once and the new one queues, so order is kept. See `docs/DSP_COOKBOOK.md` ("Samples") and `examples/sampler` for measured pitch-up aliasing and CPU load.
- **PolyBLEP latency:** `BandlimitedOsc` outputs `latency()` samples late (1–4 samples for `BlepOrder::Two`..`Eight`) to apply centered BLEP/BLAMP residuals for hard sync and PWM.

## API

<!-- BEGIN:GENERATED api -->
### `adsr` [feature: synth]
ADSR and AHDSR envelope generator

- `Curve` (enum) — Shape of a stage
- `RetriggerMode` (enum) — What `gate_on` does while the gate is held
- `Stage` (enum) — Current stage
- `Gate` (enum) — A gate event for `Adsr::process`
- `Adsr` (struct) — ADSR (hold of zero) or AHDSR envelope
- `Ahdsr` (type) — An AHDSR is an `Adsr` with a non-zero hold

### `blosc` [feature: synth]
Band-limited oscillators: saw, square, pulse (PWM) and triangle, with hard sync

- `BlepOrder` (enum) — Which residual kernel to use: the B-spline width in samples
- `BlWave` (enum) — Waveform of a `BandlimitedOsc`
- `BandlimitedOsc` (struct) — A band-limited oscillator
- Functions: `blep_residual`, `blamp_residual`

### `wavetable` [feature: synth]
Mip-mapped wavetable oscillator

- `WavetableError` (enum) — Why a `WavetableSet` could not be built
- `WavetableSet` (struct) — One cycle at several band limits, ready to read
- `WavetableOsc` (struct) — Phase accumulator reading a `WavetableSet`

### `voice` [feature: synth]
Sample playback and a fixed voice list

- `NoteExpressions` (struct) — One voice's per-note expressions and polyphonic modulation amounts
- Constants: `MOD_SLOTS`

### `voice_alloc` [feature: synth]
Voice allocator: `N` voices, note stealing, release tails, glide, mono and legato

- `StealPolicy` (enum) — Which voice to take when all are busy
- `VoiceMode` (enum) — Polyphonic, or monophonic with or without envelope retrigger
- `GlideMode` (enum) — When glide applies
- `VoicePhase` (enum) — Life cycle of a voice slot
- `Voice` (struct) — One voice slot with the user's state `S`
- `Allocation` (struct) — What to do after a `note_on` or a mono return-to-previous-note
- `NoteOff` (struct) — Result of a `note_off`
- `VoiceAllocator` (struct) — `N` voices with state `S`
- Constants: `ENDED_CAPACITY`

### `oscillator` [feature: synth]
Phase oscillator


### `sampler` [feature: sampler]
Key- and velocity-zoned sample playback on `VoiceAllocator`

- `ZoneError` (enum) — Why a zone could not go into a `ZoneMap`
- `SampleZone` (struct) — One zone of a `ZoneMap`: key range, velocity range, root key, fine tune, gain, sample `start..end`…
- `ZoneMap` (struct) — A checked, key-indexed set of zones
- `SampleVoice` (struct) — A single-zone sample playback head: reads one `start..end` span of a zone, optionally looping…
- `SamplerVoiceState` (struct) — Per-note state carried by `VoiceAllocator` inside `Sampler`
- `Sampler` (struct) — Key- and velocity-zoned sampler over `VoiceAllocator<SamplerVoiceState, N>`
- Constants: `MAX_ZONES_PER_NOTE`, `MAX_EVENTS`, `TAIL_SLOTS`, `DEFAULT_QUALITY`

Deprecated (kept for 1.x): `voice::SampleVoice`, `voice::Polyphony`, `oscillator::Wave`, `oscillator::Oscillator`
<!-- END:GENERATED -->
