# `openplugin-port`: Porting scanner, capture, null-test, and scaffold

## Purpose

Offline porting CLI and library (`openplugin-port`) that scans existing CLAP, VST3, Audio Unit, and AAX bundles, captures saved states, null-tests ports against originals, and scaffolds new OpenPluginSDK crates. See [`../PORTING.md`](../PORTING.md) for the end-to-end porting guide.

**Status:** `publish = false` — internal developer tooling, **not** part of the frozen 1.0 plugin API.

## CLI workflow

- `openplugin-port scan <plugin>... [--out DIR] [--timeout S] [--format FMT]` — inspect a bundle and emit `<name>.<format>.manifest.json` and `<name>.<format>.params.rs`.
- `openplugin-port capture <plugin>... [--out DIR] [--set PARAM=VALUE]... [--load-component FILE] [--load-controller FILE]` — save default, factory preset, restored-session, and `--set` state blobs with parameter readbacks.
- `openplugin-port new --from <manifest.json> [--out DIR] [--name CRATE] [--sdk PATH | --sdk-version VER]` — scaffold a compiling plugin crate with the parameter table, `PluginInfo`, identity pins, state stub, and null test.
- `openplugin-port null <original> <port> [--input SPEC] [--automation SPEC] [--param-map FILE] [--tolerance T] [--save DIR]` — render both plugins, align by latency, and compare (exit `0` pass, `1` mismatch, `3` render failure); `param-map` builds the id map from manifests.

## Pitfalls

- **Never used by the plugin runtime.** `openplugin-port` is offline tooling only and must not be added as a dependency of plugin crates or called on an audio thread.
- **Child-process isolation.** CLAP, VST3, and Audio Unit binaries are loaded in a re-exec'd `__probe` (or `__render`/`__capture`) child process so a plugin crash or hang fails only that run.
- **AAX is metadata-only.** AAX bundles are never loaded; the ids are read from the page-table XML, the name and version from `Info.plist`. `Info.plist` is read on macOS only (`/usr/bin/plutil`); without it, as in a Windows bundle, the name is the folder's and the version stays empty.
- **Audio Unit scanner is macOS-only.** On non-macOS targets `au` resolves to `au_unsupported.rs`.
- **External bundles only.** Pass paths to existing built plugin bundles; this crate inspects them in place and never copies or redistributes third-party SDK sources.

## API

<!-- BEGIN:GENERATED api -->
### Crate root (`openplugin_port`)

- `tool_id` (fn) — The tool name and version written into every manifest
- `ScanOptions` (struct) — What `scan` does
- `scan` (fn) — Scan one plugin file or bundle
- `write_outputs` (fn) — Write `<name>.manifest.json` and `<name>.params.rs` for each manifest

### `aax`
AAX: identity only

- Functions: `probe`

### `au` [macos]
Audio Unit probe

- `PlistComponent` (struct) — What `Info.plist` says about one component
- Functions: `plist_components`, `probe`, `capture`, `render`

### `bundle`
Bundle layout and `Info.plist` reading

- Functions: `read_plist`, `read_plist_json`, `info_plist`, `plist_str`, `executable`, `format_of`

### `capture`
State capture: save a plugin's state blobs, exactly as a host would store them, for its default…

- `Capture` (struct) — The capture manifest: one plugin's saved states, written next to the blob folder as…
- `CapturedPlugin` (struct) — The identity of a captured plugin, copied from its scan
- `State` (struct) — One saved state
- `Blob` (struct) — One blob file
- `ParamValue` (struct) — One parameter's value read back after a state was loaded
- `SetSpec` (struct) — One `--set` assignment: a parameter id or name and a plain value
- `Job` (struct) — The child's input
- `ChildResult` (struct) — The child's output
- `Sink` (struct) — Writes blobs as states are captured
- `CaptureOptions` (struct) — What `run` does
- Functions: `fnv1a64`, `resolve_sets`, `parse_set`, `run`, `child_main`
- Constants: `CAPTURE_SCHEMA_VERSION`, `MAX_BLOB`

### `clap`
CLAP probe: `dlopen`, `clap_entry`, the plugin factory, then each plugin's parameters, audio…

- Functions: `probe`, `capture`, `render`

### `licenses`
The licence texts that go along with a plugin's release, and a check of the licences

- Functions: `collect`
- Constants: `ALLOWED`, `NOT_COVERED`

### `manifest`
The manifest: what a scan found out about one plugin

- `Manifest` (struct) — What a scan found out about one plugin: the JSON document `openplugin-port scan` writes
- `Source` (struct) — Where a scanned plugin came from: the format, the path, and its place in the bundle
- `Plugin` (struct) — One plugin as its format reports it: identity, ids, buses, latency, tail and parameters
- `Ids` (struct) — The plugin's ids
- `ClapIds` (struct) — CLAP identity
- `Vst3Ids` (struct) — VST3 identity: class ids and the `PClassInfo2` fields
- `AuIds` (struct) — Audio Unit identity: the `AudioComponentDescription` codes as four-character text
- `AaxIds` (struct) — AAX identity, read from the bundle without loading it
- `Bus` (struct) — One audio bus
- `ChannelLayout` (struct) — One Audio Unit `AUChannelInfo` entry: an input and output channel count the unit accepts
- `Param` (struct) — One parameter as the format reports it
- `Sample` (struct) — A parameter's value text at one normalised point
- `ProbeResult` (struct) — The result of one child probe: every plugin the bundle holds, and any note
- Functions: `hex16`
- Constants: `SCHEMA_VERSION`, `SAMPLE_POINTS`, `MAX_STEP_TEXTS`

### `null`
`openplugin-port null`: render an original plugin and its port through the same input and the same…

- `NullOptions` (struct) — What `run_null` does
- `Side` (struct) — One plugin of a null test, as rendered
- `SamplePair` (struct) — One sample of both renders
- `ChannelReport` (struct) — How one output channel compared
- `NullReport` (struct) — What `run_null` found
- `Automation` (struct) — One automation entry: when, which parameter (id or name, as the original calls it), plain value
- Functions: `parse_automation`, `read_param_map`, `match_param`, `generate_param_map`, `compare`, `run_null`

### `probe`
Process isolation

- Functions: `run_child`, `run_helper`, `child_main`, `emit_result`
- Constants: `FAULT_ENV`

### `render`
Offline rendering of one plugin in a child process, for the null test

- `Event` (struct) — One parameter change on the render timeline
- `Job` (struct) — The render child's input, passed as a JSON file
- `RenderInfo` (struct) — What the render child reports besides the audio
- `Feed` (struct) — The input as the plugin's host loop reads it
- `Rendered` (struct) — What a format's host loop returns
- Functions: `write_raw`, `read_raw_channels`, `child_main`
- Constants: `GAIN_ENV`

### `scaffold`
`openplugin-port new`: from a scanner manifest to a plugin crate that builds

- `SdkSource` (enum) — Where the generated crate gets the SDK from
- `NewOptions` (struct) — What `generate` writes
- `File` (struct) — One file of the generated crate, by its path inside the crate
- Functions: `read_manifest`, `crate_name`, `generate`, `write`

### `signal`
Built-in test signals and the input spec of `openplugin-port null`

- Functions: `generate`, `from_spec`
- Constants: `SIGNALS`

### `snippet`
From a manifest to Rust: a `&ParamInfo` table, a `PluginInfo`, and the identity pins that make the…

- `Pin` (enum) — What the table says about one parameter's id in the scanned format
- `Inferred` (struct) — What the scanner decided one parameter is, in the SDK's terms
- `Fit` (struct) — How well a straight line and an exponential curve (`y0 * (y1/y0)^t`) through the end points match…
- `Layouts` (enum) — What the scan says about `Plugin::supported_layouts`
- Functions: `pins`, `parse_value`, `fit`, `is_log`, `infer`, `aax_ids_expr`, `vst3_ids_expr`, `au_ids_expr`, `layouts`, `render`

### `vst3`
VST3 probe, over a hand-written COM binding

- Functions: `probe`, `capture`, `render`

### `wav`
A small WAV reader and writer: 8/16/24/32-bit integer and 32/64-bit float PCM in, 32-bit float out

- `Audio` (struct) — Planar audio: one `Vec<f32>` per channel
- Functions: `decode`, `read`, `encode`, `write`
<!-- END:GENERATED -->
