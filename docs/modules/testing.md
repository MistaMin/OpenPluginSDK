# `openplugin-testing`: Conformance kit and benchmarks

## Purpose

Host-behaviour conformance suite (`conformance`), single checks for stricter promises (`check_*`), measurements (`thd_n_db`, `tone_amplitude`, `Digest`, `process_counters`, `thread_cpu_time`), allocation detector (`install_allocator!`, `alloc`), deterministic PRNG (`rng`), and CPU benchmark harness (`bench`).

**Cargo feature:** depend on `openplugin-testing` in `[dev-dependencies]`, or enable `features = ["testing"]` on `openplugin`. This is test and benchmark tooling only and does not belong in shipped plugin audio paths.

## Example

In `tests/conformance.rs` of your plugin crate:

```rust
use openplugin_testing::{conformance, Options};

openplugin_testing::install_allocator!();

#[test]
fn conforms() {
    conformance(MyPlugin::default, Options::quick()).assert_pass();
}
```

Use `Options::quick()` in debug builds; pass `Default::default()` in release builds for the full sample-rate and block-size sweep.

The `check_*` functions are separate calls, and `conformance` does not run them. [TESTING_PLUGINS.md](../TESTING_PLUGINS.md#more-checks) says what each one asks for.

## Pitfalls

- **Allocator macro required for `Check::NoAlloc`:** Rust allows one `#[global_allocator]` per binary, so the kit cannot install it automatically. Without `openplugin_testing::install_allocator!()` in the test binary, `conformance` still runs but reports `Check::NoAlloc` as skipped.
- **`Check::NoAlloc` does not cover every audio-thread call:** `meters`, `tail`, `latency`, expressions, modulation and the 64-bit calls are guarded by `check_audio_calls` only.
- **Exact comparison by default:** `check_block_invariance`, `check_reset_is_fresh`, `check_param_rewrite`, `check_automation_blocks` and `check_reset_after_write` compare bit-exact values. A plugin that updates its controls once per block needs `DeterminismOptions::tolerance`.
- **Debug vs. release options:** A full `Options::default()` run is tuned for release builds (taking seconds). Use `Options::quick()` for debug builds.
- **Locks check is always skipped:** Locks on the audio path cannot be detected reliably in user space, so `Check::Locks` is always reported as skipped rather than faked.
- **Comparing benchmarks across commits:** Save a baseline with `BenchReport::to_json()`, reload it with `BenchReport::from_json()`, and pass both reports to `bench::compare` to classify regressions across commits.
- **Non-exhaustive enums:** `Check`, `Status`, and `Verdict` are `#[non_exhaustive]`; include a wildcard arm when matching them in downstream code.

## API

<!-- BEGIN:GENERATED api -->
### Export macros

- `install_allocator!` (macro) — Install the counting allocator as this binary's global allocator

### Crate root (`openplugin_testing`)

- `conformance` (fn) — Run `make`'s plugin through sample rates, block sizes, hostile input, parameter fuzz, reset,…
- `check_audio_calls` (fn) — Check that the calls a host makes around `process` on the audio thread make no allocation, no free…
- `check_ceiling` (fn) — Check that no output is louder than the plugin's ceiling
- `Options` (struct) — What the suite does
- `process_counters` (fn) — The processor's counters for the whole process, every thread included
- `thread_cpu_time` (fn) — The processor time the calling thread has used
- `CpuCounters` (struct) — Instructions and clock cycles this process has used since it started (`process_counters`)
- `check_block_invariance` (fn) — Check that the output does not depend on how the host cuts the signal into blocks
- `check_reset_is_fresh` (fn) — Check that a plugin after `reset` plays like a new one
- `DeterminismOptions` (struct) — How the determinism checks play: `check_block_invariance`, `check_reset_is_fresh` and the other…
- `Mismatch` (struct) — The first sample that differs between two renders
- `Digest` (struct) — FNV-1a, 64 bits, over little-endian bytes: a fingerprint of a render, to see whether a change that…
- `check_latency_bound` (fn) — Check that `Plugin::latency` never goes over `Plugin::max_latency` until the next `prepare`, or…
- `check_latency_follows` (fn) — Check that a parameter that changes `Plugin::latency` moves the sound by the same number of…
- `thd_n_db` (fn) — Total harmonic distortion plus noise: everything in `samples` that is not the tone at `freq_hz`,…
- `tone_amplitude` (fn) — The peak amplitude of the tone at `freq_hz` in `samples`, whatever else is in there
- `check_automation_blocks` (fn) — Check that the output does not depend on the block size while a parameter moves
- `check_reset_after_write` (fn) — Check that `reset` ends a change that is still running
- `check_param_rewrite` (fn) — Check that writing the value a parameter already has does not change the output
- `check_param_ids` (fn) — Check the parameter ids themselves, before a first release: none is empty or used twice, and each…
- `check_param_table` (fn) — Compare the parameter table of now with a `released` one from `write_param_table`
- `write_param_table` (fn) — The parameter table as text, to save in the repository when a version is released and to give to…
- `check_param_text` (fn) — Check that every parameter's text reads back: what `ParamInfo::format` prints, `ParamInfo::parse`…
- `check_presets` (fn) — Check every factory preset: it has a name of its own and one value inside the range for every…
- `PresetOptions` (struct) — How `check_presets` plays each preset, and how loud it must be
- `Check` (enum) — One conformance check
- `CheckResult` (struct) — One line of a `Report`: a check, its outcome, and its counts
- `Failure` (struct) — The first case that failed a check
- `Report` (struct) — What `conformance` found: one `CheckResult` per `Check`, in the order of `Check::ALL`
- `Status` (enum) — The outcome of one `Check`
- Constants: `HOST_BLOCK_SIZES`, `HOST_SAMPLE_RATES`, `LATENCY_SETTLE_MS`

### `alloc`
A counting global allocator for the conformance kit

- `CountingAllocator` (struct) — Forwards to `System` and counts while armed on the calling thread
- `Counts` (struct) — Allocations and frees seen while armed, as returned by `measure`
- Functions: `measure`, `is_installed`

### `bench`
Benchmark harness: CPU time per block as a fraction of real time

- `BenchOptions` (struct) — The case matrix `bench()` runs: every rate × block size × channel count
- `BenchCase` (struct) — One measured case of a `BenchReport`
- `BenchReport` (struct) — What `bench()` measured
- `Verdict` (enum) — How one case moved between two reports (`compare`)
- `Row` (struct) — One case present in both reports of a `Comparison`
- `Comparison` (struct) — The result of `compare`: matched cases, unmatched keys, and the tolerance used
- Functions: `bench`, `compare`, `cli`

### `rng`
A small deterministic generator (SplitMix64)

- `Rng` (struct) — SplitMix64 generator: cheap, small state, good enough for test input
- Functions: `derive_seed`
<!-- END:GENERATED -->
