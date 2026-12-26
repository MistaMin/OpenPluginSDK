# Review of graph-core.json (Fable, high effort)

## Whole-file checks

- JSON parses: yes
- Nodes 330, edges 958; `stats` matches the real counts: yes
- Edge endpoints that are not a node id: 0
- Duplicate node ids: 0; duplicate edges: 0; self loops: 0
- Node kinds: const 57, crate 1, enum 34, fn 69, module 47, struct 112, trait 6, type 4
- Edge relations: defines 329, depends_on 59, implements 1, reexports 117, uses 452

## Method

Sample: 20 nodes and 20 edges drawn with Python `random.Random(20261226).sample` (nodes first, then edges), so the sample can be drawn again. For each node I opened the file at the given line. For each edge I opened both ends and looked for the relation in the source.

How I judged `uses`: correct when the source item's own body (or, for a type, its own `impl` blocks) names the target or works on a value of it. A use that exists only through another function is an error.

## Nodes (20)

| # | id | kind | file:line | source line | verdict |
|---|---|---|---|---|---|
| N01 | `openplugin-core::automation::AutomationInterpolation` | enum | crates/openplugin-core/src/automation.rs:44 | `pub enum AutomationInterpolation {` | ok |
| N02 | `openplugin-core::ara::Roles` | struct | crates/openplugin-core/src/ara.rs:245 | `pub struct Roles {` | ok |
| N03 | `openplugin-core::layout::is_left_role` | fn | crates/openplugin-core/src/layout.rs:90 | `pub const fn is_left_role(role: u8) -> bool {` | ok |
| N04 | `openplugin-core::foreign_state::xml::Node` | enum | crates/openplugin-core/src/foreign_state/xml.rs:30 | `pub enum Node {` | ok |
| N05 | `openplugin-core::plugin::release_momentary` | fn | crates/openplugin-core/src/plugin.rs:579 | `pub fn release_momentary(plugin: &mut dyn Plugin) {` | ok |
| N06 | `openplugin-core::layout::SURROUND_TFL` | const | crates/openplugin-core/src/layout.rs:37 | `pub const SURROUND_TFL: u8 = 12;` | ok |
| N07 | `openplugin-core::smooth` | module | crates/openplugin-core/src/lib.rs:82 | `pub mod smooth;` | ok |
| N08 | `openplugin-core::editor::EditorState` | type | crates/openplugin-core/src/editor/mod.rs:53 | `pub type EditorState = Arc<dyn Any + Send + Sync>;` | ok |
| N09 | `openplugin-core::ara::RegionKey` | struct | crates/openplugin-core/src/ara.rs:87 | `pub struct RegionKey(pub u64);` | ok |
| N10 | `openplugin-core::info::AaxIds` | struct | crates/openplugin-core/src/info.rs:125 | `pub struct AaxIds {` | ok |
| N11 | `openplugin-core::worker::with_executor` | fn | crates/openplugin-core/src/worker.rs:165 | `pub fn with_executor<R>(executor: Arc<dyn Executor>, f: impl FnOnce() -> R) -> R {` | ok |
| N12 | `openplugin-core::foreign_state::kv` | module | crates/openplugin-core/src/foreign_state/mod.rs:63 | `pub mod kv;` | ok |
| N13 | `openplugin-core::worker::Executor` | trait | crates/openplugin-core/src/worker.rs:154 | `pub trait Executor: Send + Sync {` | ok |
| N14 | `openplugin-core::midi::Message` | enum | crates/openplugin-core/src/midi.rs:99 | `pub enum Message<'a> {` | ok |
| N15 | `openplugin-core::layout::SURROUND_TBL` | const | crates/openplugin-core/src/layout.rs:43 | `pub const SURROUND_TBL: u8 = 15;` | ok |
| N16 | `openplugin-core::layout::NotePorts` | struct | crates/openplugin-core/src/layout.rs:627 | `pub struct NotePorts {` | ok |
| N17 | `openplugin-core::build` | module | crates/openplugin-core/src/lib.rs:52 | `pub mod build;` | ok |
| N18 | `openplugin-core::layout::SURROUND_TSR` | const | crates/openplugin-core/src/layout.rs:56 | `pub const SURROUND_TSR: u8 = 19;` | ok |
| N19 | `openplugin-core::editor::host::ContextMenuFn` | type | crates/openplugin-core/src/editor/host.rs:19 | `type ContextMenuFn = Rc<dyn Fn(u32, i32, i32) -> bool>;` | ok |
| N20 | `openplugin-core::state::decode_params` | fn | crates/openplugin-core/src/state.rs:61 | `pub fn decode_params(info: &PluginInfo, bytes: &[u8]) -> Option<Vec<f32>> {` | ok |

## Edges (20)

| # | from | rel | to | evidence | verdict |
|---|---|---|---|---|---|
| E01 | `openplugin-core::editor` | defines | `openplugin-core::editor::EditorFactory` | crates/openplugin-core/src/editor/mod.rs:349 is inside the module file of the source (crates/openplugin-core/src/editor/mod.rs) | ok |
| E02 | `openplugin-core::session_data::decode_record` | uses | `openplugin-core::session_data::MAX_SESSION_DATA` | crates/openplugin-core/src/session_data.rs:68 (item body): `(len == data.len() && len <= MAX_SESSION_DATA && len > 0).then_some(data)` | ok |
| E03 | `openplugin-core::ara::entry` | defines | `openplugin-core::ara::entry::restore` | crates/openplugin-core/src/ara.rs:1007 is inside the inline module of the source (crates/openplugin-core/src/ara.rs, lines 697 to 1036) | ok |
| E04 | `openplugin-core::foreign_state::chunk::read_exact` | uses | `openplugin-core::foreign_state::ForeignError` | crates/openplugin-core/src/foreign_state/chunk.rs:83 (item body): `return Err(ForeignError::new(ErrorKind::Invalid, data.len() - rest.len(), "bytes after the chunk"));` | ok |
| E05 | `openplugin-core::identity` | defines | `openplugin-core::identity::VST3_MAX_PARAM_ID` | crates/openplugin-core/src/identity.rs:96 is inside the module file of the source (crates/openplugin-core/src/identity.rs) | ok |
| E06 | `openplugin-core::denormal::host_mode` | defines | `openplugin-core::denormal::host_mode::set` | crates/openplugin-core/src/denormal.rs:299 is inside the inline module of the source (crates/openplugin-core/src/denormal.rs, lines 285 to 327) | ok |
| E07 | `openplugin-core::editor` | depends_on | `openplugin-core::editor::requests` | crates/openplugin-core/src/editor/mod.rs:38 (module file): `mod requests;` | ok. The parent module declares the child (`mod requests;`, line 38) and re-exports from it. |
| E08 | `openplugin-core::ara::Registry` | uses | `openplugin-core::ara::DocumentKey` | crates/openplugin-core/src/ara.rs:593 (impl at 589): `fn doc(&self, key: DocumentKey) -> Option<&DocEntry> {` | ok. Used in the methods of `impl Registry`, not in the struct fields. |
| E09 | `openplugin-core::ara::entry::region_remove` | uses | `openplugin-core::ara::DocumentKey` | crates/openplugin-core/src/ara.rs:887 (item body): `pub fn region_remove(doc: DocumentKey, region: u64) {` | ok |
| E10 | `openplugin-core::foreign_state::chunk::ChunkLayout` | uses | `openplugin-core::foreign_state::bytes::Endian` | crates/openplugin-core/src/foreign_state/chunk.rs:33 (item body): `pub endian: Endian,` | ok |
| E11 | `openplugin-core::identity` | defines | `openplugin-core::identity::ParamIdMap` | crates/openplugin-core/src/identity.rs:296 is inside the module file of the source (crates/openplugin-core/src/identity.rs) | ok |
| E12 | `openplugin-core::editor::Editor` | uses | `openplugin-core::meters::MeterFrame` | crates/openplugin-core/src/editor/mod.rs:137 (item body): `fn meters_changed(&mut self, _frame: &crate::MeterFrame) {}` | ok |
| E13 | `openplugin-core::editor::Editor` | uses | `openplugin-core::editor::requests::FolderDialog` | crates/openplugin-core/src/editor/mod.rs:336 (item body): `fn take_folder_dialog(&mut self) -> Option<FolderDialog> {` | ok |
| E14 | `openplugin-core::editor::Editor` | uses | `openplugin-core::transport::TrackInfo` | crates/openplugin-core/src/editor/mod.rs:264 (item body): `fn track_info(&mut self, _info: &crate::TrackInfo) {}` | ok |
| E15 | `openplugin-core::editor::Editor` | uses | `openplugin-core::editor::input::Modifiers` | crates/openplugin-core/src/editor/mod.rs:160 (item body): `fn modifiers_changed(&mut self, _modifiers: Modifiers) {}` | ok |
| E16 | `openplugin-core::session_data::SessionData` | uses | `openplugin-core::session_data::MAX_SESSION_DATA` | crates/openplugin-core/src/session_data.rs:170 (impl at 144): `if data.len() > MAX_SESSION_DATA {` | ok. Used in the methods of `impl SessionData`, not in the struct fields. |
| E17 | `openplugin-core::state::AbCompare` | uses | `openplugin-core::plugin::Plugin` | crates/openplugin-core/src/state.rs:330 (impl at 316): `pub fn toggle(&mut self, plugin: &mut dyn Plugin) -> bool {` | ok. Used in a method of `impl AbCompare`, not in the struct fields. |
| E18 | `openplugin-core::foreign_state::import` | defines | `openplugin-core::foreign_state::import::Applied` | crates/openplugin-core/src/foreign_state/import.rs:157 is inside the module file of the source (crates/openplugin-core/src/foreign_state/import.rs) | ok |
| E19 | `openplugin-core::foreign_state::kv::read_pairs` | uses | `openplugin-core::foreign_state::bytes::Reader` | crates/openplugin-core/src/foreign_state/kv.rs:52 (item body): `let mut r = Reader::new(data, layout.endian);` | ok |
| E20 | `openplugin-core::expression` | defines | `openplugin-core::expression::ExpressionSet` | crates/openplugin-core/src/expression.rs:340 is inside the module file of the source (crates/openplugin-core/src/expression.rs) | ok |

## Errors

None in the sample.

## Counts

- Nodes checked 20, nodes correct 20
- Edges checked 20, edges correct 20

## Notes outside the sample (not counted in precision)

- A check of all 330 nodes by script: every file exists and every node's name is on its line.
- Module nodes point at the `mod` declaration line in the parent file (for example `lib.rs:82`), not at the module's own file. This is consistent across the graph.

precision nodes 20/20, edges 20/20, parse ok, dangling endpoints 0
