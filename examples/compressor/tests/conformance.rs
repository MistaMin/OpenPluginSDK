openplugin_testing::install_allocator!();

use example_compressor::Compressor;

#[test]
fn conformance_quick() {
    openplugin_testing::conformance(Compressor::default, openplugin_testing::Options::quick()).assert_pass();
}
