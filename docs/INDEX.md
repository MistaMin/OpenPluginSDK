# OpenPluginSDK Documentation Index

Open only the 1–2 pages for your task; open `.rs` only if the docs do not answer.

## Layer model

`openplugin` re-exports `openplugin-core`, `openplugin-dsp`, `openplugin-dri`, `openplugin-host`, `openplugin-targets`, and `openplugin-testing`. `openplugin-standalone` is the engine. `openplugin-binaural` renders speaker layouts to headphones. `openplugin-port` is the porting CLI.

## `openplugin::prelude::*`

23 types/traits: `Category`, `Channels`, `ChannelsMut`, `Editor`, `EditorFactory`, `EditorHost`, `EditorState`, `Frame`, `HostSpace`, `IoConfig`, `MeterFrame`, `NotePorts`, `ParamFlags`, `ParamInfo`, `Plugin`, `PluginInfo`, `SessionData`, `Skew`, `SpeakerLayout`, `Tail`, `Taper`, `Transport`, `Unit`.

3 export macros: `export_clap!`, `export_lv2!`, `export_shell!` (plus `openplugin::targets::export_ara!`).

## Task → Read these pages

| Task | Read |
|---|---|
| Create a new plugin | [recipes/new-plugin.md](recipes/new-plugin.md), [modules/core-plugin.md](modules/core-plugin.md), [modules/targets.md](modules/targets.md) |
| Add a GUI | [recipes/add-editor.md](recipes/add-editor.md) (nothing else) |
| Draw a GUI by hand | [recipes/custom-editor.md](recipes/custom-editor.md), [modules/dri.md](modules/dri.md), [modules/dri-scene.md](modules/dri-scene.md) |
| Build EQ / filter / dynamics | [recipes/dsp-eq-comp.md](recipes/dsp-eq-comp.md), [modules/dsp-filters.md](modules/dsp-filters.md), [modules/dsp-dynamics.md](modules/dsp-dynamics.md) |
| Add state, presets, identity pins | [recipes/state-and-presets.md](recipes/state-and-presets.md), [modules/core-plugin.md](modules/core-plugin.md) |
| Add MIDI, MPE, or synth | [recipes/midi-and-mpe.md](recipes/midi-and-mpe.md), [modules/core-rt-midi.md](modules/core-rt-midi.md), [modules/dsp-synth.md](modules/dsp-synth.md) |
| Run conformance or builds | [recipes/conformance-and-build.md](recipes/conformance-and-build.md), [modules/testing.md](modules/testing.md) |
| Work on metering / loudness / scope | [modules/dsp-metering.md](modules/dsp-metering.md) |
| Work on delays, reverb, convolution | [modules/dsp-time-reverb.md](modules/dsp-time-reverb.md) |
| Work on STFT, spectral, pitch detect | [modules/dsp-spectral.md](modules/dsp-spectral.md) |
| Work on analog, WDF, physical, neural DSP | [modules/dsp-analog-phys-neural.md](modules/dsp-analog-phys-neural.md) |
| Embed/host a plugin | [modules/host.md](modules/host.md) |
| Port an existing plugin | [modules/port.md](modules/port.md), [PORTING.md](PORTING.md) |

## Module reference

<!-- BEGIN:GENERATED index -->
| Module page | Covers | Tokens |
|---|---|---:|
| [core-plugin](modules/core-plugin.md) | Plugin trait, descriptors, layouts, identity, state, session data, presets, foreign state | ~2950t |
| [core-rt-midi](modules/core-rt-midi.md) | Plane/seqlock/SPSC/worker, smoothers, channels, MIDI/MPE/expression, MIDI files, ARA | ~2375t |
| [core-editor](modules/core-editor.md) | Editor trait, EditorHost, damage, accessibility, gestures, keys | ~1414t |
| [dsp-base-util](modules/dsp-base-util.md) | Rate, gain, PCM, samples, dither, bypass, dry/wet, lookup table, delay, windows, SIMD, surround | ~2588t |
| [dsp-filters](modules/dsp-filters.md) | Biquad, SVF, matched EQ, Butterworth, crossover, FIR, resample, oversample | ~1772t |
| [dsp-dynamics](modules/dsp-dynamics.md) | Envelopes, compressor/gate, limiter, clipper, de-esser, dyn EQ, multiband | ~1529t |
| [dsp-metering](modules/dsp-metering.md) | True-peak, peak/RMS/VU, PPM, K-meter, scope, BS.1770/R128 loudness | ~1412t |
| [dsp-time-reverb](modules/dsp-time-reverb.md) | Mod delay, LFO, chorus/flanger/phaser, ER, FDN, plate, convolution | ~1834t |
| [dsp-spectral](modules/dsp-spectral.md) | STFT/OLA, spectrum, spectral repair, declick/dehum/depop/dereverb/WPE, vocoder, pitch | ~1885t |
| [dsp-synth](modules/dsp-synth.md) | ADSR/AHDSR, PolyBLEP, wavetables, voice allocation and glide | ~1337t |
| [dsp-analog-phys-neural](modules/dsp-analog-phys-neural.md) | ADAA, saturation, ladder/Korg35, WDF, tape, pluck/waveguide/modal, neural | ~1919t |
| [dri](modules/dri.md) | Panel, GUI checker, SceneCanvas, controls, DesignEditor, Cocoa/Win32/X11 views | ~1953t |
| [targets](modules/targets.md) | export_clap!, export_lv2!, export_shell!, export_ara!, LV2 TTL generation | ~1047t |
| [host](modules/host.md) | In-process HostSession, parameter plane, gated state, rendering | ~865t |
| [standalone](modules/standalone.md) | Standalone Player, MIDI queue, stand-in | ~790t |
| [binaural](modules/binaural.md) | Binaural speaker layouts to headphones | ~1196t |
| [testing](modules/testing.md) | Conformance suite, allocation check, RNG, benchmarks | ~1741t |
| [port](modules/port.md) | Plugin scanner, state capture, null-tester, and project scaffolder | ~1977t |
| [dri-scene](modules/dri-scene.md) | Hand-curated GoodLookin DRI scene, controls, and text API | ~2205t |
<!-- END:GENERATED -->

## Deep dives (open on demand only)

- Current plan: [ROADMAP.md](ROADMAP.md).
- Architecture & contracts: [ARCHITECTURE.md](ARCHITECTURE.md), [VERSIONING.md](VERSIONING.md), [PLATFORMS.md](PLATFORMS.md), [STABILITY.md](STABILITY.md), [PERFORMANCE.md](PERFORMANCE.md)
- Formats & native shells: [FORMATS.md](FORMATS.md), [FORMAT_PARITY.md](FORMAT_PARITY.md), [SHELL.md](SHELL.md), [ARA.md](ARA.md), [BUILD.md](BUILD.md), [PUBLISHING.md](PUBLISHING.md), [CPP_BRIDGE.md](CPP_BRIDGE.md)
- Editor & DRI details: [EDITOR.md](EDITOR.md), [DRI_GUIDE.md](DRI_GUIDE.md), [EXPRESSION.md](EXPRESSION.md), [SURROUND.md](SURROUND.md)
- DSP & tools: [DSP_COOKBOOK.md](DSP_COOKBOOK.md), [CONVOLVE.md](CONVOLVE.md), [FREEQ.md](FREEQ.md), [TESTING_PLUGINS.md](TESTING_PLUGINS.md), [HOST_TESTS.md](HOST_TESTS.md), [AAX_VALIDATOR.md](AAX_VALIDATOR.md)
- Historical archive: [archive/API_REVIEW.md](archive/API_REVIEW.md), [archive/ROADMAP.md](archive/ROADMAP.md), [archive/ROADMAP_WINDOWS_LINUX.md](archive/ROADMAP_WINDOWS_LINUX.md), [archive/STATUS.md](archive/STATUS.md)
