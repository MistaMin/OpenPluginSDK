# `openplugin-binaural`: Speaker layouts to headphones

## Purpose

`Binaural` filters every speaker of a `SpeakerLayout` (mono through 9.1.6) with that speaker direction's measured left- and right-ear response and sums the result to two ears. It carries the SADIE II responses of the Neumann KU100 (subject D1) and KEMAR (subject D2) dummy heads. The crate is separate because the data is Apache-2.0 only while the SDK is MIT OR Apache-2.0; no other SDK crate depends on it, so a plugin that does not use it carries none of the data.

**Cargo feature:** crate `openplugin-binaural`; depends on `openplugin-core` and `openplugin-dsp` (`simd`, `oversampling`, `surround`; `samples` and `metering` are dev-dependencies only, for the data program and tests). `examples/binaural` is the example plugin: all speaker layouts in, stereo out, head and LFE parameters.

## Example

```rust
use openplugin_binaural::{Binaural, Head};
use openplugin_core::SpeakerLayout;

// Off the audio thread: allocates and prepares both heads.
let mut b = Binaural::new(SpeakerLayout::Surround51, Head::Ku100, 48_000.0).unwrap();
let zeros = [0.0f32; 64];
let inputs: [&[f32]; 6] = [&zeros; 6];
let (mut left, mut right) = ([0.0f32; 64], [0.0f32; 64]);
b.process(&inputs, &mut left, &mut right); // any block length, also 0 and 1
b.set_head(Head::Kemar); // 20 ms crossfade, no allocation
b.set_lfe_db(-6.0);      // 20 ms glide; unfiltered, equal to both ears, 76 samples late at 48 kHz
b.reset();               // clears history and ends any fade or glide at once
```

`process(inputs, left, right)` takes one slice per layout channel in the layout's channel order and writes `min(left.len(), right.len())` frames. Missing channels and samples past the end of an input slice read as silence; non-finite input is replaced by silence. No buffering latency is added, but the measured responses themselves hold the sound back by about 2 ms (the energy centre of FC is near sample 107 at 48 kHz), and the plugin does not report this to the host; the example plugin reports the filter length as its tail. Absent, ambisonic and discrete layouts are refused by `new` with `Error::UnsupportedLayout`.

## Data and sound

- **Source and changes:** SADIE II v2-2, subjects D1 and D2, 48 kHz 24-bit WAV, 256 taps; see `crates/openplugin-binaural/data/README.md` and `data/LICENSE`. Only the 18 directions the layouts use are kept (FLC/FRC and top centres are left out). The same **1 sample** is cut from every direction, ear and head; it is at least 60 dB below every response's peak. One gain per head is applied to all its directions so white noise on FC matches the same noise on both ears at -3 dB: KU100 `0.95105484` (-0.436 dB), KEMAR `1.13864672` (+1.128 dB).
- **Response:** not equalised. FC is within 0.4 dB of its 1 kHz level from 20 to 100 Hz; across all directions and ears that range spans -1.7 dB to +4.9 dB.
- **Files:** `data/ku100.bin` and `data/kemar.bin`, 36,728 bytes each (73,456 bytes together, about 72 KiB), little-endian `f32`, header `OPB1`, `taps` u16 (255), `directions` u16 (18), then left-ear and right-ear taps per direction in `src/directions.rs` order. `cargo run -p openplugin-binaural --example build_data -- <SADIE2_ROOT>` (the directory holding `D1/` and `D2/`; required) rebuilds identical bytes from the WAVs with `openplugin_dsp::samples::decode`.
- **Rendering:** direct FIR per speaker and ear with `openplugin_dsp::simd::Kernels::fir` in fixed 64-sample internal chunks; no buffering latency is added, but the measured responses hold the sound back by about 2 ms (energy centre of FC near sample 107 at 48 kHz), not reported to the host. Other rates resample the responses in `new` with `SincKernel` (Quality::Best), scaled by `48000 / rate` so level is preserved; the interaural delay stays within one 48 kHz sample in time.
- **Cost:** release build on an M1 Max (10 cores, load average about 185), blocks of 64, smallest of 7 runs, CPU time: mono 0.085 % of one core, 9.1.6 at 48 kHz 1.23 %, at 96 kHz 4.64 %, at 192 kHz 19.1 %. During a 20 ms head crossfade both heads run.
- **LFE:** silent by default, as `MixSettings::lfe_db` in the SDK downmix; `set_lfe_db(db)` glides linearly over 20 ms (NaN or at or below -120 dB silent, clamped to +24 dB) and sends the LFE unfiltered and equally to both ears, delayed by 76 samples at 48 kHz (the measured low-frequency group delay, the same time at every rate and for both heads). `reset` ends the glide at once.

## Pitfalls

- **Data licence:** the crate is `(MIT OR Apache-2.0) AND Apache-2.0`. A plugin that uses it must pass on the SADIE notice in `crates/openplugin-binaural/NOTICE` (also in the root `NOTICE`).
- **Allocation:** `new` allocates and resamples; `process`, `set_head`, `set_lfe_db` and `reset` do not allocate, lock or panic. `reset` clears the filter history and finishes any head crossfade and LFE glide immediately.
- **Layout roles:** use `SpeakerLayout` roles, not indices; the back pair is 110/250 degrees in quad, 5.x and 6.1 and 135/225 degrees in 7.x and 9.x. A mono bus uses the FC direction.
- **Fade:** a head change is linear over 20 ms; calling `set_head` again mid-fade starts a new fade from the current mix. Calling it with the head already selected does nothing.

## API

<!-- BEGIN:GENERATED api -->
### Crate root (`openplugin_binaural`)

- `Head` (enum) — Which dummy head's measured responses to use
- `Error` (enum) — Why `Binaural::new` refused
- `Binaural` (struct) — A speaker layout rendered to two ears
<!-- END:GENERATED -->
