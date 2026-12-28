# Recipe: MIDI and MPE

Build a minimal polyphonic synth that accepts MIDI/MPE note events, routes per-note expressions, renders voices with `VoiceAllocator` + `BandlimitedOsc` + `Adsr`, and drains ended notes through `pull_note_end`.

See [../modules/core-rt-midi.md](../modules/core-rt-midi.md) and [../modules/dsp-synth.md](../modules/dsp-synth.md).

## Complete example

```rust
use openplugin::core::expression::{Expression, ExpressionSet, NoteRef};
use openplugin::core::mpe::MpeZones;
use openplugin::dsp::{Adsr, BandlimitedOsc, BlWave, VoiceAllocator};
use openplugin::prelude::*;

const VOICES: usize = 8;

static INFO: PluginInfo = PluginInfo::new(
    "com.example.mpe-synth", "MPE Synth", "Example", "1.0.0", Category::Instrument, &[],
);

struct SynthVoice {
    osc: BandlimitedOsc,
    env: Adsr,
}

struct MpeSynth {
    sample_rate: f32,
    alloc: VoiceAllocator<SynthVoice, VOICES>,
}

impl MpeSynth {
    fn new(sample_rate: f32) -> Self {
        let alloc = VoiceAllocator::with_state(sample_rate, |_| {
            let mut env = Adsr::new(sample_rate);
            env.set_adsr(0.002, 0.02, 0.8, 0.01);
            SynthVoice { osc: BandlimitedOsc::new(BlWave::Saw), env }
        });
        Self { sample_rate, alloc }
    }
}

impl Plugin for MpeSynth {
    fn info(&self) -> &'static PluginInfo { &INFO }

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, _channels: usize) {
        self.sample_rate = sample_rate;
        self.alloc.set_sample_rate(sample_rate);
        for v in self.alloc.voices_mut() {
            v.state.env.set_sample_rate(sample_rate);
        }
    }

    fn reset(&mut self) {
        self.alloc.reset();
        for v in self.alloc.voices_mut() {
            v.state.env.kill();
            v.state.osc.reset();
        }
    }

    fn set_param(&mut self, _id: &str, _value: f32) -> bool { false }
    fn param(&self, _id: &str) -> Option<f32> { None }

    fn note_ports(&self) -> NotePorts { NotePorts { input: true, output: false } }
    fn note_expressions(&self) -> ExpressionSet { ExpressionSet::MPE }
    fn mpe_input(&self) -> Option<MpeZones> { Some(MpeZones::LOWER_15) }

    fn note_on_ref(&mut self, _offset: usize, note: NoteRef, velocity: u8) {
        if let Some(a) = self.alloc.note_on_ref(note, velocity) {
            if a.retrigger {
                let v = self.alloc.voice_mut(a.voice).unwrap();
                v.state.env.gate_on();
                v.state.osc.reset();
            }
        }
    }

    fn note_off_ref(&mut self, _offset: usize, note: NoteRef, _velocity: u8) {
        if let Some(i) = self.alloc.note_off_ref(note).released {
            self.alloc.voice_mut(i).unwrap().state.env.gate_off();
        }
    }

    fn note_expression(&mut self, _offset: usize, note: NoteRef, expr: Expression, value: f32) {
        self.alloc.note_expression(note, expr, value);
    }

    fn pull_note_end(&mut self) -> Option<NoteRef> { self.alloc.pop_ended() }

    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        for ch in io.iter_mut() { ch[..frames].fill(0.0); }
        let sr = self.sample_rate;
        for f in 0..frames {
            let mut sum = 0.0f32;
            for i in 0..VOICES {
                let (sample, idle) = {
                    let v = self.alloc.voice_mut(i).unwrap();
                    if v.is_free() { continue; }
                    v.advance(1);
                    let gain = v.velocity() * (0.5 + 0.5 * v.expression(Expression::Pressure));
                    let s = v.state.osc.next(v.hz(), sr) * v.state.env.next() * gain;
                    (s, !v.state.env.is_active())
                };
                sum += sample;
                if idle { self.alloc.free(i); }
            }
            for ch in io.iter_mut() { ch[f] = sum; }
        }
    }
}

let sr = 48_000.0;
let mut synth = MpeSynth::new(sr);
assert_eq!(synth.note_ports(), NotePorts { input: true, output: false });
assert_eq!(synth.mpe_input(), Some(MpeZones::LOWER_15));

// Trigger a note on MPE member channel 2 (index 1) and send per-note expressions.
let note = NoteRef::midi(1, 60);
synth.note_on_ref(0, note, 100);
synth.note_expression(0, note, Expression::Tuning, 2.0);
synth.note_expression(0, note, Expression::Pressure, 0.8);

let mut left = [0.0f32; 512];
let mut right = [0.0f32; 512];
synth.process(&mut [&mut left, &mut right], 512);
let playing_peak = left.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
assert!(playing_peak > 0.05, "expected audible output, got {playing_peak}");

// Release the note and render past the 10 ms release tail.
synth.note_off_ref(0, note, 0);
for _ in 0..4 {
    synth.process(&mut [&mut left, &mut right], 512);
}
let tail_peak = left.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
assert!(tail_peak < 1e-5, "expected silence after release, got {tail_peak}");

// Drain the ended note so CLAP hosts receive CLAP_EVENT_NOTE_END.
assert_eq!(synth.pull_note_end(), Some(note));
assert_eq!(synth.pull_note_end(), None);
```

## SysEx

`midi_long(offset, &[u8])` receives a whole SysEx and `pull_midi_long()` sends one. Without an override `pull_midi_long` sends nothing and `midi_long` passes a SysEx of two or three bytes on to `midi`. The cap is 8192 bytes and a longer message is dropped whole ([../FORMATS.md](../FORMATS.md#long-midi)).

## Standard MIDI files

`openplugin_core::midi_file` reads and writes format 0 and format 1 `.mid` files off the audio thread. The model keeps the file's time division and each event's absolute tick; it does not rescale ticks or pair notes.

```rust
use openplugin::core::midi_file::{read, write, Division, Event, EventKind, MidiFile, Track};

let file = MidiFile {
    format: 0,
    division: Division::TicksPerQuarter(480),
    tracks: vec![Track {
        events: vec![Event { tick: 0, kind: EventKind::Tempo(500_000) }],
    }],
};
let bytes = write(&file).unwrap();
assert_eq!(read(&bytes).unwrap(), file);
```

## Notes

- Hosts with MPE enabled wrap incoming MIDI in `openplugin::core::mpe::MpeReceiver` using the zones returned by `mpe_input()`.
- Drain `alloc.pop_ended()` via `pull_note_end()` every block to avoid filling the ended-note ring.
- `note_expression` matches sounding voices by `NoteRef` (host note id when present, otherwise port/channel/key with `-1` wildcards).
