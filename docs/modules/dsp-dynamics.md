# `openplugin-dsp`: Dynamics

## Purpose

Envelope followers, gain computers, linked compressor/expander/gate, lookahead true-peak limiter, oversampled true-peak clipper, transient shaper, de-esser, dynamic EQ, and multiband compressor.

**Cargo feature:** `dynamics` on `openplugin-dsp` (pulls `filters`, `metering`, `oversampling`). Via the facade crate `openplugin`: `dsp-dynamics`.

## Example

```rust
use openplugin_dsp::{Dynamics, DynamicsParams};

struct Comp {
    dyn_: Dynamics,
}

impl Comp {
    // Call from Plugin::prepare (Dynamics::new does not allocate either).
    fn prepare(&mut self, sample_rate: f32) {
        self.dyn_.set_sample_rate(sample_rate);
        self.dyn_.set_params(DynamicsParams {
            threshold_db: -20.0,
            ratio: 4.0,
            attack_ms: 5.0,
            release_ms: 80.0,
            makeup_db: 2.0,
            ..DynamicsParams::default()
        });
        self.dyn_.reset();
    }

    // Call from Plugin::process (allocation-free, linked across channels).
    fn process(&mut self, channels: &mut [&mut [f32]]) -> f32 {
        self.dyn_.process(channels);
        self.dyn_.gain_reduction_db() // positive dB reduction for metering
    }
}
```

## Pitfalls

- **Latency reporting:** `Limiter` delays audio by its lookahead plus the inter-sample detector delay; `TruePeakClipper` sums its `LinearPhaseOversampler` and internal `Limiter` delays. Always return `latency_samples()` from `Plugin::latency()` (and delay any dry/parallel path by the same amount).
- **Bass through `Limiter`:** without a hold the gain moves within each cycle of a loud bass note, which is distortion. Build it with `prepare_with_hold` (10 ms is clean down to 50 Hz, 25 ms down to 20 Hz); it costs a little level, so `prepare` has none.
- **Allocation boundary:** `Limiter::prepare`, `Limiter::prepare_with_hold`, `TruePeakClipper::prepare`, `DeEsser::new`, `DynamicEqBand::new`, and `MultibandCompressor::new` allocate buffers. Do all construction and resizing in `prepare` (never in `process`). `Dynamics`, `EnvelopeFollower`, `Ballistics`, `GainComputer`, and `TransientShaper` do not allocate at all.
- **Linked stereo/surround detection:** `Dynamics`, `Limiter`, `TransientShaper`, `DeEsser`, `DynamicEqBand`, and each band of `MultibandCompressor` share a single linked detector across all channels so the stereo/surround image does not shift.
- **Deprecated type:** Avoid `dynamics::Compressor` (kept only for 1.x compatibility); use `Dynamics` with `DynamicsParams` instead.
- **Denormal/NaN safety and resets:** All processors flush near-zero state to avoid subnormals and treat non-finite inputs as silence (ignoring NaN/infinite settings). Call `reset()` on discontinuities (e.g. `Plugin::reset`, transport seeks, or bypassing back in); changing `domain`, `smoothing`, or `mode` on `Dynamics::set_params` already resets its state.
- **True-peak margin:** In true-peak mode, `Limiter` aims slightly below the ceiling (`margin_db()`, `4.5 dB / L` capped at 1 dB) to prevent inter-sample overshoot on full-band material.

## API

<!-- BEGIN:GENERATED api -->
### `envelope` [feature: dynamics]
Envelope followers: peak and RMS level detection with attack, release and hold

- `Topology` (enum) — Smoothing topology, see the module docs
- `Domain` (enum) — Domain in which the level is smoothed
- `Detection` (enum) — What is measured before the ballistics
- `Ballistics` (struct) — Attack / release / hold smoother for any scalar (a level, or a gain reduction in dB)
- `EnvelopeFollower` (struct) — Peak or RMS level detector with ballistics
- Functions: `amp_to_db`, `db_to_amp`
- Constants: `FLOOR_DB`

### `gain_computer` [feature: dynamics]
Gain computer (compressor, expander, gate) and a linked, sidechain-capable dynamics processor…

- `DynamicsMode` (enum) — What the gain computer does
- `GainComputer` (struct) — Static gain curve in dB, after Giannoulis et al
- `Link` (enum) — How the channels' detector signals combine into one
- `Smoothing` (enum) — Where the attack/release ballistics act
- `DynamicsParams` (struct) — Settings for `Dynamics`
- `Dynamics` (struct) — Compressor, expander or gate for any number of channels with one linked detector: every channel…

### `upward` [feature: dynamics]
A static gain curve that lifts: the counterpart of `crate::GainComputer`, which only turns down

- `UpwardMode` (enum) — Which side of the threshold an `UpwardCurve` raises
- `UpwardCurve` (struct) — Static curve of an upward gain, in dB

### `limiter` [feature: dynamics]
Lookahead brickwall limiter with a true-peak ceiling

- `Limiter` (struct) — Lookahead brickwall limiter

### `true_peak` [feature: metering]
True-peak estimation by 4x oversampled interpolation

- `TruePeak` (struct) — One channel's 4x true-peak detector
- Constants: `TRUE_PEAK_DELAY`

### `clipper` [feature: dynamics]
Oversampled clipper aimed at a true-peak ceiling

- `TruePeakClipper` (struct) — Oversampled soft/hard clipper with a true-peak ceiling

### `transient` [feature: dynamics]
Transient shaper: attack and sustain control from a differential envelope

- `TransientShaper` (struct) — Transient shaper

### `deesser` [feature: dynamics]
De-esser: sibilance reduction driven by a band-limited sidechain

- `DeEssDetect` (enum) — Which signal the detector listens to
- `DeEssMode` (enum) — Where the reduction acts
- `DeEsser` (struct) — De-esser for any number of channels (constructed for a fixed count)

### `dynamic_eq` [feature: dynamics]
Dynamic EQ band: an `Svf` bell or shelf whose gain follows a level detector

- `DynEqKind` (enum) — Shape of the band
- `DynEqMode` (enum) — When the band reacts
- `DynamicEqParams` (struct) — Settings of a `DynamicEqBand`
- `DynamicEqBand` (struct) — One dynamic EQ band for any number of channels

### `multiband` [feature: dynamics]
Multiband compressor on the Linkwitz-Riley crossovers

- `MultibandCompressor` (struct) — Multiband compressor with 2 to 4 bands

### `dynamics` [feature: dynamics]
Feed-forward log-domain dynamics processor


Deprecated (kept for 1.x): `dynamics::Compressor`
<!-- END:GENERATED -->
