//! The CLAP entry reads a NaN or infinite sample from the host as 0, on the
//! main input and on the sidechain, as the VST3, Audio Unit and AAX shells do.

mod common;

use common::plugins::Duck;
use openplugin_targets::clap_abi::*;
use openplugin_targets::ClapAdapter;

#[test]
fn non_finite_input_reads_as_silence() {
    let mut adapter = ClapAdapter::new(Duck::default());
    let plugin = adapter.as_plugin();
    assert!(adapter.activate(48_000.0, 1, 8));
    let main = [0.25, f32::NAN, f32::INFINITY, 0.5, f32::MAX, 1.0e-30, 0.125, 0.0f32];
    let side = [0.0, 0.5, 0.0, f32::NEG_INFINITY, 0.0, 0.0, f32::NAN, 0.0f32];
    let mut out = [[9.0f32; 8]; 2];
    let mut main_ptrs = [main.as_ptr().cast_mut(); 2];
    let mut side_ptrs = [side.as_ptr().cast_mut(); 2];
    let mut out_ptrs = out.each_mut().map(|c| c.as_mut_ptr());
    let buffer = |channels: &mut [*mut f32; 2]| clap_audio_buffer {
        data32: channels.as_mut_ptr(),
        data64: std::ptr::null_mut(),
        channel_count: 2,
        latency: 0,
        constant_mask: 0,
    };
    let inputs = [buffer(&mut main_ptrs), buffer(&mut side_ptrs)];
    let mut output = buffer(&mut out_ptrs);
    let block = clap_process {
        steady_time: 0,
        frames_count: 8,
        transport: std::ptr::null(),
        audio_inputs: inputs.as_ptr(),
        audio_outputs: &mut output,
        audio_inputs_count: 2,
        audio_outputs_count: 1,
        in_events: std::ptr::null(),
        out_events: std::ptr::null(),
    };
    assert_eq!(unsafe { (*plugin).process.unwrap()(plugin, &block) }, PROCESS_CONTINUE);
    // The bits, so the largest and the smallest sample must come through unchanged.
    let expected = [0.25, 0.5, 0.0, 0.5, f32::MAX, 1.0e-30, 0.125, 0.0f32].map(f32::to_bits);
    assert_eq!(out.map(|c| c.map(f32::to_bits)), [expected; 2], "{out:?}");
}
