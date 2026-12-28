//! CLAP factory presets: `clap.preset-load/2`, preset-discovery factory (`PLUGIN` location),
//! refusal of bad keys and wrong value counts, clamped plugin values, state size, and host notices.

mod common;

use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use common::clap_host::{mark_main_thread, ChangeHost};
use openplugin_core::{Category, ParamInfo, Plugin, PluginInfo, Unit};
use openplugin_targets::clap::{entry_get_factory, set_creator};
use openplugin_targets::clap_abi::*;
use openplugin_targets::ClapAdapter;

static SERIAL: Mutex<()> = Mutex::new(());

static PARAMS: [ParamInfo; 3] = [
    ParamInfo::new("level", "Level", 0.0, 1.0, 0.5, Unit::None),
    ParamInfo::new("mix", "Mix", 0.0, 1.0, 0.5, Unit::None),
    ParamInfo::new("depth", "Depth", 0.0, 3.0, 1.0, Unit::None),
];
static INFO: PluginInfo = PluginInfo::new("test.clap.presets", "CLAP Bank", "Tests", "1", Category::Utility, &PARAMS);

fn raw_preset(index: usize) -> Option<&'static [f32]> {
    match index {
        0 => Some(&[0.2, 0.8, 1.0]),
        1 => None,
        2 => Some(&[0.9, 0.1, 3.0]),
        3 => Some(&[0.5]),
        4 => Some(&[99.0, f32::NAN, -2.0]),
        _ => None,
    }
}

fn raw_name(index: usize) -> &'static str {
    match index {
        0 => "Alpha",
        1 => "Missing",
        2 => "Ω Mega",
        3 => "Short",
        4 => "Wild",
        _ => "",
    }
}

fn expected_param(index: usize, value: f32) -> f32 {
    PARAMS[index].clamp(value)
}

struct Bank {
    v: [f32; 3],
    saw_mixed: Arc<AtomicBool>,
    allowed: Vec<[f32; 3]>,
}

impl Bank {
    fn make(saw_mixed: Arc<AtomicBool>) -> Self {
        let mut allowed = vec![[0.5f32, 0.5, 1.0]];
        for raw in [0usize, 2, 4] {
            let src = raw_preset(raw).unwrap();
            allowed.push([expected_param(0, src[0]), expected_param(1, src[1]), expected_param(2, src[2])]);
        }
        Self { v: [0.5, 0.5, 1.0], saw_mixed, allowed }
    }
}

impl Default for Bank {
    fn default() -> Self {
        Self::make(Arc::new(AtomicBool::new(false)))
    }
}

impl Plugin for Bank {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        let Some(i) = PARAMS.iter().position(|p| p.id == id) else { return false };
        self.v[i] = PARAMS[i].clamp(value);
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        PARAMS.iter().position(|p| p.id == id).map(|i| self.v[i])
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        let cur = [self.v[0], self.v[1], self.v[2]];
        if !self.allowed.iter().any(|row| row.iter().zip(&cur).all(|(a, b)| (a - b).abs() < 1e-6)) {
            self.saw_mixed.store(true, Ordering::Release);
        }
        let g = self.v[0] * 0.4 + self.v[1] * 0.3 + self.v[2] * 0.1 + 0.05;
        for ch in io.iter_mut() {
            for s in &mut ch[..frames] {
                *s *= g;
            }
        }
    }
    fn save_state(&mut self) -> Option<Vec<u8>> {
        Some(self.v.iter().flat_map(|f| f.to_le_bytes()).collect())
    }
    fn load_state(&mut self, d: &[u8]) -> bool {
        if d.len() != 12 {
            return false;
        }
        for i in 0..3 {
            let mut b = [0u8; 4];
            b.copy_from_slice(&d[i * 4..i * 4 + 4]);
            self.v[i] = f32::from_le_bytes(b);
        }
        true
    }
    fn preset_count(&self) -> usize {
        5
    }
    fn preset_name(&self, index: usize) -> &'static str {
        raw_name(index)
    }
    fn preset_values(&self, index: usize) -> Option<&'static [f32]> {
        raw_preset(index)
    }
}

static PLAIN_PARAMS: [ParamInfo; 2] = [ParamInfo::new("p0", "P0", 0.0, 1.0, 0.3, Unit::None), ParamInfo::new("p1", "P1", 0.0, 1.0, 0.7, Unit::None)];
static PLAIN_INFO: PluginInfo = PluginInfo::new("test.clap.plain", "Plain", "Tests", "1", Category::Utility, &PLAIN_PARAMS);

struct Plain {
    v: [f32; 2],
}
impl Default for Plain {
    fn default() -> Self {
        Self { v: [0.3, 0.7] }
    }
}
impl Plugin for Plain {
    fn info(&self) -> &'static PluginInfo {
        &PLAIN_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        match id {
            "p0" => self.v[0] = value,
            "p1" => self.v[1] = value,
            _ => return false,
        }
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        match id {
            "p0" => Some(self.v[0]),
            "p1" => Some(self.v[1]),
            _ => None,
        }
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
    fn save_state(&mut self) -> Option<Vec<u8>> {
        Some(vec![1])
    }
    fn load_state(&mut self, _: &[u8]) -> bool {
        true
    }
}

unsafe fn params_ext(p: *const clap_plugin) -> &'static clap_plugin_params {
    unsafe { &*((*p).get_extension.unwrap()(p, EXT_PARAMS.as_ptr() as *const c_char) as *const clap_plugin_params) }
}

unsafe fn preset_ext(p: *const clap_plugin) -> &'static clap_plugin_preset_load {
    let ext = unsafe { (*p).get_extension.unwrap()(p, EXT_PRESET_LOAD.as_ptr() as *const c_char) as *const clap_plugin_preset_load };
    assert!(!ext.is_null());
    unsafe { &*ext }
}

unsafe fn param_ids(p: *const clap_plugin) -> Vec<u32> {
    let ext = unsafe { params_ext(p) };
    let count = unsafe { ext.count.unwrap()(p) };
    (0..count)
        .map(|i| {
            let mut info = unsafe { std::mem::zeroed::<clap_param_info>() };
            assert!(unsafe { ext.get_info.unwrap()(p, i, &mut info) });
            info.id
        })
        .collect()
}

unsafe fn get_values(p: *const clap_plugin) -> Vec<f32> {
    let ext = unsafe { params_ext(p) };
    unsafe { param_ids(p) }
        .into_iter()
        .map(|id| {
            let mut v = 0.0;
            assert!(unsafe { ext.get_value.unwrap()(p, id, &mut v) });
            v as f32
        })
        .collect()
}

unsafe fn from_loc(p: *const clap_plugin, kind: u32, loc: *const c_char, key: *const c_char) -> bool {
    unsafe { (preset_ext(p).from_location.unwrap())(p, kind, loc, key) }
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

unsafe fn save_state(plugin: *const clap_plugin) -> Vec<u8> {
    let ext = unsafe { (*plugin).get_extension.unwrap()(plugin, EXT_STATE.as_ptr() as *const c_char) as *const clap_plugin_state };
    assert!(!ext.is_null());
    let mut out = Ostream(Vec::new());
    let stream = clap_ostream { ctx: (&mut out as *mut Ostream).cast(), write: Some(write) };
    assert!(unsafe { (*ext).save.unwrap()(plugin, &stream) });
    out.0
}

unsafe fn load_state(plugin: *const clap_plugin, bytes: &[u8]) -> bool {
    let ext = unsafe { (*plugin).get_extension.unwrap()(plugin, EXT_STATE.as_ptr() as *const c_char) as *const clap_plugin_state };
    assert!(!ext.is_null());
    let mut input = Istream { bytes: bytes.to_vec(), at: 0 };
    let stream = clap_istream { ctx: (&mut input as *mut Istream).cast(), read: Some(read) };
    unsafe { (*ext).load.unwrap()(plugin, &stream) }
}

// ---- Discovery indexer and receiver ----

#[derive(Default)]
struct IndexerSeen {
    locations: Vec<(u32, u32, bool, String)>,
    filetypes: u32,
}

unsafe extern "C" fn declare_location(ix: *const clap_preset_discovery_indexer, loc: *const clap_preset_discovery_location) -> bool {
    let seen = unsafe { &mut *((*ix).indexer_data as *mut IndexerSeen) };
    if loc.is_null() {
        return false;
    }
    seen.locations.push((
        unsafe { (*loc).kind },
        unsafe { (*loc).flags },
        unsafe { (*loc).location.is_null() },
        unsafe { CStr::from_ptr((*loc).name) }.to_string_lossy().into_owned(),
    ));
    true
}

unsafe extern "C" fn declare_filetype(ix: *const clap_preset_discovery_indexer, _ft: *const clap_preset_discovery_filetype) -> bool {
    let seen = unsafe { &mut *((*ix).indexer_data as *mut IndexerSeen) };
    seen.filetypes += 1;
    true
}

struct ReceiverLog {
    presets: Vec<(String, String)>,
    ids: Vec<(String, String)>,
    stop_after: Option<usize>,
    add_after_stop: u32,
}

unsafe extern "C" fn begin_preset(rx: *const clap_preset_discovery_metadata_receiver, name: *const c_char, key: *const c_char) -> bool {
    let log = unsafe { &mut *((*rx).receiver_data as *mut ReceiverLog) };
    log.presets
        .push((unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned(), unsafe { CStr::from_ptr(key) }.to_string_lossy().into_owned()));
    log.stop_after.is_none_or(|limit| log.presets.len() < limit)
}

unsafe extern "C" fn add_plugin_id(rx: *const clap_preset_discovery_metadata_receiver, id: *const clap_universal_plugin_id) {
    let log = unsafe { &mut *((*rx).receiver_data as *mut ReceiverLog) };
    if log.stop_after.is_some_and(|limit| log.presets.len() >= limit) {
        log.add_after_stop += 1;
    }
    if !id.is_null() {
        log.ids
            .push((unsafe { CStr::from_ptr((*id).abi) }.to_string_lossy().into_owned(), unsafe { CStr::from_ptr((*id).id) }.to_string_lossy().into_owned()));
    }
}

#[test]
fn discovery_lists_plugin_presets_in_order_with_plugin_location() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    set_creator(|| Box::new(Bank::default()));
    let factory = unsafe { entry_get_factory(FACTORY_PRESET_DISCOVERY.as_ptr() as *const c_char) } as *const clap_preset_discovery_factory;
    assert!(!factory.is_null());
    unsafe {
        assert_eq!(entry_get_factory(FACTORY_PRESET_DISCOVERY_COMPAT.as_ptr() as *const c_char), factory as *const c_void);
        assert!(!entry_get_factory(c"clap.plugin-factory".as_ptr()).is_null());
        assert!(entry_get_factory(c"com.example.not-a-factory".as_ptr()).is_null());
        assert_eq!((*factory).count.unwrap()(factory), 1);
        assert!((*factory).get_descriptor.unwrap()(factory, 1).is_null());
        let desc = (*factory).get_descriptor.unwrap()(factory, 0);
        assert!(!desc.is_null());
        assert!(!(*desc).id.is_null() && !(*desc).name.is_null() && !(*desc).vendor.is_null());
        assert_eq!((*desc).clap_version.major, CLAP_VERSION.major);
        // REAPER lists no presets when the provider's id is not the plugin's.
        assert_eq!(CStr::from_ptr((*desc).id), c"test.clap.presets");
        let mut seen = Box::new(IndexerSeen::default());
        let indexer = clap_preset_discovery_indexer {
            clap_version: CLAP_VERSION,
            name: c"Test Indexer".as_ptr(),
            vendor: c"Tests".as_ptr(),
            url: c"".as_ptr(),
            version: c"1".as_ptr(),
            indexer_data: (&mut *seen as *mut IndexerSeen) as *mut c_void,
            declare_filetype: Some(declare_filetype),
            declare_location: Some(declare_location),
            declare_soundpack: None,
            get_extension: None,
        };
        assert!((*factory).create.unwrap()(factory, &indexer, c"wrong.provider.id".as_ptr()).is_null());
        let provider = (*factory).create.unwrap()(factory, &indexer, (*desc).id);
        assert!(!provider.is_null());
        assert!((*provider).init.unwrap()(provider));
        assert!((*provider).get_extension.unwrap()(provider, c"com.example.unknown".as_ptr()).is_null());

        let mut log = ReceiverLog { presets: Vec::new(), ids: Vec::new(), stop_after: None, add_after_stop: 0 };
        let receiver = clap_preset_discovery_metadata_receiver {
            receiver_data: (&mut log as *mut ReceiverLog) as *mut c_void,
            on_error: None,
            begin_preset: Some(begin_preset),
            add_plugin_id: Some(add_plugin_id),
            set_soundpack_id: None,
            set_flags: None,
            add_creator: None,
            set_description: None,
            set_timestamps: None,
            add_feature: None,
            add_extra_info: None,
        };
        assert!((*provider).get_metadata.unwrap()(provider, PRESET_DISCOVERY_LOCATION_PLUGIN, std::ptr::null(), &receiver));
        assert_eq!(
            log.presets,
            vec![
                ("Alpha".to_string(), "0".to_string()),
                ("Ω Mega".to_string(), "1".to_string()),
                ("Short".to_string(), "2".to_string()),
                ("Wild".to_string(), "3".to_string()),
            ]
        );
        assert_eq!(log.ids.len(), 4);
        for (abi, id) in &log.ids {
            assert_eq!(abi, "clap");
            assert_eq!(id, "test.clap.presets");
        }

        log.presets.clear();
        log.ids.clear();
        log.stop_after = Some(1);
        assert!((*provider).get_metadata.unwrap()(provider, PRESET_DISCOVERY_LOCATION_PLUGIN, std::ptr::null(), &receiver));
        assert_eq!(log.presets.len(), 1, "stopped after first begin_preset");
        assert_eq!(log.ids.len(), 0, "add_plugin_id not called after stop");
        assert_eq!(log.add_after_stop, 0, "no metadata callback after begin_preset returned false");

        log.stop_after = None;
        log.presets.clear();
        assert!(!(*provider).get_metadata.unwrap()(provider, PRESET_DISCOVERY_LOCATION_FILE, std::ptr::null(), &receiver));
        assert!(!(*provider).get_metadata.unwrap()(provider, PRESET_DISCOVERY_LOCATION_PLUGIN, c"/tmp/p".as_ptr(), &receiver));
        assert!(log.presets.is_empty());

        (*provider).destroy.unwrap()(provider);
        assert_eq!(seen.locations.len(), 1);
        assert_eq!(seen.locations[0].0, PRESET_DISCOVERY_LOCATION_PLUGIN);
        assert_ne!(seen.locations[0].1 & PRESET_DISCOVERY_IS_FACTORY_CONTENT, 0);
        assert!(seen.locations[0].2, "PLUGIN location must be NULL");
        assert_eq!(seen.filetypes, 0);
    }
}

#[test]
fn preset_load_sets_every_param_tells_host_and_refuses_bad_keys() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    mark_main_thread();
    let host = ChangeHost::new(true);
    let ch = host.clap_host();
    let mut adapter = unsafe { ClapAdapter::with_host(Bank::default(), &ch) };
    let p = adapter.as_plugin();

    unsafe {
        assert_eq!(params_ext(p).count.unwrap()(p) as usize, PARAMS.len(), "no extra parameter added");
        assert!(!(*p).get_extension.unwrap()(p, EXT_PRESET_LOAD_COMPAT.as_ptr() as *const c_char).is_null());
        assert_eq!(get_values(p), vec![0.5, 0.5, 1.0]);

        // Both before activate and after activate.
        assert!(from_loc(p, PRESET_DISCOVERY_LOCATION_PLUGIN, std::ptr::null(), c"0".as_ptr()));
        assert_eq!(get_values(p), vec![0.2, 0.8, 1.0]);
        assert_eq!(host.count(&host.preset_loaded), 1);
        assert_eq!(host.last_loaded_kind.load(Ordering::SeqCst), PRESET_DISCOVERY_LOCATION_PLUGIN);
        assert!(!host.last_loaded_null_key.load(Ordering::SeqCst));
        assert_eq!(host.count(&host.dirty), 1);
        assert!(host.count(&host.rescans) >= 1);
        assert_ne!(host.count(&host.last_rescan_flags) & CLAP_PARAM_RESCAN_VALUES, 0);
        assert_eq!(host.count(&host.preset_errors), 0);
        assert!(!host.off_main.load(Ordering::SeqCst));
    }
    assert!(adapter.activate(48_000.0, 1, 64));
    unsafe {
        assert!(from_loc(p, PRESET_DISCOVERY_LOCATION_PLUGIN, std::ptr::null(), c"Ω Mega".as_ptr()));
        assert_eq!(get_values(p), vec![0.9, 0.1, 3.0]);
        assert!(from_loc(p, PRESET_DISCOVERY_LOCATION_PLUGIN, std::ptr::null(), c"1".as_ptr()));
        assert_eq!(get_values(p), vec![0.9, 0.1, 3.0]);

        // NaN and out-of-range plugin values clamp like openplugin-host.
        assert!(from_loc(p, PRESET_DISCOVERY_LOCATION_PLUGIN, std::ptr::null(), c"3".as_ptr()));
        assert_eq!(get_values(p), vec![1.0, 0.5, 0.0]);

        let saved_before = save_state(p);
        assert!(from_loc(p, PRESET_DISCOVERY_LOCATION_PLUGIN, std::ptr::null(), c"0".as_ptr()));
        let saved_after = save_state(p);
        assert_eq!(saved_before.len(), saved_after.len(), "preset adds nothing to CLAP saved state");
        assert_eq!(get_values(p), vec![0.2, 0.8, 1.0]);
    }

    // Non-existent / refused choices change nothing and send no loaded/rescan/dirty.
    let wrong_len_key = c"2".as_ptr(); // "Short" has 1 value for 3 parameters: refused by HostSession rule
    let bad_keys: Vec<*const c_char> = vec![
        c"4".as_ptr(),
        c"99".as_ptr(),
        c"-1".as_ptr(),
        c"-0".as_ptr(),
        c"+1".as_ptr(),
        c"".as_ptr(),
        c"nope".as_ptr(),
        c"α".as_ptr(),
        wrong_len_key,
        std::ptr::null(),
    ];
    for (n, &key) in bad_keys.iter().enumerate() {
        unsafe {
            let vals = get_values(p);
            let (loaded, dirty, rescans, errors) = (host.count(&host.preset_loaded), host.count(&host.dirty), host.count(&host.rescans), host.count(&host.preset_errors));
            assert!(!from_loc(p, PRESET_DISCOVERY_LOCATION_PLUGIN, std::ptr::null(), key), "bad key #{n} accepted");
            assert_eq!(get_values(p), vals, "params changed by bad key #{n}");
            assert_eq!(host.count(&host.preset_loaded), loaded, "loaded sent on failure");
            assert_eq!(host.count(&host.dirty), dirty, "mark_dirty sent on failure");
            assert_eq!(host.count(&host.rescans), rescans, "rescan sent on failure");
            assert_eq!(host.count(&host.preset_errors), errors + 1, "on_error not called once");
        }
    }
    unsafe {
        for (kind, loc, key) in [
            (PRESET_DISCOVERY_LOCATION_FILE, std::ptr::null(), c"0".as_ptr()),
            (99, std::ptr::null(), c"0".as_ptr()),
            (PRESET_DISCOVERY_LOCATION_PLUGIN, c"someplace".as_ptr(), c"0".as_ptr()),
        ] {
            let vals = get_values(p);
            let errors = host.count(&host.preset_errors);
            assert!(!from_loc(p, kind, loc, key));
            assert_eq!(get_values(p), vals);
            assert_eq!(host.count(&host.preset_errors), errors + 1);
        }
    }
    assert!(!host.off_main.load(Ordering::SeqCst));

    // State saved after choosing a preset loads those parameter values into a fresh instance.
    unsafe {
        assert!(from_loc(p, PRESET_DISCOVERY_LOCATION_PLUGIN, std::ptr::null(), c"1".as_ptr()));
        let state = save_state(p);
        let other = ClapAdapter::with_host(Bank::default(), &ch);
        let p2 = other.as_plugin();
        assert!(load_state(p2, &state));
        assert_eq!(get_values(p2), vec![0.9, 0.1, 3.0]);
    }
    unsafe { (*p).deactivate.unwrap()(p) };

    // A plugin without presets exposes neither preset-load string, adds no parameter.
    let plain_adapter = unsafe { ClapAdapter::with_host(Plain::default(), &ch) };
    let pp = plain_adapter.as_plugin();
    unsafe {
        assert!((*pp).get_extension.unwrap()(pp, EXT_PRESET_LOAD.as_ptr() as *const c_char).is_null());
        assert!((*pp).get_extension.unwrap()(pp, EXT_PRESET_LOAD_COMPAT.as_ptr() as *const c_char).is_null());
        assert_eq!(params_ext(pp).count.unwrap()(pp) as usize, PLAIN_PARAMS.len());
    }
}

#[test]
fn rapid_preset_load_while_audio_runs_has_no_torn_blocks_or_stray_host_calls() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    mark_main_thread();
    let host = ChangeHost::new(true);
    let ch = host.clap_host();
    let saw_mixed = Arc::new(AtomicBool::new(false));
    let mut adapter = unsafe { ClapAdapter::with_host(Bank::make(saw_mixed.clone()), &ch) };
    let p = adapter.as_plugin();
    assert!(adapter.activate(48_000.0, 1, 64));

    let p_addr = p as usize;
    let done = Arc::new(AtomicBool::new(false));
    let blocks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let audio_thread = {
        let done = done.clone();
        let blocks = blocks.clone();
        std::thread::spawn(move || {
            let plugin = p_addr as *const clap_plugin;
            const N: usize = 64;
            let mut in_l = vec![0.5f32; N];
            let mut in_r = vec![0.5f32; N];
            let mut out_l = vec![0.0f32; N];
            let mut out_r = vec![0.0f32; N];
            let mut in_ptrs = [in_l.as_mut_ptr(), in_r.as_mut_ptr()];
            let mut out_ptrs = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
            let input = clap_audio_buffer { data32: in_ptrs.as_mut_ptr(), data64: std::ptr::null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
            let mut output = clap_audio_buffer { data32: out_ptrs.as_mut_ptr(), data64: std::ptr::null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
            let block = clap_process {
                steady_time: 0,
                frames_count: N as u32,
                transport: std::ptr::null(),
                audio_inputs: &input,
                audio_outputs: &mut output,
                audio_inputs_count: 1,
                audio_outputs_count: 1,
                in_events: std::ptr::null(),
                out_events: std::ptr::null(),
            };
            while !done.load(Ordering::Acquire) {
                assert_eq!(unsafe { (*plugin).process.unwrap()(plugin, &block) }, PROCESS_CONTINUE);
                blocks.fetch_add(1, Ordering::Relaxed);
            }
        })
    };

    for i in 0u32.. {
        // A busy machine may start the audio thread late: go on until it ran beside the loads.
        if i >= 3000 && (blocks.load(Ordering::Relaxed) > 20 || audio_thread.is_finished()) {
            break;
        }
        let key = if i % 2 == 0 { c"0".as_ptr() } else { c"1".as_ptr() };
        assert!(unsafe { from_loc(p, PRESET_DISCOVERY_LOCATION_PLUGIN, std::ptr::null(), key) });
        assert!(!unsafe { from_loc(p, PRESET_DISCOVERY_LOCATION_PLUGIN, std::ptr::null(), c"-1".as_ptr()) });
    }
    done.store(true, Ordering::Release);
    audio_thread.join().unwrap();
    assert!(blocks.load(Ordering::Relaxed) > 20, "audio barely ran");
    assert!(!saw_mixed.load(Ordering::Acquire), "a block saw half of two presets");
    assert!(!host.off_main.load(Ordering::SeqCst), "preset-load callbacks ran off main thread");

    // Settle on preset 1 ("Ω Mega": 0.9, 0.1, 3.0): audio gain matches only preset 1.
    assert!(unsafe { from_loc(p, PRESET_DISCOVERY_LOCATION_PLUGIN, std::ptr::null(), c"1".as_ptr()) });
    assert_eq!(unsafe { get_values(p) }, vec![0.9, 0.1, 3.0]);
    let mut in_l = vec![0.25f32; 64];
    let mut in_r = vec![0.25f32; 64];
    let mut out_l = vec![0.0f32; 64];
    let mut out_r = vec![0.0f32; 64];
    let mut in_ptrs = [in_l.as_mut_ptr(), in_r.as_mut_ptr()];
    let mut out_ptrs = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
    let input = clap_audio_buffer { data32: in_ptrs.as_mut_ptr(), data64: std::ptr::null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
    let mut output = clap_audio_buffer { data32: out_ptrs.as_mut_ptr(), data64: std::ptr::null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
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
    assert_eq!(unsafe { (*p).process.unwrap()(p, &block) }, PROCESS_CONTINUE);
    let expected_g = 0.9 * 0.4 + 0.1 * 0.3 + 3.0 * 0.1 + 0.05;
    for &s in &out_l {
        assert!((s - 0.25 * expected_g as f32).abs() < 1e-5, "final audio has a torn preset: {s}");
    }
    unsafe { (*p).deactivate.unwrap()(p) };
}
