//! `examples/design_editor` through the conformance kit, in a program of its own (see `examples.rs`).

use openplugin_testing::{conformance, Options};

openplugin_testing::install_allocator!();

#[test]
fn example_design_editor_conforms() {
    let options = if cfg!(debug_assertions) { Options::quick() } else { Options::default() };
    let report = conformance(example_design_editor::DesignDemo::default, options);
    println!("{report}");
    report.assert_pass();
}
