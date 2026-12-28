//! Rapid `clap.preset-load` choices while `process` runs: the audio thread never allocates
//! or frees (global allocator armed per thread), and never sees half of two presets.
//! One `#[test]` in this binary so no other test's allocations interfere.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use common::clap_host::{mark_main_thread, ChangeHost};
use openplugin_core::{Category, ParamInfo, Plugin, PluginInfo, Unit};
use openplugin_targets::clap_abi::*;
use openplugin_targets::ClapAdapter;

mod common;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
}
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static FREES: AtomicUsize = AtomicUsize::new(0);

struct Counting;
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if ARMED.try_with(|a| a.get()).unwrap_or(false) {
            ALLOCS.fetch_add(1, Ordering::SeqCst);
        }
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if ARMED.try_with(|a| a.get()).unwrap_or(false) {
            FREES.fetch_add(1, Ordering::SeqCst);
        }
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        if ARMED.try_with(|a| a.get()).unwrap_or(false) {
            ALLOCS.fetch_add(1, Ordering::SeqCst);
        }
        unsafe { System.realloc(p, l, n) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

static PARAMS: [ParamInfo; 2] = [ParamInfo::new("a", "A", 0.0, 1.0, 0.5, Unit::None), ParamInfo::new("b", "B", 0.0, 1.0, 0.5, Unit::None)];
static INFO: PluginInfo = PluginInfo::new("test.clap.preset.noalloc", "NoAlloc", "Tests", "1", Category::Utility, &PARAMS);

const ROWS: [[f32; 2]; 2] = [[0.15, 0.85], [0.9, 0.2]];

struct P {
    v: [f32; 2],
    mixed: Arc<AtomicBool>,
}

impl Default for P {
    fn default() -> Self {
        Self { v: [0.5, 0.5], mixed: Arc::new(AtomicBool::new(false)) }
    }
}

impl Plugin for P {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id == "a" {
            self.v[0] = value;
        } else if id == "b" {
            self.v[1] = value;
        } else {
            return false;
        }
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        if id == "a" {
            Some(self.v[0])
        } else if id == "b" {
            Some(self.v[1])
        } else {
            None
        }
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        let ok = self.v == ROWS[0] || self.v == ROWS[1] || self.v == [0.5, 0.5];
        if !ok {
            self.mixed.store(true, Ordering::Release);
        }
        let g = self.v[0] * 0.7 + self.v[1] * 0.3;
        for ch in io.iter_mut() {
            for s in &mut ch[..frames] {
                *s *= g;
            }
        }
    }
    fn save_state(&mut self) -> Option<Vec<u8>> {
        Some(Vec::new())
    }
    fn load_state(&mut self, _: &[u8]) -> bool {
        true
    }
    fn preset_count(&self) -> usize {
        2
    }
    fn preset_name(&self, i: usize) -> &'static str {
        ["First", "Second"].get(i).copied().unwrap_or("")
    }
    fn preset_values(&self, i: usize) -> Option<&'static [f32]> {
        ROWS.get(i).map(|r| &r[..])
    }
}

#[test]
fn rapid_from_location_allocates_nothing_on_audio_thread() {
    mark_main_thread();
    let host = ChangeHost::new(true);
    let ch = host.clap_host();
    let mixed = Arc::new(AtomicBool::new(false));
    let inst = P { v: [0.5, 0.5], mixed: mixed.clone() };
    let mut adapter = unsafe { ClapAdapter::with_host(inst, &ch) };
    let p = adapter.as_plugin();
    assert!(adapter.activate(48_000.0, 1, 64));
    let pl = unsafe { &*((*p).get_extension.unwrap()(p, EXT_PRESET_LOAD.as_ptr() as *const _) as *const clap_plugin_preset_load) };
    let from = pl.from_location.unwrap();

    let p_addr = p as usize;
    let done = Arc::new(AtomicBool::new(false));
    let ready = Arc::new(AtomicBool::new(false));
    let blocks = Arc::new(AtomicUsize::new(0));
    let handle = {
        let done = done.clone();
        let ready = ready.clone();
        let blocks = blocks.clone();
        std::thread::spawn(move || {
            let plugin = p_addr as *const clap_plugin;
            let mut in_l = vec![0.5f32; 64];
            let mut in_r = vec![0.5f32; 64];
            let mut out_l = vec![0.0f32; 64];
            let mut out_r = vec![0.0f32; 64];
            let mut ip = [in_l.as_mut_ptr(), in_r.as_mut_ptr()];
            let mut op = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
            let input = clap_audio_buffer { data32: ip.as_mut_ptr(), data64: std::ptr::null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
            let mut output = clap_audio_buffer { data32: op.as_mut_ptr(), data64: std::ptr::null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
            let block = clap_process {
                steady_time: 0,
                frames_count: 64,
                transport: std::ptr::null(),
                audio_inputs: &input,
                audio_outputs: &mut output,
                audio_inputs_count: 1,
                audio_outputs_count: 1,
                in_events: std::ptr::null(),
                out_events: std::ptr::null(),
            };
            // Warm up once before arming, then arm on this audio thread only.
            assert_eq!(unsafe { (*plugin).process.unwrap()(plugin, &block) }, PROCESS_CONTINUE);
            // Self-check the counter sees an allocation from this thread.
            ARMED.with(|a| a.set(true));
            let probe = Vec::<u8>::with_capacity(256);
            drop(probe);
            ARMED.with(|a| a.set(false));
            assert!(ALLOCS.load(Ordering::SeqCst) >= 1 && FREES.load(Ordering::SeqCst) >= 1, "allocator hook blind");
            ALLOCS.store(0, Ordering::SeqCst);
            FREES.store(0, Ordering::SeqCst);
            ARMED.with(|a| a.set(true));
            ready.store(true, Ordering::Release);
            while !done.load(Ordering::Acquire) {
                assert_eq!(unsafe { (*plugin).process.unwrap()(plugin, &block) }, PROCESS_CONTINUE);
                blocks.fetch_add(1, Ordering::Relaxed);
            }
            ARMED.with(|a| a.set(false));
        })
    };

    while !ready.load(Ordering::Acquire) {
        std::thread::yield_now();
    }
    for i in 0..5000 {
        let key = if i % 2 == 0 { c"0".as_ptr() } else { c"1".as_ptr() };
        assert!(unsafe { from(p, PRESET_DISCOVERY_LOCATION_PLUGIN, std::ptr::null(), key) });
    }
    done.store(true, Ordering::Release);
    handle.join().unwrap();

    assert!(blocks.load(Ordering::Relaxed) > 50);
    assert_eq!(ALLOCS.load(Ordering::SeqCst), 0, "audio thread allocated during preset load");
    assert_eq!(FREES.load(Ordering::SeqCst), 0, "audio thread freed during preset load");
    assert!(!mixed.load(Ordering::Acquire), "audio saw a torn preset");
    unsafe { (*p).deactivate.unwrap()(p) };
}
