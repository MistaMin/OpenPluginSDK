# Haiku review: graph-testing-port.json

Repo: /Volumes/Developer 2/Dependencies/OpenPluginSDK (read only). Graph: 387 nodes, 1049 edges. This slice spans `openplugin-testing`, `openplugin-port` and the `openplugin` umbrella crate.

## Method

- Parse: json.load succeeded. Node ids are unique. Every edge endpoint is a node id (0 dangling).
- Sample: Python `random.Random("haiku-review-testing-port-2026-12-26")`, 20 of 387 nodes and 20 of 1049 edges, drawn without replacement.
- Node check: opened the cited file and checked that the line declares the named item with the claimed kind. `const` and `static` are separate kinds. An attribute or doc line directly above the declaration is accepted. Impl-method ids were checked as `fn method` on the claimed line.
- Crate-root and binary-root nodes: the graph records these as `module` at line 1 (for example `openplugin-port::root`, `openplugin-port::main`). That is a convention, and it was accepted.
- Edge check: checked both endpoints as nodes, then the relation in source.
  - `defines`: the container declares the item. File-based modules were checked against their own file, inline modules against their span.
  - `uses`: the name appears as code in the from-item's own body (or signature). For a struct, the body or an `impl` block of that type also counts. Qualified paths were resolved through `use` lines and `sys` / `bundle` aliases.
  - `reexports`: a `pub use` in the module or crate.
- Strict rule: an edge counts as correct only when both endpoints resolve (file, line, kind) and the relation holds directly in source. A reference that sits in a helper the cited item calls is not a direct use, so it counts as an error.

## Nodes (20 sampled)

| # | kind | id | cited | result |
|---|---|---|---|---|
| N01 | fn | openplugin-testing::param_rewrite::check_param_rewrite | param_rewrite.rs:30 | OK |
| N02 | fn | openplugin-port::bundle::info_plist | port bundle.rs:36 | OK |
| N03 | module | openplugin-testing::param_moves | testing lib.rs:61 | OK |
| N04 | fn | openplugin-testing::rng::derive_seed | rng.rs:75 | OK |
| N05 | fn | openplugin-port::sys::macos::CFStringGetLength | sys/macos.rs:79 | OK |
| N06 | macro | openplugin-testing::alloc::install_allocator | alloc.rs:150 | OK |
| N07 | fn | openplugin-testing::counters::process_counters | counters/mod.rs:43 | OK |
| N08 | fn | openplugin-port::au::probe | port au.rs:65 | OK |
| N09 | struct | openplugin-testing::rig::Signal | rig.rs:11 | OK |
| N10 | module | openplugin-testing::rig | testing lib.rs:67 | OK |
| N11 | const | openplugin-port::sys::macos::AU_PROP_PARAMETER_STRING_FROM_VALUE | sys/macos.rs:255 | OK |
| N12 | type | openplugin-port::sys::macos::CFDataRef | sys/macos.rs:408 | OK |
| N13 | fn | openplugin-testing::rng::Rng::next_u64 | rng.rs:31 | OK |
| N14 | fn | openplugin-testing::report::Check::id | report.rs:68 | OK |
| N15 | fn | openplugin-port::sys::macos::AudioComponentInstanceDispose | sys/macos.rs:272 | OK |
| N16 | crate | openplugin-port | port src/lib.rs:1 | OK |
| N17 | const | openplugin-port::sys::macos::AU_SCOPE_OUTPUT | sys/macos.rs:261 | OK |
| N18 | const | openplugin-port::sys::macos::AU_PROP_PARAMETER_INFO | sys/macos.rs:241 | OK |
| N19 | fn | openplugin-port::root::tool_id | port lib.rs:53 | OK |
| N20 | struct | openplugin-testing::presets::PresetOptions | presets.rs:20 | OK |

## Edges (20 sampled)

| # | relation | from -> to | result |
|---|---|---|---|
| E01 | uses | openplugin-testing::param_moves::check_reset_after_write -> openplugin-testing::determinism::DeterminismOptions | OK (param_moves.rs:92 signature; import at line 8) |
| E02 | uses | openplugin-port::clap::probe -> openplugin-port::sys::macos::open_library | OK (clap.rs:41 `sys::open_library`; `use crate::sys;` at clap.rs:10; sys/mod.rs `pub use macos::*` under `cfg(target_os = "macos")`) |
| E03 | uses | openplugin-port::capture::Sink -> openplugin-port::capture::Blob | OK at type level: `Blob { ... }` is built in `Sink::add` (capture.rs:233), inside `impl Sink` (capture.rs:218-243). The struct body does not name it. |
| E04 | uses | openplugin-port::au::probe -> openplugin-port::bundle::plist_str | OK (au.rs:72, inside probe; `use crate::bundle;` at au.rs:13) |
| E05 | uses | openplugin-port::au -> openplugin-port::manifest | OK (au.rs:14 `use crate::manifest::*;`) |
| E06 | uses | openplugin-port::main -> openplugin-port::scaffold | OK (main.rs:10 `use openplugin_port::scaffold::{self, ...};`). The node is the binary root at main.rs:1, the same convention as `openplugin-port::root`. |
| E07 | uses | openplugin-testing::determinism::check_reset_is_fresh -> openplugin-testing::determinism::compare | OK (determinism.rs:141 call; `compare` is in the same module) |
| E08 | uses | openplugin-port::capture::Sink::finish -> openplugin-port::capture::Sink | ERROR: `finish(self)` (capture.rs:240-242) never names `Sink`. The only link is the implicit `self` receiver, which is membership, not a use. |
| E09 | uses | openplugin-port::scaffold::write -> openplugin-port::scaffold::File | OK (scaffold.rs:181 parameter `files: &[File]`) |
| E10 | uses | openplugin-testing::rig::Rig::noise -> openplugin-testing::rig::Rig | ERROR: `noise(&self, ...)` (rig.rs:66-70) never names `Rig`. The only link is the implicit `self` receiver, which is membership, not a use. |
| E11 | defines | openplugin-testing::bench -> openplugin-testing::bench::Comparison::regressions | OK (own file bench.rs; `regressions` at bench.rs:402) |
| E12 | uses | openplugin::prelude -> openplugin::root::core | ERROR: the prelude (lib.rs:55-63) names `openplugin_core::{...}` and `openplugin_targets::{...}` directly and never names `core`. The target is the alias `pub use openplugin_core as core;` (lib.rs:21), which the prelude does not use. |
| E13 | uses | openplugin-port::clap::capture::capture -> openplugin-port::capture::Job | OK (clap/capture.rs:467 parameter `job: &Job`; import at line 17) |
| E14 | uses | openplugin-port::au::probe -> openplugin-port::sys::macos::AUChannelInfo | ERROR: probe (au.rs:65-99) never names `AUChannelInfo`. It appears in `describe` (au.rs:173), which probe calls at line 93. The edge is transitive. |
| E15 | uses | openplugin-port::capture::Sink::add -> openplugin-port::capture::Sink | ERROR: `add(&mut self, ...)` (capture.rs:227-237) never names `Sink`. The only link is the implicit `self` receiver, which is membership, not a use. |
| E16 | uses | openplugin-port::au::probe -> openplugin-port::sys::macos::cf_to_string | ERROR: probe (au.rs:65-99) never calls `cf_to_string`. The calls are at au.rs:250, 255, 268 and 351, inside other functions. The edge is transitive at best. |
| E17 | uses | openplugin-port::clap::render::render -> openplugin-port::bundle::executable | OK (clap/render.rs:26 `crate::bundle::executable(...)`, inside `render`) |
| E18 | uses | openplugin-port::snippet::infer -> openplugin-port::snippet::parse_value | ERROR: infer (snippet.rs:228-259) never names `parse_value`. The calls are at snippet.rs:264 and 321, inside `infer_param` (snippet.rs:261), which infer calls at line 234. The edge is transitive. |
| E19 | uses | openplugin-testing::rng::derive_seed -> openplugin-testing::rng::Rng::new | OK (rng.rs:81 `Rng::new(h)`, inside derive_seed) |
| E20 | defines | openplugin-testing -> openplugin-testing::determinism | OK (testing lib.rs:55 `mod determinism;`) |

## Errors

- **E08** `openplugin-port::capture::Sink::finish` -uses-> `openplugin-port::capture::Sink`: membership through the implicit `self` receiver, not a use. Body does not name `Sink`.
- **E10** `openplugin-testing::rig::Rig::noise` -uses-> `openplugin-testing::rig::Rig`: same pattern (`&self`).
- **E12** `openplugin::prelude` -uses-> `openplugin::root::core`: the prelude names the crate `openplugin_core` directly, never the alias `core`.
- **E14** `openplugin-port::au::probe` -uses-> `openplugin-port::sys::macos::AUChannelInfo`: transitive. The use is in `describe` (au.rs:173).
- **E15** `openplugin-port::capture::Sink::add` -uses-> `openplugin-port::capture::Sink`: same implicit-`self` pattern (`&mut self`).
- **E16** `openplugin-port::au::probe` -uses-> `openplugin-port::sys::macos::cf_to_string`: transitive. The calls are in `unit_text`, `read_param` and `indexed_strings`.
- **E18** `openplugin-port::snippet::infer` -uses-> `openplugin-port::snippet::parse_value`: transitive. The calls are in `infer_param` (snippet.rs:261).

E08, E10 and E15 are a modelling question as well as a fact question: a `uses` edge from a method to its own type adds no dependency information. The coordinator may want those recorded as membership.

precision nodes 20/20, edges 13/20, parse ok, dangling endpoints 0
