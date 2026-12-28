# Roadmap

## Summary

This is the plan after 1.0 Beta 2. It closes the plugin-surface gaps between this SDK and JUCE 9.0.5. The 0.3 to 1.0 plan is history: [archive/ROADMAP.md](archive/ROADMAP.md). Windows and Linux shipped with 1.0 Beta and stay in [archive/ROADMAP_WINDOWS_LINUX.md](archive/ROADMAP_WINDOWS_LINUX.md).

Each milestone is one minor release. None of them depends on a product plugin. Where a proof needs a plugin, it uses `examples/editor` or `examples/gain`, or a new example under `examples/` when those two cannot show the behaviour.

A milestone is additive. New shell calls are new `op_shell_*` functions. Existing signatures, struct layouts, and saved-state versions stay as [VERSIONING.md](VERSIONING.md) describes them. An ABI bump is not part of this plan. Before the 1.0 tag these milestones are beta minors. After the tag they stay minors for the same reason: a plugin built with the previous version still builds, runs, and reloads its sessions.

The comparison was read from this repository at `25de1de` and from JUCE 9.0.5, then checked against `main` at `5399e65`. Branch new work from current `main`.

## What this SDK will not become

JUCE is a plugin layer plus a desktop application framework. This SDK stays a plugin layer. These JUCE modules are out of scope, and no milestone below starts them:

| JUCE module | Left out |
|---|---|
| `juce_gui_basics` | A general widget toolkit. GoodLookin DRI remains the editor. |
| `juce_graphics` | Path drawing, SVG, JPEG/WebP, HarfBuzz. |
| `juce_opengl`, `WebBrowserComponent` | A GL context or a web UI. See [Later, only if the owner asks](#later-only-if-the-owner-asks). |
| `juce_core`, `juce_events`, `juce_data_structures` | Files, sockets, HTTP, zip, a message thread, `ValueTree`, a general undo manager. `UndoHistory` already records editor parameter gestures. |
| `juce_animation`, `juce_javascript`, `juce_osc` | Animation springs, QuickJS, OSC. |
| `juce_cryptography`, `juce_product_unlocking`, `juce_analytics` | Encryption, license unlock, analytics. |
| `juce_video`, `juce_box2d` | Video playback, 2D physics. |
| VST2 wrapper, Unity wrapper | Legacy VST2, and the Unity native-audio plugin. |

CLAP stays. JUCE does not ship it. Nothing in this plan removes a format the SDK already has.

## Where 1.0 Beta 2 stands

| Area | State |
|---|---|
| Formats | CLAP, LV2, VST3, Audio Unit, AAX. Standalone opens the editor and does not run audio. |
| Parameters and state | `ParamInfo`, groups, tapers, OPST/OPCH, identity pins, foreign-state readers. Factory presets work in `openplugin-host`, the plugin's own editor, CLAP (`preset-load` and discovery), VST3 (program list), Audio Unit (`FactoryPresets`) and LV2 (`manifest.ttl`). AAX SDK 2.8.1 has no call to publish a factory preset list. |
| MIDI | MIDI 1.0 messages of three bytes, MPE, per-note expression, and SysEx of up to 8192 bytes in and out on all five formats ([FORMATS.md](FORMATS.md#long-midi)). No MIDI 2.0. |
| Buses | One main bus and one optional sidechain. Layouts run from mono through 9.1.6, ambisonics through 7th order, and discrete channels. |
| 64-bit audio | `Plugin::process_f64` exists. The default converts to `f32` in place. A plugin with `supports_f64` gets doubles from VST3 (`kSample64`), the Audio Unit (Float64) and CLAP (`data64`). AAX and LV2 are `f32` by their formats ([SHELL.md](SHELL.md#64-bit-audio-abi-15)). |
| Transport | Tempo, time signature, play, record, samples, seconds, quarter notes, bar, loop range, timecode frame rate, host time, edit origin (each where the format has it: [FORMATS.md](FORMATS.md#loop-timecode-host-time-and-edit-origin)). |
| ARA | ARA 2 on VST3, Audio Unit, and macOS CLAP. A source at another sample rate is resampled to the instance's rate. |
| DSP | Wider than `juce_dsp`: filters, dynamics, long convolution, reverb, spectral tools, analog, neural, synth. Missing the small helpers in milestone 1.8. |
| Editor | One software-raster `Editor` on Cocoa, Win32, and X11, with accessibility. |

## How a task is written

Each task names what it changes, which files it owns, and what proves it done. A task is done when that proof passes and the porting guides no longer list the gap. Update `docs/porting/juce.md` (the section "What has no counterpart yet"), `docs/PORTING.md`, and the matching format page in the same change.

## 1.1 Session continuity

People moving a plugin need the host's preset menu and their old sessions.

1. **Factory programs in every format that has them.** `preset_count`, `preset_name`, and `preset_values` become the host's program list. CLAP gains `preset-load` and preset discovery. VST3 gains program lists on the `IUnitInfo` the shell already offers (today it documents "no program lists"). The Audio Unit publishes `kAudioUnitProperty_FactoryPresets`. LV2 publishes programs the way the format allows. AAX publishes page-table programs where the AAX SDK has a call, and the limit is written down where it does not. Owns `crates/openplugin-targets`, `native/vst3`, `native/au`, `native/aax`, `docs/SHELL.md`, `docs/FORMATS.md`. Proof: `examples/editor` shows its two presets in a fake host for each format; selecting one sets every parameter; a plugin with `preset_count() == 0` still shows no list.

2. **Prove a previous plugin's chunk on the native shells.** The code is there since shell ABI 10: a state the VST3, Audio Unit or AAX shell does not recognise goes to `load_foreign_state` when the plugin lists the kind ([PORTING.md](PORTING.md#foreign-state-through-the-shells)). `crates/openplugin-host/tests/shell_foreign_state.rs` proves the ABI calls. Done with a state made by hand: `examples/foreign_state` lists the kinds, and `vst3_foreign_state_proof`, `au_foreign_state_proof` and `aax_foreign_state_proof` load its old state through the built shells. The state is not a captured one; its shape was compared with a capture of a real VST3 and Audio Unit ([PORTING.md](PORTING.md#foreign-state-through-the-shells)), the AAX chunk id was not. Owns the state proofs in `native/vst3`, `native/au` and `native/aax`, and one example that lists the kinds. Proof: a captured JUCE-shaped blob from `openplugin-port capture`, loaded through each native shell, sets the mapped parameters; a corrupt blob changes nothing. The worked echo in `docs/porting/juce.md` is the fixture.

## 1.2 More than one extra bus

An instrument that prints drums to separate outputs, and a dynamics plugin with two sidechains, cannot be written today. `IoConfig` is one main input, one main output, and one optional sidechain.

1. **Several input and output buses.** A plugin declares a list of buses. The main bus stays what it is now. Further inputs are sidechains or aux inputs. Further outputs are aux outputs. One sidechain and no aux outputs remains the default, so every current plugin is unchanged. `IoConfig` is built with struct literals and cannot gain a field, so the list is a new type behind a new `Plugin` method with a default. The host can enable a bus only when the plugin listed it. Channel order stays the SDK's order, as [SURROUND.md](SURROUND.md) describes. Owns `crates/openplugin-core` layouts, `crates/openplugin-targets`, `native/vst3`, `native/au`, `native/aax`, `docs/SURROUND.md`. Proof: a small example with a stereo main and two mono outputs renders a click on output 2 only; a second example with two sidechains meters them apart; `examples/gain` still reports one stereo bus in every format. There now: every format carries the list. **AAX:** mono and stereo further outputs and one sidechain are there; a wider output, an aux input or a second sidechain is refused, because AAX has no place for it ([SURROUND.md](SURROUND.md#several-buses)). Not tried in Pro Tools.

LV2 is included. Where a format cannot express an extra bus, the shell refuses that layout and the doc says so. The shell does not silently fold it.

## 1.3 64-bit audio through the hosts

`process_f64` and `process_buses_f64` are already on the trait. Hosts never see them.

1. **Advertise 64-bit only when the plugin asks.** `supports_f64() == false` stays the default, and every shell keeps processing `f32`, including the VST3 answer for `kSample64`. A plugin that returns true is offered `kSample64` on VST3 and double buffers on the Audio Unit. CLAP and LV2 pass `f64` when the host does. AAX follows the AAX SDK; if AAX has no double path, the doc says so and the shell stays `f32`. The default `process_f64` still converts in place and does not allocate. Owns `native/vst3`, `native/au`, `crates/openplugin-targets`, `docs/SHELL.md`. Proof: a plugin with `supports_f64` true receives a sample that is not exact in `f32` and returns it unchanged; `examples/gain` still reports `f32` only; the VST3 proof that expects `kSample64` to fail is updated so it fails only for a plugin that did not opt in.

## 1.4 MIDI longer than three bytes

`midi` and `pull_midi` carry `[u8; 3]`. Before task 1, SysEx, universal system exclusive, and any other long message never reached the plugin. MIDI 2.0 and MIDI-CI are not this milestone.

1. **Long MIDI in and out.** Add `midi_long` and `pull_midi_long` with defaults that do nothing, and keep the three-byte calls. The core parser already understands SysEx; the format entries stop dropping it. A message that does not fit the documented cap is refused, and the cap is written down. Owns `crates/openplugin-core` MIDI, `crates/openplugin-targets` (`lv2.rs` is the entry that skips SysEx today), `native/vst3`, `native/au`, `native/aax`. Proof: a SysEx of more than three bytes round-trips on CLAP, LV2, and VST3, is delivered at its sample offset, and a plugin that implements only `midi()` still receives note-ons. Audio Unit and AAX are in the proof where those formats carry SysEx. **Done:** [FORMATS.md](FORMATS.md#long-midi) has the cap, the rules and the proofs.

2. **Standard MIDI files.** Read and write type 0 and type 1 files off the audio thread, with their tempo and time-signature events. A truncated file is rejected. Owns `crates/openplugin-core` MIDI. Proof: a known type 0 and a known type 1 file decode to the events that were written, a SysEx included, and writing them again gives the same events.

## 1.5 A standalone that plays

The standalone target opens the editor in a window and does not open an audio device or a MIDI device.

1. **Play the plugin on the machine's audio device.** The window that `openplugin-dri` already opens gains an audio callback and a MIDI input. One file per platform, as [PLATFORMS.md](PLATFORMS.md) requires. The audio thread follows the same rules as `process`: no allocation, no lock, no file. Sample rate and block size come from the device. A missing device leaves the editor open and the audio silent. Owns `crates/openplugin-dri` standalone windows, a new device module next to `openplugin-host`, `docs/BUILD.md`. Proof: a headless device stand-in runs `examples/gain` for one second and the output matches `openplugin-host` given the same input; opening the window still works with no device.

This is not a plugin host. Loading someone else's VST3 stays out of this milestone.

## 1.6 Samples

JUCE reads WAV, AIFF, FLAC, Ogg Vorbis, Opus, and CoreAudio formats, and plays them from `SamplerVoice`. This SDK has PCM helpers and wavetable oscillators, and no sample map.

1. **Read WAV and AIFF off the audio thread.** A reader returns planar `f32` and the file's sample rate. It rejects a truncated file. It does not run on the audio thread. `decode` reads FLAC (RFC 9639, all of it, checked against the `flac` program), Ogg Vorbis (1 to 8 channels, checked against libvorbis) and Opus (RFC 6716, 8251 and 7845, passing the 12 official test vectors) too. Owns `crates/openplugin-dsp` (a `samples` module), `docs/DSP_COOKBOOK.md`. Proof: a known WAV and a known AIFF decode to the samples that were written, including a 24-bit file and an odd channel count.

2. **A key-zoned sampler voice.** Zones map a key range and a velocity range onto a buffer from task 1. `VoiceAllocator` starts and steals voices as it does today. No SFZ in this task. Owns `crates/openplugin-dsp`, `examples/` (a small instrument). Proof: two notes play two zones; a note outside every zone is silent; the conformance kit passes with the allocator's existing rules.

## 1.7 Transport and ARA rates

1. **Loop, timecode, and host time on `Transport`.** Add a loop range (start and end, in quarter notes), a timecode frame rate (base rate, drop-frame, pull-down), the host's clock time in nanoseconds, and the edit origin (where the song starts in timecode, in seconds). Each is absent when the host has none. Existing fields stay. A host that sends none of them leaves them empty, and current plugins are unchanged. `OpTransport` carries no size, so the native shells pass the new values through a new `op_shell_*` function. Owns `crates/openplugin-core` transport, every format entry, `docs/FORMATS.md`. Proof: a fake host sets a loop, 29.97 drop-frame, a clock time, and an edit origin, the plugin reads all four, and a host that sends none leaves them empty.

2. **ARA sources at another sample rate.** Today a source whose rate is not the instance rate plays as silence ([ARA.md](ARA.md)). Resample it into the instance rate on the ARA model thread, and play that. The audio thread only reads the prepared buffer. Owns `native/ara`, `crates/openplugin-core` ARA. Proof: a source at 44.1 kHz played by a 48 kHz instance is not silence, and a source already at the instance rate is unchanged.

## 1.8 Small DSP helpers

The musical blocks are already in `openplugin-dsp`. These are the `juce_dsp` pieces a port still has to write by hand. No MKL and no FFTW: `rustfft` stays the FFT.

1. **`DryWet`.** Wet and dry with the dry path delayed by the plugin's latency, and a glide on the mix. `SoftBypass` stays the bypass path. Owns `crates/openplugin-dsp`. Proof: at 100 percent wet the dry contributes nothing; at a latency of 37 samples the dry aligns with the wet; a mix change does not click.

2. **`LookupTable`.** A table built off the audio thread, read on it, with linear interpolation. Owns `crates/openplugin-dsp`. Proof: the ends of the table match the function that filled it, and a value between two points lies between them.

`AudioBlock`, `ProcessorChain`, and public SIMD registers are not a goal. Plugins already own their buffers, and `openplugin-dsp` has its SIMD paths.

## 1.9 Binaural

A surround mix on headphones. The measurements are the owner's choice: SADIE II of the University of York (Apache-2.0), with both of its dummy heads, D1 (Neumann KU100) and D2 (KEMAR).

1. **Speaker layouts to two ears.** Every speaker layout from mono to 9.1.6 is filtered with the measured response of each speaker's direction. The head can be changed while audio runs. The crate carries only the directions the layouts need, and a plugin that does not depend on it carries none of the data. Owns `crates/openplugin-binaural`, `examples/binaural`, `NOTICE`. Proof: an impulse on each speaker gives that direction's measured response at both ears for both heads; a left speaker is louder and earlier at the left ear; a head change does not click; the audio path does not allocate; the conformance kit passes on the example.

2. **Ambisonic layouts.** Orders 1 to 7 from the same responses: decoded at virtual speakers once, off the audio thread, so the audio path runs one filter pair per ambisonic channel. Proof: a source encoded at the left is louder and earlier at the left ear; a source encoded at the front is as loud as on FC; the ear signals below 700 Hz match the measured response of the direction.

## Later, only if the owner asks

Do not start these while 1.1 to 1.8 are open. Each one is its own milestone.

- **MIDI 2.0 UMP, then MIDI-CI.** After 1.4. A translator between MIDI 1.0 and UMP, then the CI discovery classes. Not before long MIDI works.
- **AUv3.** Already named in the archived plan. An app extension for iPhone, iPad, and the Mac, on the shell ABI, in its own milestone.
- **A plugin graph.** `openplugin-host` renders this SDK's own plugins. A host that loads foreign CLAP, VST3, and Audio Unit plugins, and a graph of them, is a separate product. `openplugin-port` stays a scanner.
- **Faust.** The archived porting task 6. It needs the Faust compiler installed by the owner.
- **A web view or an OpenGL editor.** Either one replaces the pixel-frame contract for plugins that opt in. DRI stays the default. Not started from this document alone.
- **Writing audio files, and MP3 or the system's own formats.** After 1.6, which only reads.
- **A waveform view and an on-screen keyboard** as DRI controls.
- **Another toolkit's view inside the editor.** An `NSView`, `HWND`, or X11 window as a child of the DRI surface.
- **Maths helpers.** The matrix, polynomial, special-function, and fast-approximation types of `juce_dsp`.

## Order

Ship in this order: 1.1, 1.2, 1.3, 1.4, 1.5, 1.6, 1.7, 1.8. A later milestone may start when the previous one's proofs are green. 1.9 depends on none of them and may be built beside them. The items under "Later" wait for a yes.
