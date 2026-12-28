# `openplugin-host`: In-process Rust host session

## Purpose

`HostSession` manages one plugin instance with a lock-free parameter plane, scratch buffers, wait-free audio rendering, and gated state save/load.

**Cargo feature:** crate `openplugin-host`; via `openplugin` feature `host` (default on).

## Example

```rust
use openplugin_host::HostSession;

let session = HostSession::new(Box::new(my_plugin), 48_000.0, 64, 2)?;
assert!(session.store_param(0, -6.0)); // plain units on the plane

let (mut left, mut right) = ([1.0f32; 64], [1.0f32; 64]);
assert!(session.process_stereo(&mut left, &mut right)); // applies plane

let saved = session.save_bytes().expect("state saved");
assert!(session.store_param(0, 0.0));
assert!(session.load_bytes(&saved));
assert_eq!(session.load_param(0), -6.0);
```

## Key methods

- **Parameters:** `param_count`, `param_info`, `store_param`/`load_param` (plain units), `store_normalized`/`load_normalized` (0..1 taper), `store_host`/`load_host` (`HostSpace::SHELLS`).
- **Rendering (audio thread):** `process_stereo`, `process_planar`, `process_interleaved`, `process_with_sidechain`, plus `reset` and `set_offline`.
- **Meters:** `meters` (`MeterFrame`) and `bus_meters` (`BusMeters`) via seqlock reads.
- **Presets:** `preset_count` (listed presets with `Some` values), `preset_name`, `preset_index`, `apply_preset` (publishes all values in one versioned plane window; audio thread pulls a consistent snapshot whole on a later block without locks or allocations; `false` with nothing changed for an unknown index or wrong value count; NaN becomes default, out-of-range clamps).
- **State:** `save_bytes`, `load_bytes`, `load_foreign` (OPCH envelope; bare OPST still loads).
- **Changes & latency:** `take_changes` (`HostNotifier` bits), `latency`, `latency_now`, `max_latency`, `tail_seconds`, `current_info`.
- **Track & editor:** `set_track_info`, `editor_state`, `name`.
- **Layout selection:** `select_layout`, `layout_index`, `layout` (in `block.rs`, `#[doc(hidden)]` module).

## Pitfalls

- **Plane vs. plugin naming:** `store_param`/`load_param` read and write the lock-free parameter plane; the audio thread pulls changes into `Plugin::set_param` inside `process_*`.
- **Exclusivity:** `HostSession` is `Send + Sync`, but `prepare` is exclusive with `process_*` and `reset` (it does not take the gate). Only one thread may run `process_*`/`reset` at a time.
- **State gating:** `save_bytes`/`load_bytes` wait at most `STATE_WAIT` (2 s) for an in-flight block, returning `None`/`false` on timeout.
  - Plugins with a state chunk take the gate; blocks that start meanwhile are **skipped dry** (still returning `true`, input copied to output) and deferred resets run on the next entered block.
  - Parameter-only plugins (`!has_state_chunk`) save/load purely through the plane and never take the gate, so no block is skipped.
- **Hidden modules:** `shell` and `block` are `#[doc(hidden)]` implementation details for the C shell ABI (`op_shell.h`); do not depend on their Rust APIs.
- **Sample rate validation:** `new` and `prepare` validate the `f64` rate against `MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE` before narrowing to `f32` and calling `accepts_sample_rate`.
- **Non-finite audio:** non-finite input samples passed to `process_*` are sanitized to `0.0`; the CLAP and LV2 entries, which do not use this layer, do the same.

## API

<!-- BEGIN:GENERATED api -->
### Crate root (`openplugin_host`)

- `UnsupportedRate` (struct) — `HostSession::new` was given a sample rate outside `openplugin_core::MIN_SAMPLE_RATE`..=`openplugin…
- `HostSession` (struct) — One host instance of one plugin: the parameter plane, the meters, and the plugin object behind the…
- Constants: `STATE_WAIT`
<!-- END:GENERATED -->
