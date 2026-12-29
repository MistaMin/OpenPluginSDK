//! The LV2 `state:interface` through the exported descriptor, driven by a fake
//! host store: a plugin's chunk is saved as one property and restored into a
//! new instance; a plugin without a chunk stores nothing but its session data, under its own key.

mod common;

use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use common::*;
use openplugin_core::session_data::decode_record;
use openplugin_core::{Category, ParamInfo, Plugin, PluginInfo, SessionData, Unit};
use openplugin_targets::lv2::{self, Lv2Descriptor, Lv2Feature};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("level", "Level", 0.0, 1.0, 0.5, Unit::None)];

static INFO: PluginInfo = PluginInfo::new("urn:openplugin:test-state", "Test State", "Test", "0.1.0", Category::Dynamics, &PARAMS)
    .with_url("https://example.com")
    .with_email("a@b.c");

/// Holds data no parameter carries, as a loaded impulse response would be.
/// Its output is the input times the data's length, so the audio shows what was loaded.
#[derive(Default)]
struct Loaded {
    data: Vec<u8>,
    params_only: bool,
}

impl Plugin for Loaded {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        Some(0.5)
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        let gain = self.data.len() as f32;
        for channel in io.iter_mut() {
            for sample in &mut channel[..frames] {
                *sample *= gain;
            }
        }
    }
    fn state_is_parameters_only(&self) -> bool {
        self.params_only
    }
    fn set_offline(&mut self, offline: bool) {
        PLUGIN_OFFLINE.store(offline, Ordering::SeqCst);
    }
    fn save_state(&mut self) -> Option<Vec<u8>> {
        if HOLD_SAVE.load(Ordering::SeqCst) {
            IN_SAVE.store(true, Ordering::SeqCst);
            while HOLD_SAVE.load(Ordering::SeqCst) {
                std::hint::spin_loop();
            }
        }
        Some(self.data.clone())
    }
    fn load_state(&mut self, data: &[u8]) -> bool {
        self.data = data.to_vec();
        true
    }
    fn set_session_data(&mut self, data: SessionData) {
        HANDLES.lock().unwrap().push(data);
    }
}

/// Every instance's session data handle, in the order they were made.
static HANDLES: Mutex<Vec<SessionData>> = Mutex::new(Vec::new());

fn newest_handle() -> SessionData {
    HANDLES.lock().unwrap().last().expect("the plugin got its session data").clone()
}

/// Keeps `save_state` inside the plugin until cleared; `IN_SAVE` says it got there.
static HOLD_SAVE: AtomicBool = AtomicBool::new(false);
static IN_SAVE: AtomicBool = AtomicBool::new(false);

fn with_chunk() -> Box<dyn Plugin> {
    Box::new(Loaded::default())
}

fn params_only() -> Box<dyn Plugin> {
    Box::new(Loaded { data: b"ignored".to_vec(), params_only: true })
}

type StoreFn = unsafe extern "C" fn(*mut c_void, u32, *const c_void, usize, u32, u32) -> u32;
type RetrieveFn = unsafe extern "C" fn(*mut c_void, u32, *mut usize, *mut u32, *mut u32) -> *const c_void;

#[repr(C)]
struct StateInterface {
    save: unsafe extern "C" fn(*mut c_void, Option<StoreFn>, *mut c_void, u32, *const *const Lv2Feature) -> u32,
    restore: unsafe extern "C" fn(*mut c_void, Option<RetrieveFn>, *mut c_void, u32, *const *const Lv2Feature) -> u32,
}

/// The host's saved properties: (key, value, type, flags).
type Store = Vec<(u32, Vec<u8>, u32, u32)>;

unsafe extern "C" fn store(handle: *mut c_void, key: u32, value: *const c_void, size: usize, kind: u32, flags: u32) -> u32 {
    let bytes = unsafe { std::slice::from_raw_parts(value as *const u8, size) }.to_vec();
    unsafe { &mut *(handle as *mut Store) }.push((key, bytes, kind, flags));
    0
}

unsafe extern "C" fn retrieve(handle: *mut c_void, key: u32, size: *mut usize, kind: *mut u32, flags: *mut u32) -> *const c_void {
    let saved = unsafe { &*(handle as *const Store) };
    match saved.iter().find(|entry| entry.0 == key) {
        Some((_, bytes, k, f)) => unsafe {
            *size = bytes.len();
            *kind = *k;
            *flags = *f;
            bytes.as_ptr().cast()
        },
        None => std::ptr::null(),
    }
}

struct Rig {
    desc: &'static Lv2Descriptor,
    instance: *mut c_void,
    input: [Vec<f32>; 2],
    output: [Vec<f32>; 2],
    level: Box<f32>,
}

impl Rig {
    fn new(create: fn() -> Box<dyn Plugin>, features: *const *const Lv2Feature) -> Self {
        lv2::set_creator(create);
        let desc = unsafe { &*lv2::descriptor(0) };
        let instance = (desc.instantiate)(desc, 48_000.0, std::ptr::null(), features);
        assert!(!instance.is_null());
        let mut rig = Self { desc, instance, input: [vec![1.0; 64], vec![1.0; 64]], output: [vec![0.0; 64], vec![0.0; 64]], level: Box::new(0.5) };
        for c in 0..2 {
            (desc.connect_port)(instance, c as u32, rig.input[c].as_mut_ptr().cast());
            (desc.connect_port)(instance, c as u32 + 2, rig.output[c].as_mut_ptr().cast());
        }
        (desc.connect_port)(instance, 4, (&mut *rig.level as *mut f32).cast());
        (desc.activate)(instance);
        rig
    }

    fn run(&self) -> f32 {
        (self.desc.run)(self.instance, 64);
        self.output[0][63]
    }

    fn state(&self) -> &'static StateInterface {
        let uri = c"http://lv2plug.in/ns/ext/state#interface";
        let iface = (self.desc.extension_data)(uri.as_ptr() as *const c_char) as *const StateInterface;
        unsafe { iface.as_ref() }.expect("state:interface is answered")
    }

    fn save(&self, saved: &mut Store) -> u32 {
        unsafe { (self.state().save)(self.instance, Some(store), (saved as *mut Store).cast(), 0, std::ptr::null()) }
    }

    fn restore(&self, saved: &Store) -> u32 {
        let handle = (saved as *const Store).cast_mut().cast();
        unsafe { (self.state().restore)(self.instance, Some(retrieve), handle, 0, std::ptr::null()) }
    }
}

/// A save (or its releaser) running on another thread. Released and joined when dropped: make it
/// before the flag goes up and after the rig, so a failing assertion reports itself instead of
/// freeing the instance under the save or leaving the thread running into the next test.
struct Saver<T>(Option<std::thread::JoinHandle<T>>);

impl<T> Saver<T> {
    fn join(mut self) -> T {
        self.0.take().unwrap().join().unwrap()
    }
}

impl<T> Drop for Saver<T> {
    fn drop(&mut self) {
        HOLD_SAVE.store(false, Ordering::SeqCst);
        if let Some(handle) = self.0.take() {
            let _ = handle.join();
        }
    }
}

/// The mode the plugin was last told (`Plugin::set_offline`).
static PLUGIN_OFFLINE: AtomicBool = AtomicBool::new(false);

impl Drop for Rig {
    fn drop(&mut self) {
        (self.desc.deactivate)(self.instance);
        (self.desc.cleanup)(self.instance);
    }
}

#[test]
fn a_chunk_is_saved_as_one_property_and_restored_into_a_new_instance() {
    let _g = serial();
    let mut host = Host::new();
    let first = Rig::new(with_chunk, host.features());
    // Give the first instance data through its own state call, as a load would.
    let mut seed: Store = vec![(host.urid("urn:openplugin:state#chunk"), b"ir!".to_vec(), host.urid(CHUNK), 3)];
    assert_eq!(first.restore(&seed), 0);
    assert_eq!(first.run(), 3.0, "the loaded data reaches the audio");
    seed.clear();

    let mut saved = Store::new();
    assert_eq!(first.save(&mut saved), 0);
    assert_eq!(saved.len(), 1, "one property");
    let (key, bytes, kind, flags) = saved[0].clone();
    assert_eq!(key, host.urid("urn:openplugin:state#chunk"));
    assert_eq!(kind, host.urid(CHUNK));
    assert_eq!(bytes, b"ir!");
    assert_eq!(flags, 1 | 2, "POD and portable");
    drop(first);

    let second = Rig::new(with_chunk, host.features());
    assert_eq!(second.run(), 0.0, "a new instance has no data");
    assert_eq!(second.restore(&saved), 0);
    assert_eq!(second.run(), 3.0, "the reopened session has the data back");
}

#[test]
fn a_plugin_without_a_chunk_stores_nothing() {
    let _g = serial();
    let host = Host::new();
    let rig = Rig::new(params_only, host.features());
    let mut saved = Store::new();
    assert_eq!(rig.save(&mut saved), 0);
    assert!(saved.is_empty(), "its control ports are its state");
    assert_eq!(rig.restore(&saved), 0);
}

#[test]
fn a_session_without_the_property_or_with_the_wrong_type_is_handled() {
    let _g = serial();
    let mut host = Host::new();
    let rig = Rig::new(with_chunk, host.features());
    assert_eq!(rig.restore(&Store::new()), 0, "an older session restores nothing and succeeds");
    assert_eq!(rig.run(), 0.0);
    let wrong = vec![(host.urid("urn:openplugin:state#chunk"), b"ir!".to_vec(), host.urid(INT), 3)];
    assert_eq!(rig.restore(&wrong), 2, "LV2_STATE_ERR_BAD_TYPE");
    assert_eq!(rig.run(), 0.0, "nothing was loaded");
}

#[test]
fn without_urid_map_a_chunk_cannot_be_saved() {
    let _g = serial();
    let none: [*const Lv2Feature; 1] = [std::ptr::null()];
    let rig = Rig::new(with_chunk, none.as_ptr());
    let mut saved = Store::new();
    assert_eq!(rig.save(&mut saved), 4, "LV2_STATE_ERR_NO_FEATURE");
    assert!(saved.is_empty());
}

#[test]
fn a_block_during_a_save_passes_the_input_through() {
    let _g = serial();
    let mut host = Host::new();
    let rig = Rig::new(with_chunk, host.features());
    let seed = vec![(host.urid("urn:openplugin:state#chunk"), b"ir!".to_vec(), host.urid(CHUNK), 3)];
    assert_eq!(rig.restore(&seed), 0);
    assert_eq!(rig.run(), 3.0);

    let mut saver = Saver(None);
    HOLD_SAVE.store(true, Ordering::SeqCst);
    IN_SAVE.store(false, Ordering::SeqCst);
    let (save, instance) = (rig.state().save as usize, rig.instance as usize);
    saver.0 = Some(std::thread::spawn(move || {
        let save: unsafe extern "C" fn(*mut c_void, Option<StoreFn>, *mut c_void, u32, *const *const Lv2Feature) -> u32 = unsafe { std::mem::transmute(save) };
        let mut saved = Store::new();
        let status = unsafe { save(instance as *mut c_void, Some(store), (&mut saved as *mut Store).cast(), 0, std::ptr::null()) };
        (status, saved)
    }));
    let start = Instant::now();
    while !IN_SAVE.load(Ordering::SeqCst) {
        assert!(start.elapsed() < Duration::from_secs(30), "the save never reached the plugin");
        std::thread::yield_now();
    }
    assert_eq!(rig.run(), 1.0, "the block skipped the plugin: dry");
    HOLD_SAVE.store(false, Ordering::SeqCst);
    let (status, saved) = saver.join();
    assert_eq!(status, 0);
    assert_eq!(saved[0].1, b"ir!");
    assert_eq!(rig.run(), 3.0, "the plugin runs again after the save");
}

const CHUNK: &str = "http://lv2plug.in/ns/ext/atom#Chunk";

#[test]
fn with_free_wheeling_a_block_waits_for_a_save() {
    let _g = serial();
    let mut host = Host::new();
    let rig = Rig::new(with_chunk, host.features());
    // The host renders offline: lv2:freeWheeling is on.
    let mut freewheel = Box::new(1.0f32);
    (rig.desc.connect_port)(rig.instance, lv2::PortMap::of(&Loaded::default()).freewheel(), (&mut *freewheel as *mut f32).cast());
    let seed = vec![(host.urid("urn:openplugin:state#chunk"), b"ir!".to_vec(), host.urid(CHUNK), 3)];
    assert_eq!(rig.restore(&seed), 0);
    assert_eq!(rig.run(), 3.0);

    let mut saver = Saver(None);
    HOLD_SAVE.store(true, Ordering::SeqCst);
    IN_SAVE.store(false, Ordering::SeqCst);
    let (save, instance) = (rig.state().save as usize, rig.instance as usize);
    saver.0 = Some(std::thread::spawn(move || {
        let save: unsafe extern "C" fn(*mut c_void, Option<StoreFn>, *mut c_void, u32, *const *const Lv2Feature) -> u32 = unsafe { std::mem::transmute(save) };
        let mut saved = Store::new();
        let status = unsafe { save(instance as *mut c_void, Some(store), (&mut saved as *mut Store).cast(), 0, std::ptr::null()) };
        (status, saved)
    }));
    let start = Instant::now();
    while !IN_SAVE.load(Ordering::SeqCst) {
        assert!(start.elapsed() < Duration::from_secs(30), "the save never reached the plugin");
        std::thread::yield_now();
    }
    // Release the save 20 ms after the block's clock started, from another thread: the block
    // either waited for it or ran the plugin while the save held it (a fault), whenever it ran.
    let running = std::sync::Arc::new(AtomicBool::new(false));
    let releaser = Saver(Some(std::thread::spawn({
        let running = running.clone();
        move || {
            while !running.load(Ordering::Acquire) && HOLD_SAVE.load(Ordering::SeqCst) {
                std::thread::yield_now();
            }
            std::thread::sleep(Duration::from_millis(20));
            HOLD_SAVE.store(false, Ordering::SeqCst);
        }
    })));
    let waited = Instant::now();
    running.store(true, Ordering::Release);
    assert_eq!(rig.run(), 3.0, "the block waited for the save and ran the plugin");
    assert!(waited.elapsed() >= Duration::from_millis(10), "it waited: {:?}", waited.elapsed());
    releaser.join();
    let (status, saved) = saver.join();
    assert_eq!(status, 0);
    assert_eq!(saved[0].1, b"ir!");
}

#[test]
fn a_disconnected_free_wheeling_port_means_real_time() {
    let _g = serial();
    let mut host = Host::new();
    let rig = Rig::new(with_chunk, host.features());
    let port = lv2::PortMap::of(&Loaded::default()).freewheel();
    let mut freewheel = Box::new(1.0f32);
    (rig.desc.connect_port)(rig.instance, port, (&mut *freewheel as *mut f32).cast());
    let seed = vec![(host.urid("urn:openplugin:state#chunk"), b"ir!".to_vec(), host.urid(CHUNK), 3)];
    assert_eq!(rig.restore(&seed), 0);
    assert_eq!(rig.run(), 3.0, "a block offline");
    assert!(PLUGIN_OFFLINE.load(Ordering::SeqCst), "the plugin was told offline");
    // The host disconnects the optional port: it renders in real time again.
    (rig.desc.connect_port)(rig.instance, port, std::ptr::null_mut());
    assert_eq!(rig.run(), 3.0);
    assert!(!PLUGIN_OFFLINE.load(Ordering::SeqCst), "and real time again");

    let mut saver = Saver(None);
    HOLD_SAVE.store(true, Ordering::SeqCst);
    IN_SAVE.store(false, Ordering::SeqCst);
    let (save, instance) = (rig.state().save as usize, rig.instance as usize);
    saver.0 = Some(std::thread::spawn(move || {
        let save: unsafe extern "C" fn(*mut c_void, Option<StoreFn>, *mut c_void, u32, *const *const Lv2Feature) -> u32 = unsafe { std::mem::transmute(save) };
        let mut saved = Store::new();
        unsafe { save(instance as *mut c_void, Some(store), (&mut saved as *mut Store).cast(), 0, std::ptr::null()) }
    }));
    let start = Instant::now();
    while !IN_SAVE.load(Ordering::SeqCst) {
        assert!(start.elapsed() < Duration::from_secs(30), "the save never reached the plugin");
        std::thread::yield_now();
    }
    // In real time the block spins for microseconds and passes the input through; still offline,
    // it waited for the save (2 s at most, the save is held up to 5 s).
    let ran = Instant::now();
    assert_eq!(rig.run(), 1.0, "the block skipped the plugin: dry");
    let took = ran.elapsed();
    HOLD_SAVE.store(false, Ordering::SeqCst);
    assert_eq!(saver.join(), 0);
    // Still offline, the gate would have waited for the save the whole offline wait.
    assert!(took < openplugin_core::gate::OFFLINE_WAIT, "the block did not wait for the save: {took:?}");
}

#[test]
fn ttl_lists_the_state_interface() {
    let ttl = lv2::plugin_ttl(&Loaded::default(), false);
    assert!(ttl.contains("@prefix state: <http://lv2plug.in/ns/ext/state#> ."));
    assert!(ttl.contains("lv2:extensionData work:interface , state:interface ;"));
}

#[test]
fn a_parameters_only_plugin_keeps_its_session_data_under_its_own_key() {
    let _g = serial();
    let mut host = Host::new();
    let first = Rig::new(params_only, host.features());
    let data = newest_handle();
    let mut saved = Store::new();
    assert_eq!(first.save(&mut saved), 0);
    assert!(saved.is_empty(), "without data nothing is stored, as before");
    assert!(data.set(b"folder=/stems;key=7"));
    assert_eq!(first.save(&mut saved), 0);
    assert_eq!(saved.len(), 1, "one property");
    let (key, bytes, kind, flags) = saved[0].clone();
    assert_eq!(key, host.urid("urn:openplugin:state#session"));
    assert_eq!(kind, host.urid(CHUNK));
    assert_eq!(flags, 1 | 2, "POD and portable");
    assert_eq!(decode_record(&bytes), Some(&b"folder=/stems;key=7"[..]));
    drop(first);

    let second = Rig::new(params_only, host.features());
    let data = newest_handle();
    assert!(data.get().is_empty());
    assert_eq!(second.restore(&saved), 0);
    assert_eq!(&*data.get(), b"folder=/stems;key=7", "the reopened session has the data back");
    // A session without the property: no data, and the restore succeeds.
    assert_eq!(second.restore(&Store::new()), 0);
    assert!(data.get().is_empty());
    // Not a record, or another type: no data, and the restore still succeeds (the host restores
    // the control ports either way).
    for (value, kind) in [(b"not a record".to_vec(), host.urid(CHUNK)), (bytes.clone(), host.urid(INT))] {
        data.load(b"before");
        let damaged = vec![(host.urid("urn:openplugin:state#session"), value, kind, 3)];
        assert_eq!(second.restore(&damaged), 0);
        assert!(data.get().is_empty());
    }
}

#[test]
fn saves_with_session_data_during_run_never_cost_a_block() {
    let _g = serial();
    let host = Host::new();
    let rig = Rig::new(params_only, host.features());
    let data = newest_handle();
    assert_eq!(rig.run(), 7.0, "processed: the input times the plugin's gain");
    // A host may call save while run runs (restore it may not: LV2 puts it with instantiation).
    let (run, instance, out) = (rig.desc.run as usize, rig.instance as usize, rig.output[0].as_ptr() as usize);
    let stop = AtomicBool::new(false);
    let played = AtomicU64::new(0);
    let (dry, rounds) = std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            let run: extern "C" fn(*mut c_void, u32) = unsafe { std::mem::transmute(run) };
            let mut dry = 0u64;
            while !stop.load(Ordering::Acquire) {
                run(instance as *mut c_void, 64);
                if unsafe { *(out as *const f32).add(63) } != 7.0 {
                    dry += 1;
                }
                played.fetch_add(1, Ordering::Release);
            }
            dry
        });
        while played.load(Ordering::Acquire) == 0 {
            std::thread::yield_now();
        }
        let mut rounds = 0u64;
        while rounds < 300 || played.load(Ordering::Acquire) < 300 {
            let text = format!("round {rounds}");
            assert!(data.set(text.as_bytes()));
            let mut saved = Store::new();
            assert_eq!(rig.save(&mut saved), 0);
            assert_eq!(decode_record(&saved[0].1), Some(text.as_bytes()), "round {rounds}: the save has its data");
            rounds += 1;
        }
        stop.store(true, Ordering::Release);
        (audio.join().unwrap(), rounds)
    });
    assert_eq!(dry, 0, "{dry} of {} blocks passed dry during {rounds} saves", played.load(Ordering::Acquire));
}

#[test]
fn a_plugin_with_a_chunk_does_not_store_session_data_yet() {
    let _g = serial();
    let mut host = Host::new();
    let rig = Rig::new(with_chunk, host.features());
    assert!(newest_handle().set(b"kept in memory only"));
    let mut saved = Store::new();
    assert_eq!(rig.save(&mut saved), 0);
    assert!(saved.iter().all(|entry| entry.0 != host.urid("urn:openplugin:state#session")));
}

/// Its data is the chunk it was given, and `prepare` clears it, as a plugin does that builds its
/// buffers there: a chunk the host loads before an activation must be loaded again after its prepare.
#[derive(Default)]
struct Cleared {
    data: Vec<u8>,
}

impl Plugin for Cleared {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {
        self.data.clear();
    }
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        Some(0.5)
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        let gain = self.data.len() as f32;
        for channel in io.iter_mut() {
            for sample in &mut channel[..frames] {
                *sample *= gain;
            }
        }
    }
    fn save_state(&mut self) -> Option<Vec<u8>> {
        Some(self.data.clone())
    }
    fn load_state(&mut self, data: &[u8]) -> bool {
        self.data = data.to_vec();
        true
    }
}

fn cleared() -> Box<dyn Plugin> {
    Box::new(Cleared::default())
}

#[test]
fn a_chunk_restored_before_an_activation_is_loaded_again_after_its_prepare() {
    let _g = serial();
    let mut host = Host::new();
    lv2::set_creator(cleared);
    let desc = unsafe { &*lv2::descriptor(0) };
    let instance = (desc.instantiate)(desc, 48_000.0, std::ptr::null(), host.features());
    assert!(!instance.is_null());
    let mut input = [vec![1.0_f32; 64], vec![1.0_f32; 64]];
    let mut output = [vec![0.0_f32; 64], vec![0.0_f32; 64]];
    for c in 0..2 {
        (desc.connect_port)(instance, c as u32, input[c].as_mut_ptr().cast());
        (desc.connect_port)(instance, c as u32 + 2, output[c].as_mut_ptr().cast());
    }
    let mut level = Box::new(0.5_f32);
    (desc.connect_port)(instance, 4, (&mut *level as *mut f32).cast());
    // The host restores the state before it activates the instance, as a session load does.
    let saved: Store = vec![(host.urid("urn:openplugin:state#chunk"), b"ir!".to_vec(), host.urid(CHUNK), 3)];
    let uri = c"http://lv2plug.in/ns/ext/state#interface";
    let state = unsafe { ((desc.extension_data)(uri.as_ptr() as *const c_char) as *const StateInterface).as_ref() }.expect("state:interface is answered");
    let handle = (&saved as *const Store).cast_mut().cast();
    assert_eq!(unsafe { (state.restore)(instance, Some(retrieve), handle, 0, std::ptr::null()) }, 0);
    let mut renders = Vec::new();
    for _ in 0..2 {
        (desc.activate)(instance);
        (desc.run)(instance, 64);
        (desc.deactivate)(instance);
        renders.push(output[0][63]);
    }
    (desc.cleanup)(instance);
    // Loaded once after the first prepare; the second activation has no new restore, so it is not loaded again.
    assert_eq!(renders, [3.0, 0.0], "the chunk is loaded once after the prepare that follows the restore");
}

#[test]
fn a_chunk_restored_while_active_takes_effect_at_once_and_after_the_next_prepare() {
    let _g = serial();
    let mut host = Host::new();
    lv2::set_creator(cleared);
    let desc = unsafe { &*lv2::descriptor(0) };
    let instance = (desc.instantiate)(desc, 48_000.0, std::ptr::null(), host.features());
    assert!(!instance.is_null());
    let mut input = [vec![1.0_f32; 64], vec![1.0_f32; 64]];
    let mut output = [vec![0.0_f32; 64], vec![0.0_f32; 64]];
    for c in 0..2 {
        (desc.connect_port)(instance, c as u32, input[c].as_mut_ptr().cast());
        (desc.connect_port)(instance, c as u32 + 2, output[c].as_mut_ptr().cast());
    }
    let mut level = Box::new(0.5_f32);
    (desc.connect_port)(instance, 4, (&mut *level as *mut f32).cast());
    let saved: Store = vec![(host.urid("urn:openplugin:state#chunk"), b"ir!".to_vec(), host.urid(CHUNK), 3)];
    let uri = c"http://lv2plug.in/ns/ext/state#interface";
    let state = unsafe { ((desc.extension_data)(uri.as_ptr() as *const c_char) as *const StateInterface).as_ref() }.expect("state:interface is answered");
    let handle = (&saved as *const Store).cast_mut().cast();
    (desc.activate)(instance);
    assert_eq!(unsafe { (state.restore)(instance, Some(retrieve), handle, 0, std::ptr::null()) }, 0);
    (desc.run)(instance, 64);
    let during = output[0][63];
    (desc.deactivate)(instance);
    (desc.activate)(instance);
    (desc.run)(instance, 64);
    let after = output[0][63];
    (desc.deactivate)(instance);
    (desc.cleanup)(instance);
    assert_eq!(during, 3.0, "a restore while active takes effect at once");
    assert_eq!(after, 3.0, "and is loaded again after the next activation's prepare");
}
