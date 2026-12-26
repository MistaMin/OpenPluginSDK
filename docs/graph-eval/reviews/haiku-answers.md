# Haiku Part A: understanding test (graphs only)

Method: parsed the six graph JSON files only (node kinds, edge relations, id search). No .rs, docs or other repo files were opened for these answers. The answers were written before any source file was opened. Afterwards they were checked against source: `pub trait Plugin` at crates/openplugin-core/src/plugin.rs:104, `#[macro_export] macro_rules! export_clap` at crates/openplugin-targets/src/clap.rs:3430, and openplugin-host's only `[dependencies]` entry is openplugin-core. All three match.

## Q1. Which crate defines the `Plugin` trait, and at what file and line?

**Answer:** crate `openplugin-core`, file `crates/openplugin-core/src/plugin.rs`, line 104.

**Used:**
- node `openplugin-core::plugin::Plugin` (kind trait; graph-core.json and graph-targets-host.json)
- node `openplugin_core::Plugin` (graph-examples.json; same file and line, different id form)
- edge `openplugin-core::plugin` -defines-> `openplugin-core::plugin::Plugin` (graph-core.json)
- edge `openplugin-core` -reexports-> `openplugin-core::plugin::Plugin` (graph-core.json)

from graph only

## Q2. Which macro exports a CLAP plugin, and which crate defines it?

**Answer:** `export_clap`, defined in crate `openplugin-targets` (`crates/openplugin-targets/src/clap.rs`, line 3430).

**Used:**
- node `openplugin-targets::clap::export_clap` (kind macro; graph-targets-host.json)
- edge `openplugin-targets::lib::clap` -defines-> `openplugin-targets::clap::export_clap` (graph-targets-host.json)
- Not the answer: `openplugin-targets::clap::__export_clap_editor` (clap.rs line 3382), a helper macro.

from graph only

## Q3. What is the only direct crate dependency of `openplugin-host`?

**Answer:** `openplugin-core`.

**Used:**
- edge `openplugin-host::crate::openplugin-host` -depends_on-> `openplugin-core::crate::openplugin-core` (graph-targets-host.json)
- This is the only depends_on edge whose source is openplugin-host across all six graphs.

from graph only
