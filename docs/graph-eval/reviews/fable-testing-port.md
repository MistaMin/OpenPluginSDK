# Review of graph-testing-port.json (Fable, high effort)

## Whole-file checks

- JSON parses: yes
- Nodes 387, edges 1049; `stats` matches the real counts: yes
- Edge endpoints that are not a node id: 0
- Duplicate node ids: 0; duplicate edges: 0; self loops: 0
- Node kinds: const 39, crate 3, enum 8, fn 197, macro 1, module 54, struct 74, type 11
- Edge relations: defines 342, depends_on 2, reexports 47, uses 658

## Method

Sample: 20 nodes and 20 edges drawn with Python `random.Random(20261226).sample` (nodes first, then edges), so the sample can be drawn again. For each node I opened the file at the given line. For each edge I opened both ends and looked for the relation in the source.

How I judged `uses`: correct when the source item's own body (or, for a type, its own `impl` blocks) names the target or works on a value of it. A use that exists only through another function is an error.

## Nodes (20)

| # | id | kind | file:line | source line | verdict |
|---|---|---|---|---|---|
| N01 | `openplugin-testing::conformance::Plan` | enum | crates/openplugin-testing/src/conformance.rs:296 | `pub(crate) enum Plan {` | ok |
| N02 | `openplugin-port::sys::macos::AU_PROP_PARAMETER_INFO` | const | crates/openplugin-port/src/sys/macos.rs:241 | `pub const AU_PROP_PARAMETER_INFO: u32 = 4;` | ok |
| N03 | `openplugin-port::sys::macos::AudioTimeStamp` | struct | crates/openplugin-port/src/sys/macos.rs:346 | `pub struct AudioTimeStamp {` | ok |
| N04 | `openplugin-testing::bench::BenchOptions` | struct | crates/openplugin-testing/src/bench.rs:27 | `pub struct BenchOptions {` | ok |
| N05 | `openplugin-port::manifest::Sample` | struct | crates/openplugin-port/src/manifest.rs:241 | `pub struct Sample {` | ok |
| N06 | `openplugin-testing::rng::Rng::new` | fn | crates/openplugin-testing/src/rng.rs:26 | `pub fn new(seed: u64) -> Self {` | ok |
| N07 | `openplugin-port::snippet::pins` | fn | crates/openplugin-port/src/snippet.rs:63 | `pub fn pins(format: &str, params: &[Param]) -> Vec<Pin> {` | ok |
| N08 | `openplugin-port::sys::macos::AudioStreamBasicDescription` | struct | crates/openplugin-port/src/sys/macos.rs:217 | `pub struct AudioStreamBasicDescription {` | ok |
| N09 | `openplugin-port::manifest::SAMPLE_POINTS` | const | crates/openplugin-port/src/manifest.rs:11 | `pub const SAMPLE_POINTS: [f64; 5] = [0.0, 0.25, 0.5, 0.75, 1.0];` | ok |
| N10 | `openplugin-port::snippet` | module | crates/openplugin-port/src/lib.rs:36 | `pub mod snippet;` | ok |
| N11 | `openplugin-testing::json::quote` | fn | crates/openplugin-testing/src/json.rs:46 | `pub fn quote(s: &str) -> String {` | ok |
| N12 | `openplugin-testing::alloc::CountingAllocator` | struct | crates/openplugin-testing/src/alloc.rs:59 | `pub struct CountingAllocator;` | ok |
| N13 | `openplugin-port::capture::Sink::finish` | fn | crates/openplugin-port/src/capture.rs:240 | `pub fn finish(self) -> ChildResult {` | ok |
| N14 | `openplugin-port::sys::macos::K_CF_STRING_ENCODING_UTF8` | const | crates/openplugin-port/src/sys/macos.rs:68 | `pub const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;` | ok |
| N15 | `openplugin-testing::param_text` | module | crates/openplugin-testing/src/lib.rs:64 | `mod param_text;` | ok |
| N16 | `openplugin-port::sys::macos::CFAllocatorRef` | type | crates/openplugin-port/src/sys/macos.rs:66 | `pub type CFAllocatorRef = *const c_void;` | ok |
| N17 | `openplugin-port::null::compare` | fn | crates/openplugin-port/src/null.rs:383 | `pub fn compare(a: &[Vec<f32>], b: &[Vec<f32>], tolerance: f64) -> Vec<ChannelReport> {` | ok |
| N18 | `openplugin-port::manifest::Source` | struct | crates/openplugin-port/src/manifest.rs:46 | `pub struct Source {` | ok |
| N19 | `openplugin-port::sys::macos::SMPTETime` | struct | crates/openplugin-port/src/sys/macos.rs:322 | `pub struct SMPTETime {` | ok |
| N20 | `openplugin-port::null::Side` | struct | crates/openplugin-port/src/null.rs:89 | `pub struct Side {` | ok |

## Edges (20)

| # | from | rel | to | evidence | verdict |
|---|---|---|---|---|---|
| E01 | `openplugin-testing` | defines | `openplugin-testing::rng` | crates/openplugin-testing/src/lib.rs:68 is inside the crate root of the source (crates/openplugin-testing/src/lib.rs) | ok |
| E02 | `openplugin-port::clap::render::render` | uses | `openplugin-port::bundle::executable` | crates/openplugin-port/src/clap/render.rs:26 (item body): `let exe = crate::bundle::executable(&job.path)?;` | ok |
| E03 | `openplugin-testing::audio_calls` | uses | `openplugin-testing::rig` | crates/openplugin-testing/src/audio_calls.rs:9 (module file): `use crate::rig::{Rig, NOTE};` | ok |
| E04 | `openplugin-testing::rng` | defines | `openplugin-testing::rng::Rng::range` | crates/openplugin-testing/src/rng.rs:51 is inside the module file of the source (crates/openplugin-testing/src/rng.rs) | ok. The method sits in `impl Rng` in the module's file. The graph also has `Rng -defines-> Rng::range`, so the method has two `defines` parents. |
| E05 | `openplugin-testing::latency_bound::check_latency_bound` | uses | `openplugin-testing::rig::Rig::output` | crates/openplugin-testing/src/latency_bound.rs:45 (item body): `let mut out = rig.output();` | ok |
| E06 | `openplugin-testing::digest::Digest` | defines | `openplugin-testing::digest::Digest::finish` | crates/openplugin-testing/src/digest.rs:41 is inside `impl Digest` (starts at line 20) | ok |
| E07 | `openplugin-port::wav::write` | uses | `openplugin-port::wav::Audio` | crates/openplugin-port/src/wav.rs:131 (item body): `pub fn write(path: &Path, audio: &Audio) -> Result<(), String> {` | ok |
| E08 | `openplugin-testing::param_moves::check_automation_blocks` | uses | `openplugin-testing::rng::derive_seed` | crates/openplugin-testing/src/param_moves.rs:49-66: no `derive_seed` in the body; the only uses in the file are lines 97 and 138 | ERROR |
| E09 | `openplugin-testing::bench::Comparison::regressions` | uses | `openplugin-testing::bench::Verdict` | crates/openplugin-testing/src/bench.rs:403 (item body): `self.rows.iter().filter(\|r\| r.verdict == Verdict::Slower).collect()` | ok |
| E10 | `openplugin-testing::param_moves` | uses | `openplugin-testing::rig` | crates/openplugin-testing/src/param_moves.rs:10 (module file): `use crate::rig::{Rig, Signal};` | ok |
| E11 | `openplugin-testing::rng::Rng::next_u64` | uses | `openplugin-testing::rng::Rng` | crates/openplugin-testing/src/rng.rs:31 `pub fn next_u64(&mut self) -> u64` inside `impl Rng`; the body reads and writes `self.state` | ok. True only because `self` is `Rng`. The same edge could be drawn for any method, so it adds little. |
| E12 | `openplugin-testing::determinism::check_block_invariance` | uses | `openplugin-testing::determinism::DeterminismOptions` | crates/openplugin-testing/src/determinism.rs:108 (item body): `pub fn check_block_invariance<P: Plugin>(make: impl Fn() -> P, options: &DeterminismOptions) -> Result<(), Mis` | ok |
| E13 | `openplugin-testing::rng` | defines | `openplugin-testing::rng::Rng` | crates/openplugin-testing/src/rng.rs:20 is inside the module file of the source (crates/openplugin-testing/src/rng.rs) | ok |
| E14 | `openplugin-port::probe` | defines | `openplugin-port::probe::run_child` | crates/openplugin-port/src/probe.rs:22 is inside the module file of the source (crates/openplugin-port/src/probe.rs) | ok |
| E15 | `openplugin-testing::rig::Rig::play` | uses | `openplugin-testing::rig::Signal` | crates/openplugin-testing/src/rig.rs:98 (item body): `pub fn play(&mut self, input: &Signal, frames: std::ops::Range<usize>, out: &mut [Vec<f32>]) {` | ok |
| E16 | `openplugin-port` | defines | `openplugin-port::capture` | crates/openplugin-port/src/lib.rs:27 is inside the crate root of the source (crates/openplugin-port/src/lib.rs) | ok |
| E17 | `openplugin-port` | defines | `openplugin-port::clap` | crates/openplugin-port/src/lib.rs:28 is inside the crate root of the source (crates/openplugin-port/src/lib.rs) | ok |
| E18 | `openplugin-testing` | defines | `openplugin-testing::determinism` | crates/openplugin-testing/src/lib.rs:55 is inside the crate root of the source (crates/openplugin-testing/src/lib.rs) | ok |
| E19 | `openplugin-testing::rng::Rng::bipolar` | uses | `openplugin-testing::rng::Rng::unit` | crates/openplugin-testing/src/rng.rs:46 (item body): `self.unit() * 2.0 - 1.0` | ok |
| E20 | `openplugin-testing::bench::cli` | uses | `openplugin-testing::bench::Comparison` | crates/openplugin-testing/src/bench.rs:552-554: `let cmp = compare(&base, &report, tolerance);` then `cmp.to_text()` and `cmp.has_regression()`; `compare` returns `Comparison` (line 442) | ok. The type name is not written in `cli`, but `cli` holds a `Comparison` and calls its methods. |

## Errors

- Edge E08 `openplugin-testing::param_moves::check_automation_blocks -uses-> openplugin-testing::rng::derive_seed`: `check_automation_blocks` (param_moves.rs:49 to 66) never calls `derive_seed`. It calls `render` (param_moves.rs:129), and `render` calls `derive_seed` at line 138. The other call, line 97, is in `check_reset_after_write`. The edge is true only through `render`.

## Counts

- Nodes checked 20, nodes correct 20
- Edges checked 20, edges correct 19

## Notes outside the sample (not counted in precision)

- A check of all 387 nodes by script: every file exists. Four nodes do not have their name on their line, because they are not real items: `openplugin-testing::root`, `openplugin-port::root`, `openplugin::root` (each at `src/lib.rs:1`) and `openplugin-port::main` (`src/main.rs:1`). They are kind `module` but stand for the crate root file. They duplicate the crate nodes.
- The two `depends_on` edges form a cycle: `openplugin -> openplugin-testing` and `openplugin-testing -> openplugin`. Both are in the manifests, but the second is a dev-dependency only (`crates/openplugin-testing/Cargo.toml:21`), and the first is optional (`crates/openplugin/Cargo.toml:22`). The graph does not mark either fact.
- The normal dependencies have no edge, because the target crates are not nodes: `openplugin-testing` depends on `openplugin-core` and `openplugin-host`; `openplugin-port` depends on `openplugin-core` and `openplugin-targets`. A reader of this graph alone would get the crate dependencies wrong.
- The graph has no `implements` edges at all (0 of 1049).

precision nodes 20/20, edges 19/20, parse ok, dangling endpoints 0
