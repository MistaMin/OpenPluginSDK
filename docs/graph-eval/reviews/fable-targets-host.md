# Review of graph-targets-host.json (Fable, high effort)

## Whole-file checks

- JSON parses: yes
- Nodes 388, edges 1049; `stats` matches the real counts: yes
- Edge endpoints that are not a node id: 0
- Duplicate node ids: 0; duplicate edges: 0; self loops: 0
- Node kinds: const 43, crate 4, enum 1, fn 196, macro 7, module 14, struct 108, trait 5, type 10
- Edge relations: defines 363, depends_on 4, implements 3, reexports 98, uses 581

## Method

Sample: 20 nodes and 20 edges drawn with Python `random.Random(20261226).sample` (nodes first, then edges), so the sample can be drawn again. For each node I opened the file at the given line. For each edge I opened both ends and looked for the relation in the source.

How I judged `uses`: correct when the source item's own body (or, for a type, its own `impl` blocks) names the target or works on a value of it. A use that exists only through another function is an error.

## Nodes (20)

| # | id | kind | file:line | source line | verdict |
|---|---|---|---|---|---|
| N01 | `openplugin-host::block::EVENT_PARAM_NORMALIZED` | const | crates/openplugin-host/src/block.rs:29 | `pub const EVENT_PARAM_NORMALIZED: u32 = 5;` | ok |
| N02 | `openplugin-targets::lv2::PortMap::freewheel` | fn | crates/openplugin-targets/src/lv2.rs:191 | `pub fn freewheel(self) -> u32 {` | ok |
| N03 | `openplugin-targets::shell::export_ara` | macro | crates/openplugin-targets/src/shell.rs:1321 | `macro_rules! export_ara {` | ok |
| N04 | `openplugin-host::lib::HostSession::apply_preset` | fn | crates/openplugin-host/src/lib.rs:740 | `pub fn apply_preset(&self, index: usize) -> bool {` | ok |
| N05 | `openplugin-targets::clap::ClapAdapter::editor_state` | fn | crates/openplugin-targets/src/clap.rs:2692 | `pub fn editor_state(&self) -> Option<EditorState> {` | ok |
| N06 | `openplugin-host::shell::expression_format` | fn | crates/openplugin-host/src/shell.rs:1074 | `pub unsafe fn expression_format(id: u32, value: f64, buf: *mut u8, cap: usize) -> usize {` | ok |
| N07 | `openplugin-targets::clap_abi::clap_plugin_tail` | struct | crates/openplugin-targets/src/clap_abi.rs:355 | `pub struct clap_plugin_tail {` | ok |
| N08 | `openplugin-targets::lv2::PortMap::of` | fn | crates/openplugin-targets/src/lv2.rs:173 | `pub fn of(plugin: &dyn Plugin) -> Self {` | ok |
| N09 | `openplugin-targets::lib::clap_abi` | module | crates/openplugin-targets/src/lib.rs:93 | `pub mod clap_abi;` | ok |
| N10 | `openplugin-host::lib::HostSession::preset_count` | fn | crates/openplugin-host/src/lib.rs:528 | `pub fn preset_count(&self) -> usize {` | ok |
| N11 | `openplugin-host::shell::EXPRESSION_BIPOLAR` | const | crates/openplugin-host/src/shell.rs:1009 | `pub const EXPRESSION_BIPOLAR: u32 = 1;` | ok |
| N12 | `openplugin-host::lib::HostSession::latency_now` | fn | crates/openplugin-host/src/lib.rs:658 | `pub fn latency_now(&self) -> u32 {` | ok |
| N13 | `openplugin-host::ara::OpAraHost` | struct | crates/openplugin-host/src/ara.rs:83 | `pub struct OpAraHost {` | ok |
| N14 | `openplugin-targets::lv2::WorkerStats` | struct | crates/openplugin-targets/src/lv2.rs:549 | `pub struct WorkerStats {` | ok |
| N15 | `openplugin-core::worker::Waker` | trait | crates/openplugin-core/src/worker.rs:113 | `pub trait Waker: Send + Sync {` | ok |
| N16 | `openplugin-targets::lv2::PortMap` | struct | crates/openplugin-targets/src/lv2.rs:154 | `pub struct PortMap {` | ok |
| N17 | `openplugin-targets::clap_abi::clap_version` | struct | crates/openplugin-targets/src/clap_abi.rs:83 | `pub struct clap_version {` | ok |
| N18 | `openplugin-targets::clap::ara` | module | crates/openplugin-targets/src/clap.rs:2776 | `mod ara {` | ok |
| N19 | `openplugin-targets::shell::export_shell` | macro | crates/openplugin-targets/src/shell.rs:801 | `macro_rules! export_shell {` | ok |
| N20 | `openplugin-targets::clap::entry_get_factory` | fn | crates/openplugin-targets/src/clap.rs:3086 | `pub unsafe extern "C" fn entry_get_factory(factory_id: *const c_char) -> *const c_void {` | ok |

## Edges (20)

| # | from | rel | to | evidence | verdict |
|---|---|---|---|---|---|
| E01 | `openplugin-host::lib::HostSession` | defines | `openplugin-host::lib::HostSession::store_host` | crates/openplugin-host/src/lib.rs:562 is inside `impl HostSession` (lines 321 to 1470) | ok |
| E02 | `openplugin-targets::lv2::Lv2Descriptor` | uses | `openplugin-targets::lv2::Lv2Feature` | crates/openplugin-targets/src/lv2.rs:776 (item body): `pub instantiate: extern "C" fn(*const Lv2Descriptor, f64, *const c_char, *const *const Lv2Feature) -> *mut c_v` | ok |
| E03 | `openplugin-targets::lib::clap_abi` | defines | `openplugin-targets::clap_abi::clap_host` | crates/openplugin-targets/src/clap_abi.rs:104 is inside the module file of the source (crates/openplugin-targets/src/clap_abi.rs) | ok |
| E04 | `openplugin-host::lib::ara` | defines | `openplugin-host::ara::EDIT_BEGIN` | crates/openplugin-host/src/ara.rs:23 is inside the module file of the source (crates/openplugin-host/src/ara.rs) | ok |
| E05 | `openplugin-targets::shell::editor` | defines | `openplugin-targets::shell::editor::resize` | crates/openplugin-targets/src/shell.rs:293 is inside the inline module of the source (crates/openplugin-targets/src/shell.rs, lines 52 to 629) | ok |
| E06 | `openplugin-host::lib::ara` | defines | `openplugin-host::ara::link_bind` | crates/openplugin-host/src/ara.rs:296 is inside the module file of the source (crates/openplugin-host/src/ara.rs) | ok |
| E07 | `openplugin-targets::shell::export_shell` | uses | `openplugin-host::shell::param_group` | crates/openplugin-targets/src/shell.rs:973 `$crate::shell::param_group::<$plugin>(...)` inside the macro (lines 801 to 1302) | ok. `$crate::shell::param_group` is the host function, re-exported at shell.rs:19. |
| E08 | `openplugin-host::lib::shell` | reexports | `openplugin-host::block::OpTransport` | crates/openplugin-host/src/shell.rs:20-21 `pub use crate::block::{OpEvent, OpMidiEvent, OpProcess, OpTransport, ...}` | ok |
| E09 | `openplugin-targets::lib::clap_abi` | defines | `openplugin-targets::clap_abi::EXT_STATE` | crates/openplugin-targets/src/clap_abi.rs:59 is inside the module file of the source (crates/openplugin-targets/src/clap_abi.rs) | ok |
| E10 | `openplugin-targets::lib::clap_abi` | defines | `openplugin-targets::clap_abi::clap_ostream` | crates/openplugin-targets/src/clap_abi.rs:313 is inside the module file of the source (crates/openplugin-targets/src/clap_abi.rs) | ok |
| E11 | `openplugin-targets::lib::shell` | reexports | `openplugin-host::shell::set_ara_link` | crates/openplugin-targets/src/shell.rs:36 `set_ara_link,` inside `pub use openplugin_host::shell::{...}` (lines 16 to 41) | ok |
| E12 | `openplugin-targets::lv2::Lv2Harness` | defines | `openplugin-targets::lv2::Lv2Harness::new` | crates/openplugin-targets/src/lv2.rs:2209 is the first method of `impl<P: Plugin> Lv2Harness<P>` (line 2208) | ok |
| E13 | `openplugin-host::shell::trace` | defines | `openplugin-host::shell::trace::stem` | crates/openplugin-host/src/shell.rs:1490 is inside the inline module of the source (crates/openplugin-host/src/shell.rs, lines 1470 to 1594) | ok |
| E14 | `openplugin-host::shell::param_parse` | uses | `openplugin-core::param::ParamInfo` | crates/openplugin-host/src/shell.rs:974-976: the whole body is `unsafe { param_parse_of(plugin_info::<P>(), index, text, out_plain) }` | ERROR |
| E15 | `openplugin-targets::lib::shell` | reexports | `openplugin-host::shell::max_latency` | crates/openplugin-targets/src/shell.rs:30 `instance_param, ..., latency_now, max_latency,` inside `pub use openplugin_host::shell::{...}` (lines 16 to 41) | ok |
| E16 | `openplugin-host::lib::HostSession` | defines | `openplugin-host::lib::HostSession::latency` | crates/openplugin-host/src/lib.rs:605 is inside `impl HostSession` (lines 321 to 1470) | ok |
| E17 | `openplugin-host::lib::HostSession` | defines | `openplugin-host::lib::HostSession::take_changes` | crates/openplugin-host/src/lib.rs:625 is inside `impl HostSession` (lines 321 to 1470) | ok |
| E18 | `openplugin-host::crate::openplugin-host` | defines | `openplugin-host::lib::HostSession` | crates/openplugin-host/src/lib.rs:262 is inside the crate root of the source (crates/openplugin-host/src/lib.rs) | ok |
| E19 | `openplugin-targets::lib::shell` | reexports | `openplugin-host::shell::session_data_take_changed` | crates/openplugin-targets/src/shell.rs:40 `session_data_attach, ..., session_data_take_changed,` inside `pub use openplugin_host::shell::{...}` (lines 16 to 41) | ok |
| E20 | `openplugin-targets::lib::lv2` | defines | `openplugin-targets::lv2::manifest_ttl` | crates/openplugin-targets/src/lv2.rs:1949 is inside the module file of the source (crates/openplugin-targets/src/lv2.rs) | ok |

## Errors

- Edge E14 `openplugin-host::shell::param_parse -uses-> openplugin-core::param::ParamInfo`: `param_parse` (shell.rs:974) does not name or touch `ParamInfo`. Its body only calls `param_parse_of` with a `&PluginInfo`. The `ParamInfo` use (`param.parse(text)`, `param.to_host(...)`) is in `param_parse_of` (shell.rs:982). Only the doc comment of `param_parse` mentions `ParamInfo::parse`. The edge belongs on `param_parse_of`, if that is a node.

## Counts

- Nodes checked 20, nodes correct 20
- Edges checked 20, edges correct 19

## Notes outside the sample (not counted in precision)

- A check of all 388 nodes by script: every file exists and every node's name is on its line.
- The node ids do not follow one scheme. Module nodes are `<crate>::lib::<module>` (for example `openplugin-targets::lib::clap`), items are `<crate>::<module>::<Name>` (for example `openplugin-targets::clap::export_clap`), and crate nodes are `<crate>::crate::<crate>`. So a module's id is not a prefix of its items' ids, which the spec's format `<crate>::<module path>::<Name>` implies.
- The graph includes nodes outside its slice (`openplugin-core` and `openplugin-dri` crates and some of their items) so that edges have endpoints. The sampled one (N15, `openplugin-core::worker::Waker`) has the right file and line.

precision nodes 20/20, edges 19/20, parse ok, dangling endpoints 0
