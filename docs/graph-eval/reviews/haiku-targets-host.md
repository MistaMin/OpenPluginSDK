# Haiku review: graph-targets-host.json

Repo: /Volumes/Developer 2/Dependencies/OpenPluginSDK (read only). Graph: 388 nodes, 1049 edges. This slice spans the `openplugin-host`, `openplugin-targets` and `openplugin-core` crates.

## Method

- Parse: json.load succeeded. Node ids are unique. Every edge endpoint is a node id (0 dangling).
- Sample: Python `random.Random("haiku-review-targets-host-2026-12-26")`, 20 of 388 nodes and 20 of 1049 edges, drawn without replacement.
- Node check: opened the cited file and checked that the line declares the named item with the claimed kind. `const` and `static` are separate kinds. An attribute or doc line directly above the declaration is accepted. Impl-method ids (`Type::method`) were checked as `fn method` on the claimed line.
- Edge check: checked both endpoints as nodes, then the relation in source.
  - `defines`: the container declares the item. File-based modules were checked against their own file. Inline modules were checked against their span.
  - `uses`: the name appears as code in the from-item's body. For a struct, the body or an `impl` block for that type also counts. Imports were checked where the name is not local.
  - `reexports`: a `pub use` in the module's own file, including multi-line `pub use` blocks. Chains were followed one level, through the crate root.
- Strict rule: an edge counts as correct only when both endpoints resolve (file, line, kind) and the relation holds.

## Nodes (20 sampled)

| # | kind | id | cited | result |
|---|---|---|---|---|
| N01 | fn | openplugin-host::lib::HostSession::preset_index | host lib.rs:732 | OK |
| N02 | fn | openplugin-host::shell::meter_relay | host shell.rs:347 | OK |
| N03 | fn | openplugin-host::shell::session_data_free | host shell.rs:560 | OK |
| N04 | const | openplugin-host::shell::ABI | host shell.rs:19 | OK |
| N05 | struct | openplugin-core::editor::EditorHost | core editor/host.rs:35 | OK |
| N06 | struct | openplugin-host::shell::OpParamDesc | host shell.rs:85 | OK |
| N07 | fn | openplugin-targets::clap::ClapAdapter::bus_meters | targets clap.rs:2687 | OK |
| N08 | macro | openplugin-targets::shell::export_shell | targets shell.rs:801 | OK |
| N09 | fn | openplugin-host::shell::max_latency | host shell.rs:1167 | OK |
| N10 | fn | openplugin-targets::lv2::PortMap::sidechain_first | targets lv2.rs:207 | OK |
| N11 | fn | openplugin-targets::clap::ClapAdapter::meters | targets clap.rs:2683 | OK |
| N12 | fn | openplugin-host::shell::set_plain | host shell.rs:1293 | OK |
| N13 | struct | openplugin-targets::clap_abi::clap_host_latency | targets clap_abi.rs:366 | OK |
| N14 | struct | openplugin-targets::lv2::Bridge | targets lv2.rs:571 | OK |
| N15 | struct | openplugin-targets::clap_abi::clap_host_tail | targets clap_abi.rs:371 | OK |
| N16 | fn | openplugin-host::lib::HostSession::take_changes | host lib.rs:625 | OK |
| N17 | fn | openplugin-host::lib::HostSession::load_host | host lib.rs:571 | OK |
| N18 | fn | openplugin-host::shell::param_aax_id | host shell.rs:264 | OK |
| N19 | const | openplugin-host::ara::REMOVE | host ara.rs:29 | OK |
| N20 | fn | openplugin-targets::shell::editor::get_size | targets shell.rs:257 | OK |

## Edges (20 sampled)

| # | relation | from -> to | result |
|---|---|---|---|
| E01 | uses | openplugin-host::shell::process -> openplugin-host::block::OpProcess | OK (shell.rs:1436 `OpProcess {`; name imported by `pub use crate::block::{... OpProcess ...}` at shell.rs:20) |
| E02 | uses | openplugin-targets::clap_abi::clap_process -> openplugin-targets::clap_abi::clap_event_transport | OK (clap_abi.rs:224 field, same file) |
| E03 | reexports | openplugin-targets::lib::shell -> openplugin-targets::shell::editor::OpEditorHost | OK (targets shell.rs:46 `pub use editor::OpEditorHost;`) |
| E04 | defines | openplugin-host::lib::shell -> openplugin-host::shell::create_unprepared | OK (own file shell.rs:1197) |
| E05 | reexports | openplugin-targets::lib::shell -> openplugin-host::shell::ShellInstance | OK (targets shell.rs:21, inside the `pub use openplugin_host::shell::{...}` block at line 16) |
| E06 | uses | openplugin-targets::shell::__export_shell_editor -> openplugin-targets::shell::editor::raw_view | OK (macro body shell.rs:654 `$crate::shell::editor::raw_view(editor)`) |
| E07 | uses | openplugin-host::lib::Audio -> openplugin-host::block::OpMidiEvent | OK (lib.rs:183 field `Vec<block::OpMidiEvent>`) |
| E08 | defines | openplugin-targets::lib::shell -> openplugin-targets::shell::__export_shell_editor | OK (macro in own file shell.rs:634) |
| E09 | reexports | openplugin-targets::lib::shell -> openplugin-host::shell::to_plain | OK (targets shell.rs:20, inside the same `pub use` block) |
| E10 | defines | openplugin-targets::shell::editor -> openplugin-targets::shell::editor::attach | OK (inline module shell.rs:52-629; attach at shell.rs:355) |
| E11 | uses | openplugin-host::shell::expression_info -> openplugin-core::plugin::Plugin | OK (shell.rs:1040 bound `P: Plugin`; `use crate::{HostSession, Plugin};` at shell.rs:16; host lib.rs:110 `pub use openplugin_core::Plugin;`) |
| E12 | reexports | openplugin-targets::lib::shell -> openplugin-host::shell::CHANGE_PARAM_INFO | OK (targets shell.rs:24, inside the same `pub use` block) |
| E13 | defines | openplugin-targets::lib::clap_abi -> openplugin-targets::clap_abi::clap_plugin_context_menu | OK (own file clap_abi.rs:541) |
| E14 | uses | openplugin-targets::lv2::Lv2Harness -> openplugin-core::plane::ParamPlane | OK (lv2.rs:2201 field; `ParamPlane` imported at lv2.rs:73; core lib.rs:116 `pub use plane::{ParamCursor, ParamPlane};`) |
| E15 | defines | openplugin-targets::lib::lv2 -> openplugin-targets::lv2::worker_stats | OK (own file lv2.rs:685) |
| E16 | defines | openplugin-host::lib::block -> openplugin-host::block::OpEvent | OK (own file block.rs:51) |
| E17 | uses | openplugin-targets::lv2::set_editor -> openplugin-core::editor::EditorFactory | OK (lv2.rs:754 signature; `EditorFactory` imported at lv2.rs:73; core lib.rs:97-98 `pub use editor::{... EditorFactory ...}`) |
| E18 | reexports | openplugin-targets::lib::shell -> openplugin-host::shell::au_code | OK (targets shell.rs:28, inside the same `pub use` block) |
| E19 | reexports | openplugin-targets::lib::shell -> openplugin-host::shell::tail_seconds | OK (targets shell.rs:20, inside the same `pub use` block) |
| E20 | uses | openplugin-targets::lv2::ui -> openplugin-core::editor::EditorHost | OK (lv2.rs:1582 import; `EditorHost` used at lv2.rs:1662-1663; core lib.rs:97-98 re-export; editor/host.rs:35) |

## Errors

None in the sample.

precision nodes 20/20, edges 20/20, parse ok, dangling endpoints 0
