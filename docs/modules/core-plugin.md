# `openplugin-core`: Plugin contract, metadata, and state

## Purpose

Defines the core `Plugin` trait, static descriptors (`PluginInfo`, `ParamInfo`), speaker layouts, identity pins, versioned state snapshots/sessions, factory presets, and foreign-state import types. `openplugin-core` is always enabled; its default-on `foreign-state` Cargo feature gates the legacy container parsers (`bytes`, `chunk`, `import`, `kv`, `plist`, `xml`), while core types (`ForeignStateKind`, `Limits`, `ErrorKind`, `ForeignError`, `Result`) stay available with default features disabled.

## Example

```rust
use openplugin_core::{Category, ParamInfo, Plugin, PluginInfo, Taper, Unit};

static PARAMS: [ParamInfo; 1] = [
    ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db).with_taper(Taper::Linear),
];
static INFO: PluginInfo =
    PluginInfo::new("com.example.gain", "Gain", "Example", "1.0.0", Category::Utility, &PARAMS);

struct Gain { db: f32, linear: f32 }

impl Plugin for Gain {
    fn info(&self) -> &'static PluginInfo { &INFO }
    fn prepare(&mut self, _sample_rate: f32, _max_block: usize, _channels: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id != "gain" { return false; }
        self.db = PARAMS[0].clamp(value);
        self.linear = 10f32.powf(self.db / 20.0);
        true
    }
    fn param(&self, id: &str) -> Option<f32> { (id == "gain").then_some(self.db) }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        for ch in io.iter_mut() {
            for s in &mut ch[..frames] { *s *= self.linear; }
        }
    }
}
```

## Pitfalls

- **Audio-thread rules:** `process`, `process_buses`, `set_param_index`, note/MIDI/expression handlers, `set_transport`, `meters`, and `pull_*` run on the audio thread — no heap allocation, locks, or panics. CLAP also calls `reset` on the audio thread, so keep it allocation-free.
- **`NotePorts` default:** `Plugin::note_ports` defaults to `NotePorts { input: true, output: false }`. An audio effect that reads no MIDI returns both flags `false`.
- **`ParamInfo::clamp` panic:** `ParamInfo::new` is `const` and does not validate bounds; `clamp` is `f32::clamp`, which panics if `min > max` or a bound is `NaN`. Keep `min <= max` and finite.
- **Sample rate precision:** Plugins and DSP see `f32`, while host boundaries (CLAP, LV2, shell ABI) pass `f64`. `sample_rate_supported(f64)` checks `MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE` (`1_000.0..=768_000.0`) before narrowing.
- **`state_is_parameters_only` & chunk lifetime:** Read once at instance creation. Return `true` only when `save_state` always returns `None`; a plugin that ever saves a chunk must return `Some` from a fresh instance before `prepare`, or it stays parameters-only.
- **Parameter order without pins:** Without `ParamPins`, CLAP, VST3, and Audio Unit derive numeric parameter IDs from table position. Do not reorder or insert before existing parameters unless you pin their IDs.
- **`OPST` v1 vs v2 snapshots:** Unpinned tables encode positional v1 (`SNAPSHOT_VERSION = 1`); pinned tables encode id-keyed v2 (`SNAPSHOT_VERSION_KEYED = 2`), which survives reordering and additions. Decoding v1 into a pinned table maps old positions via `ParamIdMap` (CLAP ids).
- **Tail:** Override `tail()` (`Tail`, `Tail::from_samples`). `tail_samples()` is deprecated and only feeds the default `tail()`.
- **`1.0.0-beta.2` additions:** `SessionData` (`Plugin::set_session_data`) stores parameters-only session blobs; `process_f64` / `process_buses_f64` are 64-bit audio, by default converted; with `supports_f64` VST3, AU and CLAP hosts pass doubles (SHELL.md).
- **Reminders:** `MeterFrame` fields are `input_db`, `output_db`, `reduction_db`, `true_peak_db`, `short_loudness_db`, `integrated_loudness_db`, `correlation`, `sidechain_db`, `clip`. `ParamInfo` converts travel via `to_normalized(plain)` / `from_normalized(t)`.

## API

<!-- BEGIN:GENERATED api -->
### Crate root (`openplugin_core`)

- `ControlGrid` (struct) — Cuts blocks into pieces that end on every `period`-th sample since `ControlGrid::reset`, so that…
- `check_group` (fn) — Checks a group path: `""` (the top level), or names separated by `/`, none empty, none starting or…
- `group_name` (fn) — The last name of a group path (`"Envelope"` for `"Filter/Envelope"`)
- `group_parent` (fn) — The parent of a group path (`"Filter"` for `"Filter/Envelope"`), and `""` for a top-level group
- `group_paths` (fn) — Every group path a parameter table uses, each once, parents included and listed before their…
- `groups_valid` (fn) — Whether every parameter's group passes `check_group`
- `GroupError` (enum) — Why `check_group` refused a group path
- `AaxIds` (struct) — The four AAX codes: manufacturer, product, and the mono and stereo plug-in types
- `Category` (enum) — Plugin category for host menus and classification
- `PluginInfo` (struct) — Static descriptor of a plugin
- `Levels` (struct) — Levels for `crate::Plugin::meters`, filled in `process`
- `MeterFrame` (struct) — Levels the audio thread publishes for an editor
- `HostSpace` (struct) — The formats in which a parameter shows hosts its normalized 0..1 travel instead of plain units…
- `ParamInfo` (struct) — Static description of a single plugin parameter
- `ParamText` (struct) — A parameter's own value text: how a plain value prints and how typed text reads back…
- `Skew` (struct) — The exponent of `Taper::Skew`, kept as `f32` bits so a taper stays `Eq` and `Hash`
- `Taper` (enum) — Taper describing how normalized 0..1 travel maps onto parameter values
- `Unit` (enum) — Display unit of a parameter
- `release_momentary` (fn) — Set every momentary parameter back to its default
- `sample_rate_supported` (fn) — Whether `sample_rate` is a finite rate in `MIN_SAMPLE_RATE`..=`MAX_SAMPLE_RATE`
- `Plugin` (trait) — Core Plugin Trait
  - Required: `info`, `prepare`, `reset`, `set_param`, `param`, `process`
  - Provided: `set_offline`, `set_param_index`, `meters`, `supports_f64`, `process_f64`, `process_buses_f64`, `latency`, `max_latency`, `tail_samples`, `tail`, `supported_layouts`, `set_layout`, `prepare_layout`, `process_buses`, `bus_list`, `process_aux`, `note_ports`, `note_on_channel`, `pull_midi`, `pull_midi_long`, `set_host_bypass`, `keeps_latency_when_bypassed`, `bus_meters`, `accepts_sample_rate`, `set_transport`, `note_on`, `note_off`, `midi`, `midi_long`, `all_notes_off`, `note_expressions`, `mpe_input`, `note_on_ref`, `note_off_ref`, `note_expression`, `param_modulation`, `voice_info`, `pull_note_end`, `flush_denormals`, `preset_count`, `preset_name`, `preset_values`, `track_info_changed`, `set_host_notifier`, `set_ara`, `set_session_data`, `editor_state`, `clap_id`, `vst3_ids`, `au_ids`, `aax_ids`, `lv2_uri`, `state_is_parameters_only`, `save_state`, `load_state`, `foreign_state_kinds`, `load_foreign_state`
- `SharedCache` (struct) — Tables built once and shared by every instance in the process, for as long as one of them holds…
- `FrameRate` (struct) — A timecode frame rate
- `TrackInfo` (struct) — What the host says about the track the plugin sits on
- `Transport` (struct) — Host transport state for synchronization
- Constants: `GROUP_MAX_BYTES`, `GROUP_SEPARATOR`, `MAX_SAMPLE_RATE`, `MIN_SAMPLE_RATE`

### `layout`
Speaker layouts a plugin can advertise

- `PortKind` (enum) — How a host should label one bus
- `SpeakerLayout` (enum) — One bus
- `IoConfig` (struct) — Main input, main output, and an optional sidechain input
- `STEREO_LAYOUTS` (static) — The layout a plugin uses when it does not override `crate::Plugin::supported_layouts`
- `BusRole` (enum) — Sidechain or aux
- `BusInfo` (struct) — One further bus: name, channels, role
- `BusList` (struct) — A plugin's buses besides the main pair
- `AuxIo` (struct) — One block's audio of the further buses
- `Tail` (enum) — Decay after the input stops
- `NotePorts` (struct) — Which note ports a plugin wants
- `ParamFlags` (struct) — Flags on a `crate::ParamInfo`
- `BusMeters` (struct) — Per-channel peak and gain reduction of a bus wider than stereo, returned by…
- Functions: `partner_role`, `is_left_role`
- Constants: `MAX_AUDIO_CHANNELS`, `SURROUND_FL`, `SURROUND_FR`, `SURROUND_FC`, `SURROUND_LFE`, `SURROUND_BL`, `SURROUND_BR`, `SURROUND_FLC`, `SURROUND_FRC`, `SURROUND_BC`, `SURROUND_SL`, `SURROUND_SR`, `SURROUND_TC`, `SURROUND_TFL`, `SURROUND_TFC`, `SURROUND_TFR`, `SURROUND_TBL`, `SURROUND_TBC`, `SURROUND_TBR`, `SURROUND_TSL`, `SURROUND_TSR`, `SURROUND_FLW`, `SURROUND_FRW`, `CLAP_SURROUND_MAX`, `SURROUND_ROLE_COUNT`, `BUS_METER_CHANNELS`

### `identity`
Identity pins: the identifiers a host stores for a plugin and its parameters, set explicitly

- `ParamPins` (struct) — The pinned identifiers of one parameter
- `PinFormat` (enum) — The formats whose hosts store a number per parameter
- `PinError` (enum) — Why a set of pins cannot be used
- `ParamIdMap` (struct) — Numeric parameter ids of one format, both ways: the id of a table position and the position of an id
- `Vst3Ids` (struct) — The two VST3 class ids a host stores: the audio processor's (the id a project names the plugin by)…
- `AuIds` (struct) — The Audio Unit subtype and manufacturer codes, four printable ASCII characters each, such as…
- Functions: `params_pinned`, `param_host_ids`, `param_aax_ids`, `state_is_keyed`, `clap_id_valid`, `check_pins`
- Constants: `CLAP_INVALID_PARAM_ID`, `VST3_MAX_PARAM_ID`, `VST3_BYPASS_PARAM_ID`, `VST3_MIDI_PARAM_BASE`, `VST3_MIDI_PARAM_COUNT`, `AAX_PARAM_ID_MAX`, `AAX_BYPASS_PARAM_ID`

### `state`
Versioned parameter snapshot and A/B compare

- `Session` (struct) — Parameter plane plus the plugin's own chunk
- `AbCompare` (struct) — Two full state blobs
- Functions: `encode_params`, `decode_params`, `encode_session`, `join_session`, `split_session`, `decode_session`, `restore_params`
- Constants: `SNAPSHOT_MAGIC`, `SNAPSHOT_VERSION`, `SNAPSHOT_VERSION_KEYED`, `SESSION_MAGIC`, `SESSION_VERSION`

### `session_data`
Session data: a few bytes a plugin keeps with the host's session, beside its parameters, without a…

- `OnLoad` (struct) — A listener of `SessionData::on_load`, registered while this lives: dropping it removes the…
- `SessionData` (struct) — The SDK's copy of one instance's session data (`crate::Plugin::set_session_data`)
- Functions: `encode_record`, `decode_record`
- Constants: `MAX_SESSION_DATA`, `RECORD_MAGIC`, `RECORD_VERSION`

### `preset`
Factory presets as plain text, and a bank that serves them to every format through…

- `Preset` (struct) — One parsed preset: a name and a plain value for every parameter, in descriptor order
- `PresetError` (enum) — Why `parse` refused a preset file
- `PresetBank` (struct) — Parsed presets with `'static` names and values, as the `crate::Plugin` preset methods hand them out
- Functions: `param_index`, `parse`, `write`

### `foreign_state`
Reading the state a plugin written with another SDK saved

- `Limits` (struct) — Bounds on what a reader will build from untrusted input
- `ErrorKind` (enum) — Why a reader refused its input
- `ForeignError` (struct) — A reader's refusal: what, roughly where, and a fixed description
- `Result` (type) — The result of every reader in this module
- `ForeignStateKind` (enum) — Which container a foreign state came from, as the format shells name them (`op_shell.h`,…
- `bytes` (mod) [feature: foreign-state] — A bounds-checked cursor over binary data
- `chunk` (mod) [feature: foreign-state] — Chunks: a block that starts with a magic and says how long it is
- `import` (mod) [feature: foreign-state] — The version-aware import pattern for `Plugin::load_state`
- `kv` (mod) [feature: foreign-state] — Length-prefixed key/value records
- `plist` (mod) [feature: foreign-state] — Apple property lists: the XML form and the `bplist00` binary form
- `xml` (mod) [feature: foreign-state] — A small, strict XML reader for plugin state

### `build`
Helpers for a plugin's `build.rs`

- Functions: `embed_files`
<!-- END:GENERATED -->
