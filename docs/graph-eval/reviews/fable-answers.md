# Part A answers (Fable, high effort)

All three answers come from the six graph JSON files only. No `.rs`, doc or other repo file was opened for this part.

## Q1. Which crate defines the `Plugin` trait, and where?

**Answer:** `openplugin-core`, at `crates/openplugin-core/src/plugin.rs` line 104.

Used:
- node `openplugin-core::plugin::Plugin` (kind `trait`, file `crates/openplugin-core/src/plugin.rs`, line 104) in `graph-core.json`
- edge `openplugin-core::plugin` -defines-> `openplugin-core::plugin::Plugin` in `graph-core.json`
- edge `openplugin-core` -reexports-> `openplugin-core::plugin::Plugin` in `graph-core.json`
- the same file and line appear on node `openplugin-core::plugin::Plugin` in `graph-targets-host.json` and on node `openplugin_core::Plugin` in `graph-examples.json`

from graph only

## Q2. Which macro exports a CLAP plugin, and which crate defines it?

**Answer:** `export_clap`, defined in `openplugin-targets` (`crates/openplugin-targets/src/clap.rs` line 3430).

Used:
- node `openplugin-targets::clap::export_clap` (kind `macro`) in `graph-targets-host.json`
- edge `openplugin-targets::lib::clap` -defines-> `openplugin-targets::clap::export_clap` in `graph-targets-host.json`
- edges `openplugin-targets::clap::export_clap` -uses-> `openplugin-targets::clap_abi::clap_plugin_entry`, `...::clap_abi::CLAP_VERSION`, `...::clap::set_creator`, `...::clap::entry_deinit`, `...::clap::entry_get_factory`

Note: the same graph has a second macro node `openplugin-targets::clap::__export_clap_editor` (line 3382). Its name marks it as an internal helper, so `export_clap` is the answer.

from graph only

## Q3. What is the only direct crate dependency of `openplugin-host`?

**Answer:** `openplugin-core`.

Used:
- edge `openplugin-host::crate::openplugin-host` -depends_on-> `openplugin-core::crate::openplugin-core` in `graph-targets-host.json`. This is the only `depends_on` edge that starts at the `openplugin-host` crate node in any of the six graphs.

from graph only
