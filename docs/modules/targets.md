# `openplugin-targets`: Format entries and LV2 TTL

## Purpose

Format entry macros (`export_clap!`, `export_lv2!`, `export_shell!`) and offline LV2 `.ttl` bundle metadata generation.

- `export_clap!` exports `clap_entry` from a `cdylib`.
- `export_lv2!` exports `lv2_descriptor` (and `lv2ui_descriptor` with `editor = ...`) from a `cdylib`; `lv2` writes the bundle's `manifest.ttl` and `<binary_stem>.ttl`.
- `export_shell!` exports the `op_shell_*` C ABI linked by the native VST3, Audio Unit, and AAX shells in `native/`.
- **Factory presets:** when `preset_count() > 0`, CLAP exports `clap.preset-load/2` and the preset-discovery factory (`PLUGIN` location), LV2 writes `pset:Preset` entries into `manifest.ttl`, and `export_shell!` exports ABI 14 `op_shell_preset_*` so VST3 and Audio Unit shells show program lists / `FactoryPresets` (`op_shell_apply_preset` is epoch-guarded, safe while audio runs, and changes no state bytes beyond parameter values). With no presets nothing extra is exported and `manifest.ttl` bytes are unchanged; AAX SDK 2.8.1 has no preset-list call. See [../FORMATS.md](../FORMATS.md#factory-presets) and [../SHELL.md](../SHELL.md#factory-presets-abi-14).
- **64-bit audio:** for a plugin with `supports_f64() == true`, CLAP flags its ports `SUPPORTS_64BITS` and runs `data64` blocks in `process_buses_f64`, and `export_shell!` exports ABI 15 `op_shell_supports_f64` / `op_shell_process_events_f64` for the VST3 and Audio Unit shells. LV2 and AAX are `f32`.
- `export_ara!("https://...")` (in `openplugin_targets`, not in `prelude`) opts a plugin into ARA 2 document hosting; see [../ARA.md](../ARA.md).

## Cargo features

- Direct (`openplugin-targets`): default `editor = ["dep:openplugin-dri"]` (adds the macOS Cocoa, Linux X11, and Windows Win32 editor entries). Disable with `default-features = false` for headless builds.
- Via `openplugin`: `targets` enables `openplugin-targets` (headless unless `dri` is also enabled); `dri` enables `openplugin-dri` and forwards `openplugin-targets?/editor`. Both are in `openplugin`'s default features.

## Example

Build the plugin crate as a `cdylib` (CLAP/LV2), `staticlib` (native VST3/AU/AAX shells), and `rlib` (tests/tools):

```toml
# Cargo.toml
[lib]
crate-type = ["cdylib", "staticlib", "rlib"]
```

```rust
// src/lib.rs
use openplugin_targets::{export_clap, export_lv2, export_shell};

// Headless plugin (works with or without the `editor` feature):
export_clap!(MyPlugin);
export_lv2!(MyPlugin);
export_shell!(MyPlugin);

// With an editor factory (requires the `editor` / `openplugin/dri` feature):
// export_clap!(MyPlugin, editor = make_editor);
// export_lv2!(MyPlugin, editor = make_editor);
// export_shell!(MyPlugin, editor = make_editor);
```

Generate the LV2 bundle metadata from a build step or helper binary (not the audio thread):

```rust
openplugin_targets::lv2::write_bundle(&plugin, dir, "my_plugin", false)?;
// Or inspect the editor's size range for `ui:noUserResize` / `ui:resize`:
openplugin_targets::lv2::write_bundle_for_editor(&plugin, dir, "my_plugin", Some(make_editor))?;
```

Then copy the built `cdylib` into `dir.join(openplugin_targets::lv2::binary_file("my_plugin"))`.

## Pitfalls & rules

- **`editor = ...` without the `editor` feature is a compile error**: build headless targets without `editor = ...`, or enable `openplugin-targets/editor` (`openplugin/dri`).
- **Hidden adapter modules are not frozen API**: `clap`, `clap_abi`, and `shell` (and parts of `lv2`) are `#[doc(hidden)]`. The CLAP/LV2 specifications and the C headers in `native/include` are the ABI contract.
- **LV2 port order is fixed**: computed by `lv2::PortMap` from the plugin descriptor — audio ports (`AUDIO_PORTS = 4` for effects, 2 outputs for instruments), parameters, `freeWheeling`, optional note input/output (`atom:Sequence`), optional sidechain inputs, and `latency` output. Do not reorder ports after release; see `docs/FORMATS.md`.
- **Offline writers only**: `lv2::write_bundle`, `lv2::write_bundle_for_editor`, and the `*_ttl*` functions run at build time or in a post-build tool, never on the audio thread (`write_bundle_for_editor` briefly constructs and drops an editor on the main thread).
- **Audio-thread safety & panics**: format block callbacks (CLAP `process`, LV2 `run`, `op_shell_process`) are allocation-free and lock-free. Panics inside the plugin are caught at the format entry points and the block outputs silence.

## API

<!-- BEGIN:GENERATED api -->
### Export macros

- `export_clap!` (macro) — Export `clap_entry` from a cdylib
- `export_lv2!` (macro) — Export `lv2_descriptor` from a cdylib
- `export_shell!` (macro) — Export `op_shell_*` from the plugin crate
- `export_ara!` (macro) — The three ARA hooks a plugin built with an ARA SDK (`--ara-sdk`) must export (`op_ara_url`,…

### `lv2`
LV2 `lv2_descriptor` for one stereo insert, its editor, and the two description files a host reads

- `PortMap` (struct) — Where each port is
- Functions: `aux_outputs`, `plugin_uri`, `binary_file`, `manifest_ttl`, `plugin_ttl`, `plugin_ttl_sized`, `write_bundle`, `write_bundle_for_editor`
- Constants: `AUDIO_PORTS`
<!-- END:GENERATED -->
