//! Benchmark runner for `examples/design_editor`, in a program of its own (see `tests/examples.rs`).
//!
//! ```text
//! cargo run --release -p openplugin-testing --example bench_design_editor -- --out before.json
//! ```
//!
//! The flags are those of [`openplugin_testing::bench::cli`].

fn main() -> std::process::ExitCode {
    openplugin_testing::bench::cli(example_design_editor::DesignDemo::default, std::env::args().skip(1))
}
