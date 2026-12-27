//! Session data through the CLAP entry: a parameters-only plugin's data is saved in its state and
//! loaded into the SDK's copy without calling the plugin's state methods; without data CLAP writes
//! the bare snapshot it always wrote; the host hears the state changed (`mark_dirty`, on the main
//! thread) when the plugin sets new data, and no more once the instance is gone.

use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use openplugin_core::session_data::{decode_record, encode_record};
use openplugin_core::{decode_session, encode_params, join_session, SNAPSHOT_MAGIC};
use openplugin_core::{Category, ParamInfo, Plugin, PluginInfo, SessionData, Unit};
use openplugin_targets::clap_abi::*;
use openplugin_targets::ClapAdapter;

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("level", "Level", 0.0, 1.0, 0.5, Unit::None)];
static INFO: PluginInfo = PluginInfo::new("com.example.clap-session-data", "Session Data", "Test", "0.1.0", Category::Utility, &PARAMS)
    .with_url("https://example.com")
    .with_email("a@b.c");

/// A parameters-only level that hands its session data to the test and counts any call of its
/// state methods (there must be none).
struct Keeper {
    level: f32,
    handle: Arc<Mutex<Option<SessionData>>>,
    state_calls: Arc<AtomicUsize>,
}

impl Keeper {
    fn new() -> (Self, Arc<Mutex<Option<SessionData>>>, Arc<AtomicUsize>) {
        let handle = Arc::new(Mutex::new(None));
        let calls = Arc::new(AtomicUsize::new(0));
        (Self { level: 0.5, handle: Arc::clone(&handle), state_calls: Arc::clone(&calls) }, handle, calls)
    }
}

impl Plugin for Keeper {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id != "level" {
            return false;
        }
        self.level = PARAMS[0].clamp(value);
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        (id == "level").then_some(self.level)
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        for channel in io.iter_mut() {
            for x in &mut channel[..frames] {
                *x *= self.level;
            }
        }
    }
    fn state_is_parameters_only(&self) -> bool {
        true
    }
    fn save_state(&mut self) -> Option<Vec<u8>> {
        self.state_calls.fetch_add(1, Ordering::Relaxed);
        None
    }
    fn load_state(&mut self, _: &[u8]) -> bool {
        self.state_calls.fetch_add(1, Ordering::Relaxed);
        false
    }
    fn set_session_data(&mut self, data: SessionData) {
        *self.handle.lock().unwrap() = Some(data);
    }
}

// A host that counts `request_callback` and `mark_dirty`. One test at a time uses it.
static CALLBACKS: AtomicUsize = AtomicUsize::new(0);
static DIRTY: AtomicUsize = AtomicUsize::new(0);
static SERIAL: Mutex<()> = Mutex::new(());

unsafe extern "C" fn request_callback(_: *const clap_host) {
    CALLBACKS.fetch_add(1, Ordering::SeqCst);
}
unsafe extern "C" fn mark_dirty(_: *const clap_host) {
    DIRTY.fetch_add(1, Ordering::SeqCst);
}
unsafe extern "C" fn nothing(_: *const clap_host) {}
static HOST_STATE: clap_host_state = clap_host_state { mark_dirty: Some(mark_dirty) };
unsafe extern "C" fn get_extension(_: *const clap_host, id: *const c_char) -> *const c_void {
    if unsafe { CStr::from_ptr(id) }.to_bytes_with_nul() == EXT_STATE {
        &HOST_STATE as *const clap_host_state as *const c_void
    } else {
        std::ptr::null()
    }
}

fn host() -> Box<clap_host> {
    Box::new(clap_host {
        clap_version: CLAP_VERSION,
        host_data: std::ptr::null_mut(),
        name: c"test host".as_ptr(),
        vendor: c"test".as_ptr(),
        url: c"https://example.com".as_ptr(),
        version: c"1".as_ptr(),
        get_extension: Some(get_extension),
        request_restart: Some(nothing),
        request_process: Some(nothing),
        request_callback: Some(request_callback),
    })
}

struct Ostream(Vec<u8>);
unsafe extern "C" fn write(stream: *const clap_ostream, buffer: *const c_void, size: u64) -> i64 {
    let out = unsafe { &mut *((*stream).ctx as *mut Ostream) };
    out.0.extend_from_slice(unsafe { std::slice::from_raw_parts(buffer as *const u8, size as usize) });
    size as i64
}
struct Istream {
    bytes: Vec<u8>,
    at: usize,
}
unsafe extern "C" fn read(stream: *const clap_istream, buffer: *mut c_void, size: u64) -> i64 {
    let input = unsafe { &mut *((*stream).ctx as *mut Istream) };
    let n = (input.bytes.len() - input.at).min(size as usize);
    unsafe { std::ptr::copy_nonoverlapping(input.bytes.as_ptr().add(input.at), buffer as *mut u8, n) };
    input.at += n;
    n as i64
}

fn state(plugin: *const clap_plugin) -> &'static clap_plugin_state {
    let ext = unsafe { (*plugin).get_extension.unwrap()(plugin, EXT_STATE.as_ptr() as *const c_char) } as *const clap_plugin_state;
    unsafe { &*ext }
}
fn save(plugin: *const clap_plugin) -> Vec<u8> {
    let mut out = Ostream(Vec::new());
    let stream = clap_ostream { ctx: (&mut out as *mut Ostream).cast(), write: Some(write) };
    assert!(unsafe { state(plugin).save.unwrap()(plugin, &stream) });
    out.0
}
fn load(plugin: *const clap_plugin, bytes: &[u8]) -> bool {
    let mut input = Istream { bytes: bytes.to_vec(), at: 0 };
    let stream = clap_istream { ctx: (&mut input as *mut Istream).cast(), read: Some(read) };
    unsafe { state(plugin).load.unwrap()(plugin, &stream) }
}
fn main_thread(plugin: *const clap_plugin) {
    unsafe { (*plugin).on_main_thread.unwrap()(plugin) };
}
fn handle(cell: &Arc<Mutex<Option<SessionData>>>) -> SessionData {
    cell.lock().unwrap().clone().expect("the plugin got its session data")
}

#[test]
fn session_data_is_saved_and_loaded_without_calling_the_plugin_and_marks_the_state_dirty() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let host_a = host();
    let (plugin, cell, calls) = Keeper::new();
    let a = unsafe { ClapAdapter::with_host(plugin, &*host_a) };
    let data = handle(&cell);
    let (callbacks, dirty) = (CALLBACKS.load(Ordering::SeqCst), DIRTY.load(Ordering::SeqCst));
    // The plugin (its editor, a worker) sets data: the host is asked for a main-thread callback,
    // and that callback marks the state dirty.
    assert!(
        std::thread::spawn({
            let data = data.clone();
            move || data.set(b"folder=/stems;key=7")
        })
        .join()
        .unwrap()
    );
    assert_eq!(CALLBACKS.load(Ordering::SeqCst), callbacks + 1);
    assert_eq!(DIRTY.load(Ordering::SeqCst), dirty);
    main_thread(a.as_plugin());
    assert_eq!(DIRTY.load(Ordering::SeqCst), dirty + 1);
    main_thread(a.as_plugin());
    assert_eq!(DIRTY.load(Ordering::SeqCst), dirty + 1, "once per change");

    let bytes = save(a.as_plugin());
    let session = decode_session(&INFO, &bytes).unwrap();
    assert_eq!(session.chunk, encode_record(b"folder=/stems;key=7"));

    let host_b = host();
    let (plugin, cell_b, calls_b) = Keeper::new();
    let b = unsafe { ClapAdapter::with_host(plugin, &*host_b) };
    assert!(load(b.as_plugin(), &bytes));
    assert_eq!(&*handle(&cell_b).get(), b"folder=/stems;key=7");
    assert_eq!(save(b.as_plugin()), bytes, "saved again byte for byte");
    assert_eq!(DIRTY.load(Ordering::SeqCst), dirty + 1, "a load does not mark the state dirty");
    assert_eq!(calls.load(Ordering::Relaxed) + calls_b.load(Ordering::Relaxed), 0, "the plugin's state methods were never called");

    // Once the instance is gone, a set from a worker that kept the handle reaches no host.
    let before = CALLBACKS.load(Ordering::SeqCst);
    drop(a);
    assert!(data.set(b"after the instance"));
    assert_eq!(CALLBACKS.load(Ordering::SeqCst), before);
}

/// A later build of [`Keeper`] with a chunk of its own: refuses any other chunk, counts loads.
struct Grown {
    level: f32,
    handle: Arc<Mutex<Option<SessionData>>>,
    loads: Arc<AtomicUsize>,
}

impl Plugin for Grown {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id != "level" {
            return false;
        }
        self.level = PARAMS[0].clamp(value);
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        (id == "level").then_some(self.level)
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
    fn save_state(&mut self) -> Option<Vec<u8>> {
        Some(b"GRN1".to_vec())
    }
    fn load_state(&mut self, data: &[u8]) -> bool {
        self.loads.fetch_add(1, Ordering::Relaxed);
        data == b"GRN1"
    }
    fn set_session_data(&mut self, data: SessionData) {
        *self.handle.lock().unwrap() = Some(data);
    }
}

#[test]
fn a_plugin_that_gets_a_chunk_later_opens_its_old_sessions() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // The earlier build, parameters only, with session data.
    let (plugin, cell, _) = Keeper::new();
    let old = ClapAdapter::new(plugin);
    old.plane().unwrap().store(0, 0.25);
    assert!(handle(&cell).set(b"folder=/stems;key=7"));
    let bytes = save(old.as_plugin());
    // The later build has a chunk: the old state opens, its parameters load, the record goes to the
    // SDK's copy, and load_state never sees it.
    let cell_new = Arc::new(Mutex::new(None));
    let loads = Arc::new(AtomicUsize::new(0));
    let new = ClapAdapter::new(Grown { level: 0.5, handle: Arc::clone(&cell_new), loads: Arc::clone(&loads) });
    assert!(load(new.as_plugin(), &bytes), "the old state opens");
    assert_eq!(new.plane().unwrap().load(0), Some(0.25));
    assert_eq!(loads.load(Ordering::Relaxed), 0, "load_state was not handed the record");
    assert_eq!(&*handle(&cell_new).get(), b"folder=/stems;key=7");
}

#[test]
fn without_data_clap_writes_the_bare_snapshot_and_damaged_records_load_the_parameters() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (plugin, cell, _) = Keeper::new();
    let a = ClapAdapter::new(plugin);
    let bare = save(a.as_plugin());
    assert_eq!(&bare[0..4], SNAPSHOT_MAGIC, "no data: the bare snapshot CLAP always wrote");
    // A session saved before session data existed loads with none.
    let data = handle(&cell);
    data.load(b"before");
    assert!(load(a.as_plugin(), &bare));
    assert!(data.get().is_empty());
    // A damaged record: the parameters load, the data stays empty.
    let plane = encode_params(&INFO, &[0.25]);
    let mut record = encode_record(b"hello");
    record.truncate(record.len() - 1);
    data.load(b"before");
    assert!(load(a.as_plugin(), &join_session(&plane, &record)));
    assert!(data.get().is_empty());
    assert_eq!(decode_record(&record), None);
    let values = decode_session(&INFO, &save(a.as_plugin())).unwrap().values;
    assert_eq!(values, [0.25]);
}
