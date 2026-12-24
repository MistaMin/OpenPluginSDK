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
- **Exact comparison by default:** `check_block_invariance`, `check_reset_is_fresh` and `check_param_rewrite` compare bit-exact values. A plugin that updates its controls once per block needs `DeterminismOptions::tolerance`.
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
- `Options` (struct) — What the suite does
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
