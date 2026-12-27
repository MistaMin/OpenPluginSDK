//! The SDK's own example plugins through the conformance kit.
//!
//! One program links at most one example that exports a format: every example exports the same C
//! symbols, and the linker would keep one plugin's for all. The others: `examples_editor.rs`,
//! `examples_design_editor.rs`.

#![allow(dead_code, unused_imports)]

use openplugin_testing::{conformance, Options};

openplugin_testing::install_allocator!();

// The example binaries have no library target, so their source is included.
#[path = "../../../examples/gain/src/lib.rs"]
mod gain;
#[path = "../../../examples/console_eq/src/main.rs"]
mod console_eq;

fn options() -> Options {
    if cfg!(debug_assertions) { Options::quick() } else { Options::default() }
}

#[test]
fn example_gain_conforms() {
    let report = conformance(gain::GainPlugin::default, options());
    println!("{report}");
    report.assert_pass();
}

/// `openplugin_dsp::Biquad` used to keep a NaN in its state for good, which this kit found;
/// the filter now drops non-finite input, so the EQ passes everything.
#[test]
fn example_console_eq_conforms() {
    let report = conformance(console_eq::ConsoleEqPlugin::default, options());
    println!("{report}");
    report.assert_pass();
}
