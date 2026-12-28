//! Unpinned default identifiers of this new example, computed from the
//! derivation in docs/VERSIONING.md (same golden check as the other examples).

include!("../../identity_defaults.rs");

#[test]
fn the_example_has_the_expected_default_identifiers() {
    check_defaults::<example_sampler::SamplerPlugin>(&Golden {
        id: "com.opengrid.example.sampler",
        processor: "7B2108AF895854B7A90A621548DC2452",
        controller: "E0360F08B168ADAAA64C5ADA2E567EA8",
        aax: [0xA4EE_FFBE, 0x73E1_E5E6, 0xAF28_217B, 0x282F_36E0],
        identity: 0,
        params: &["gain", "attack", "release"],
    });
}
