# `openplugin-binaural`: Speaker and ambisonic layouts to headphones

## Purpose

`Binaural` renders a speaker layout (mono through 9.1.6) by filtering each speaker with the measured left- and right-ear response of its direction and summing to two ears. It also renders ambisonic layouts `SpeakerLayout::Ambisonic(order)` for orders 1–7 in ACN order with SN3D scaling (`(order + 1)^2` channels) as `(order + 1)^2` filter pairs per ear: filters decoded once, off the audio thread, from measured responses at virtual speakers. It carries the SADIE II responses of the Neumann KU100 (D1) and KEMAR (D2) dummy heads. The crate is separate because the data is Apache-2.0 only while the SDK is MIT OR Apache-2.0; no other SDK crate depends on it, so a plugin that does not use it carries none of the data.

**Cargo feature:** crate `openplugin-binaural`; depends on `openplugin-core` and `openplugin-dsp` (`simd`, `oversampling`, `surround`; `samples` and `metering` are dev-dependencies only, for `build_data` and tests). `examples/binaural` is the example plugin: speaker layouts or ambisonic orders 1–7 in, stereo out, head and LFE parameters.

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

// Third-order ambisonics, ACN/SN3D in, 16 channels in.
let mut hoa = Binaural::new(SpeakerLayout::Ambisonic(3), Head::Ku100, 48_000.0).unwrap();
let hoa_in: [&[f32]; 16] = [&zeros; 16];
hoa.process(&hoa_in, &mut left, &mut right); // 16 filter pairs per ear, no LFE
```

`process(inputs, left, right)` takes one slice per layout channel in channel order and writes `min(left.len(), right.len())` frames. Missing channels and samples past an input slice's end read as silence; non-finite input reads as silence. No buffering latency is added, but the filters hold sound back by about 2 ms (energy centre of FC near sample 107 at 48 kHz), not reported to the host; the example plugin reports filter length as tail. Absent, discrete and out-of-range ambisonic layouts (`Ambisonic(0)`, `Ambisonic(8)`) are refused by `new` with `Error::UnsupportedLayout`.

## Data and sound

- **Speaker responses:** SADIE II v2-2, subjects D1 and D2, 48 kHz 24-bit WAV, 256 taps (`data/README.md`, `data/LICENSE`). `data/ku100.bin` and `data/kemar.bin` hold 36,728 bytes each, `OPB1`, `taps` u16 (255), `directions` u16 (18), left/right `f32` taps in `src/directions.rs` order. One **1-sample** cut is removed from all directions (at least 60 dB below each of these 18 peaks); one gain per head matches FC white noise to both ears at -3 dB (KU100 `0.95105484`, -0.436 dB; KEMAR `1.13864672`, +1.128 dB). Speaker responses are not equalised: FC is within 0.4 dB of its 1 kHz level from 20 to 100 Hz (-1.7 to +4.9 dB across all directions and ears).
- **Virtual speakers:** 114 measured directions spread evenly over the sphere (`src/ambi_dirs.rs`), with the same cut and gain as the speaker responses.
- **Decoder:** magnitude least squares (MagLS; Schörkhuber, Zaunschirm and Höldrich, DAGA 2018), run once offline in `examples/build_data.rs`. Below 1.5 kHz the filters keep level and phase; above 2.5 kHz they keep the level only, which is what saves the treble of low orders. One gain per order and head makes a source encoded at the front as loud (K-weighted) as the same source on FC, within 0.5 dB.
- **Files:** `data/ku100_hoa.bin` and `data/kemar_hoa.bin`, 223,416 bytes each. `cargo run --release -p openplugin-binaural --example build_data -- <SADIE2_ROOT>` rebuilds all four `.bin` files byte for byte. `Binaural::new` resamples the filters for other rates as it does for the speaker responses; the level at 1 kHz is the same within 0.1 dB at 44.1, 48, 96 and 192 kHz.

### Ambisonic level and treble loss

A source encoded at a direction, against the measured response of that direction: mean dB over both ears and 76 directions. All orders are in `data/README.md`.

| Order | Head | 500 Hz | 2 kHz | 4 kHz | 8 kHz |
|---|---|---|---|---|---|
| 1 | KU100 | +0.23 | -1.89 | +1.59 | +3.51 |
| 1 | KEMAR | +0.34 | -2.36 | +1.35 | +2.71 |
| 3 | KU100 | -0.46 | -1.35 | -0.10 | +0.19 |
| 3 | KEMAR | -0.28 | -1.10 | -0.11 | -0.31 |
| 7 | KU100 | -0.03 | +0.41 | +0.13 | -0.77 |
| 7 | KEMAR | -0.38 | +0.02 | -0.07 | -0.62 |

These are means: a single direction can be several dB off above 2 kHz, most at order 1. Below 700 Hz, orders 3 to 7 match the measured response of eight directions that are not virtual speakers within 0.8 dB.

**Cost** (release, M1 Max, one core, blocks of 64, KU100; KEMAR is the same):

| Layout | 48 kHz | 96 kHz |
|---|---|---|
| 9.1.6 | 1.2 % | 4.7 % |
| Ambisonic(1) | 0.3 % | 1.2 % |
| Ambisonic(3) | 1.3 % | 4.9 % |
| Ambisonic(7) | 5.2 % | 20.2 % |

During a head crossfade (20 ms) both heads run, so the cost doubles.

- **LFE:** silent by default; `set_lfe_db(db)` glides over 20 ms (NaN or ≤ -120 dB silent, clamped to +24 dB) and sends speaker LFE unfiltered and equally to both ears, delayed 76 samples at 48 kHz. Ambisonic buses have no LFE channel, so LFE stays silent there. `reset` ends the glide at once.

## Pitfalls

- **Data licence:** crate is `(MIT OR Apache-2.0) AND Apache-2.0`; pass on `NOTICE` (SADIE notice, also in root `NOTICE`).
- **Allocation:** `new` allocates and resamples; `process`, `set_head`, `set_lfe_db` and `reset` do not allocate, lock or panic. `reset` clears history and finishes fades and glides at once.
- **Layout roles:** speaker layouts use roles (back pair 110/250° in quad, 5.x, 6.1, 135/225° in 7.x, 9.x); mono uses FC. Ambisonics are ACN channels, not roles: ACN 0 = omni, ACN 1 = left `Y`, ACN 2 = up `Z`, ACN 3 = front `X`, no LFE.
- **MagLS phase:** below 1.5 kHz phase/ITD are exact LS; above cut-on magnitude is matched with modified interaural phase, so broadband cross-correlation mixes ITD with modified phase. Measure ITD below 1 kHz (left sources lead by 25–40 samples at 48 kHz; ipsi/contra energy ratio 14–60 in measurements, right mirrors).
- **Fade:** `set_head` crossfades linearly over 20 ms; mid-fade calls restart from the current mix; same-head calls do nothing.

## API

<!-- BEGIN:GENERATED api -->
### Crate root (`openplugin_binaural`)

- `Head` (enum) — Which dummy head's measured responses to use
- `Error` (enum) — Why `Binaural::new` refused
- `Binaural` (struct) — A speaker or ambisonic layout rendered to two ears
<!-- END:GENERATED -->