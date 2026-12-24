# `openplugin-dsp`: Metering and loudness

## Purpose

True-peak meter (`TruePeakMeter`), peak/RMS/VU banks (`MeterBank`, `VuIec`, `BlockLevel`), PPM (`Ppm`), K-system meter (`KMeter`), overs counter with clip latch (`OverCounter`), A and C weighting (`WeightingFilter`), lock-free scope feed (`scope_feed`), and ITU-R BS.1770-4 / EBU R 128 loudness metering and matching (`Loudness`, `EbuMeter`, `LoudnessMatch`).

**Cargo feature:** `metering` (pulls `surround`). Via `openplugin`: `dsp-metering`.

## Example

```rust
use openplugin_dsp::{Loudness, ScopeReader, ScopeWriter, TruePeakMeter, scope_feed};

struct Meters {
    loudness: Loudness,
    true_peak: TruePeakMeter,
    scope_tx: ScopeWriter,
    scope_rx: ScopeReader,
}

// In prepare() / new() (allocates once):
let sr = 48_000.0;
let (scope_tx, scope_rx) = scope_feed(sr);
let mut meters = Meters {
    loudness: Loudness::new(sr), // or Loudness::for_layout(sr, layout)
    true_peak: TruePeakMeter::new(sr, 2),
    scope_tx,
    scope_rx,
};

// In process() (no allocation, no blocking):
fn feed(meters: &mut Meters, left: &[f32], right: &[f32]) {
    meters.loudness.push(&[left, right]);
    meters.true_peak.process(0, left);
    meters.true_peak.process(1, right);
    meters.scope_tx.push(left, right);
}

// Readouts (audio or UI thread via copy / Seqlock):
// let _i_lufs = meters.loudness.integrated_lufs();
// let _tp_l = meters.true_peak.max_dbtp(0);
// let _frame = meters.scope_rx.read();
```

## Pitfalls

- **Denormals outside format entry:** wrap calls to `VuIec`, `MeterBank`, `ScopeWriter`, `BlockLevel`, and `KWeighting` in `DenormalGuard` (FTZ/DAZ) when running outside an SDK format entry point (tests, standalone tools, custom hosts).
- **Channel weights and LFE:** `Loudness` weights channels by role via `bs1770_weight` (BS.1770-4 / EBU R 128: `1.0` for L/R/C/heights/wides, `1.41` for surrounds, `0.0` for `SURROUND_LFE`). Use `Loudness::for_layout` or `Loudness::with_roles` for surround buses—never pass raw channel indices as roles.
- **Lock-free scope feed:** `scope_feed` returns a single-producer/single-consumer `ScopeWriter`/`ScopeReader` backed by a `Seqlock`. The audio thread never blocks or allocates; the reader copies the newest consistent frame and may briefly retry during a publish.
- **RT allocation:** `TruePeakMeter::new`, `Loudness::new`/`with_roles`/`for_layout`, and `scope_feed` allocate up front; `process`/`push`/`read` do not.
- **VU cost and top octave:** `VuIec` rectifies an oversampled signal, 128 multiply-adds per input sample at 48 kHz. It reads within 0.1 dB up to 17 kHz at 44.1 kHz; 20 kHz reads 1.7 dB low there and 0.5 dB low at 48 kHz.
- **Weighting near Nyquist:** `WeightingFilter` is bilinear. At 44.1 kHz it reads 0.9 dB high at 8 kHz and 4.2 dB low at 16 kHz; at 96 kHz 0.2 dB high and 0.5 dB low. `response_db` gives the exact figure.
- **Deprecated VU type:** avoid deprecated `meter::VuMeter` (one-pole approximation); use `meter::VuIec`, which models the IEC 60268-17 second-order needle.

## API

<!-- BEGIN:GENERATED api -->
### `true_peak_meter` [feature: metering]
A multichannel true-peak meter (hold, running maximum, oversampling chosen by rate)

- `TruePeakMeter` (struct) — Multichannel true-peak meter with hold

### `meter` [feature: metering]
Metering primitives: peak, RMS, VU, and a stereo meter bank

- `VuIec` (struct) — A VU meter after IEC 60268-17 (and ANSI C16.5): the needle is a second-order mechanical system…
- `MeterReadings` (struct) — One stereo frame of input, output, and gain-reduction readings, in dB
- `MeterBank` (struct) — Stereo peak, RMS, PPM, and VU for input and output, plus envelope GR
- `BlockLevel` (struct) — Short-term RMS, ungated integrated RMS, and a 4× cubic sample interpolator
- Functions: `correlation`

### `ppm` [feature: metering]
Peak programme meter (PPM) ballistics after IEC 60268-10 and EBU Tech 3205-E

- `PpmType` (enum) — Which PPM
- `Ppm` (struct) — One channel of PPM detector

### `kmeter` [feature: metering]
K-system metering after Bob Katz

- `KScale` (enum) — A K-system scale
- `KZone` (enum) — The colour band of a K reading
- `KMeter` (struct) — Per-channel K-system RMS and peak meter

### `overs` [feature: metering]
Overs counter with a clip latch

- `OverCounter` (struct) — Counts overs in one channel and remembers that there was one

### `weighting` [feature: metering]
A and C frequency weighting for level measurements

- `Weighting` (enum) — Which weighting curve
- `WeightingFilter` (struct) — A or C weighting of one channel

### `scope` [feature: metering]
Correlation and goniometer (vectorscope) feeds for editors

- `ScopeFrame` (struct) — One published snapshot
- `ScopeWriter` (struct) — The audio-thread half
- `ScopeReader` (struct) — The editor-thread half
- Functions: `scope_feed`
- Constants: `SCOPE_POINTS`

### `loudness` [feature: metering]
Loudness after ITU-R BS.1770-4 and EBU R 128, and loudness-matched gain

- `KWeighting` (struct) — The K-weighting filter of BS.1770-4 for one channel
- `Loudness` (struct) — Momentary, short-term, integrated loudness, range and maxima of one bus
- `LoudnessMatch` (struct) — Loudness-matched gain: keeps the processed signal as loud as a reference
- `EbuScale` (enum) — The two display scales of EBU Tech 3341 (2.7)
- `Target` (struct) — A named loudness target
- `EbuMeter` (struct) — An EBU Mode meter (EBU Tech 3341): loudness, range, maxima and true peak, with relative (LU) and…
- Functions: `bs1770_weight`
- Constants: `SILENCE_LUFS`, `ABSOLUTE_GATE_LUFS`, `RELATIVE_GATE_LU`, `LRA_GATE_LU`

Deprecated (kept for 1.x): `meter::VuMeter`
<!-- END:GENERATED -->
