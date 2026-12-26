# Understanding test: graph-examples.json

## Q1. Which crate defines the Plugin trait, and what file and line is it at?

The crate is `openplugin_core`. The graph has node `openplugin_core::Plugin` (kind `trait`, file `crates/openplugin-core/src/plugin.rs`, line 104).

From graph only: node `openplugin_core::Plugin`.

## Q2. Which macro exports a CLAP plugin, and which crate defines it?

Not in this graph. The examples graph has no node for a CLAP export macro (its only macro nodes are `perf_guide::kernels::tdf2_lowpass`, `perf_guide::stability::sections`, `porting_guides::guides`, and `recipes::recipes`), and it contains no `openplugin-targets` or export-macro crate node.

## Q3. What is the only direct crate dependency of openplugin-host?

Not in this graph. The examples graph has no `openplugin-host` crate node and no dependency edges for it; its only `depends_on` edges are the four pinned build crates (`example_pinned_a`, `example_pinned_b`, `example_pinned_plain_a`, `example_pinned_plain_b`) depending on `example_pinned`.
