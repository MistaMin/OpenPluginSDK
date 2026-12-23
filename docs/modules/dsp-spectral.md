# `openplugin-dsp`: Spectral processing and pitch detection

## Purpose

STFT overlap-add frame processing, a lock-free spectrum feed for editors, learned-profile spectral repair/noise reduction, dereverberation (`dereverb`, `reverb_time`, `wpe`), phase-vocoder time-stretch/pitch-shift, YIN/MPM pitch detection, and time-domain restoration (`declick`, `dehum`, `depop`).

- **Cargo features:** `spectral` (pulls `fft`; via `openplugin`: `dsp-spectral`) and `repair` (`declick`, `dehum`, `depop` — pulls `simd` only, no `rustfft`; via `openplugin`: `dsp-repair`).

## Example

```rust
use openplugin_dsp::{bin_frequency, SpectrumAnalyzer, SpectrumConfig};

let rate = 48_000.0;
// Call in prepare (allocates FFT plan and ring/feed buffers).
let (mut analyzer, reader) = SpectrumAnalyzer::new(SpectrumConfig::new(1024, rate)).unwrap();

// Audio thread: allocation-free, wait-free publish into the seqlock feed.
let tone: Vec<f32> = (0..4_096)
    .map(|n| (2.0 * std::f32::consts::PI * 3_000.0 * n as f32 / rate).sin())
    .collect();
analyzer.process(&tone);

// UI thread: copy the latest frame lock-free.
let mut mags = vec![0.0f32; reader.bins()];
let mut peaks = vec![0.0f32; reader.bins()];
if let Some(_frame) = reader.read(&mut mags, &mut peaks) {
    let loudest = (0..mags.len()).max_by(|&a, &b| mags[a].total_cmp(&mags[b])).unwrap();
    let _hz = bin_frequency(loudest, 1024, rate);
}
```

For custom frame processing, wrap a closure or `SpectralProcessor` impl in `Stft::new(channels, StftConfig::hann(frame))`.

## Pitfalls

- **Construct in `prepare`, not on the audio thread:** `Stft::new`, `SpectrumAnalyzer::new`, `SpectralRepair::new`, `TimeStretch::new`, `PitchShifter::new`, `YinDetector::new`, and `MpmDetector::new` allocate buffers and plan `rustfft` transforms. `process*`, `publish`, `read`, and `detect` do not allocate (note: `SpectralRepair::save_profile` does allocate).
- **Report latency via `Plugin::latency()`:** `Stft` latency is exactly `frame` samples regardless of host block size; `PitchShifter::latency()` is `frame / 2 + frame / (2 * min_ratio) + 64` samples.
- **Check COLA/WOLA gain for custom windows:** call `check_ola` or `check_ola_windows` (or inspect `Stft::ola_error`) to verify constant overlap-add gain. Non-zero ripple modulates the resynthesised signal.
- **Never share spectrum buffers with a mutex:** use `SpectrumWriter`/`SpectrumReader` (via `SpectrumAnalyzer::new` or `spectrum_feed`), a single-writer atomic seqlock. Readers receive `None` when no frame has been published or when overtaken too many times; retry on the next paint.
- **Spectral profiles are STFT-specific:** `SpectralRepair` profiles depend on the exact frame size, hop, and sqrt-Hann windowing; `load_profile` refuses mismatched or unversioned bytes.
- **Audio bursts and non-finite inputs:** FFT work runs once per hop, creating periodic CPU bursts. Non-finite samples are zeroed in `Stft`, `PitchShifter`, and pitch detectors. `PitchDetector::detect` returns `Pitch::NONE` if given fewer than `window()` samples.

## API

<!-- BEGIN:GENERATED api -->
### `stft` [feature: spectral]
Short-time Fourier transform frame processor with overlap-add resynthesis

- `SpectralProcessor` (trait) — Receives each spectrum, in place
  - Required: `process_frame`
- `StereoSpectralProcessor` (trait) — Paired-channel callback invoked at every hop by `Stft::process_stereo`
  - Required: `process_stereo_frame`
- `Identity` (struct) — A processor that leaves the spectrum alone
- `StftError` (enum) — Why an `Stft` could not be made
- `OlaReport` (struct) — Overlap-add quality of a window pair at a hop
- `StftConfig` (struct) — STFT settings
- `Stft` (struct) — Multichannel STFT analysis/resynthesis
- Functions: `check_ola_windows`, `check_ola`

### `spectrum` [feature: spectral]
Spectrum analyser and a lock-free feed to an editor

- `SpectrumWriter` (struct) — Audio-side end of the feed
- `SpectrumReader` (struct) — UI-side end of the feed
- `SpectrumConfig` (struct) — Analyser settings
- `SpectrumAnalyzer` (struct) — Mono spectrum analyser that feeds an editor
- Functions: `spectrum_feed`, `bin_frequency`, `log_frequency_bins`

### `spectral_repair` [feature: spectral]
Spectral repair: a spectral gate and noise reduction from a learned noise profile, on the `Stft`…

- `RepairMode` (enum) — What the module does with the learned profile
- `GainRule` (enum) — Gain rule for `RepairMode::Reduce`
- `NoiseSource` (enum) — Where the noise power `N` comes from
- `StereoLink` (enum) — How stereo channels share gain decisions in `SpectralRepair::process_stereo`
- `RepairParams` (struct) — Parameters
- `ProfileError` (enum) — Why profile bytes were refused
- `RepairConfig` (struct) — Settings for `SpectralRepair::new`
- `SpectralRepair` (struct) — Spectral gate and learned-profile noise reduction
- Constants: `MAX_AMOUNT_DB`, `MAX_SMOOTH_BINS`

### `declick` [feature: repair]
Declick and decrackle: autoregressive detection and least-squares repair

- `DeclickMode` (enum) — What the processor looks for
- `DeclickParams` (struct) — Parameters
- `DeclickConfig` (struct) — Settings for `Declick::new`
- `Declick` (struct) — Click and crackle removal on linked channels

### `dehum` [feature: repair]
Mains hum and buzz removal: a tracked fundamental and a bank of narrow notch filters at its…

- `Mains` (enum) — Mains fundamental setting
- `DehumParams` (struct) — Settings for `Dehum`
- `Dehum` (struct) — A zero-latency mains hum and buzz remover
- Constants: `MAX_HUM_HARMONICS`, `MIN_HUM_WIDTH_HZ`, `MAX_HUM_WIDTH_HZ`, `MAX_HUM_DEPTH_DB`

### `depop` [feature: repair]
Pop removal: the low thump a scratch leaves on a disc, and the low burst of a "p" or "b" on a voice

- `DepopMode` (enum) — What kind of pop to remove
- `DepopParams` (struct) — Settings for `Depop`
- `Depop` (struct) — Removes disc thumps or vocal plosives, with 50 ms of look-ahead
- Constants: `MIN_DEPOP_HIGHPASS_HZ`, `MAX_DEPOP_HIGHPASS_HZ`

### `dereverb` [feature: spectral]
Dereverberation by late-reverberation suppression, on the `Stft` frame of this crate

- `DereverbParams` (struct) — Parameters
- `Dereverb` (struct) — Late-reverberation suppression
- Functions: `suggest_t60`, `dereverb_strong`
- Constants: `MIN_T60_S`, `MAX_T60_S`, `MAX_DEREVERB_AMOUNT`, `MIN_FLOOR_DB`, `STRONG_AMOUNT`

### `reverb_time` [feature: spectral]
Blind reverb-time (T60) estimate from the free decays of a signal, per band

- `ReverbTimeConfig` (struct) — Estimator settings
- `BandReverbTime` (struct) — One band's result
- Functions: `estimate_reverb_time`

### `wpe` [feature: spectral]
Offline dereverberation by weighted prediction error (WPE)

- `WpeConfig` (struct) — WPE settings
- `WpeError` (enum) — Why `wpe` refused
- Functions: `wpe`

### `vocoder` [feature: spectral]
Phase vocoder: time stretch and pitch shift, with identity phase locking and onset-triggered phase…

- `PhaseLocking` (enum) — How the phases of bins near a partial are kept together
- `VocoderConfig` (struct) — Vocoder settings
- `TimeStretch` (struct) — Time stretch by a ratio, streaming or offline
- `PitchShifter` (struct) — Real-time pitch shifter: phase-vocoder stretch plus resample

### `pitch_detect` [feature: spectral]
Monophonic pitch detection: YIN and McLeod's pitch method (MPM)

- `Pitch` (struct) — One pitch estimate
- `PitchDetector` (trait) — Common interface of the detectors
  - Required: `window`, `detect`
- `YinDetector` (struct) — YIN detector
- `MpmDetector` (struct) — McLeod pitch method detector
<!-- END:GENERATED -->
