//! The opt-in checks, each on a correct plugin and on one that breaks its rule.

openplugin_testing::install_allocator!();

mod audio_calls;
mod ceiling;
mod counters;
mod determinism;
mod latency_bound;
mod latency_follows;
mod measure;
mod param_moves;
mod param_rewrite;
mod param_table;
mod param_text;
mod presets;
