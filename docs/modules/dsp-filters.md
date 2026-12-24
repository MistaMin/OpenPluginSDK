# `openplugin-dsp`: Filters, FIR design, resampling, and oversampling

## Purpose

Second-order and cascaded IIR filters (`Biquad`, `Svf`, `MatchedBiquad`, `OnePoleFilter`, `Allpass1`/`Allpass2`, `DcBlocker`, `Butterworth`), Linkwitz-Riley multiband crossovers, windowed-sinc resampling, linear/minimum-phase oversampling, and FIR design/phase conversion.

**Cargo features** (`openplugin-dsp`): `filters`, `oversampling`, and `fir` (pulls `fft`). Via the `openplugin` facade: `dsp-filters`, `dsp-oversampling`, and `dsp-fir`.

## Example

Stereo TPT SVF setup in `prepare` and per-sample processing:

```rust
use openplugin_dsp::{Svf, SvfMode};

struct FilterPair {
    filters: [Svf; 2],
}

impl FilterPair {
    fn new() -> Self {
        Self { filters: [Svf::new(), Svf::new()] }
    }

    fn prepare(&mut self, sample_rate: f32, cutoff_hz: f32, q: f32) {
        for f in &mut self.filters {
            f.reset();
            f.configure(SvfMode::LowPass, sample_rate, cutoff_hz, q, 0.0);
        }
    }

    fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        (
            self.filters[0].process_sample(left),
            self.filters[1].process_sample(right),
        )
    }
}
```

## Pitfalls

- **Modulation safety:** `Svf` is stable and smooth under fast per-sample cutoff/Q modulation (energy-like integrator state). `MatchedBiquad` uses transposed direct form II and is **not** safe under fast per-sample modulation—use `Svf` when modulating every sample.
- **Oversampler latency:** `LinearPhaseOversampler` reports **64 host samples** of latency at 2x, 4x and 8x (0 at 1x). Delay dry/bypass paths by `latency_samples()` or the mix will comb-filter.
- **Allocation / RT rules:** `design_kaiser`, `design_least_squares`, `linear_phase_eq`, and `minimum_phase_eq` allocate—run them on a worker thread or during `prepare`, never in the audio callback. `LinearPhaseOversampler::prepare`, `MinPhaseHalfband::design`, and `SincKernel::new` also allocate; their `process` / `upsample_2x` / `downsample_2x` / read methods do not.
- **Non-finite parameters:** `Biquad::configure` (as well as `Svf::configure`, `MatchedBiquad::configure`, and the `filters` module setters) ignores NaN/infinite parameters and keeps the previous coefficients.
- **`IirHalfband` is not linear-phase:** a 2x round trip costs about 3.6 samples at low frequencies, but up to 20 near the pass-band edge. A dry path delayed by a whole number of samples will not cancel against it.
- **Deprecated API:** Avoid `oversampling::Oversampler2x` (deprecated, kept for 1.x). Use `MinPhaseHalfband` (minimum-phase 2x) or `LinearPhaseOversampler` (linear-phase 1x/2x/4x/8x).

## API

<!-- BEGIN:GENERATED api -->
### `biquad` [feature: filters]
Robert Bristow-Johnson (RBJ) audio EQ cookbook biquad filter

- `FilterType` (enum) — Response computed by `Biquad::configure`
- `Biquad` (struct) — Coefficients and state are `f64`: in `f32` a 20 to 40 Hz shelf or low-pass is off by up to 1 dB at…

### `svf` [feature: filters]
Topology-preserving-transform (TPT) state-variable filter

- `SvfMode` (enum) — Response of an `Svf`
- `Svf` (struct) — TPT state-variable filter

### `matched` [feature: filters]
Analog-matched second-order filters (no cramping near Nyquist)

- `MatchedKind` (enum) — Filter shape; parameters mean the same as in `crate::FilterType`
- `MatchedBiquad` (struct) — Analog-matched biquad

### `filters` [feature: filters]
Simple filters: one-pole low/high-pass, DC blocker, first- and second-order all-pass, and…

- `OnePoleMode` (enum) — Response of a `OnePoleFilter`
- `OnePoleFilter` (struct) — First-order low/high-pass, 6 dB/octave, -3 dB at the corner frequency
- `Allpass1` (struct) — First-order all-pass: unit gain, phase -90 degrees at the corner (+1 at DC, -1 at Nyquist)
- `Allpass2` (struct) — Second-order all-pass: unit gain, phase -180 degrees at the centre frequency, sharper for higher `q`
- `DcBlocker` (struct) — First-order DC blocker: a bilinear high-pass with its -3 dB corner at `freq` (20 Hz by default),…
- `ButterworthKind` (enum) — Low-pass or high-pass
- `Butterworth` (struct) — Butterworth low/high-pass of order 1 to 8 (6 to 48 dB/octave), -3 dB at the cutoff, maximally flat
- Constants: `MAX_BUTTERWORTH_ORDER`

### `crossover` [feature: filters]
Linkwitz-Riley crossovers for 2, 3 or 4 bands with flat summed magnitude

- `LrOrder` (enum) — Linkwitz-Riley order: slope per band edge is 12, 24 or 48 dB/octave
- `LinkwitzRiley` (struct) — One two-band Linkwitz-Riley split
- `Crossover` (struct) — 2-, 3- or 4-band crossover whose bands sum to an all-pass of the input
- Constants: `MAX_BANDS`

### `linear_phase` [feature: oversampling]
Linear-phase 1x / 2x / 4x / 8x oversampling

- `OversampleError` (enum) — Why `LinearPhaseOversampler::prepare` or `process` refused
- `LinearPhaseOversampler` (struct) — Linear-phase 1x, 2x, 4x or 8x oversampling around a per-sample closure; see the module documentation

### `iir_halfband` [feature: oversampling]
Recursive half-band filter for 2x oversampling with very little delay

- `IirHalfbandError` (enum) — Why `IirHalfband::design` refused
- `IirHalfband` (struct) — 2x oversampling with a recursive half-band filter; see the module documentation

### `resample` [feature: oversampling]
Windowed-sinc resampler for sample playback at any pitch ratio

- `Quality` (enum) — Kernel quality presets
- `SincConfig` (struct) — Kernel design parameters
- `SincKernel` (struct) — Precomputed windowed-sinc kernel (the polyphase table)
- `SincPlayer` (struct) — A playhead over one sample, with an optional loop
- Functions: `playback_ratio`
- Constants: `MAX_RATIO`, `MIN_RATIO`

### `fir_design` [feature: fir]
FIR design: windowed sinc, Kaiser's design formulas and least squares

- `FirError` (enum) — Why a design was refused
- `FirKind` (enum) — The response shape of a windowed-sinc design
- `LsPoint` (struct) — One point of the weighted frequency grid
- `LsBand` (struct) — A band with a gain that varies linearly from `gain_lo` to `gain_hi`
- `LsFit` (struct) — A least-squares design and how it was solved
- Functions: `design_windowed`, `kaiser_beta`, `kaiser_attenuation_db`, `kaiser_taps`, `design_kaiser`, `fir_response`, `fir_magnitude_db`, `fir_group_delay`, `ls_grid`, `design_least_squares`

### `fir_phase` [feature: fir]
Linear-phase and minimum-phase FIR from a magnitude curve

- `EqPoint` (type) — A point of an EQ curve: `(frequency in Hz, gain in dB)`
- Functions: `linear_phase_latency`, `sample_curve`, `linear_phase_eq`, `linear_phase_from_magnitude`, `minimum_phase_from_magnitude`, `mixed_phase_from_magnitude`, `minimum_phase_eq`, `mixed_phase_eq`, `partial_energy`, `minimum_phase_from_linear`

### `halfband_min` [feature: fir]
Minimum-phase half-band filters for 2x oversampling

- `MinPhaseHalfband` (struct) — 2x oversampling with a designed minimum-phase half-band filter

### `oversampling` [feature: fir]
2x oversampling through a designed minimum-phase FIR, in polyphase form


Deprecated (kept for 1.x): `oversampling::Oversampler2x`
<!-- END:GENERATED -->
