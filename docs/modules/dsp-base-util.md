# `openplugin-dsp`: Base utilities, PCM, samples, SIMD, and surround

## Purpose

Core sample-rate planning (`effective_rate`, `plan_rate`), gain/pan/mid-side math, musical timing, pitch conversion, PCM conversion, WAV/RF64/AIFF/AIFF-C/FLAC/Ogg Vorbis/Opus sample reading, dither and noise shaping, latency-aligned soft bypass, wet/dry mixing, delta listening, lookup tables, slow RMS gain compensation, fixed integer delay lines, spectral windows, white/pink noise, runtime-dispatched SIMD kernels, and surround downmix/upmix/adapter utilities.

**Cargo features** (`openplugin-dsp` / via `openplugin`):
- `base` (always on): `rate`, `utility`, `bass_mono`, `musical`, `pitch`, `pcm`, `dither`, `bypass`, `dry_wet`, `delta`, `gain_comp`, `lookup_table`, `delay`, `windows`, `window`, `noise`.
- `samples` (`openplugin`: `dsp-samples`): `samples` (`decode`, `Samples`, `SampleError`).
- `simd` (`openplugin`: `dsp-simd`): `simd` (`Isa`, `Kernels`, `BiquadBank4`, `scalar`, `neon`/`sse2`/`avx`).
- `surround` (`openplugin`: `dsp-surround`): `downmix` and `surround_adapter`.
- `fft`: enables `Kernels::cmac_complex` taking `rustfft::num_complex::Complex<f32>` slices.

## Example

```rust
use openplugin_dsp::{effective_rate, Dither, DitherKind, Gain, NoiseShaping, SoftBypass};

struct Stage {
    bypass: SoftBypass,
    gain: Gain,
    dither: Dither,
}

impl Stage {
    fn prepare(sample_rate: f32, max_latency: usize) -> Self {
        let sr = effective_rate(sample_rate);
        let mut bypass = SoftBypass::prepare(2, max_latency, sr);
        bypass.set_latency(max_latency);
        let mut dither = Dither::new(2, sr, 24, 0x5eed);
        dither.set_kind(DitherKind::Tpdf);
        dither.set_shaping(NoiseShaping::FirstOrder);
        Self { bypass, gain: Gain::new(sr, -3.0), dither }
    }

    fn process(&mut self, dry: &[&[f32]], wet: &mut [&mut [f32]]) {
        for ch in wet.iter_mut() {
            self.gain.process(ch);
        }
        self.bypass.mix(dry, wet);
        for (idx, ch) in wet.iter_mut().enumerate() {
            self.dither.process(idx, ch);
        }
    }
}
```

## Pitfalls

- **Sample-rate clamping**: always pass host rates through `effective_rate` (clamps finite values to `MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE`, maps NaN/infinity to `48_000.0`) so coefficients match what the format bridges accept. Use `plan_rate` when validating oversampling factors (`1`, `2`, `4`, or `8`).
- **Sample files**: `samples::decode(&[u8])` takes the whole file as bytes, does no file access, and allocates planar `f32` buffers proportional to the bytes present (for a packed format, to the decoded audio): call it off the audio thread. It recognises WAV, RF64, AIFF, AIFF-C, FLAC, Ogg Vorbis and Opus (Ogg Vorbis and Opus with 1 to 8 channels, in `SpeakerLayout` order, Opus always at 48 kHz) from the bytes, refuses files whose header chunk or sound data is cut off, damaged headers and damaged frames, pages and packets, ignores bytes after the header and sound data are read, returns the rate as `f64`, and reads non-finite float samples as `0.0`. Integer full scale matches `pcm`: [-1, 1). To play decoded buffers across key and velocity zones, pass `Arc<Samples>` to `SampleZone` in [dsp-synth](dsp-synth.md) (`openplugin_dsp::sampler`, feature `sampler`).
- **`SoftBypass` and `Delta` alignment & RT rules**: allocate only in `prepare`; pass the dry input every block (even when disabled) so the delay ring stays filled. Call `set_latency` with the plugin's reported latency (clamped to `max_latency`) to avoid comb filtering, and call `snap()` only on tests or transport stops where a 10 ms crossfade should be skipped.
- **`DryWet` and `LookupTable`**: `DryWet` mixes the wet signal with the dry input delayed by the reported latency (linear law; 1.0 is bit-exact wet, 0.0 bit-exact delayed dry) with a 10 ms glide on mix changes. Allocate only in `prepare`, pass the dry input every block, and call `snap()` only for tests or transport stops; non-finite mix values are ignored and non-finite wet samples become `0.0`. `LookupTable::new(points, start..=end, function)` allocates and samples the function off the audio thread; `value(x)` interpolates linearly with no allocation or panic, clamps out-of-range `x` to the end value, returns `0.0` for non-finite `x`, and `new` returns `None` for fewer than 2 points, a non-finite range or `start >= end`.
- **`Dither` placement and auto-blank**: run `Dither` strictly last, after all gain stages (including `Gain` / `GainComp` / bypass crossfade). After `blank_after` consecutive exact `0.0` samples on a channel, output auto-blanks to exact `0.0` and clears the error-feedback state, resuming on the next non-zero sample. Non-finite inputs are treated as `0.0`.
- **Surround channel order**: `Downmix`, `Upmix`, and `SurroundAdapter` operate on `openplugin_core::layout` `SURROUND_*` roles in the SDK's channel order (CLAP surround ids, `ROLE_MONO` for mono), never hardcoded indices. `SurroundAdapter` creates engines from the factory in `prepare_layout`, never in `process`.
- **Denormals**: `openplugin-dsp` kernels do not flush denormals internally. Scope audio callbacks with `DenormalGuard` (re-exported from `openplugin_core`), especially when running `GainComp` or `simd::BiquadBank4` (which does not flush its state like `Biquad` does).
- **Deprecated window helper**: avoid deprecated `window::hann`; use `windows::WindowKind::Hann` (or `SqrtHann` for STFT analysis/synthesis).

## API

<!-- BEGIN:GENERATED api -->
### `rate`
Host rate and oversampling factor check

- `RatePlan` (struct) — A checked host rate and oversampling factor, from `plan_rate`
- `RateError` (enum) — Why `plan_rate` refused a rate
- Functions: `effective_rate`, `is_studio_rate`, `plan_rate`
- Constants: `STUDIO_RATES_HZ`

### `utility`
Utility blocks: mid/side, stereo width, pan laws, balance, polarity, smoothed dB gain, and a…

- `PanLaw` (enum) — How pan position becomes channel gains
- `Gain` (struct) — A gain in dB, smoothed per sample by the core one-pole (default 10 ms), so a parameter step does…
- `Panner` (struct) — Smoothed pan or balance for a stereo bus
- Functions: `ms_encode`, `ms_decode`, `ms_encode_in_place`, `ms_decode_in_place`, `stereo_width`, `stereo_width_in_place`, `balance_gains`, `polarity`, `db_to_gain`, `gain_to_db`, `lerp`

### `bass_mono`
Bass mono: takes the stereo difference out of the low end

- `BassMono` (struct) — Narrows a stereo pair to mono below a frequency; see the module documentation

### `musical`
Tempo, milliseconds, and sample counts

- Functions: `samples_from_ms`, `ms_from_samples`, `ms_per_beat`, `samples_per_beat`, `samples_from_ticks`

### `pitch`
MIDI note number and Hertz

- Functions: `hz_from_midi`, `midi_from_hz`

### `pcm`
PCM scale and linear interpolation

- Functions: `i16_to_f32`, `f32_to_i16`, `i32_to_f32`, `f32_to_i32`, `i24_to_f32`, `f32_to_i24`

### `samples` [feature: samples]
Reading WAV, RF64, AIFF, AIFF-C, FLAC, Ogg Vorbis and Opus files into planar `f32` samples

- `SampleError` (enum) — Why `decode` refused a file
- `Samples` (struct) — Decoded audio: planar `f32` channels and the file's sample rate
- Functions: `decode`

### `dither`
Dither and noise-shaped requantisation to a shorter word length

- `DitherKind` (enum) — Which random density is added before rounding
- `NoiseShaping` (enum) — Error-feedback noise shaping
- `Dither` (struct) — Dither, noise shaping and auto-blank for any number of channels

### `bypass`
Latency-aligned dry path for soft bypass and wet/dry mix

- `SoftBypass` (struct) — Dry delay and a 10 ms crossfade

### `dry_wet`
Wet/dry mix with the dry path delayed by the plugin's latency

- `DryWet` (struct) — Wet/dry mix with a latency-aligned dry path and a 10 ms glide

### `delta`
Delta listening: play what the processing adds or takes away

- `Delta` (struct) — Latency-aligned `processed - dry`, gliding in and out

### `gain_comp`
Slow stereo RMS loudness match

- `GainComp` (struct) — Plain state, no allocation; `process` runs per frame on the audio thread

### `lookup_table`
Lookup table built off the audio thread and read on it

- `LookupTable` (struct) — A function sampled at evenly spaced points and read with linear interpolation

### `delay`
Delay lines for dry-path alignment

- `DelayLine` (struct) — A delay of a whole number of samples, for one channel
- `CrossfadeDelay` (struct) — A delay of a whole number of samples that crossfades to a new time, for one channel: the dry path…

### `windows`
Spectral analysis windows with their coherent gain and equivalent noise bandwidth

- `WindowKind` (enum) — Window shape
- Functions: `bessel_i0`, `coherent_gain`, `enbw_bins`

### `window`
Hann weight and a rectangular RMS window

- `WindowRms` (struct) — A rectangular sliding RMS window; see the module documentation

### `noise`
White and pink noise

- `WhiteNoise` (struct) — Seeded uniform white noise in `[-1, 1)`
- `PinkNoise` (struct) — Pink noise: white noise through a sample-rate-aware pole/zero ladder
- Constants: `PINK_RMS`, `PINK_LOW_HZ`

### `simd` [feature: simd]
Vectorised kernels with run-time selected paths

- `Isa` (enum) — The instruction set a `Kernels` table runs on
- `Kernels` (struct) — A table of kernels for one instruction set
- `BiquadBank4` (struct) — A cascade of biquads over four channels at once (see the module docs for the layout)
- `scalar` (mod) — Scalar reference kernels
- `neon` (mod) [aarch64] — SIMD kernels (neon)
- `sse2` (mod) [x86_64] — SIMD kernels (sse2)
- `avx` (mod) [x86_64] — SIMD kernels (avx)

### `downmix` [feature: surround]
Downmix and upmix matrices between SDK speaker layouts and stereo or mono

- `Normalize` (enum) — How the matrix is scaled against clipping
- `SurroundFill` (enum) — What the surround channels of an upmix carry
- `MixSettings` (struct) — Levels in dB for a downmix
- `UpmixSettings` (struct) — Settings for an `Upmix`
- `DownmixTarget` (enum) — Where a downmix goes
- `Downmix` (struct) — A layout folded to stereo or mono
- `Upmix` (struct) — Stereo spread to a layout
- Functions: `roles_of`
- Constants: `ROLE_MONO`, `HALF_POWER_DB`

### `surround_adapter` [feature: surround]
Stereo plugins on surround buses

- `LinkedDetector` (trait) — A plugin that can share its detector with sibling engines
  - Required: `detector_level`, `set_linked_level`
- `LfeMode` (enum) — What happens to the LFE channel on a surround layout
- `SurroundAdapter` (struct) — A stereo plugin on surround buses
- `StereoOnSurround` (type) — The adapter for a plugin that implements `Default`, with a plain function pointer as the factory…
- Constants: `DEFAULT_SURROUND_LAYOUTS`, `DEFAULT_LINK_INTERVAL`

Deprecated (kept for 1.x): `window::hann`
<!-- END:GENERATED -->
