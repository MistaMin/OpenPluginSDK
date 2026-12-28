openplugin_testing::install_allocator!();

use example_binaural::BinauralPlugin;

#[test]
fn conformance_quick() {
    openplugin_testing::conformance(BinauralPlugin::default, openplugin_testing::Options::quick()).assert_pass();
}
