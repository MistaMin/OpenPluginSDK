# DRI Graph QA (DeepSeek)

Source: `/Volumes/Developer 2/Dependencies/OpenPluginSDK-targets/graph-eval/graphs/graph-dri.json` only.

## Q1: Which crate defines the Plugin trait, and what file and line is it at?

Not in the graph. The graph contains no `Plugin` trait node, and its only crate nodes are `openplugin-dri`, `goodlookindri`, and `goodlookindri-shell`. The trait is therefore not attributable from this graph.

## Q2: Which macro exports a CLAP plugin, and which crate defines it?

Not in the graph. The graph contains no macro nodes at all and no CLAP-related node, so neither the macro nor its defining crate can be identified from this graph.

## Q3: What is the only direct crate dependency of openplugin-host?

Not in the graph. The graph has no `openplugin-host` crate node; its only `depends_on` edges are `openplugin-dri -> goodlookindri`, `openplugin-dri -> goodlookindri-shell`, and `goodlookindri-shell -> goodlookindri`.
