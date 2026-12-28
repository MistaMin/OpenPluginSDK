//! Module: openplugin-dsp
//! Purpose: Realtime-safe DSP building blocks (filters, dynamics, metering, reverbs, spectral, synth, analog/physical, neural).
//! Dependencies: openplugin-core, rustfft, serde_json.
//! Entry: `Biquad`, `Svf`, `Dynamics`, `Limiter`, `Loudness`, `FdnReverb`, `Stft`, `BandlimitedOsc`, `DiodeClipper`, `neural::Model`.
//! Audio thread: Per-sample and block processing allocate nothing, lock nothing, and panic-free; design/IR setup runs off-thread.
//!
//! OpenPluginSDK DSP Library.
//!
//! Realtime-safe DSP building blocks:
//! - `Biquad`: Robert Bristow-Johnson cookbook audio filters.
//! - `Svf`, `MatchedBiquad`, `Butterworth`, `Crossover` (Linkwitz-Riley), `OnePoleFilter`, `DcBlocker`, `Allpass1`, `Allpass2`: TPT, analog-matched and classic filters (see `docs/DSP_COOKBOOK.md`).
//! - `Dynamics`, `GainComputer`, `EnvelopeFollower`, `Ballistics`: linked compressor / expander / gate with soft knee, hysteresis, range, hold, a sidechain hook (Giannoulis, Massberg, Reiss 2012).
//! - `UpwardCurve`: the gain curve that lifts, above or below a threshold, to undo a compressor or to raise quiet parts.
//! - `Limiter`, `TruePeak`: lookahead brickwall limiter with a true-peak ceiling (ITU-R BS.1770-4 Annex 2) held for full-band material too, and a reported latency; a 4x/8x true-peak detector.
//! - `MeterBank`: stereo peak, RMS, PPM, and VU, plus envelope gain reduction.
//! - `LinearPhaseOversampler`: 1x/2x/4x/8x linear-phase resampling, 64 host samples at 2x, 4x and 8x.
//! - `BlockConvolver`: overlap-save playback of a real impulse of at most 1024 taps.
//! - `LongConvolver`: partitioned convolution of impulses of seconds, zero latency, mono, stereo and true stereo (`ConvolverConfig`, `ConvolutionIr`).
//! - [`GainComp`]: slow stereo RMS loudness match. The default cap is ±12 dB. `with_limit` opens it to ±60 dB.
//! - [`SoftBypass`]: dry path delayed by the reported latency, with a short crossfade.
//! - [`DryWet`]: linear wet/dry mix with the dry path delayed by the reported latency and a 10 ms glide.
//! - [`LookupTable`]: a function sampled at evenly spaced points, read with linear interpolation.
//! - [`DelayLine`], [`CrossfadeDelay`]: delays for a dry path; the second one fades to a new time without a click.
//! - [`Delta`]: what the processing adds or removes (processed minus the aligned dry), with a glide.
//! - `Loudness`: BS.1770-4 / EBU R 128 momentary, short-term and gated integrated LUFS (`KWeighting`).
//! - `LoudnessMatch`: automatic gain that holds the output at the input's K-weighted loudness.
//! - `Downmix`, `Upmix`: surround to stereo or mono by channel role (BS.775 / A/52), and the passive stereo upmix.
//! - `SurroundAdapter`, `LinkedDetector`, `LfeMode`: a stereo plugin on surround buses, one engine per channel pair, every parameter linked, an optional shared detector, and a fold to stereo.
//! - [`Dither`]: RPDF/TPDF dither to 8..=24 bits with noise shaping and auto-blank.
//! - `neural::Model`: small Dense/GRU/LSTM/Conv1d inference for amp and pedal models, loaded from JSON.
//! - `Declick`: click and crackle removal by autoregressive detection and least-squares interpolation, on linked channels.
//! - `Dereverb`: late-reverberation suppression for a given reverb time.
//! - `SpectralRepair`: spectral gate and noise reduction from a learned noise profile (spectral subtraction, Wiener, MMSE-STSA).
//! - `Dehum`: zero-latency mains hum and buzz removal with a tracked 50/60 Hz fundamental and harmonic notches.
//! - `Depop`: removal of disc thumps and vocal plosives, with 50 ms of look-ahead.
//! - `SpectralRepair`: spectral gate and noise reduction from a learned noise profile (spectral subtraction, Wiener, MMSE-STSA).
//! - `Stft`, `SpectrumAnalyzer`, [`WindowKind`]: STFT frames with overlap-add, windows with ENBW, and a lock-free spectrum feed to editors.
//! - `ModDelay`, `Interpolation`: fractional, per-sample modulated delay (Hermite, Lagrange, Thiran allpass).
//! - `Lfo`: sine, triangle, saw, square, sample-and-hold and smoothed random, free-running or locked to the host [`openplugin_core::Transport`].
//! - `Chorus`, `Flanger`, `Phaser`: modulation effect building blocks.
//! - [`utility`]: mid/side, width, pan laws, balance, polarity, smoothed dB gain, [`DenormalGuard`].
//! - `TruePeakMeter`, `Ppm` (EBU, DIN, Nordic, BBC), `KMeter`, `VuIec`, `EbuMeter`, `OverCounter`, `WeightingFilter` (A and C), and the lock-free `scope_feed` for correlation and goniometer.
//! - `FdnReverb`, `PlateReverb`, `EarlyReflections`: Jot-Chaigne feedback delay network, Dattorro plate, and tapped-delay early reflections.
//! - `design_kaiser`, `design_least_squares`, `linear_phase_eq`, `minimum_phase_eq`, `MinPhaseHalfband`: FIR design off the audio thread (windowed sinc with Kaiser's formulas, least squares, linear and minimum phase from a magnitude curve, minimum-phase half-band oversampling).
//! - `TransistorLadder`, `DiodeLadder`, `Korg35`, the `wdf` building blocks with `DiodeClipper`, and `TapeHysteresis`: virtual analog (zero-delay-feedback filters, wave digital filters, Jiles-Atherton tape).
//! - `saturate_sample`: Analog tape/tube non-linear saturation models.
//! - `PluckedString`, `WaveguideString`, `WaveguideBore`, `ModalBank`: physical models (Karplus-Strong with the Jaffe-Smith extensions, digital waveguides, modal resonators with bar, plate and membrane presets).
//! - `TimeStretch`, `PitchShifter` (phase vocoder with identity phase locking and onset phase reset), `DelayPitchShifter` (low-latency modulated-delay taps), `YinDetector`, `MpmDetector` (pitch detection with confidence).
//! - `BandlimitedOsc`, `WavetableOsc`, `Adsr`, [`PinkNoise`], `VoiceAllocator`, `SincKernel`: synthesis (PolyBLEP/BLAMP oscillators with hard sync, mip-mapped wavetables, envelopes, noise, voice stealing and glide, a windowed-sinc resampler).
//! - `samples::decode`: WAV, RF64, AIFF, AIFF-C, FLAC, Ogg Vorbis and Opus bytes to planar `f32` channels and a sample rate, off the audio thread.
//! - `sampler::Sampler`: key- and velocity-zoned sample playback on `VoiceAllocator`, with forward loops, band-limited pitch and ADSR (feature `sampler`).
//!
//! # Denormals
//!
//! Most blocks flush their own recursive state. `VuIec`, `MeterBank`,
//! [`GainComp`], `ScopeWriter`, `BlockLevel`, `KWeighting` and
//! `simd::BiquadBank4` do not: they rely on the flush-to-zero the format entries
//! set around every audio-thread call (`Plugin::flush_denormals`, on by
//! default). A plugin that turns that off, or code that uses this crate
//! outside a format entry, should run them under a [`DenormalGuard`].

#![deny(missing_docs)]

// Always compiled (base).
#[path = "base/bass_mono.rs"]
pub mod bass_mono;
#[path = "base/bypass.rs"]
pub mod bypass;
#[path = "base/delay.rs"]
pub mod delay;
#[path = "base/delta.rs"]
pub mod delta;
#[path = "base/dither.rs"]
pub mod dither;
#[path = "base/dry_wet.rs"]
pub mod dry_wet;
#[path = "base/gain_comp.rs"]
pub mod gain_comp;
#[path = "base/lookup_table.rs"]
pub mod lookup_table;
#[path = "base/musical.rs"]
pub mod musical;
#[path = "base/noise.rs"]
pub mod noise;
#[path = "base/pcm.rs"]
pub mod pcm;
#[path = "base/pitch.rs"]
pub mod pitch;
#[path = "base/rate.rs"]
pub mod rate;
#[path = "base/utility.rs"]
pub mod utility;
#[path = "base/window.rs"]
pub mod window;
#[path = "base/windows.rs"]
pub mod windows;

// Feature: simd
#[cfg(feature = "simd")]
#[path = "simd/simd.rs"]
pub mod simd;

// Feature: filters
#[cfg(feature = "filters")]
#[path = "filters/biquad.rs"]
pub mod biquad;
#[cfg(feature = "filters")]
#[path = "filters/crossover.rs"]
pub mod crossover;
#[cfg(feature = "filters")]
#[path = "filters/filters.rs"]
pub mod filters;
#[cfg(feature = "filters")]
#[path = "filters/matched.rs"]
pub mod matched;
#[cfg(feature = "filters")]
#[path = "filters/svf.rs"]
pub mod svf;

// Feature: oversampling
#[cfg(feature = "oversampling")]
#[path = "oversampling/iir_halfband.rs"]
pub mod iir_halfband;
#[cfg(feature = "oversampling")]
#[path = "oversampling/linear_phase.rs"]
pub mod linear_phase;
#[cfg(feature = "oversampling")]
#[path = "oversampling/resample.rs"]
pub mod resample;

// Feature: fir
#[cfg(feature = "fir")]
#[path = "fir/fir_design.rs"]
pub mod fir_design;
#[cfg(feature = "fir")]
#[path = "fir/fir_phase.rs"]
pub mod fir_phase;
#[cfg(feature = "fir")]
#[path = "fir/halfband_min.rs"]
pub mod halfband_min;
#[cfg(feature = "fir")]
#[path = "fir/oversampling.rs"]
pub mod oversampling;

// Feature: surround
#[cfg(feature = "surround")]
#[path = "surround/downmix.rs"]
pub mod downmix;
#[cfg(feature = "surround")]
#[path = "surround/surround_adapter.rs"]
pub mod surround_adapter;

// Feature: metering
#[cfg(feature = "metering")]
#[path = "metering/kmeter.rs"]
pub mod kmeter;
#[cfg(feature = "metering")]
#[path = "metering/loudness.rs"]
pub mod loudness;
#[cfg(feature = "metering")]
#[path = "metering/meter.rs"]
pub mod meter;
#[cfg(feature = "metering")]
#[path = "metering/overs.rs"]
pub mod overs;
#[cfg(feature = "metering")]
#[path = "metering/ppm.rs"]
pub mod ppm;
#[cfg(feature = "metering")]
#[path = "metering/scope.rs"]
pub mod scope;
#[cfg(feature = "metering")]
#[path = "metering/true_peak.rs"]
pub mod true_peak;
#[cfg(feature = "metering")]
#[path = "metering/true_peak_meter.rs"]
pub mod true_peak_meter;
#[cfg(feature = "metering")]
#[path = "metering/weighting.rs"]
pub mod weighting;

// Feature: dynamics
#[cfg(feature = "dynamics")]
#[path = "dynamics/clipper.rs"]
pub mod clipper;
#[cfg(feature = "dynamics")]
#[path = "dynamics/deesser.rs"]
pub mod deesser;
#[cfg(feature = "dynamics")]
#[path = "dynamics/dynamic_eq.rs"]
pub mod dynamic_eq;
#[cfg(feature = "dynamics")]
#[path = "dynamics/dynamics.rs"]
pub mod dynamics;
#[cfg(feature = "dynamics")]
#[path = "dynamics/envelope.rs"]
pub mod envelope;
#[cfg(feature = "dynamics")]
#[path = "dynamics/gain_computer.rs"]
pub mod gain_computer;
#[cfg(feature = "dynamics")]
#[path = "dynamics/upward.rs"]
pub mod upward;
#[cfg(feature = "dynamics")]
#[path = "dynamics/intersample.rs"]
mod intersample;
#[cfg(feature = "dynamics")]
#[path = "dynamics/limiter.rs"]
pub mod limiter;
#[cfg(feature = "dynamics")]
#[path = "dynamics/multiband.rs"]
pub mod multiband;
#[cfg(feature = "dynamics")]
#[path = "dynamics/transient.rs"]
pub mod transient;

// Feature: modulation
#[cfg(feature = "modulation")]
#[path = "modulation/chorus.rs"]
pub mod chorus;
#[cfg(feature = "modulation")]
#[path = "modulation/delay_pitch.rs"]
pub mod delay_pitch;
#[cfg(feature = "modulation")]
#[path = "modulation/flanger.rs"]
pub mod flanger;
#[cfg(feature = "modulation")]
#[path = "modulation/interp.rs"]
pub mod interp;
#[cfg(feature = "modulation")]
#[path = "modulation/lfo.rs"]
pub mod lfo;
#[cfg(feature = "modulation")]
#[path = "modulation/moddelay.rs"]
pub mod moddelay;
#[cfg(feature = "modulation")]
#[path = "modulation/phaser.rs"]
pub mod phaser;

// Feature: reverb
#[cfg(feature = "reverb")]
#[path = "reverb/early.rs"]
pub mod early;
#[cfg(feature = "reverb")]
#[path = "reverb/fdn.rs"]
pub mod fdn;
#[cfg(feature = "reverb")]
#[path = "reverb/plate.rs"]
pub mod plate;
#[cfg(feature = "reverb")]
#[path = "reverb/reverb_common.rs"]
mod reverb_common;

// Feature: convolution
#[cfg(feature = "convolution")]
#[path = "convolution/convolve.rs"]
pub mod convolve;
#[cfg(feature = "convolution")]
#[path = "convolution/partitioned.rs"]
pub mod partitioned;

// Feature: spectral
#[cfg(feature = "spectral")]
#[path = "spectral/dereverb.rs"]
pub mod dereverb;
#[cfg(feature = "spectral")]
#[path = "spectral/pitch_detect.rs"]
pub mod pitch_detect;
#[cfg(feature = "spectral")]
#[path = "spectral/reverb_time.rs"]
pub mod reverb_time;
#[cfg(feature = "spectral")]
#[path = "spectral/spectral_repair.rs"]
pub mod spectral_repair;
#[cfg(feature = "spectral")]
#[path = "spectral/spectrum.rs"]
pub mod spectrum;
#[cfg(feature = "spectral")]
#[path = "spectral/stft.rs"]
pub mod stft;
#[cfg(feature = "spectral")]
#[path = "spectral/vocoder.rs"]
pub mod vocoder;
#[cfg(feature = "spectral")]
#[path = "spectral/wpe.rs"]
pub mod wpe;

// Feature: repair
#[cfg(feature = "repair")]
#[path = "repair/declick.rs"]
pub mod declick;
#[cfg(feature = "repair")]
#[path = "repair/dehum.rs"]
pub mod dehum;
#[cfg(feature = "repair")]
#[path = "repair/depop.rs"]
pub mod depop;

// Feature: synth
#[cfg(feature = "synth")]
#[path = "synth/adsr.rs"]
pub mod adsr;
#[cfg(feature = "synth")]
#[path = "synth/blosc.rs"]
pub mod blosc;
#[cfg(feature = "synth")]
#[path = "synth/oscillator.rs"]
pub mod oscillator;
#[cfg(feature = "synth")]
#[path = "synth/voice.rs"]
pub mod voice;
#[cfg(feature = "synth")]
#[path = "synth/voice_alloc.rs"]
pub mod voice_alloc;
#[cfg(feature = "synth")]
#[path = "synth/wavetable.rs"]
pub mod wavetable;

// Feature: analog
#[cfg(feature = "analog")]
#[path = "analog/adaa.rs"]
pub mod adaa;
#[cfg(feature = "analog")]
#[path = "analog/harmonics.rs"]
pub mod harmonics;
#[cfg(feature = "analog")]
#[path = "analog/korg35.rs"]
pub mod korg35;
#[cfg(feature = "analog")]
#[path = "analog/ladder.rs"]
pub mod ladder;
#[cfg(feature = "analog")]
#[path = "analog/saturation.rs"]
pub mod saturation;
#[cfg(feature = "analog")]
#[path = "analog/tape.rs"]
pub mod tape;
#[cfg(feature = "analog")]
#[path = "analog/wdf.rs"]
pub mod wdf;

// Feature: physical
#[cfg(feature = "physical")]
#[path = "physical/modal.rs"]
pub mod modal;
#[cfg(feature = "physical")]
#[path = "physical/phys_common.rs"]
mod phys_common;
#[cfg(feature = "physical")]
#[path = "physical/pluck.rs"]
pub mod pluck;
#[cfg(feature = "physical")]
#[path = "physical/waveguide.rs"]
pub mod waveguide;

// Feature: neural
#[cfg(feature = "neural")]
#[path = "neural/neural.rs"]
pub mod neural;

// Feature: samples
#[cfg(feature = "samples")]
#[path = "samples.rs"]
pub mod samples;

// Feature: sampler
#[cfg(feature = "sampler")]
#[path = "synth/sampler.rs"]
pub mod sampler;

// Always compiled (base) re-exports.
pub use bass_mono::BassMono;
pub use bypass::SoftBypass;
pub use delay::{CrossfadeDelay, DelayLine};
pub use delta::Delta;
pub use dither::{Dither, DitherKind, NoiseShaping};
pub use dry_wet::DryWet;
pub use gain_comp::GainComp;
pub use lookup_table::LookupTable;
pub use musical::{ms_from_samples, ms_per_beat, samples_from_ms, samples_from_ticks, samples_per_beat};
pub use noise::{PinkNoise, WhiteNoise, PINK_LOW_HZ, PINK_RMS};
pub use pcm::{f32_to_i16, f32_to_i24, f32_to_i32, i16_to_f32, i24_to_f32, i32_to_f32};
pub use pitch::{hz_from_midi, midi_from_hz};
pub use rate::{effective_rate, is_studio_rate, plan_rate, RateError, RatePlan, STUDIO_RATES_HZ};
pub use utility::{balance_gains, db_to_gain, gain_to_db, lerp, ms_decode, ms_encode, polarity, stereo_width, DenormalGuard, Gain, PanLaw, Panner};
#[allow(deprecated)]
pub use window::{hann, WindowRms};
pub use windows::{bessel_i0, coherent_gain, enbw_bins, WindowKind};

// Feature: filters
#[cfg(feature = "filters")]
pub use biquad::{Biquad, FilterType};
#[cfg(feature = "filters")]
pub use crossover::{Crossover, LinkwitzRiley, LrOrder, MAX_BANDS};
#[cfg(feature = "filters")]
pub use filters::{Allpass1, Allpass2, Butterworth, ButterworthKind, DcBlocker, OnePoleFilter, OnePoleMode, MAX_BUTTERWORTH_ORDER};
#[cfg(feature = "filters")]
pub use matched::{MatchedBiquad, MatchedKind};
#[cfg(feature = "filters")]
pub use svf::{Svf, SvfMode};

// Feature: oversampling
#[cfg(feature = "oversampling")]
pub use iir_halfband::{IirHalfband, IirHalfbandError};
#[cfg(feature = "oversampling")]
pub use linear_phase::{LinearPhaseOversampler, OversampleError};
#[cfg(feature = "oversampling")]
pub use resample::{playback_ratio, Quality, SincConfig, SincKernel, SincPlayer};

// Feature: fir
#[cfg(feature = "fir")]
pub use fir_design::{
    design_kaiser, design_least_squares, design_windowed, fir_group_delay, fir_magnitude_db, fir_response, kaiser_attenuation_db, kaiser_beta, kaiser_taps, ls_grid,
    FirError, FirKind, LsBand, LsFit, LsPoint,
};
#[cfg(feature = "fir")]
pub use fir_phase::{
    linear_phase_eq, linear_phase_from_magnitude, linear_phase_latency, minimum_phase_eq, minimum_phase_from_linear, minimum_phase_from_magnitude, mixed_phase_eq,
    mixed_phase_from_magnitude, partial_energy, sample_curve, EqPoint,
};
#[cfg(feature = "fir")]
pub use halfband_min::MinPhaseHalfband;
#[cfg(feature = "fir")]
#[allow(deprecated)]
pub use oversampling::Oversampler2x;

// Feature: surround
#[cfg(feature = "surround")]
pub use downmix::{roles_of, Downmix, DownmixTarget, MixSettings, Normalize, SurroundFill, Upmix, UpmixSettings};
#[cfg(feature = "surround")]
pub use surround_adapter::{LfeMode, LinkedDetector, StereoOnSurround, SurroundAdapter};

// Feature: metering
#[cfg(feature = "metering")]
pub use kmeter::{KMeter, KScale, KZone};
#[cfg(feature = "metering")]
pub use loudness::{bs1770_weight, EbuMeter, EbuScale, KWeighting, Loudness, LoudnessMatch, Target};
#[cfg(feature = "metering")]
#[allow(deprecated)]
pub use meter::{correlation, BlockLevel, MeterBank, MeterReadings, VuIec, VuMeter};
#[cfg(feature = "metering")]
pub use overs::OverCounter;
#[cfg(feature = "metering")]
pub use ppm::{Ppm, PpmType};
#[cfg(feature = "metering")]
pub use scope::{scope_feed, ScopeFrame, ScopeReader, ScopeWriter, SCOPE_POINTS};
#[cfg(feature = "metering")]
pub use true_peak::TruePeak;
#[cfg(feature = "metering")]
pub use true_peak_meter::TruePeakMeter;
#[cfg(feature = "metering")]
pub use weighting::{Weighting, WeightingFilter};

// Feature: dynamics
#[cfg(feature = "dynamics")]
pub use clipper::TruePeakClipper;
#[cfg(feature = "dynamics")]
pub use deesser::{DeEssDetect, DeEssMode, DeEsser};
#[cfg(feature = "dynamics")]
pub use dynamic_eq::{DynEqKind, DynEqMode, DynamicEqBand, DynamicEqParams};
#[cfg(feature = "dynamics")]
#[allow(deprecated)]
pub use dynamics::Compressor;
#[cfg(feature = "dynamics")]
pub use envelope::{Ballistics, Detection, Domain, EnvelopeFollower, Topology};
#[cfg(feature = "dynamics")]
pub use gain_computer::{Dynamics, DynamicsMode, DynamicsParams, GainComputer, Link, Smoothing};
#[cfg(feature = "dynamics")]
pub use limiter::Limiter;
#[cfg(feature = "dynamics")]
pub use upward::{UpwardCurve, UpwardMode};
#[cfg(feature = "dynamics")]
pub use multiband::MultibandCompressor;
#[cfg(feature = "dynamics")]
pub use transient::TransientShaper;

// Feature: modulation
#[cfg(feature = "modulation")]
pub use chorus::{Chorus, MAX_CHORUS_MS, MAX_CHORUS_VOICES};
#[cfg(feature = "modulation")]
pub use delay_pitch::{DelayPitchShifter, MAX_DELAY_PITCH_TAPS};
#[cfg(feature = "modulation")]
pub use flanger::{Flanger, MAX_FLANGER_FEEDBACK, MAX_FLANGER_MS};
#[cfg(feature = "modulation")]
pub use interp::{group_delay, phase_delay, Interpolation};
#[cfg(feature = "modulation")]
pub use lfo::{Feel, Lfo, LfoRate, LfoShape, NoteDivision};
#[cfg(feature = "modulation")]
pub use moddelay::{Glide, ModDelay};
#[cfg(feature = "modulation")]
pub use phaser::{Phaser, MAX_PHASER_FEEDBACK, MAX_PHASER_STAGES};

// Feature: reverb
#[cfg(feature = "reverb")]
pub use early::{EarlyPattern, EarlyReflections, EarlyTap, MAX_EARLY_TAPS};
#[cfg(feature = "reverb")]
pub use fdn::{FdnMatrix, FdnReverb};
#[cfg(feature = "reverb")]
pub use plate::PlateReverb;

// Feature: convolution
#[cfg(feature = "convolution")]
pub use convolve::BlockConvolver;
#[cfg(feature = "convolution")]
pub use partitioned::{ConvolutionIr, ConvolveError, ConvolverConfig, Layout, LongConvolver};

// Feature: spectral
#[cfg(feature = "spectral")]
pub use dereverb::{dereverb_strong, suggest_t60, Dereverb, DereverbParams, MAX_DEREVERB_AMOUNT, MAX_T60_S, MIN_FLOOR_DB, MIN_T60_S, STRONG_AMOUNT};
#[cfg(feature = "spectral")]
pub use pitch_detect::{MpmDetector, Pitch, PitchDetector, YinDetector};
#[cfg(feature = "spectral")]
pub use reverb_time::{estimate_reverb_time, BandReverbTime, ReverbTimeConfig};
#[cfg(feature = "spectral")]
pub use spectral_repair::{GainRule, NoiseSource, ProfileError, RepairConfig, RepairMode, RepairParams, SpectralRepair, StereoLink, MAX_AMOUNT_DB, MAX_SMOOTH_BINS};
#[cfg(feature = "spectral")]
pub use spectrum::{bin_frequency, log_frequency_bins, spectrum_feed, SpectrumAnalyzer, SpectrumConfig, SpectrumReader, SpectrumWriter};
#[cfg(feature = "spectral")]
pub use stft::{check_ola, check_ola_windows, Complex, Identity, OlaReport, SpectralProcessor, StereoSpectralProcessor, Stft, StftConfig, StftError};
#[cfg(feature = "spectral")]
pub use vocoder::{PhaseLocking, PitchShifter, TimeStretch, VocoderConfig};
#[cfg(feature = "spectral")]
pub use wpe::{wpe, WpeConfig, WpeError};

// Feature: repair
#[cfg(feature = "repair")]
pub use declick::{Declick, DeclickConfig, DeclickMode, DeclickParams};
#[cfg(feature = "repair")]
pub use dehum::{Dehum, DehumParams, Mains, MAX_HUM_DEPTH_DB, MAX_HUM_HARMONICS, MAX_HUM_WIDTH_HZ, MIN_HUM_WIDTH_HZ};
#[cfg(feature = "repair")]
pub use depop::{Depop, DepopMode, DepopParams, MAX_DEPOP_HIGHPASS_HZ, MIN_DEPOP_HIGHPASS_HZ};

// Feature: synth
#[cfg(feature = "synth")]
pub use adsr::{Adsr, Ahdsr, Curve, Gate, RetriggerMode, Stage};
#[cfg(feature = "synth")]
pub use blosc::{blamp_residual, blep_residual, BandlimitedOsc, BlWave, BlepOrder};
#[cfg(feature = "synth")]
#[allow(deprecated)]
pub use oscillator::{Oscillator, Wave};
#[cfg(feature = "synth")]
#[allow(deprecated)]
pub use voice::{NoteExpressions, Polyphony, SampleVoice, MOD_SLOTS};
#[cfg(feature = "synth")]
pub use voice_alloc::{Allocation, GlideMode, NoteOff, StealPolicy, Voice, VoiceAllocator, VoiceMode, VoicePhase, ENDED_CAPACITY};
#[cfg(feature = "synth")]
pub use wavetable::{WavetableError, WavetableOsc, WavetableSet};

// Feature: analog
#[cfg(feature = "analog")]
pub use adaa::{Adaa2Taylor, AdaaDroop, ResidualAdaa1};
#[cfg(feature = "analog")]
pub use harmonics::curve_harmonics;
#[cfg(feature = "analog")]
pub use korg35::{Korg35, Korg35Mode};
#[cfg(feature = "analog")]
pub use ladder::{DiodeLadder, TransistorLadder, DIODE_K_CRIT};
#[cfg(feature = "analog")]
pub use saturation::{saturate_sample, SaturationMode};
#[cfg(feature = "analog")]
pub use tape::TapeHysteresis;
#[cfg(feature = "analog")]
pub use wdf::{wright_omega, Capacitor, DiodeClipper, DiodePair, DiodeParams, Inductor, Inverter, Parallel, Resistor, ResistiveVoltageSource, Series, SingleDiode, WdfPort};

// Feature: physical
#[cfg(feature = "physical")]
pub use modal::{mode_ratios, Exciter, ModalBank, ModalPreset, PresetSettings, Strike, MAX_PRESET_MODES, MEMBRANE_ZEROS};
#[cfg(feature = "physical")]
pub use phys_common::{stiff_partial_hz, MAX_DISPERSION_SECTIONS};
#[cfg(feature = "physical")]
pub use pluck::{PluckedString, Tuning};
#[cfg(feature = "physical")]
pub use waveguide::{BoreEnd, WaveguideBore, WaveguideString};

/// Back to `f32`: a finite `x` beyond its range becomes the largest value, not infinity.
#[inline]
pub(crate) fn finite_f32(x: f64) -> f32 {
    x.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32
}
