# targets-host graph Q&A

## Q1: Which crate defines the Plugin trait, and what file and line is it at?

`openplugin-core` defines the `Plugin` trait (node `openplugin-core::plugin::Plugin`, kind `trait`) at `crates/openplugin-core/src/plugin.rs`, line 104.

## Q2: Which macro exports a CLAP plugin, and which crate defines it?

The macro is `export_clap` (node `openplugin-targets::clap::export_clap`, kind `macro`), defined by the `openplugin-targets` crate at `crates/openplugin-targets/src/clap.rs`, line 3430.

## Q3: What is the only direct crate dependency of openplugin-host?

`openplugin-core`: the graph has a single `depends_on` edge from `openplugin-host::crate::openplugin-host`, and it points to `openplugin-core::crate::openplugin-core`.
