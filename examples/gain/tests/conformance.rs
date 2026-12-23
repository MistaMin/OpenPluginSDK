openplugin_testing::install_allocator!();

use example_gain::GainPlugin;

#[test]
fn conformance_quick() {
    openplugin_testing::conformance(GainPlugin::default, openplugin_testing::Options::quick()).assert_pass();
}
