//! What a CLAP host hands over between `activate` and the first block counts at once.
//!
//! REAPER activates a plugin first, loads the session into it afterwards, and reads the latency at
//! the start of a render. With the audio device closed no block comes in between: a shell that keeps
//! the values until the next block answers with the latency of the defaults, and the whole file is
//! late by the difference.

mod common;

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::clap_host::{mark_main_thread, ChangeHost, Events};
use openplugin_core::{encode_params, encode_session, Category, ParamFlags, ParamInfo, Plugin, PluginInfo, Unit};
use openplugin_targets::clap_abi::*;
use openplugin_targets::ClapAdapter;

static PARAMS: [ParamInfo; 2] = [
    ParamInfo::new("lookahead", "Lookahead", 0.0, 256.0, 0.0, Unit::None).with_steps(257),
    ParamInfo::new("bypass", "Bypass", 0.0, 1.0, 0.0, Unit::Toggle).with_flags(ParamFlags::BYPASS),
];
static INFO: PluginInfo = PluginInfo::new("com.opengrid.test.start", "Start", "Test", "0.1.0", Category::Delay, &PARAMS);

/// Where the plugin takes its latency from.
#[derive(Clone, Copy, PartialEq)]
enum Settles {
    /// The parameter, at once.
    SetParam,
    /// The parameter as `prepare` finds it.
    Prepare,
    /// Its chunk, in a `load_state` that finds it prepared.
    LoadState,
}

#[derive(Default)]
struct Log {
    /// The parameter's value in each `prepare`.
    prepares: Mutex<Vec<usize>>,
    /// Calls into the plugin now, and whether two were ever there at once.
    inside: AtomicU32,
    overlapped: AtomicBool,
    panics: AtomicBool,
    bypassed: AtomicBool,
}

impl Log {
    fn enter(&self) -> Inside<'_> {
        if self.inside.fetch_add(1, Ordering::SeqCst) != 0 {
            self.overlapped.store(true, Ordering::SeqCst);
        }
        Inside(self)
    }
}

struct Inside<'a>(&'a Log);

impl Drop for Inside<'_> {
    fn drop(&mut self) {
        self.0.inside.fetch_sub(1, Ordering::SeqCst);
    }
}

struct Start {
    settles: Settles,
    chunk: bool,
    value: usize,
    latency: usize,
    prepared: bool,
    log: Arc<Log>,
}

impl Plugin for Start {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {
        let _inside = self.log.enter();
        self.log.prepares.lock().unwrap().push(self.value);
        assert!(!self.log.panics.load(Ordering::SeqCst), "the test's own panic in prepare");
        self.prepared = true;
        self.latency = if self.settles == Settles::LoadState { 0 } else { self.value };
    }
    fn reset(&mut self) {
        let _inside = self.log.enter();
        std::thread::sleep(Duration::from_micros(20));
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id != "lookahead" {
            return false;
        }
        let _inside = self.log.enter();
        self.value = PARAMS[0].clamp(value) as usize;
        if self.settles == Settles::SetParam {
            self.latency = self.value;
        }
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        (id == "lookahead").then_some(self.value as f32)
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        let _inside = self.log.enter();
        io.iter_mut().for_each(|channel| channel[..frames].fill(self.latency as f32));
    }
    fn latency(&self) -> usize {
        self.latency
    }
    fn set_host_bypass(&mut self, bypassed: bool) {
        self.log.bypassed.store(bypassed, Ordering::SeqCst);
    }
    fn preset_count(&self) -> usize {
        1
    }
    fn preset_name(&self, _: usize) -> &'static str {
        "Long"
    }
    fn preset_values(&self, _: usize) -> Option<&'static [f32]> {
        Some(&[100.0, 1.0])
    }
    fn save_state(&mut self) -> Option<Vec<u8>> {
        self.chunk.then(|| (self.latency as u32).to_le_bytes().to_vec())
    }
    fn load_state(&mut self, data: &[u8]) -> bool {
        let _inside = self.log.enter();
        let Ok(bytes) = data.try_into() else { return false };
        if self.settles == Settles::LoadState && self.prepared {
            self.latency = u32::from_le_bytes(bytes) as usize;
        }
        true
    }
}

struct Rig {
    host: Box<ChangeHost>,
    _clap: Box<clap_host>,
    adapter: ClapAdapter<Start>,
    log: Arc<Log>,
    chunk: bool,
}

impl Rig {
    fn new(settles: Settles, chunk: bool) -> Self {
        mark_main_thread();
        let host = ChangeHost::new(true);
        let clap = Box::new(host.clap_host());
        let log = Arc::new(Log::default());
        let plugin = Start { settles, chunk, value: 0, latency: 0, prepared: false, log: log.clone() };
        let adapter = unsafe { ClapAdapter::with_host(plugin, &*clap) };
        Self { host, _clap: clap, adapter, log, chunk }
    }
    fn activate(&mut self) {
        self.host.in_activate.store(true, Ordering::SeqCst);
        assert!(self.adapter.activate(48_000.0, 1, 64));
        self.host.in_activate.store(false, Ordering::SeqCst);
    }
    fn latency(&self) -> u32 {
        let p = self.adapter.as_plugin();
        unsafe {
            let ext = (*p).get_extension.unwrap()(p, EXT_LATENCY.as_ptr() as *const _) as *const clap_plugin_latency;
            (*ext).get.unwrap()(p)
        }
    }
    fn load(&self, lookahead: u32) -> bool {
        let values = [lookahead as f32, 1.0];
        let bytes = if self.chunk {
            encode_session(&INFO, &values, &lookahead.to_le_bytes())
        } else {
            encode_params(&INFO, &values)
        };
        load(self.adapter.as_plugin(), &bytes)
    }
    fn prepares(&self) -> Vec<usize> {
        self.log.prepares.lock().unwrap().clone()
    }
}

unsafe extern "C" fn read(stream: *const clap_istream, out: *mut c_void, size: u64) -> i64 {
    let bytes = unsafe { &mut *((*stream).ctx as *mut &[u8]) };
    let count = bytes.len().min(size as usize);
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), out as *mut u8, count) };
    *bytes = &bytes[count..];
    count as i64
}

fn load(p: *const clap_plugin, mut bytes: &[u8]) -> bool {
    let stream = clap_istream { ctx: &mut bytes as *mut &[u8] as *mut c_void, read: Some(read) };
    unsafe {
        let ext = (*p).get_extension.unwrap()(p, EXT_STATE.as_ptr() as *const _) as *const clap_plugin_state;
        (*ext).load.unwrap()(p, &stream)
    }
}

/// One block; its first output sample and the plugin's answer.
fn block(p: *const clap_plugin) -> (f32, i32) {
    let (mut left, mut right) = ([-1.0f32; 64], [-1.0f32; 64]);
    let mut rows = [left.as_mut_ptr(), right.as_mut_ptr()];
    let buffer = |rows: &mut [*mut f32; 2]| clap_audio_buffer { data32: rows.as_mut_ptr(), data64: std::ptr::null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
    let (audio_in, mut audio_out) = (buffer(&mut rows), buffer(&mut rows));
    let process = clap_process {
        steady_time: 0,
        frames_count: 64,
        transport: std::ptr::null(),
        audio_inputs: &audio_in,
        audio_outputs: &mut audio_out,
        audio_inputs_count: 1,
        audio_outputs_count: 1,
        in_events: std::ptr::null(),
        out_events: std::ptr::null(),
    };
    let status = unsafe { (*p).process.unwrap()(p, &process) };
    (left[0], status)
}

const PLUGINS: [(Settles, bool); 5] = [
    (Settles::SetParam, false),
    (Settles::Prepare, false),
    (Settles::SetParam, true),
    (Settles::Prepare, true),
    (Settles::LoadState, true),
];

#[test]
fn a_session_loaded_after_activate_counts_before_the_first_block() {
    for (i, (settles, chunk)) in PLUGINS.into_iter().enumerate() {
        let mut rig = Rig::new(settles, chunk);
        rig.activate();
        assert_eq!(rig.latency(), 0);
        assert!(rig.load(100));
        assert_eq!(rig.latency(), 100, "plugin {i}: the latency of the session, with no block yet");
        assert_eq!(rig.prepares(), [0, 100], "plugin {i}: prepared on the session's values, once");
        assert!(rig.log.bypassed.load(Ordering::SeqCst), "plugin {i}: the session's bypass");
        assert_eq!(block(rig.adapter.as_plugin()), (100.0, PROCESS_CONTINUE), "plugin {i}: and so is the first block");
        assert!(!rig.host.changed_outside_activate.load(Ordering::SeqCst));
    }
}

#[test]
fn a_session_loaded_before_activate_is_there_in_the_one_prepare() {
    for (i, (settles, chunk)) in PLUGINS.into_iter().enumerate().filter(|(_, plugin)| plugin.0 != Settles::LoadState) {
        let mut rig = Rig::new(settles, chunk);
        assert!(rig.load(100));
        rig.activate();
        assert_eq!(rig.prepares(), [100], "plugin {i}");
        assert_eq!(rig.latency(), 100, "plugin {i}");
    }
}

#[test]
fn a_factory_preset_counts_before_the_first_block_too() {
    let mut rig = Rig::new(Settles::Prepare, false);
    rig.activate();
    let p = rig.adapter.as_plugin();
    unsafe {
        let ext = (*p).get_extension.unwrap()(p, EXT_PRESET_LOAD.as_ptr() as *const _) as *const clap_plugin_preset_load;
        assert!((*ext).from_location.unwrap()(p, PRESET_DISCOVERY_LOCATION_PLUGIN, std::ptr::null(), c"0".as_ptr()));
    }
    assert_eq!(rig.latency(), 100);
}

#[test]
fn a_session_that_changes_nothing_prepares_nothing() {
    let mut rig = Rig::new(Settles::Prepare, false);
    assert!(rig.load(7));
    rig.activate();
    assert!(rig.load(7));
    assert_eq!(rig.prepares(), [7]);
}

#[test]
fn from_the_first_block_on_a_session_waits_for_the_next_block() {
    for chunk in [false, true] {
        let mut rig = Rig::new(Settles::SetParam, chunk);
        rig.activate();
        block(rig.adapter.as_plugin());
        assert!(rig.load(100));
        assert_eq!(rig.prepares(), [0], "a prepare would clear what the plugin plays");
        assert_eq!(block(rig.adapter.as_plugin()), (100.0, PROCESS_CONTINUE));
        assert_eq!(rig.latency(), 100);
    }
}

#[test]
fn a_session_after_the_restart_a_block_asked_for_prepares_nothing() {
    let mut rig = Rig::new(Settles::SetParam, false);
    rig.activate();
    block(rig.adapter.as_plugin());
    assert!(rig.load(100));
    block(rig.adapter.as_plugin());
    assert_eq!(rig.host.count(&rig.host.restarts), 1);
    // The plugin plays on with the new latency: this `activate` does not prepare it, nor does a load.
    let p = rig.adapter.as_plugin();
    unsafe { (*p).deactivate.unwrap()(p) };
    rig.activate();
    assert!(rig.load(50));
    assert_eq!(rig.prepares(), [0]);
}

#[test]
fn a_plugin_that_panics_in_that_prepare_stays_silent_until_it_is_activated() {
    let mut rig = Rig::new(Settles::Prepare, false);
    rig.activate();
    rig.log.panics.store(true, Ordering::SeqCst);
    rig.load(100);
    assert_eq!(block(rig.adapter.as_plugin()), (0.0, PROCESS_ERROR));
    rig.log.panics.store(false, Ordering::SeqCst);
    rig.activate();
    assert_eq!(block(rig.adapter.as_plugin()), (100.0, PROCESS_CONTINUE));
}

/// `reset` and `params.flush` come on the audio thread while the main thread loads the session.
#[test]
fn the_audio_threads_calls_never_meet_a_session_load_inside_the_plugin() {
    struct Shared(*const clap_plugin);
    unsafe impl Send for Shared {}
    for chunk in [false, true] {
        let mut rig = Rig::new(Settles::Prepare, chunk);
        rig.activate();
        let done = Arc::new(AtomicBool::new(false));
        let (shared, stop) = (Shared(rig.adapter.as_plugin()), done.clone());
        let audio = std::thread::spawn(move || {
            let shared = shared;
            let p = shared.0;
            unsafe {
                let params = (*p).get_extension.unwrap()(p, EXT_PARAMS.as_ptr() as *const _) as *const clap_plugin_params;
                let mut value = 0;
                while !stop.load(Ordering::SeqCst) {
                    (*p).reset.unwrap()(p);
                    value = (value + 1) % 200;
                    (*params).flush.unwrap()(p, Events::new(&[(0, f64::from(value))]).list(), std::ptr::null());
                }
            }
        });
        for i in 0..400 {
            assert!(rig.load(i % 200 + 1));
        }
        done.store(true, Ordering::SeqCst);
        audio.join().unwrap();
        assert!(!rig.log.overlapped.load(Ordering::SeqCst), "two threads were inside the plugin at once (chunk: {chunk})");
        assert!(rig.load(200));
        assert_eq!(rig.latency(), 200);
    }
}
