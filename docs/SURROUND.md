# Stereo plugins on surround buses

`openplugin_dsp::SurroundAdapter` lets a plugin written for stereo run on 5.0, 5.1, 7.1, 7.1.4, 5.1.4 and other surround buses. It is itself a `Plugin`, so the export changes by one line:

```rust
// before
export_clap!(MyCompressor);
// after (default options)
export_clap!(StereoOnSurround<MyCompressor>);
```

`StereoOnSurround<P>` is `SurroundAdapter<P, fn() -> P>` with a `Default` impl, which is what the export macros need. The options below need a builder call, so to export an adapter with options, wrap it in a small type of your own that implements `Default` (and forwards `Plugin`), or call the builder where you construct the plugin yourself.

The adapter lives in `openplugin-dsp`, not `openplugin-core`: its fold-to-stereo mode uses `Downmix`, and core cannot depend on dsp. It uses only the public `Plugin` trait and the channel-role helpers of `openplugin_core::layout`.

It is opt-in. A widener, a reverb or anything that needs speaker positions should have its own surround code: the adapter treats every pair as an independent stereo signal.

## Options

```rust
SurroundAdapter::new(MyCompressor::default)
    .surround_layouts(&[SpeakerLayout::Surround51, SpeakerLayout::Surround714])
    .fold_layouts(&[SpeakerLayout::Surround51])   // surround in, stereo out
    .lfe(LfeMode::Pass)                           // Process (default), Pass or Mute
    .fold_settings(MixSettings::default())        // BS.775 levels
    .linked()                                     // needs LinkedDetector
    .link_interval(32)                            // frames between detector exchanges
```

`new` publishes the inner plugin's own layouts (the first stays the default), then 5.0, 5.1, 7.1, 7.1.4 and 5.1.4 with matching input and output, then the fold layouts (none by default). Surround and fold layouts have no sidechain. A layout the inner plugin lists itself goes straight to it, sidechain included. If the inner plugin does not list stereo, only its own layouts are published.

## Engines

On a surround layout the adapter runs, in this order:

1. one engine per left/right pair from `SpeakerLayout::pairs()` (front, sides, backs, front wides, height pairs, top sides), prepared as stereo;
2. one engine per unpaired non-LFE channel (centre, back centre, top centre). If the inner plugin lists mono in and out, it is prepared as mono. Otherwise it is prepared as stereo, fed the channel on both inputs, and the **left** output is taken. A stereo-linked, symmetric plugin sounds the same either way;
3. for `LfeMode::Process`, one more such engine for the LFE. `Pass` leaves the LFE as it is; `Mute` writes zeros.

Engines are created from the factory in `prepare_layout` (allocation allowed there) and never on the audio path. A new engine starts with the first engine's parameters and state.

## Parameters, state and reads

- `set_param` and `set_param_index` go to every engine. `param`, `meters`, `bus_meters`, `latency`, `tail` and `save_state` come from the first engine, which is the front pair on a surround layout. `load_state` loads into all.
- `gain_reduction_db` is the largest of any engine.
- All engines have the same latency, so the bus latency is the inner plugin's. The tail is the inner tail.
- MIDI, transport, offline and bypass go to every engine.

## Shared detector

A compressor on five pairs with independent detectors pulls the image around: the loud pair is turned down and the quiet pairs are not. Implement `LinkedDetector` on the inner plugin and call `.linked()`:

```rust
impl LinkedDetector for MyCompressor {
    fn detector_level(&self) -> f32 { self.envelope }       // >= 0, bigger asks for more change
    fn set_linked_level(&mut self, level: f32) { self.linked = level; }
}
// in process: let effective = self.envelope.max(self.linked);
```

The unit of the level is the plugin's choice; the adapter only takes the maximum. The adapter processes in chunks of `link_interval` frames (default 32). After each chunk it takes the largest `detector_level` of the linked engines and calls `set_linked_level` on all of them. The LFE engine is not part of the link, so a loud bass does not clamp the program. It resets the link to 0.0 on `reset` and `prepare_layout`; a plugin that does not implement the trait runs independently.

Limits: the link lags by one chunk, so a transient on one pair reaches the others up to `link_interval` frames late. It is exact for steady and slowly moving signals. Chunks restart at each host block, so a linked output depends slightly on the block boundaries. An unlinked adapter is block-size independent whenever the inner plugin is.

## Fold to stereo

A fold layout is surround in, stereo out (`IoConfig { input: Surround51, output: Stereo, .. }`). Per block the adapter computes `stereo = Downmix(input)` (BS.775 by default; `fold_settings` changes the levels, and the LFE is dropped unless `lfe_db` is set), runs one inner engine on `stereo`, and writes the result to channels 0 and 1. The other channels are zeroed. So `out = inner(Downmix(in))`, with no added latency. The roles come from the layout, so every SDK layout with a speaker map folds.

## Binaural

`openplugin-binaural` renders any speaker layout from mono to 9.1.6 and ambisonic layouts `Ambisonic(1..=7)` (ACN, SN3D) to stereo headphones. Speaker layouts filter each speaker with the measured left- and right-ear response of its direction (SADIE II KU100 or KEMAR, 48 kHz, 256 taps; one leading sample cut, one gain per head) and sum. Ambisonic layouts run `(order + 1)^2` filter pairs per ear whose filters were computed offline from the same responses with magnitude least squares (Schörkhuber et al., DAGA 2018), 223 kB per head. It is its own crate because the data is Apache-2.0 only; no other SDK crate depends on it, and a plugin that does not use it carries none of the data. `Binaural::new(layout, head, sample_rate)` accepts orders 1–7 and refuses order 0 and 8; it allocates and prepares both heads off the audio thread, and `process`, `set_head` (20 ms crossfade), `set_lfe_db` (20 ms glide on speaker LFE; ambisonics have no LFE) and `reset` allocate nothing. No buffering latency is added, but the filters hold the sound back by about 2 ms (energy centre of FC near sample 107 at 48 kHz), which the plugin does not report to the host; other sample rates resample the filters with `SincKernel`. The speaker LFE is silent by default (BS.775 and A/52 drop it) until `set_lfe_db` sends it unfiltered and equally to both ears, delayed by 76 samples at 48 kHz to match the measured low-frequency group delay. `examples/binaural` is the plugin: speaker layouts and ambisonic orders 1–7 in, stereo out, head and LFE level parameters. See [modules/binaural.md](modules/binaural.md).

## Several buses

A plugin has one main input and one main output, described by `IoConfig`, and by default at most one sidechain. A plugin that needs more (a drum instrument with an output per drum, a dynamics plugin with two keys) returns a `BusList` from `Plugin::bus_list`:

```rust
use openplugin::core::{AuxIo, BusInfo, BusList};

static BUSES: BusList = BusList::new(
    &[BusInfo::sidechain("Key A", SpeakerLayout::Stereo), BusInfo::sidechain("Key B", SpeakerLayout::Mono)], // further inputs
    &[BusInfo::aux("Kick", SpeakerLayout::Mono)],                                                           // further outputs
);

fn bus_list(&self) -> Option<&'static BusList> { Some(&BUSES) }

fn process_aux(&mut self, io: &mut [&mut [f32]], aux: &mut AuxIo<'_, '_>, frames: usize) {
    let key_b: &[&[f32]] = aux.input(1);          // empty if there is no such bus
    let kick: &mut [&mut [f32]] = aux.output(0);  // arrives silent
}
```

- The list is fixed: it is the same for every `IoConfig` and for the life of the plugin. The main bus stays what `supported_layouts` says. With a list, `IoConfig::sidechain` is not read: the further inputs are the list's.
- `process_aux` is called in place of `process_buses`. Every listed bus is there on every block: an input the host did not connect or switched off is silent, an output it did not connect is thrown away. A slice may be longer than `frames`. The default `process_aux` hands the first further input to `process_buses` and leaves the further outputs silent.
- Channels of every bus are in the SDK's order, as for the main bus; each format entry reorders a surround aux bus with that bus's own map.
- The host can use listed buses only. Asking for another bus, or another width of a listed bus, is refused and changes nothing.
- All further inputs together, and all further outputs together, have at most 64 channels (`MAX_AUDIO_CHANNELS`). `BusList::new` refuses a longer list in every format alike: a `static` list does not compile, so no bus is ever cut or left out.
- Audio is `f32`: a plugin with a list is not given the 64-bit calls.
- Host bypass in the VST3 and AAX shells fades the main output to the dry signal; the further outputs have no dry signal and are silent from the first bypassed block. In CLAP and LV2 bypass is the plugin's own.
- `SurroundAdapter` passes the list and `process_aux` through in native mode; in its per-pair and fold modes the further inputs are not read and the further outputs are silent.

| Format | Further buses | What is refused |
|---|---|---|
| CLAP | One audio port per bus after the main port, named after the bus; port id is the bus index plus 1. No port is `IS_MAIN`. | No instance for a list with a surround bus CLAP has no channel ids for (5.1.2, 7.1.2, 9.1.6) or an empty bus. In a layout without a main output the host's first output port is the first further output, as on the input side. |
| LV2 | One audio port per channel. Inputs sit where the sidechain ports are (`PortMap::sidechain_first`), symbols `aux_in_<bus>_<channel>`, `lv2:isSideChain` for a sidechain. Outputs follow the latency port (`PortMap::aux_out_first`), symbols `aux_out_<bus>_<channel>`. All `lv2:connectionOptional`. The main bus stays stereo. | No instance for an empty bus. LV2 has no channel roles, so a surround aux bus is its channels in the SDK's order. |
| VST3 | One `kAux` bus per bus after the main bus, not active by default. `setBusArrangements` takes the main buses alone, or with the further buses at their listed arrangements. | The component does not initialize when a bus has no VST3 arrangement (discrete, ambisonics above 4th order). An arrangement set with another bus count or another width returns `kResultFalse`. |
| Audio Unit | One input or output element per bus after the main element, named after the bus. The host may pull the output elements in any order, leave some out, or ask twice: the plugin runs once per render cycle. | The unit does not initialize (`kAudioUnitErr_FailedInitialization`) for an empty bus or a speaker set no channel layout tag names; every named `SpeakerLayout`, discrete and ambisonic buses included, has one. Another width, element count or element number returns an error and changes nothing. |
| AAX | One auxiliary output stem per output, mono or stereo, named after the bus with its width (`Kick (mono)`). One input of kind sidechain is the AAX side chain, which is mono: a wider bus gets the key on channel 0 and silence on the others. | `GetEffectDescriptions` fails, so the plugin is not offered, for a second further input, a further input that is not a sidechain, an output wider than stereo or discrete, and on a host without auxiliary outputs (Media Composer, VENUE). AAX has nothing to carry them with, and no bus is folded or dropped. |

A plugin without a list keeps its one sidechain from `IoConfig` in every format.

Proof: `examples/aux_outputs` (Drum Outs: a stereo main and two mono outputs) and `examples/two_sidechains` (Two Keys) each have `tests/buses.rs`, which drives CLAP, LV2 and the shell ABI through their own entry points: a click on the second aux output is there at its sample, after an earlier event split the block, and every other bus is silent; two sidechains reach two meters, swapped inputs swap them, and a missing input is silent. `examples/gain/tests/buses.rs` shows a plugin without a list is one stereo bus each way. `vst3_buses_proof` (`native/vst3/buses_host.cpp`) repeats all three through built VST3 bundles, and `au_buses_proof` (`native/au/buses_host.cpp`) through built Audio Unit components. The `aax_buses_*` proofs (`native/aax/host_buses.cpp`) do it through the AAX shell, where Two Keys is refused and a stand-in plugin with one listed sidechain reads the key; none of this was tried in Pro Tools.

## Proof

`crates/openplugin-dsp/tests/surround_adapter.rs`, with a gain plus compressor test plugin:

- 5.0, 5.1, 7.1.4 and 5.1.4 in every LFE mode are bit-identical to engines run by hand on the pairs (odd block sizes);
- the mono path and the duplicate path agree;
- with `linked()`, bit-identical to a by-hand run of the same chunk exchange, and the gain on every non-LFE channel is equal (to 1e-5) while the independent run leaves the quiet channels alone;
- fold output is bit-identical to the inner plugin run on the `Downmix` of the input; the other channels are silent;
- parameters, state, latency and tail; layouts are pooled and refuse what they do not list;
- the conformance kit passes (linked, with fold layouts), and `process` does not allocate in any mode.

The shell tables are done: every surround layout the adapter publishes (5.0, 5.1, 7.1, 7.1.4, 5.1.4) has a VST3 arrangement, Audio Unit tags and an AAX stem, and CLAP names all of them; the channel order proof (roadmap 0.6 task 8, `examples/role_tags`, `docs/SHELL.md` Proof) shows every role at its index through each. LV2 runs stereo only. Not covered yet: the adapter itself through the shells, and its fold layouts (surround in, stereo out), which the role proof does not declare; so "in every format" is not claimed.
