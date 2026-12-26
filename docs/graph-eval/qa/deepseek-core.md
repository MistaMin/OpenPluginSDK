# Graph QA: openplugin-core

## Q1: Which crate defines the Plugin trait, and what file and line is it at?

The crate `openplugin-core` defines the `Plugin` trait (node `openplugin-core::plugin::Plugin`, kind `trait`) at `crates/openplugin-core/src/plugin.rs`, line 104.

## Q2: Which macro exports a CLAP plugin, and which crate defines it?

Not in the graph. The `core` slice graph contains no macro nodes and no CLAP export macro, so this cannot be answered from the graph.

## Q3: What is the only direct crate dependency of openplugin-host?

Not in the graph. The graph covers only the `openplugin-core` slice and has no `openplugin-host` crate or dependency nodes, so this cannot be answered from the graph.
