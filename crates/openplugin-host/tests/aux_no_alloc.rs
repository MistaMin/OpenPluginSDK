//! The shell engine with a bus list (`process_block_aux`): no allocation in a block, the
//! full 64 channels of further outputs, and a caller's buffer shared between a further
//! input and a further output.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use openplugin_core::{AuxIo, BusInfo, BusList, Category, ParamInfo, Plugin, PluginInfo, SpeakerLayout, Unit};
use openplugin_host::shell::{OpAux, OpProcess};
use openplugin_host::HostSession;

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

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("level", "Level", 0.0, 1.0, 1.0, Unit::None)];
static INFO: PluginInfo = PluginInfo::new("com.opengrid.test.aux-no-alloc", "Aux", "OpenGrid", "0.0.1", Category::Utility, &PARAMS);
const MONO: BusInfo = BusInfo::aux("m", SpeakerLayout::Mono);
const STEREO: BusInfo = BusInfo::aux("s", SpeakerLayout::Stereo);
/// 32 stereo outputs: exactly the 64 channels a side may have.
static FULL: BusList = BusList::new(&[], &[STEREO; 32]);
static CROSSED: BusList = BusList::new(&[MONO, MONO], &[MONO, MONO]);

/// Further output `k` is the first sample of further input `k` plus `k + 1`.
struct Probe(&'static BusList);

impl Plugin for Probe {
    fn info(&self) -> &'static PluginInfo {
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
    fn bus_list(&self) -> Option<&'static BusList> {
        Some(self.0)
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
    fn process_aux(&mut self, _: &mut [&mut [f32]], aux: &mut AuxIo<'_, '_>, frames: usize) {
        for bus in 0..self.0.outputs().len() {
            let value = aux.input(bus).first().map_or(0.0, |channel| channel[0]) + bus as f32 + 1.0;
            for channel in aux.output(bus).iter_mut() {
                channel[..frames].fill(value);
            }
        }
    }
}

/// One block of 16 frames; returns what the engine answered and the allocations it made.
fn block(session: &HostSession, main: &[*mut f32], aux_in: &[*const f32], aux_out: &[*mut f32]) -> (bool, usize) {
    let mut args: OpProcess = unsafe { std::mem::zeroed() };
    args.struct_size = std::mem::size_of::<OpProcess>() as u32;
    args.frames = 16;
    args.output_channels = main.len() as u32;
    args.outputs = main.as_ptr();
    let aux = OpAux {
        struct_size: std::mem::size_of::<OpAux>() as u32,
        input_channels: aux_in.len() as u32,
        inputs: aux_in.as_ptr(),
        output_channels: aux_out.len() as u32,
        outputs: aux_out.as_ptr(),
    };
    COUNT.with(|count| count.set((true, 0)));
    let ok = unsafe { session.process_block_aux(&args, Some(&aux)) };
    (ok, COUNT.with(|count| count.replace((false, 0)).1))
}

#[test]
fn sixty_four_further_channels_play_without_an_allocation() {
    let session = HostSession::new(Box::new(Probe(&FULL)), 48_000.0, 16, 2).unwrap();
    let mut audio = vec![vec![0.5_f32; 16]; 66];
    let raw: Vec<*mut f32> = audio.iter_mut().map(|channel| channel.as_mut_ptr()).collect();
    assert_eq!(block(&session, &raw[..2], &[], &raw[2..]), (true, 0));
    assert_eq!((audio[2][0], audio[65][15]), (1.0, 32.0));
    // Counts that are not the list's are refused, and nothing is written.
    assert!(!block(&session, &raw[..2], &[], &raw[2..65]).0);
}

#[test]
fn an_input_buffer_shared_with_a_further_output_is_read_first() {
    let session = HostSession::new(Box::new(Probe(&CROSSED)), 48_000.0, 16, 2).unwrap();
    let mut main = vec![vec![0.5_f32; 16]; 2];
    let (mut key0, mut key1) = (vec![10.0_f32; 16], vec![20.0_f32; 16]);
    let raw = [main[0].as_mut_ptr(), main[1].as_mut_ptr()];
    // Output 0 is input 1's buffer and output 1 is input 0's.
    let inputs = [key0.as_ptr(), key1.as_ptr()];
    let outputs = [key1.as_mut_ptr(), key0.as_mut_ptr()];
    assert_eq!(block(&session, &raw, &inputs, &outputs), (true, 0));
    assert!(key1.iter().all(|s| *s == 11.0) && key0.iter().all(|s| *s == 22.0));
}
