# testing-port graph QA

Source: `/Volumes/Developer 2/Dependencies/OpenPluginSDK-targets/graph-eval/graphs/graph-testing-port.json`

## Q1: Which crate defines the Plugin trait, and what file and line is it at?

Not in the graph. The graph contains no node of kind `trait`, and no `Plugin` trait node. The only node whose final name is `Plugin` is `openplugin-port::manifest::Plugin` (kind `struct`, `crates/openplugin-port/src/manifest.rs`, line 62), which is a manifest struct, not the Plugin trait.

## Q2: Which macro exports a CLAP plugin, and which crate defines it?

Not in the graph. The graph contains exactly one `macro` node, `openplugin-testing::alloc::install_allocator` (`crates/openplugin-testing/src/alloc.rs`, line 150), and no `export_clap` or other CLAP export macro node.

## Q3: What is the only direct crate dependency of openplugin-host?

Not in the graph. `openplugin-host` is not a node in the graph; the only related node is the re-export alias module `openplugin::root::host` (`crates/openplugin/src/lib.rs`, line 27). The graph's only `depends_on` edges are `openplugin` -> `openplugin-testing` and `openplugin-testing` -> `openplugin`.
