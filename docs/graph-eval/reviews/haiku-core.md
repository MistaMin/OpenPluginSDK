# Haiku review: graph-core.json

Repo: /Volumes/Developer 2/Dependencies/OpenPluginSDK (read only). Graph: 330 nodes, 958 edges.

## Method

- Parse: json.load succeeded. Node ids are unique. Every edge endpoint is a node id (0 dangling).
- Sample: Python `random.Random("haiku-review-core-2026-12-26")`, 20 of 330 nodes and 20 of 958 edges, drawn without replacement.
- Node check: opened the cited file and checked that the line declares the named item with the claimed kind. `const` and `static` are separate kinds. An attribute or doc line directly above the declaration is accepted.
- Edge check: checked both endpoints as nodes, then the relation in source. `defines`: the container declares the item, in its own file or inline span. `uses`: the name appears in the from-item's body as code. `reexports`: a `pub use` in the module or crate. `depends_on`: a Cargo dependency, or a `use`/`super` import in the module's own file. `implements`: an `impl Trait for Type` in the crate.
- Strict rule: an edge counts as correct only when both endpoints resolve (file, line, kind) and the relation holds.

## Nodes (20 sampled)

| # | kind | id | cited | result |
|---|---|---|---|---|
| N01 | module | openplugin-core::editor::damage | editor/mod.rs:35 | OK |
| N02 | fn | openplugin-core::identity::params_pinned | identity.rs:198 | OK |
| N03 | fn | openplugin-core::groups::group_paths | groups.rs:82 | OK |
| N04 | type | openplugin-core::editor::EditorState | editor/mod.rs:53 | OK |
| N05 | struct | openplugin-core::foreign_state::xml::Element | foreign_state/xml.rs:48 | OK |
| N06 | const | openplugin-core::mpe::MAX_BEND_RANGE | mpe.rs:221 | OK |
| N07 | struct | openplugin-core::editor::damage::SizeRange | editor/damage.rs:167 | OK |
| N08 | enum | openplugin-core::foreign_state::ErrorKind | foreign_state/mod.rs:109 | OK |
| N09 | struct | openplugin-core::midi::Parser | midi.rs:208 | OK |
| N10 | struct | openplugin-core::foreign_state::import::ParamMap | foreign_state/import.rs:151 | OK |
| N11 | struct | openplugin-core::foreign_state::kv::Layout | foreign_state/kv.rs:25 | OK |
| N12 | module | openplugin-core::smooth | lib.rs:82 | OK |
| N13 | const | openplugin-core::state::SESSION_VERSION | state.rs:152 | OK |
| N14 | enum | openplugin-core::foreign_state::xml::Node | foreign_state/xml.rs:30 | OK |
| N15 | module | openplugin-core::denormal::host_mode | denormal.rs:285 | OK |
| N16 | fn | openplugin-core::denormal::host_mode::hosts | denormal.rs:310 | OK |
| N17 | fn | openplugin-core::ara::entry::source_set | ara.rs:789 | OK |
| N18 | module | openplugin-core::ara::entry | ara.rs:697 | OK |
| N19 | struct | openplugin-core::editor::input::Modifiers | editor/input.rs:7 | OK |
| N20 | enum | openplugin-core::expression::Expression | expression.rs:131 | OK |

## Edges (20 sampled)

| # | relation | from -> to | result |
|---|---|---|---|
| E01 | defines | openplugin-core -> openplugin-core::param | OK |
| E02 | uses | openplugin-core::state::split_session -> openplugin-core::state::SESSION_VERSION | OK |
| E03 | defines | openplugin-core -> openplugin-core::ramp | OK |
| E04 | defines | openplugin-core::mpe -> openplugin-core::mpe::deliver | OK |
| E05 | uses | openplugin-core::spsc::Producer -> openplugin-core::spsc::Ring | OK |
| E06 | uses | openplugin-core::foreign_state::plist::parse_with -> openplugin-core::foreign_state::Result | OK (plist.rs:22 imports `Result` from `super`) |
| E07 | uses | openplugin-core::layout::partner_role -> openplugin-core::layout::SURROUND_BL | OK |
| E08 | uses | openplugin-core::layout::STEREO_LAYOUTS -> openplugin-core::layout::IoConfig | ERROR: from-node kind is `const`, but layout.rs:502 is `pub static STEREO_LAYOUTS`. The `uses` relation holds. |
| E09 | reexports | openplugin-core::editor -> openplugin-core::editor::bridge::GestureQueue | OK (editor/mod.rs:43) |
| E10 | reexports | openplugin-core -> openplugin-core::shared_cache::SharedCache | OK (lib.rs:124) |
| E11 | depends_on | openplugin-core::foreign_state::plist -> openplugin-core::foreign_state | OK (plist.rs:22 `use super::...`) |
| E12 | defines | openplugin-core -> openplugin-core::identity | OK |
| E13 | uses | openplugin-core::layout::partner_role -> openplugin-core::layout::SURROUND_FR | OK |
| E14 | defines | openplugin-core::plane -> openplugin-core::plane::ParamCursor | OK |
| E15 | defines | openplugin-core::editor::damage -> openplugin-core::editor::damage::DamageRect | OK |
| E16 | defines | openplugin-core::ara -> openplugin-core::ara::SequenceKey | OK |
| E17 | defines | openplugin-core::groups -> openplugin-core::groups::check_group | OK |
| E18 | depends_on | openplugin-core::foreign_state::kv -> openplugin-core::foreign_state | OK (kv.rs:9 `use super::...`) |
| E19 | defines | openplugin-core::mpe -> openplugin-core::mpe::Zone | OK |
| E20 | defines | openplugin-core::foreign_state::import -> openplugin-core::foreign_state::import::ForeignId | OK |

## Errors

- E08 (edge `openplugin-core::layout::STEREO_LAYOUTS` -uses-> `openplugin-core::layout::IoConfig`): node `openplugin-core::layout::STEREO_LAYOUTS` is recorded as `const`, but layout.rs:502 declares a `static`.

precision nodes 20/20, edges 19/20, parse ok, dangling endpoints 0
