# Review of graph-examples.json (Fable, high effort)

## Whole-file checks

- JSON parses: yes
- Nodes 275, edges 596; `stats` matches the real counts: yes
- Edge endpoints that are not a node id: 0
- Duplicate node ids: 0; duplicate edges: 0; self loops: 0
- Node kinds: const 70, crate 18, enum 2, fn 113, macro 4, module 7, struct 51, trait 4, type 6
- Edge relations: defines 274, depends_on 4, implements 39, uses 279

## Method

Sample: 20 nodes and 20 edges drawn with Python `random.Random(20261226).sample` (nodes first, then edges), so the sample can be drawn again. For each node I opened the file at the given line. For each edge I opened both ends and looked for the relation in the source.

How I judged `uses`: correct when the source item's own body (or, for a type, its own `impl` blocks) names the target or works on a value of it. A use that exists only through another function is an error.

## Nodes (20)

| # | id | kind | file:line | source line | verdict |
|---|---|---|---|---|---|
| N01 | `example_editor::RING_REACH` | const | examples/editor/src/lib.rs:238 | `const RING_REACH: f32 = 6.0;` | ok |
| N02 | `example_design_editor::DESIGN` | const | examples/design_editor/src/lib.rs:34 | `pub const DESIGN: &str = include_str!("../design.csv");` | ok |
| N03 | `example_pinned::PIN_LEVEL` | const | examples/pinned/src/lib.rs:51 | `const PIN_LEVEL: ParamInfo = LEVEL.with_host_id(LEVEL_ID).with_au_id(LEVEL_AU_ID).with_aax_id("Level");` | ok |
| N04 | `perf_guide::kernels::PartialsAos::new` | fn | examples/perf_guide/src/kernels.rs:273 | `pub fn new() -> Self {` | ok |
| N05 | `example_session_data::ENGINES` | const | examples/session_data/src/lib.rs:37 | `static ENGINES: AtomicU32 = AtomicU32::new(0);` | ok. The item is a `static`; the graph says `const` (the spec has no `static` kind). File and line are right. |
| N06 | `example_pinned::LEVEL_AU_ID` | const | examples/pinned/src/lib.rs:34 | `pub const LEVEL_AU_ID: u32 = 7;` | ok |
| N07 | `example_cpp_bridge::ffi::gain_db` | fn | examples/cpp_bridge/src/lib.rs:35 | `fn gain_db(dsp: &OnePoleGain) -> f32;` | ok. A declaration inside the `cxx` bridge `mod ffi` (starts at line 23). |
| N08 | `example_expression_synth::TONE` | const | examples/expression_synth/src/lib.rs:44 | `pub const TONE: usize = 1;` | ok |
| N09 | `example_cpp_bridge::counted_new` | module | examples/cpp_bridge/src/lib.rs:230 | `mod counted_new {` | ok |
| N10 | `perf_guide::stable_filter::StableFilter` | struct | examples/perf_guide/src/stable_filter.rs:45 | `pub struct StableFilter {` | ok |
| N11 | `example_compressor::Compressor` | struct | examples/compressor/src/lib.rs:50 | `pub struct Compressor {` | ok |
| N12 | `example_pinned::PlainA` | type | examples/pinned/src/lib.rs:83 | `pub type PlainA = Pinned<false, false>;` | ok |
| N13 | `example_pinned::DRIVE_ID` | const | examples/pinned/src/lib.rs:37 | `pub const DRIVE_ID: u32 = 0x6472_6976;` | ok |
| N14 | `example_pinned::PARAMS_PLAIN_A` | const | examples/pinned/src/lib.rs:58 | `static PARAMS_PLAIN_A: [ParamInfo; 3] = [LEVEL, OFFSET, INVERT];` | ok. The item is a `static`; the graph says `const` (the spec has no `static` kind). File and line are right. |
| N15 | `example_ara::decode_peak` | fn | examples/ara/src/lib.rs:50 | `pub fn decode_peak(data: &[u8]) -> Option<f32> {` | ok |
| N16 | `example_pinned::AU_IDS` | const | examples/pinned/src/lib.rs:43 | `pub const AU_IDS: AuIds = AuIds { subtype: *b"PnEx", manufacturer: *b"OpTs" };` | ok |
| N17 | `example_cpp_bridge::counted_new::opb_rust_free` | fn | examples/cpp_bridge/src/lib.rs:252 | `pub unsafe extern "C" fn opb_rust_free(p: *mut u8) {` | ok |
| N18 | `example_editor::GainEditor::new` | fn | examples/editor/src/lib.rs:259 | `pub fn new(host: EditorHost) -> Self {` | ok |
| N19 | `example_cpp_bridge::Fault` | enum | examples/cpp_bridge/src/lib.rs:67 | `pub enum Fault {` | ok |
| N20 | `recipes::RECIPES` | const | examples/recipes/src/lib.rs:20 | `pub const RECIPES: &[(&str, &str)] = &[` | ok. Inside the body of `macro_rules! recipes`. |

## Edges (20)

| # | from | rel | to | evidence | verdict |
|---|---|---|---|---|---|
| E01 | `example_role_tags::RoleTags` | implements | `openplugin_core::Plugin` | examples/role_tags/src/lib.rs:101 (impl at 101): `impl Plugin for RoleTags {` | ok |
| E02 | `example_editor::bin::frames::main` | uses | `example_editor::GainEditor` | examples/editor/src/bin/frames.rs:50-58: the closures that `main` passes to `run` take `e: &mut GainEditor` (signature of `run`, line 26) and call `e.mouse_down`, `e.mouse_move`, `e.param_changed` | ok. The type name is not written in `main`, but `main` works on a `GainEditor` value. |
| E03 | `porting_guides` | defines | `porting_guides::code_blocks` | examples/porting_guides/src/lib.rs:47 is inside the crate root of the source (examples/porting_guides/src/lib.rs) | ok |
| E04 | `example_pinned_plain_a` | uses | `example_pinned::PlainA` | examples/pinned/builds/plain_a/src/lib.rs:4 (crate root): `openplugin::targets::export_shell!(example_pinned::PlainA);` | ok |
| E05 | `porting_guides::guides` | defines | `porting_guides::GUIDES` | examples/porting_guides/src/lib.rs:27 is inside the item body of the source (examples/porting_guides/src/lib.rs, lines 18 to 31) | ok. The const is written inside the macro body, so the macro expands to it. |
| E06 | `example_pinned_b` | uses | `example_pinned::PinnedB` | examples/pinned/builds/b/src/lib.rs:4 (crate root): `openplugin::targets::export_shell!(example_pinned::PinnedB);` | ok |
| E07 | `example_editor::GainEditor` | defines | `example_editor::GainEditor::remember` | examples/editor/src/lib.rs:321 is inside `impl GainEditor` (lines 258 to 330) | ok |
| E08 | `example_editor` | defines | `example_editor::DRAG_RANGE` | examples/editor/src/lib.rs:171 is inside the crate root of the source (examples/editor/src/lib.rs) | ok |
| E09 | `example_expression_synth::ExpressionSynth` | uses | `example_expression_synth::Osc` | examples/expression_synth/src/lib.rs:162 (item body): `voices: VoiceAllocator<Osc, VOICES>,` | ok |
| E10 | `example_editor::GainEditor::new` | uses | `example_editor::layout` | examples/editor/src/lib.rs:260 (item body): `let controls = controls_for(host.clone(), &layout(WIDTH, HEIGHT));` | ok |
| E11 | `example_cpp_bridge::counted_new` | defines | `example_cpp_bridge::counted_new::opb_rust_free` | examples/cpp_bridge/src/lib.rs:252 is inside the inline module of the source (examples/cpp_bridge/src/lib.rs, lines 230 to 262) | ok |
| E12 | `perf_guide::kernels` | defines | `perf_guide::kernels::Map` | examples/perf_guide/src/kernels.rs:447 is inside the module file of the source (examples/perf_guide/src/kernels.rs) | ok |
| E13 | `example_expression_synth::VoiceView::find` | uses | `example_expression_synth::VoiceView::active` | examples/expression_synth/src/lib.rs:141 (item body): `self.active().into_iter().find(\|v\| v.key == key && (channel < 0 \|\| v.channel == channel))` | ok |
| E14 | `example_ara` | defines | `example_ara::Main` | examples/ara/src/lib.rs:165 is inside the crate root of the source (examples/ara/src/lib.rs) | ok |
| E15 | `example_ara` | defines | `example_ara::AraExample` | examples/ara/src/lib.rs:208 is inside the crate root of the source (examples/ara/src/lib.rs) | ok |
| E16 | `example_ara` | defines | `example_ara::decode_count` | examples/ara/src/lib.rs:66 is inside the crate root of the source (examples/ara/src/lib.rs) | ok |
| E17 | `example_role_tags` | defines | `example_role_tags::MONO_CODE` | examples/role_tags/src/lib.rs:28 is inside the crate root of the source (examples/role_tags/src/lib.rs) | ok |
| E18 | `example_expression_synth::ExpressionSynth` | uses | `example_expression_synth::GAIN` | examples/expression_synth/src/lib.rs:176 (impl at 171): `gain: db(PARAMS[GAIN].default),` | ok |
| E19 | `example_editor::GainEditor` | uses | `example_editor::Shared::take_peak` | examples/editor/src/lib.rs:374 (impl at 337): `let peak = self.shared.as_ref().map(\|s\| s.take_peak()).unwrap_or(0.0);` | ok. Used in `impl Editor for GainEditor`, not in the struct fields. |
| E20 | `perf_guide::approx::scan` | uses | `perf_guide::approx::ErrorReport` | examples/perf_guide/src/approx.rs:82 (item body): `) -> ErrorReport {` | ok |

## Errors

None in the sample.

## Counts

- Nodes checked 20, nodes correct 20
- Edges checked 20, edges correct 20

## Notes outside the sample (not counted in precision)

- A check of all 275 nodes by script: every file exists and every node's name is on its line.
- Ids here use the Rust crate name with an underscore (`openplugin_core::Plugin`, `example_gain`). The core and targets-host graphs use the package name with a hyphen and the module path (`openplugin-core::plugin::Plugin`). The same trait therefore has two ids across the six graphs, so the graphs cannot be joined without a mapping.
- `static` items are recorded as kind `const` (two in the sample). The dri graph records them as `static`. The six graphs do not agree.

precision nodes 20/20, edges 20/20, parse ok, dangling endpoints 0
