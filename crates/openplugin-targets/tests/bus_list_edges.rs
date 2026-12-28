//! Edges of a bus list in CLAP and LV2 (road map 1.2): no allocation in a block, a host
//! buffer shared between a further input and a further output, and a layout without a main
//! output, where the host's first output port is the first further output (CLAP only).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use openplugin_core::{AuxIo, BusInfo, BusList, Category, IoConfig, ParamInfo, Plugin, PluginInfo, SpeakerLayout, Unit};
use openplugin_targets::clap_abi::*;
use openplugin_targets::{lv2, ClapAdapter};

thread_local!(static COUNT: Cell<(bool, usize)> = const { Cell::new((false, 0)) });

struct Counting;

fn hit() {
    let _ = COUNT.try_with(|count| {
        let (on, n) = count.get();
        if on {
            count.set((on, n + 1));
        }
    });
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        hit();
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        hit();
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// Allocations and frees of this thread inside `block`.
fn counted(block: impl FnOnce()) -> usize {
    COUNT.with(|count| count.set((true, 0)));
    block();
    COUNT.with(|count| count.replace((false, 0)).1)
}

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("level", "Level", 0.0, 1.0, 1.0, Unit::None)];
const MONO: BusInfo = BusInfo::aux("m", SpeakerLayout::Mono);

/// Further output `k` is the first sample of further input `k` plus `k + 1`; the main bus
/// passes through.
macro_rules! plugin {
    ($name:ident, $layout:expr, $list:expr) => {
        struct $name;
        impl Plugin for $name {
            fn info(&self) -> &'static PluginInfo {
                static INFO: PluginInfo =
                    PluginInfo::new(concat!("com.opengrid.test.", stringify!($name)), stringify!($name), "Test", "1.0.0", Category::Utility, &PARAMS);
                &INFO
            }
            fn prepare(&mut self, _: f32, _: usize, _: usize) {}
            fn reset(&mut self) {}
            fn set_param(&mut self, id: &str, _: f32) -> bool {
                id == "level"
            }
            fn param(&self, id: &str) -> Option<f32> {
                (id == "level").then_some(1.0)
            }
            fn supported_layouts(&self) -> &'static [IoConfig] {
                static LAYOUTS: &[IoConfig] = &[$layout];
                LAYOUTS
            }
            fn bus_list(&self) -> Option<&'static BusList> {
                static LIST: BusList = $list;
                Some(&LIST)
            }
            fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
            fn process_aux(&mut self, _: &mut [&mut [f32]], aux: &mut AuxIo<'_, '_>, frames: usize) {
                for bus in 0..2 {
                    let value = aux.input(bus).first().map_or(0.0, |channel| channel[0]) + bus as f32 + 1.0;
                    for channel in aux.output(bus).iter_mut() {
                        channel[..frames].fill(value);
                    }
                }
            }
        }
    };
}

plugin!(Crossed, IoConfig::STEREO, BusList::new(&[MONO, MONO], &[MONO, MONO]));
plugin!(NoMainOut, IoConfig { input: SpeakerLayout::Stereo, output: SpeakerLayout::Absent, sidechain: None }, BusList::new(&[], &[MONO, MONO]));

fn port(channels: &mut [*mut f32]) -> clap_audio_buffer {
    clap_audio_buffer { data32: channels.as_mut_ptr(), data64: std::ptr::null_mut(), channel_count: channels.len() as u32, latency: 0, constant_mask: !0 }
}

fn clap_run(plugin: *const clap_plugin, inputs: &[clap_audio_buffer], outputs: &mut [clap_audio_buffer], frames: u32) -> i32 {
    let block = clap_process {
        steady_time: 0,
        frames_count: frames,
        transport: std::ptr::null(),
        audio_inputs: inputs.as_ptr(),
        audio_outputs: outputs.as_mut_ptr(),
        audio_inputs_count: inputs.len() as u32,
        audio_outputs_count: outputs.len() as u32,
        in_events: std::ptr::null(),
        out_events: std::ptr::null(),
    };
    unsafe { (*plugin).process.unwrap()(plugin, &block) }
}

#[test]
fn clap_block_with_shared_aux_buffers_does_not_allocate() {
    let mut adapter = ClapAdapter::new(Crossed);
    let plugin = adapter.as_plugin();
    assert!(adapter.activate(48_000.0, 1, 16));
    // 50 frames over a block size of 16: several pieces. Output 0 is input 1's buffer and
    // output 1 is input 0's.
    let mut main = vec![vec![0.5_f32; 50]; 2];
    let (mut key0, mut key1) = (vec![10.0_f32; 50], vec![20.0_f32; 50]);
    let mut main_in = [main[0].as_mut_ptr(), main[1].as_mut_ptr()];
    let mut main_out = main_in;
    let (mut in0, mut in1, mut out0, mut out1) = ([key0.as_mut_ptr()], [key1.as_mut_ptr()], [key1.as_mut_ptr()], [key0.as_mut_ptr()]);
    let inputs = [port(&mut main_in), port(&mut in0), port(&mut in1)];
    let mut outputs = [port(&mut main_out), port(&mut out0), port(&mut out1)];
    let allocations = counted(|| assert_eq!(clap_run(plugin, &inputs, &mut outputs, 50), PROCESS_CONTINUE));
    assert_eq!(allocations, 0);
    assert!(key1.iter().all(|s| *s == 11.0) && key0.iter().all(|s| *s == 22.0), "each input was read before an output overwrote it");
    assert!(main[0].iter().all(|s| *s == 0.5));
}

#[test]
fn clap_without_a_main_output_the_first_port_is_the_first_further_output() {
    let mut adapter = ClapAdapter::new(NoMainOut);
    let plugin = adapter.as_plugin();
    assert!(adapter.activate(48_000.0, 1, 16));
    let ports = unsafe { &*((*plugin).get_extension.unwrap()(plugin, EXT_AUDIO_PORTS.as_ptr().cast()) as *const clap_plugin_audio_ports) };
    assert_eq!(unsafe { ports.count.unwrap()(plugin, false) }, 2);
    let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
    assert!(unsafe { ports.get.unwrap()(plugin, 0, false, &mut info) });
    assert_eq!((info.id, info.flags & AUDIO_PORT_IS_MAIN), (1, 0));

    let mut audio = vec![vec![0.5_f32; 16]; 4];
    let raw: Vec<*mut f32> = audio.iter_mut().map(|channel| channel.as_mut_ptr()).collect();
    let mut main_in = [raw[0], raw[1]];
    let (mut out0, mut out1) = ([raw[2]], [raw[3]]);
    let inputs = [port(&mut main_in)];
    let mut outputs = [port(&mut out0), port(&mut out1)];
    assert_eq!(clap_run(plugin, &inputs, &mut outputs, 16), PROCESS_CONTINUE);
    assert_eq!((audio[2][0], audio[3][15]), (1.0, 2.0));
    assert_eq!(outputs[0].constant_mask, 0);
}

/// LV2 always has its main outputs (ports 2 and 3, or 0 and 1 for an instrument), so the
/// case without a main output does not exist there.
#[test]
fn lv2_run_with_shared_aux_buffers_does_not_allocate() {
    const FRAMES: usize = 9000; // more than the entry's piece size
    lv2::set_creator(|| Box::new(Crossed) as Box<dyn Plugin>);
    let descriptor = unsafe { &*lv2::descriptor(0) };
    let map = lv2::PortMap::of(&Crossed);
    let instance = (descriptor.instantiate)(descriptor, 48_000.0, std::ptr::null(), std::ptr::null());
    assert!(!instance.is_null());
    let mut main = vec![vec![0.5_f32; FRAMES]; 2];
    let (mut key0, mut key1) = (vec![10.0_f32; FRAMES], vec![20.0_f32; FRAMES]);
    let (side, aux) = (map.sidechain_first(), map.aux_out_first());
    let connections = [
        (0, main[0].as_mut_ptr()),
        (1, main[1].as_mut_ptr()),
        (2, main[0].as_mut_ptr()),
        (3, main[1].as_mut_ptr()),
        (side, key0.as_mut_ptr()),
        (side + 1, key1.as_mut_ptr()),
        (aux, key1.as_mut_ptr()),
        (aux + 1, key0.as_mut_ptr()),
    ];
    for (index, buffer) in connections {
        (descriptor.connect_port)(instance, index, buffer.cast());
    }
    (descriptor.activate)(instance);
    assert_eq!(counted(|| (descriptor.run)(instance, FRAMES as u32)), 0);
    assert!(key1.iter().all(|s| *s == 11.0) && key0.iter().all(|s| *s == 22.0));
    (descriptor.cleanup)(instance);
}
