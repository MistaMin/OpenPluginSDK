# `openplugin-dsp`: Time-based effects, reverb, and convolution

## Purpose

Time-based modulation effects (fractional-delay interpolation, modulated delays, transport-synced LFO, chorus, flanger, phaser, low-latency delay pitch shifter), algorithmic reverbs (early reflections, Jot/Chaigne FDN, Dattorro plate), and block/partitioned convolution.

**Cargo features** (`openplugin-dsp`):
- `modulation` — `interp`, `moddelay`, `lfo`, `chorus`, `flanger`, `phaser`, `delay_pitch`
- `reverb` — `early`, `fdn`, `plate`
- `convolution` — `convolve`, `partitioned` (pulls `simd` + `fft` / `rustfft`)

Via the `openplugin` facade: `dsp-modulation`, `dsp-reverb`, `dsp-convolution`.

## Example

Zero-latency partitioned convolution with IR built off the audio thread:

```rust
use openplugin_core::worker::loader;
use openplugin_dsp::partitioned::{ConvolverConfig, Layout};

let config = ConvolverConfig::new(Layout::Mono, 48_000);
let mut convolver = config.build().unwrap();
let unit = config.build_ir(&[&[1.0]]).unwrap();
let (mut loader, mut slot) = loader(unit, 2);

// Main / worker thread: run partition FFTs off the audio thread.
let cfg = config.clone();
let ir_taps = vec![0.5f32; 4096];
loader.submit(move || cfg.build_ir(&[&ir_taps]).unwrap()).unwrap();
loader.wait_idle(std::time::Duration::from_secs(5));

// Audio thread (`process`): swap without allocation or history reset.
slot.poll();
let mut block = [1.0f32; 64];
convolver.process_mono(slot.get(), &mut block);
```

## Pitfalls

- **`BlockConvolver` limits and allocation:** Max 1024 taps (longer kernels are silently truncated); use `LongConvolver` for longer IRs. `new` and `set_kernel` allocate and plan FFTs — call them off the audio thread. Calls shorter than 48 samples fall back to direct form.
- **`LongConvolver` bursts & IR loading:** Zero-latency partitioned convolution (`head` direct + growing FFT stages). Always build `ConvolutionIr` via `ConvolverConfig::build_ir` on `openplugin_core::worker` off the audio thread and swap with `slot.poll()`. With default `[64, 512, 4096]` stages, transforms of all stages fire on multiples of 4096 samples (worst block ~15× average); use a smaller last stage (e.g. `[64, 512, 2048]`) if deadline jitter matters more than mean CPU.
- **`PlateReverb` decay:** `set_rt60` uses `PLATE_DECAY_CALIBRATION` (`1.07`) to stay within ~8% of the setting on late tails; short settings (≤ 1 s) are non-exponential because the figure-eight loop itself spans ~0.73 s. Use `set_paper_defaults` or `set_decay`/`set_bandwidth`/`set_damping` for raw Dattorro coefficients.
- **`Lfo` transport sync:** Call `Lfo::set_transport` once per block with the host `Transport` when using `LfoRate::Sync`. While stopped it free-runs at the last valid tempo; zero, negative, or non-finite tempo/quarter-notes are ignored. Random shapes (`SampleHold`, `SmoothRandom`) hash the cycle number so they stay deterministic across host jumps and loops.
- **Modulated effects & latency:** `Flanger` through-zero mode introduces a fixed `delay_ms` latency (`Flanger::latency_samples`). `ModDelay` with `Interpolation::Thiran` is recursive — call `read` exactly once per sample so its state advances in step. `DelayPitchShifter` has no anti-alias filter (upward shifts fold above Nyquist) and average latency `d_min + window / 2`.
- **Allocation boundary:** Construct and `prepare` / `set_sample_rate` all effects and reverbs outside `process`. Setters and `process*` never allocate and sanitize non-finite inputs / flush subnormals.

## API

<!-- BEGIN:GENERATED api -->
### `interp` [feature: modulation]
Fractional-delay interpolators: linear, Hermite, Lagrange and Thiran allpass

- `Interpolation` (enum) — Interpolator for a fractional delay
- Functions: `phase_delay`, `group_delay`
- Constants: `MAX_LAGRANGE_ORDER`, `MAX_THIRAN_ORDER`

### `moddelay` [feature: modulation]
A delay line read at a fractional, per-sample delay

- `ModDelay` (struct) — Circular delay with a fractional, modulated read position
- `Glide` (struct) — One-pole glide for a control value such as a delay in samples

### `lfo` [feature: modulation]
Low-frequency oscillator that free-runs or locks to the host transport

- `LfoShape` (enum) — Waveform of an `Lfo`
- `Feel` (enum) — Dotted, straight or triplet timing of a `NoteDivision`
- `NoteDivision` (struct) — A musical length: `1/denominator` of a whole note (four quarter notes) in a feel
- `LfoRate` (enum) — How fast an `Lfo` runs
- `Lfo` (struct) — Low-frequency oscillator

### `chorus` [feature: modulation]
Multi-voice chorus

- `Chorus` (struct) — Chorus with up to `MAX_CHORUS_VOICES` voices per channel
- Constants: `MAX_CHORUS_VOICES`, `MAX_CHORUS_MS`

### `flanger` [feature: modulation]
Flanger with feedback and an optional through-zero mode

- `Flanger` (struct) — Flanger
- Constants: `MAX_FLANGER_MS`, `MAX_FLANGER_FEEDBACK`

### `phaser` [feature: modulation]
Phaser: a cascade of first-order allpass filters with feedback

- `Phaser` (struct) — Phaser
- Constants: `MAX_PHASER_STAGES`, `MAX_PHASER_FEEDBACK`

### `delay_pitch` [feature: modulation]
Low-latency pitch shifter from modulated delay taps

- `DelayPitchShifter` (struct) — Delay-line pitch shifter
- Constants: `MAX_DELAY_PITCH_TAPS`

### `early` [feature: reverb]
Early reflections: a tapped delay line with panned taps

- `EarlyTap` (struct) — One early reflection
- `EarlyPattern` (enum) — Built-in tap patterns
- `EarlyReflections` (struct) — Tapped-delay early reflections; stereo out from a mono sum of the input
- Constants: `MAX_EARLY_TAPS`, `MAX_EARLY_MS`, `EARLY_SIZE_RANGE`

### `fdn` [feature: reverb]
Feedback delay network reverb after Jot and Chaigne

- `FdnMatrix` (enum) — Feedback matrix
- `FdnReverb` (struct) — 8 or 16 line feedback delay network reverb, stereo in and out
- Constants: `FDN_RT60_RANGE`, `FDN_SIZE_RANGE`, `FDN_MAX_PREDELAY_MS`, `FDN_FREEZE_RT60`

### `plate` [feature: reverb]
Plate reverberator after Dattorro

- `PlateLine` (enum) — A delay line of the tank that table 2 taps, with the paper's node name
- `PlateTap` (struct) — One output tap: `sign * 0.6 * lineoffset`, the offset counted in samples from the line's input
- `PlateGeometry` (struct) — The delay lengths and taps a `PlateReverb` runs with, in samples at its real sample rate
- `PlateReverb` (struct) — Dattorro plate reverberator, stereo in and out, wet signal only
- Constants: `PLATE_PAPER_RATE`, `PLATE_RT60_RANGE`, `PLATE_MAX_PREDELAY_MS`, `PLATE_MAX_DECAY`, `PLATE_EXCURSION`, `PLATE_DECAY_CALIBRATION`

### `convolve` [feature: convolution]
Overlap-save convolution for a real impulse of at most 1024 taps

- `BlockConvolver` (struct) — One shared impulse, one history per channel

### `partitioned` [feature: convolution]
Long convolution: uniformly and non-uniformly partitioned, zero latency

- `Layout` (enum) — Channel arrangement and how impulses map onto it
- `ConvolveError` (enum) — Why a configuration or an impulse was refused
- `ConvolverConfig` (struct) — Everything that fixes the memory layout of a convolver and its impulses
- `ConvolutionIr` (struct) — Prepared impulses: the head taps and the spectra of every partition
- `LongConvolver` (struct) — The running state: input history, delay lines and overlap buffers
- Constants: `MAX_STAGES`, `MIN_STAGE`, `MAX_STAGE`, `DEFAULT_STAGES`
<!-- END:GENERATED -->
