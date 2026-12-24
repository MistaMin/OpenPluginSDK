# `openplugin-dsp`: Analog modeling, physical modeling, and neural inference

## Purpose

Antiderivative antialiasing (ADAA), waveshaping/saturation, ZDF transistor/diode ladders and Korg-35 filters, wave digital filter (WDF) circuits, Jiles-Atherton tape hysteresis, plucked/waveguide/modal physical models, and JSON neural inference.

**Cargo features** (in `openplugin-dsp`, all included in `default` / `full`):

- `analog` — enables `adaa`, `harmonics`, `saturation`, `ladder`, `korg35`, `wdf`, and `tape` (pulls `filters`).
- `physical` — enables `pluck`, `waveguide`, `modal`, and `phys_common` helpers (no extra deps).
- `neural` — enables `neural` (pulls `serde_json`).

Via the facade crate `openplugin`: `dsp-analog`, `dsp-physical`, `dsp-neural`.

## Example

```rust
use openplugin_dsp::ResidualAdaa1;

let mut adaa = ResidualAdaa1::new();
let mut block = [0.0f32, 0.4, 0.8, 0.4, 0.0];
for sample in &mut block {
    *sample = adaa.process_tanh(*sample, 2.0);
}
assert!(block.iter().all(|s| s.is_finite()));
```

For neural models, load JSON off the audio thread and hand ownership to `process` via `openplugin_core::worker::loader`: `Model::from_json` parses and allocates, while `Model::process_sample` / `Model::process_block` never allocate.

## Pitfalls

- **`DiodeClipper` needs oversampling below 96 kHz.** The WDF diode clipper is memoryless in its nonlinear root and aliases heavily at 44.1/48 kHz; wrap it in an oversampler when running below 96 kHz.
- **`saturate_sample` is not band-limited.** It aliases at high drive; prefer `ResidualAdaa1`, `Adaa2Taylor`, or oversampling for driven waveshaping.
- **ADAA loses treble.** For quiet signals at 20 kHz `process_hard_clip` is 8.5 dB down at 48 kHz and `process_soft_clip` 2.0 dB at 96 kHz. Run `AdaaDroop` on the input of the stage (never after it) to get it back, at the price of some of the gain in aliasing.
- **Load neural models off the audio thread.** `Model::from_json` allocates and enforces hard limits (`MAX_LAYERS = 256`, `MAX_SIZE = 512`, `MAX_WEIGHTS = 4_000_000`, `MAX_KERNEL = 64`, `MAX_DILATION = 4096`, `MAX_JSON_BYTES = 64 MiB`). Inference (`process_sample` / `process_block`) is allocation-free.
- **Resample mismatched neural rates.** `Model` never resamples; if `Model::rate_ratio()` is not `1.0`, resample the input to `Model::sample_rate()` and back, and report the resampler's latency.
- **Reset nonlinear state on NaN or sample-rate changes.** `TapeHysteresis` and ZDF filters (`TransistorLadder`, `DiodeLadder`, `Korg35`) maintain feedback state; call `reset()` after non-finite faults, transport restarts, or rate changes. `TapeHysteresis` also benefits from 2x–4x oversampling at sharp saturation curves.
- **Physical models allocate only in `new`/`prepare`.** `PluckedString`, `WaveguideString`, `WaveguideBore`, and `ModalBank` are allocation-free during processing; non-finite input is read as 0 and non-finite state resets filters.

## API

<!-- BEGIN:GENERATED api -->
### `adaa` [feature: analog]
Antiderivative Anti-Aliasing (ADAA) algorithms

- `ResidualAdaa1` (struct) — First-order Residual ADAA processor
- `Adaa2Taylor` (struct) — Second-order Antiderivative Anti-Aliasing (ADAA2) with Taylor series fallback
- `AdaaDroop` (struct) — Gives back the treble an ADAA stage loses; see the module documentation

### `harmonics` [feature: analog]
Harmonic content of a static curve, for the saturation display of an editor

- Functions: `curve_harmonics`

### `saturation` [feature: analog]
Non-linear tape/tube saturation and harmonic drive curves

- `SaturationMode` (enum) — The curve `saturate_sample` applies
- Functions: `saturate_sample`

### `ladder` [feature: analog]
Zero-delay-feedback ladder filters: the transistor (Moog) ladder and the diode ladder

- `TransistorLadder` (struct) — Four-pole transistor ladder (Moog style)
- `DiodeLadder` (struct) — Four-pole diode ladder (EMS / TB-303 class)
- Constants: `MAX_ITERATIONS`, `MAX_RESONANCE`, `DIODE_K_CRIT`, `MAX_DRIVE`

### `korg35` [feature: analog]
Sallen-Key / Korg-35 style two-pole filter with nonlinear feedback

- `Korg35Mode` (enum) — Response of a `Korg35` filter
- `Korg35` (struct) — Korg-35 style Sallen-Key two-pole
- Constants: `MAX_ITERATIONS`, `MAX_RESONANCE`

### `wdf` [feature: analog]
Wave digital filter (WDF) building blocks and a diode clipper example

- `WdfPort` (trait) — A one-port or a subtree of a wave digital filter, adapted towards its parent
  - Required: `resistance`, `reflect`, `incident`
  - Provided: `set_sample_rate`, `refresh`, `reset`
- `Resistor` (struct) — Resistor; reflects nothing
- `Capacitor` (struct) — Capacitor, bilinear transform: `R = 1 / (2 C fs)`, `bn = an-1`
- `Inductor` (struct) — Inductor, bilinear transform: `R = 2 L fs`, `bn = -an-1`
- `ResistiveVoltageSource` (struct) — Voltage source `e` with series resistance `Rs`; adapted, `b = e`
- `Series` (struct) — Series three-port adaptor, adapted at the parent port
- `Parallel` (struct) — Parallel three-port adaptor, adapted at the parent port
- `Inverter` (struct) — Ideal polarity inverter in front of one child
- `DiodeParams` (struct) — Diode model parameters: saturation current (A) and `n Vt` (V)
- `DiodePair` (struct) — Antiparallel diode pair, the nonlinear root of a tree
- `SingleDiode` (struct) — Single diode, exact closed form for `i = Is (exp(v/Vt) - 1)`
- `DiodeClipper` (struct) — The classic diode clipper: a voltage source with series resistance driving a capacitor in parallel…
- Functions: `wright_omega`

### `tape` [feature: analog]
Tape saturation by Jiles-Atherton hysteresis, after Jatin Chowdhury, "Real-time Physical Modelling…

- `TapeHysteresis` (struct) — Jiles-Atherton tape hysteresis

### `pluck` [feature: physical]
Karplus-Strong plucked string, with the Jaffe-Smith extensions

- `Tuning` (enum) — How the loop is brought to the requested pitch
- `PluckedString` (struct) — Karplus-Strong / Jaffe-Smith plucked string

### `waveguide` [feature: physical]
Digital waveguides: a string and a bore

- `WaveguideString` (struct) — Bidirectional string with a rigid nut and a lossy bridge
- `BoreEnd` (enum) — How a bore ends
- `WaveguideBore` (struct) — A cylindrical bore with an excitation input

### `modal` [feature: physical]
Modal resonator bank

- `ModalPreset` (enum) — A family of mode frequencies
- `PresetSettings` (struct) — Settings for `ModalBank::load_preset`
- `ModalBank` (struct) — A bank of two-pole resonators
- `Strike` (enum) — What an `Exciter` produces on a strike
- `Exciter` (struct) — Excitation generator for a `ModalBank` (or any resonator)
- Functions: `mode_ratios`
- Constants: `MEMBRANE_ZEROS`, `MAX_PRESET_MODES`

### `neural` [feature: neural]
Small neural networks for amp and pedal models

- `ModelError` (enum) — Why a model could not be built or loaded
- `Activation` (enum) — Activation function of a `Dense` or `Conv1d` layer
- `Dense` (struct) — Fully connected layer, `y = f(W x + b)`
- `Gru` (struct) — Gated recurrent unit (Cho et al
- `Lstm` (struct) — Long short-term memory with forget gate, no peepholes
- `Conv1d` (struct) — Causal dilated 1-D convolution over time, `yt = f(b + Σ W_j xt-j·d)`
- `Layer` (enum) — One layer of a `Model`
- `Model` (struct) — A chain of layers run one sample at a time: input size 1 (audio) or 2 (audio and a conditioning…
- Constants: `MAX_SIZE`, `MAX_WEIGHTS`, `MAX_LAYERS`, `MAX_KERNEL`, `MAX_DILATION`, `MAX_JSON_BYTES`

### root re-exports (`phys_common`) [feature: physical]
Shared pieces of the physical models: the loop filter (dispersion allpasses, tuning allpass, loss…

- Functions: `stiff_partial_hz`
- Constants: `MAX_DISPERSION_SECTIONS`
<!-- END:GENERATED -->
