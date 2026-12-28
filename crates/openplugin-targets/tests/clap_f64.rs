//! 64-bit audio through the CLAP entry: a plugin with `supports_f64` gets the host's `data64`
//! samples untouched, on the main bus and the sidechain, and its ports carry the 64-bit flag;
//! a plugin that did not opt in has no such flag and refuses a `data64` block.

mod common;

use common::plugins::Duck;
use openplugin_core::{Category, IoConfig, Plugin, PluginInfo, SpeakerLayout};
use openplugin_targets::clap_abi::*;
use openplugin_targets::ClapAdapter;

/// Not exact in `f32`: it rounds to 1.0 there.
const X: f64 = 1.0 + 1.0 / (1u64 << 40) as f64;
const FRAMES: usize = 20;

static INFO: PluginInfo = PluginInfo::new("com.opengrid.test.clap-f64", "Wide", "Test", "1.0.0", Category::Utility, &[]);
static LAYOUTS: [IoConfig; 1] = [IoConfig { input: SpeakerLayout::Stereo, output: SpeakerLayout::Stereo, sidechain: Some(SpeakerLayout::Mono) }];

/// Left out = left in; right out = the sidechain. The `f32` path halves, so it shows.
#[derive(Default)]
struct Wide;

impl Plugin for Wide {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        for channel in io {
            channel[..frames].iter_mut().for_each(|s| *s *= 0.5);
        }
    }
    fn supports_f64(&self) -> bool {
        true
    }
    fn process_f64(&mut self, _: &mut [&mut [f64]], _: usize) {}
    fn process_buses_f64(&mut self, io: &mut [&mut [f64]], sidechain: Option<&[&[f64]]>, frames: usize) {
        if let Some(side) = sidechain {
            io[1][..frames].copy_from_slice(&side[0][..frames]);
        }
    }
    fn supported_layouts(&self) -> &'static [IoConfig] {
        &LAYOUTS
    }
}

/// The flags of every audio port of `plugin`.
unsafe fn port_flags(plugin: *const clap_plugin) -> Vec<u32> {
    unsafe {
        let ports = (*plugin).get_extension.unwrap()(plugin, EXT_AUDIO_PORTS.as_ptr().cast()) as *const clap_plugin_audio_ports;
        assert!(!ports.is_null());
        let mut flags = Vec::new();
        for is_input in [true, false] {
            for index in 0..(*ports).count.unwrap()(plugin, is_input) {
                let mut info: clap_audio_port_info = std::mem::zeroed();
                assert!((*ports).get.unwrap()(plugin, index, is_input, &mut info));
                flags.push(info.flags);
            }
        }
        flags
    }
}

fn wide64(channels: &mut [*mut f64]) -> clap_audio_buffer {
    clap_audio_buffer { data32: std::ptr::null_mut(), data64: channels.as_mut_ptr(), channel_count: channels.len() as u32, latency: 0, constant_mask: 0 }
}

fn block(inputs: &[clap_audio_buffer], output: &mut clap_audio_buffer) -> clap_process {
    clap_process {
        steady_time: 0,
        frames_count: FRAMES as u32,
        transport: std::ptr::null(),
        audio_inputs: inputs.as_ptr(),
        audio_outputs: output,
        audio_inputs_count: inputs.len() as u32,
        audio_outputs_count: 1,
        in_events: std::ptr::null(),
        out_events: std::ptr::null(),
    }
}

#[test]
fn data64_reaches_an_opted_in_plugin_unchanged() {
    let mut adapter = ClapAdapter::new(Wide);
    let plugin = adapter.as_plugin();
    let wide = AUDIO_PORT_SUPPORTS_64BITS | AUDIO_PORT_REQUIRES_COMMON_SAMPLE_SIZE;
    let flags = unsafe { port_flags(plugin) };
    assert_eq!(flags.len(), 3, "main in, sidechain, main out");
    assert!(flags.iter().all(|f| f & wide == wide), "{flags:?}");
    // A block size of 8: the 20 frames are cut in three, so every span has its own offset.
    assert!(adapter.activate(48_000.0, 1, 8));

    let mut left: [f64; FRAMES] = std::array::from_fn(|i| X + i as f64);
    left[5] = f64::INFINITY;
    let mut right = [0.0f64; FRAMES];
    let mut side: [f64; FRAMES] = std::array::from_fn(|i| X * 3.0 + i as f64);
    let mut out = [[9.0f64; FRAMES]; 2];
    let mut main_ptrs = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut side_ptrs = [side.as_mut_ptr()];
    let mut out_ptrs = out.each_mut().map(|c| c.as_mut_ptr());
    let inputs = [wide64(&mut main_ptrs), wide64(&mut side_ptrs)];
    let mut output = wide64(&mut out_ptrs);
    assert_eq!(unsafe { (*plugin).process.unwrap()(plugin, &block(&inputs, &mut output)) }, PROCESS_CONTINUE);
    for i in 0..FRAMES {
        let want = if i == 5 { 0.0 } else { left[i] };
        assert_eq!(out[0][i].to_bits(), want.to_bits(), "main, sample {i}");
        assert_eq!(out[1][i].to_bits(), side[i].to_bits(), "sidechain, sample {i}");
    }
    assert_ne!((X as f32) as f64, X);

    // A host that mixes the widths: a `data32` sidechain is widened, not read as doubles.
    let mut side32 = [0.375f32; FRAMES];
    let mut side32_ptrs = [side32.as_mut_ptr()];
    let narrow_side = clap_audio_buffer { data32: side32_ptrs.as_mut_ptr(), data64: std::ptr::null_mut(), channel_count: 1, latency: 0, constant_mask: 0 };
    let inputs = [wide64(&mut main_ptrs), narrow_side];
    assert_eq!(unsafe { (*plugin).process.unwrap()(plugin, &block(&inputs, &mut output)) }, PROCESS_CONTINUE);
    assert_eq!(out[1], [0.375f64; FRAMES]);

    // The same plugin in a 32-bit host still runs `process`.
    let mut in32 = [[0.5f32; FRAMES]; 2];
    let mut out32 = [[9.0f32; FRAMES]; 2];
    let mut in32_ptrs = in32.each_mut().map(|c| c.as_mut_ptr());
    let mut out32_ptrs = out32.each_mut().map(|c| c.as_mut_ptr());
    let narrow =
        |channels: &mut [*mut f32; 2]| clap_audio_buffer { data32: channels.as_mut_ptr(), data64: std::ptr::null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
    let inputs = [narrow(&mut in32_ptrs)];
    let mut output32 = narrow(&mut out32_ptrs);
    assert_eq!(unsafe { (*plugin).process.unwrap()(plugin, &block(&inputs, &mut output32)) }, PROCESS_CONTINUE);
    assert_eq!(out32, [[0.25f32; FRAMES]; 2]);

    // A 32-bit block with a sidechain in `data64` only: refused, nothing written.
    let inputs = [narrow(&mut in32_ptrs), wide64(&mut side_ptrs)];
    out32 = [[9.0f32; FRAMES]; 2];
    assert_eq!(unsafe { (*plugin).process.unwrap()(plugin, &block(&inputs, &mut output32)) }, PROCESS_ERROR);
    assert_eq!(out32, [[9.0f32; FRAMES]; 2]);
    let inputs = [narrow(&mut in32_ptrs)];

    // Neither pointer: refused, nothing read.
    let mut neither = clap_audio_buffer { data32: std::ptr::null_mut(), data64: std::ptr::null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
    assert_eq!(unsafe { (*plugin).process.unwrap()(plugin, &block(&inputs, &mut neither)) }, PROCESS_ERROR);
}

#[test]
fn a_plugin_that_did_not_opt_in_stays_f32() {
    let mut adapter = ClapAdapter::new(Duck::default());
    let plugin = adapter.as_plugin();
    let flags = unsafe { port_flags(plugin) };
    assert!(!flags.is_empty());
    assert!(flags.iter().all(|f| f & (AUDIO_PORT_SUPPORTS_64BITS | AUDIO_PORT_REQUIRES_COMMON_SAMPLE_SIZE) == 0), "{flags:?}");
    assert!(adapter.activate(48_000.0, 1, 32));
    let mut main = [[X; FRAMES]; 2];
    let mut out = [[9.0f64; FRAMES]; 2];
    let mut main_ptrs = main.each_mut().map(|c| c.as_mut_ptr());
    let mut out_ptrs = out.each_mut().map(|c| c.as_mut_ptr());
    let inputs = [wide64(&mut main_ptrs)];
    let mut output = wide64(&mut out_ptrs);
    assert_eq!(unsafe { (*plugin).process.unwrap()(plugin, &block(&inputs, &mut output)) }, PROCESS_ERROR);
    assert_eq!(out, [[9.0f64; FRAMES]; 2], "a refused block writes nothing");
}
