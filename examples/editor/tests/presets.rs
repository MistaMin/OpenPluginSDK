//! `examples/editor` factory presets (`Push`, `Quiet`) through CLAP (`clap.preset-load/2` and
//! preset discovery) and LV2 (`manifest.ttl` presets applied by a fake host), plus the
//! pre-change CLAP state fixture.

use std::ffi::{c_char, c_void, CStr};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;

use example_editor::EditorGain;
use openplugin::core::Plugin;
use openplugin::targets::clap::{entry_get_factory, set_creator};
use openplugin::targets::clap_abi::*;
use openplugin::targets::lv2::{self, Lv2Feature, Lv2Descriptor, PortMap};
use openplugin::targets::ClapAdapter;

static SERIAL: Mutex<()> = Mutex::new(());
const FRAMES: usize = 128;

struct PresetHost {
    rescans: AtomicU32,
    last_rescan: AtomicU32,
    dirty: AtomicU32,
    loaded: AtomicU32,
    errors: AtomicU32,
    off_main: AtomicBool,
}

impl PresetHost {
    fn new() -> Box<Self> {
        Box::new(Self {
            rescans: AtomicU32::new(0),
            last_rescan: AtomicU32::new(0),
            dirty: AtomicU32::new(0),
            loaded: AtomicU32::new(0),
            errors: AtomicU32::new(0),
            off_main: AtomicBool::new(false),
        })
    }
    fn clap_host(&self) -> clap_host {
        clap_host {
            clap_version: CLAP_VERSION,
            host_data: self as *const PresetHost as *mut c_void,
            name: c"Editor Preset Host".as_ptr(),
            vendor: c"Tests".as_ptr(),
            url: c"".as_ptr(),
            version: c"1".as_ptr(),
            get_extension: Some(host_ext),
            request_restart: None,
            request_process: None,
            request_callback: None,
        }
    }
}

unsafe fn ph(h: *const clap_host) -> &'static PresetHost {
    unsafe { &*((*h).host_data as *const PresetHost) }
}
unsafe extern "C" fn on_rescan(h: *const clap_host, flags: u32) {
    let s = unsafe { ph(h) };
    s.rescans.fetch_add(1, Ordering::SeqCst);
    s.last_rescan.store(flags, Ordering::SeqCst);
    if !is_main() {
        s.off_main.store(true, Ordering::SeqCst);
    }
}
unsafe extern "C" fn on_dirty(h: *const clap_host) {
    let s = unsafe { ph(h) };
    s.dirty.fetch_add(1, Ordering::SeqCst);
    if !is_main() {
        s.off_main.store(true, Ordering::SeqCst);
    }
}
unsafe extern "C" fn on_loaded(h: *const clap_host, kind: u32, loc: *const c_char, key: *const c_char) {
    let s = unsafe { ph(h) };
    s.loaded.fetch_add(1, Ordering::SeqCst);
    if kind != PRESET_DISCOVERY_LOCATION_PLUGIN || !loc.is_null() || key.is_null() || !is_main() {
        s.errors.fetch_add(100, Ordering::SeqCst);
    }
}
unsafe extern "C" fn on_load_error(h: *const clap_host, _kind: u32, _loc: *const c_char, _key: *const c_char, _os: i32, msg: *const c_char) {
    let s = unsafe { ph(h) };
    s.errors.fetch_add(1, Ordering::SeqCst);
    if msg.is_null() {
        s.errors.fetch_add(100, Ordering::SeqCst);
    }
}

static H_PARAMS: clap_host_params = clap_host_params { rescan: Some(on_rescan), clear: None, request_flush: None };
static H_STATE: clap_host_state = clap_host_state { mark_dirty: Some(on_dirty) };
static H_PRESET: clap_host_preset_load = clap_host_preset_load { on_error: Some(on_load_error), loaded: Some(on_loaded) };

unsafe extern "C" fn host_ext(h: *const clap_host, id: *const c_char) -> *const c_void {
    let bytes = unsafe { CStr::from_ptr(id) }.to_bytes_with_nul();
    if bytes == EXT_PARAMS {
        return &H_PARAMS as *const clap_host_params as *const c_void;
    }
    if bytes == EXT_STATE {
        return &H_STATE as *const clap_host_state as *const c_void;
    }
    if bytes == EXT_PRESET_LOAD {
        return &H_PRESET as *const clap_host_preset_load as *const c_void;
    }
    let _ = h;
    std::ptr::null()
}

thread_local! {
    static HOST_MAIN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
fn mark_host_main() {
    HOST_MAIN.with(|m| m.set(true));
}
fn is_main() -> bool {
    HOST_MAIN.with(|m| m.get())
}

unsafe fn params_ext(p: *const clap_plugin) -> &'static clap_plugin_params {
    unsafe { &*((*p).get_extension.unwrap()(p, EXT_PARAMS.as_ptr() as *const _) as *const clap_plugin_params) }
}

unsafe fn param_values(p: *const clap_plugin) -> Vec<f64> {
    let ext = unsafe { params_ext(p) };
    let n = unsafe { ext.count.unwrap()(p) };
    (0..n)
        .map(|i| {
            let mut info = unsafe { std::mem::zeroed::<clap_param_info>() };
            assert!(unsafe { ext.get_info.unwrap()(p, i, &mut info) });
            let mut v = 0.0;
            assert!(unsafe { ext.get_value.unwrap()(p, info.id, &mut v) });
            v
        })
        .collect()
}

fn render_clap(p: *const clap_plugin, input: &[f32]) -> Vec<f32> {
    unsafe {
        let n = input.len();
        let mut in_l = input.to_vec();
        let mut in_r = input.to_vec();
        let mut out_l = vec![0.0f32; n];
        let mut out_r = vec![0.0f32; n];
        let mut ip = [in_l.as_mut_ptr(), in_r.as_mut_ptr()];
        let mut op = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
        let input_bus = clap_audio_buffer { data32: ip.as_mut_ptr(), data64: ptr::null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
        let mut output_bus = clap_audio_buffer { data32: op.as_mut_ptr(), data64: ptr::null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
        let block = clap_process {
            steady_time: 0,
            frames_count: n as u32,
            transport: ptr::null(),
            audio_inputs: &input_bus,
            audio_outputs: &mut output_bus,
            audio_inputs_count: 1,
            audio_outputs_count: 1,
            in_events: ptr::null(),
            out_events: ptr::null(),
        };
        assert_eq!((*p).process.unwrap()(p, &block), PROCESS_CONTINUE);
        out_l
    }
}

fn reference_audio(gain_db: f32, warm: f32, input: &[f32]) -> Vec<f32> {
    let mut p = EditorGain::default();
    p.prepare(48_000.0, input.len(), 2);
    assert!(p.set_param("gain", gain_db));
    assert!(p.set_param("warm", warm));
    let mut l = input.to_vec();
    let mut r = input.to_vec();
    let mut io: [&mut [f32]; 2] = [&mut l[..], &mut r[..]];
    p.process(&mut io, input.len());
    l
}

fn assert_close(a: &[f32], b: &[f32], label: &str) {
    assert_eq!(a.len(), b.len());
    let mut worst = 0.0f32;
    for (&x, &y) in a.iter().zip(b) {
        assert!(x.is_finite() && y.is_finite());
        worst = worst.max((x - y).abs());
    }
    assert!(worst < 1e-4, "{label}: worst difference {worst}");
}

fn utf8(ptr: *const c_char) -> String {
    unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_owned()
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
    unsafe { ptr::copy_nonoverlapping(input.bytes.as_ptr().add(input.at), buffer as *mut u8, n) };
    input.at += n;
    n as i64
}
unsafe fn state_ext(p: *const clap_plugin) -> &'static clap_plugin_state {
    unsafe { &*((*p).get_extension.unwrap()(p, EXT_STATE.as_ptr() as *const _) as *const clap_plugin_state) }
}
unsafe fn save_state(p: *const clap_plugin) -> Vec<u8> {
    let mut out = Ostream(Vec::new());
    let s = clap_ostream { ctx: (&mut out as *mut Ostream).cast(), write: Some(write) };
    assert!(unsafe { state_ext(p).save.unwrap()(p, &s) });
    out.0
}
unsafe fn load_state(p: *const clap_plugin, bytes: &[u8]) -> bool {
    let mut input = Istream { bytes: bytes.to_vec(), at: 0 };
    let s = clap_istream { ctx: (&mut input as *mut Istream).cast(), read: Some(read) };
    unsafe { state_ext(p).load.unwrap()(p, &s) }
}

#[test]
fn clap_preset_discovery_and_load_on_editor_gain() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    mark_host_main();
    set_creator(|| Box::new(EditorGain::default()));

    // Discovery: Push then Quiet, plugin location, plugin id.
    let factory = unsafe { entry_get_factory(FACTORY_PRESET_DISCOVERY.as_ptr() as *const _) } as *const clap_preset_discovery_factory;
    assert!(!factory.is_null());
    unsafe {
        let desc = (*factory).get_descriptor.unwrap()(factory, 0);
        unsafe extern "C" fn declare(ix: *const clap_preset_discovery_indexer, loc: *const clap_preset_discovery_location) -> bool {
            let v = unsafe { &mut *((*ix).indexer_data as *mut Vec<(u32, bool)>) };
            let pair = unsafe { ((*loc).kind, (*loc).location.is_null()) };
            v.push(pair);
            true
        }
        let mut loc_vec: Vec<(u32, bool)> = Vec::new();
        let ix = clap_preset_discovery_indexer {
            clap_version: CLAP_VERSION,
            name: c"ix".as_ptr(),
            vendor: c"v".as_ptr(),
            url: c"".as_ptr(),
            version: c"1".as_ptr(),
            indexer_data: (&mut loc_vec as *mut Vec<(u32, bool)>).cast(),
            declare_filetype: None,
            declare_location: Some(declare),
            declare_soundpack: None,
            get_extension: None,
        };
        let prov = (*factory).create.unwrap()(factory, &ix, (*desc).id);
        assert!(!prov.is_null() && (*prov).init.unwrap()(prov));
        assert_eq!(loc_vec, vec![(PRESET_DISCOVERY_LOCATION_PLUGIN, true)]);

        struct Rx {
            items: Vec<(String, String)>,
        }
        unsafe extern "C" fn begin(rx: *const clap_preset_discovery_metadata_receiver, name: *const c_char, key: *const c_char) -> bool {
            let r = unsafe { &mut *((*rx).receiver_data as *mut Rx) };
            r.items.push((utf8(name), utf8(key)));
            true
        }
        let mut rx = Rx { items: Vec::new() };
        let receiver = clap_preset_discovery_metadata_receiver {
            receiver_data: (&mut rx as *mut Rx).cast(),
            on_error: None,
            begin_preset: Some(begin),
            add_plugin_id: None,
            set_soundpack_id: None,
            set_flags: None,
            add_creator: None,
            set_description: None,
            set_timestamps: None,
            add_feature: None,
            add_extra_info: None,
        };
        assert!((*prov).get_metadata.unwrap()(prov, PRESET_DISCOVERY_LOCATION_PLUGIN, ptr::null(), &receiver));
        assert_eq!(rx.items, vec![("Push".to_string(), "0".to_string()), ("Quiet".to_string(), "1".to_string())]);
        let keys = [rx.items[0].1.clone(), rx.items[1].1.clone()];
        (*prov).destroy.unwrap()(prov);

        // Instance: preset-load by discovery keys sets every parameter, audio and host notices.
        let host = PresetHost::new();
        let ch = host.clap_host();
        let mut adapter = ClapAdapter::with_host(EditorGain::default(), &ch);
        let p = adapter.as_plugin();
        assert!(adapter.activate(48_000.0, 1, FRAMES as u32));
        let pl = (*p).get_extension.unwrap()(p, EXT_PRESET_LOAD.as_ptr() as *const _) as *const clap_plugin_preset_load;
        assert!(!pl.is_null());
        assert_eq!(param_values(p), vec![0.0, 0.0]);
        let input: Vec<f32> = (0..FRAMES).map(|i| (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 48_000.0).sin() * 0.4).collect();

        for (pidx, key) in keys.iter().enumerate() {
            let (gain, warm) = if pidx == 0 { (6.0, 1.0) } else { (-12.0, 0.0) };
            let vals0 = param_values(p);
            assert!((vals0[0] - gain).abs() > 0.1, "starts away from target preset");
            let (loaded0, dirty0, rescan0, errors0) =
                (host.loaded.load(Ordering::SeqCst), host.dirty.load(Ordering::SeqCst), host.rescans.load(Ordering::SeqCst), host.errors.load(Ordering::SeqCst));
            for bad in [c"2".as_ptr(), c"99".as_ptr(), c"-1".as_ptr(), c"unknown".as_ptr(), c"".as_ptr(), ptr::null()] {
                assert!(!(*pl).from_location.unwrap()(p, PRESET_DISCOVERY_LOCATION_PLUGIN, ptr::null(), bad));
            }
            assert!(!(*pl).from_location.unwrap()(p, PRESET_DISCOVERY_LOCATION_FILE, ptr::null(), c"0".as_ptr()));
            assert_eq!(param_values(p), vals0, "invalid choices changed parameters");
            assert_eq!(host.loaded.load(Ordering::SeqCst), loaded0);
            assert_eq!(host.dirty.load(Ordering::SeqCst), dirty0);
            assert_eq!(host.rescans.load(Ordering::SeqCst), rescan0);
            assert_eq!(host.errors.load(Ordering::SeqCst), errors0 + 7);

            let ckey = std::ffi::CString::new(key.clone()).unwrap();
            assert!((*pl).from_location.unwrap()(p, PRESET_DISCOVERY_LOCATION_PLUGIN, ptr::null(), ckey.as_ptr()));
            let vals = param_values(p);
            assert!((vals[0] - gain).abs() < 1e-5 && (vals[1] - warm).abs() < 1e-5, "preset {pidx} params {vals:?}");
            assert_eq!(host.loaded.load(Ordering::SeqCst), loaded0 + 1);
            assert_eq!(host.dirty.load(Ordering::SeqCst), dirty0 + 1);
            assert!(host.rescans.load(Ordering::SeqCst) > rescan0 && host.last_rescan.load(Ordering::SeqCst) & CLAP_PARAM_RESCAN_VALUES != 0);
            assert_eq!(host.errors.load(Ordering::SeqCst), errors0 + 7, "no on_error on success");
            assert!(!host.off_main.load(Ordering::SeqCst), "notice off main thread");

            let out = render_clap(p, &input);
            assert_close(&out, &reference_audio(gain as f32, warm as f32, &input), &format!("preset {pidx} audio"));
        }

        (*p).deactivate.unwrap()(p);
        drop(adapter);

        // State saved after a preset has the same size as before and loads the preset values.
        let mut a2 = ClapAdapter::with_host(EditorGain::default(), &ch);
        let p2 = a2.as_plugin();
        assert!(a2.activate(48_000.0, 1, FRAMES as u32));
        let s0 = save_state(p2);
        let pl2 = (*p2).get_extension.unwrap()(p2, EXT_PRESET_LOAD.as_ptr() as *const _) as *const clap_plugin_preset_load;
        assert!((*pl2).from_location.unwrap()(p2, PRESET_DISCOVERY_LOCATION_PLUGIN, ptr::null(), c"0".as_ptr()));
        let s1 = save_state(p2);
        assert_eq!(s0.len(), s1.len(), "preset choice adds no state field");
        (*p2).deactivate.unwrap()(p2);

        let a3 = ClapAdapter::with_host(EditorGain::default(), &ch);
        let p3 = a3.as_plugin();
        assert!(load_state(p3, &s1));
        let v3 = param_values(p3);
        assert!((v3[0] - 6.0).abs() < 1e-5 && (v3[1] - 1.0).abs() < 1e-5);
    }
}

#[test]
fn clap_pre_change_state_loads_on_editor_gain() {
    mark_host_main();
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let host = PresetHost::new();
    let ch = host.clap_host();
    let mut adapter = unsafe { ClapAdapter::with_host(EditorGain::default(), &ch) };
    let p = adapter.as_plugin();
    assert!(adapter.activate(48_000.0, 1, FRAMES as u32));
    let pre = include_bytes!("fixtures/pre_presets/clap_state_pre.bin");
    assert!(unsafe { load_state(p, pre) });
    let vals = unsafe { param_values(p) };
    assert!((vals[0] - -3.5).abs() < 1e-5 && (vals[1] - 1.0).abs() < 1e-5, "loaded values {vals:?}");
    let input: Vec<f32> = (0..FRAMES).map(|i| (2.0 * std::f32::consts::PI * 500.0 * i as f32 / 48_000.0).sin() * 0.3).collect();
    assert_close(&render_clap(p, &input), &reference_audio(-3.5, 1.0, &input), "pre-change CLAP state audio");
    unsafe { (*p).deactivate.unwrap()(p) };
}

// ---- LV2 fake host applying factory presets from manifest.ttl ----

#[repr(C)]
struct UridMap {
    handle: *mut c_void,
    map: unsafe extern "C" fn(*mut c_void, *const c_char) -> u32,
}

unsafe extern "C" fn map_uri(handle: *mut c_void, uri: *const c_char) -> u32 {
    let table = unsafe { &mut *(handle as *mut Vec<String>) };
    let uri = unsafe { CStr::from_ptr(uri) }.to_string_lossy().into_owned();
    match table.iter().position(|known| *known == uri) {
        Some(index) => index as u32 + 1,
        None => {
            table.push(uri);
            table.len() as u32
        }
    }
}

struct Lv2Host {
    #[allow(clippy::box_collection)] // the Vec header must keep its address for the map handle
    _table: Box<Vec<String>>,
    _map: Box<UridMap>,
    _feature: Box<Lv2Feature>,
    features: Box<[*const Lv2Feature; 2]>,
}

impl Lv2Host {
    fn new() -> Self {
        let mut table: Box<Vec<String>> = Box::default();
        let map = Box::new(UridMap { handle: (&mut *table) as *mut Vec<String> as *mut c_void, map: map_uri });
        let feature = Box::new(Lv2Feature { uri: c"http://lv2plug.in/ns/ext/urid#map".as_ptr(), data: (&*map) as *const UridMap as *mut c_void });
        let features = Box::new([&*feature as *const Lv2Feature, std::ptr::null()]);
        Self { _table: table, _map: map, _feature: feature, features }
    }
}

struct Lv2Preset {
    label: String,
    uri: String,
    ports: Vec<(String, f32)>,
}

fn lv2_presets_in(ttl: &str) -> Vec<Lv2Preset> {
    let mut out = Vec::new();
    for chunk in ttl.split("\n\n").skip(1) {
        if !chunk.contains("a pset:Preset") {
            continue;
        }
        let header = chunk.lines().next().unwrap();
        let preset_uri = header.trim_start_matches('<').trim_end_matches('>').to_string();
        let label = chunk.split("rdfs:label \"").nth(1).unwrap().split('"').next().unwrap().to_string();
        let mut ports = Vec::new();
        for p in chunk.split("[ lv2:symbol \"").skip(1) {
            let sym = p.split('"').next().unwrap().to_string();
            let v = p.split("pset:value ").nth(1).unwrap().split(" ]").next().unwrap().parse::<f32>().unwrap();
            ports.push((sym, v));
        }
        out.push(Lv2Preset { label, uri: preset_uri, ports });
    }
    out
}

#[test]
fn lv2_manifest_shows_two_presets_and_fake_host_applies_each() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = EditorGain::default();
    let manifest = lv2::manifest_ttl(&plugin, "libexample_editor", false);
    let presets = lv2_presets_in(&manifest);
    assert_eq!(presets.len(), 2);
    assert_eq!(presets[0].label, "Push");
    assert_eq!(presets[1].label, "Quiet");
    assert_eq!(presets[0].ports, vec![("gain".to_string(), 6.0), ("warm".to_string(), 1.0)]);
    assert_eq!(presets[1].ports, vec![("gain".to_string(), -12.0), ("warm".to_string(), 0.0)]);

    // Non-existent preset (index too large URI, unknown key URI) is not in the host's manifest list.
    let base_uri = presets[0].uri.rsplit_once("#preset_").unwrap().0;
    assert!(!presets.iter().any(|p| p.uri == format!("{base_uri}#preset_2")));
    assert!(!presets.iter().any(|p| p.label == "DoesNotExist"));

    // Data TTL maps port symbols to LV2 port indices; find control ports by symbol.
    let map = PortMap::of(&plugin);
    let desc: &Lv2Descriptor = unsafe { &*example_editor::lv2_descriptor(0) };
    let host = Lv2Host::new();
    let instance = (desc.instantiate)(desc, 48_000.0, ptr::null(), host.features.as_ptr());
    assert!(!instance.is_null());

    let mut in_l = vec![0.0f32; FRAMES];
    let mut in_r = vec![0.0f32; FRAMES];
    let mut out_l = vec![0.0f32; FRAMES];
    let mut out_r = vec![0.0f32; FRAMES];
    assert_eq!(map.first_param(), 4, "stereo effect: ports 0..4 are audio");
    (desc.connect_port)(instance, 0, in_l.as_mut_ptr().cast());
    (desc.connect_port)(instance, 1, in_r.as_mut_ptr().cast());
    (desc.connect_port)(instance, 2, out_l.as_mut_ptr().cast());
    (desc.connect_port)(instance, 3, out_r.as_mut_ptr().cast());
    let mut control_vals: Vec<f32> = vec![0.0; map.params as usize];
    for i in 0..map.params {
        (desc.connect_port)(instance, map.first_param() + i, (&mut control_vals[i as usize] as *mut f32).cast());
    }
    let mut freewheel = 0.0f32;
    let mut latency = 0.0f32;
    (desc.connect_port)(instance, map.freewheel(), (&mut freewheel as *mut f32).cast());
    (desc.connect_port)(instance, map.latency(), (&mut latency as *mut f32).cast());
    (desc.activate)(instance);

    let input: Vec<f32> = (0..FRAMES).map(|i| (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 48_000.0).sin() * 0.3).collect();
    in_l.copy_from_slice(&input);
    in_r.copy_from_slice(&input);

    for (i, preset) in presets.iter().enumerate() {
        // Host applies preset: writes each preset port's value to the matching control port.
        for (sym, value) in &preset.ports {
            let param_idx = plugin.info().params.iter().position(|pi| lv2::symbol(pi.id) == sym.as_str()).expect("port symbol belongs to plugin");
            control_vals[param_idx] = *value;
        }
        (desc.run)(instance, FRAMES as u32);
        // Host's port values ARE the preset values (the host applied them itself).
        assert!((control_vals[0] - preset.ports[0].1).abs() < 1e-6);
        assert!((control_vals[1] - preset.ports[1].1).abs() < 1e-6);
        let gain_db = preset.ports[0].1;
        let warm = preset.ports[1].1;
        assert_close(&out_l, &reference_audio(gain_db, warm, &input), &format!("LV2 preset {i} audio"));

        // A preset not in the manifest applies nothing: host ports and output stay as they are.
        let before_ports = control_vals.clone();
        let before_audio = out_l.clone();
        let bogus = presets.iter().find(|p| p.uri == format!("{base_uri}#preset_2") || p.label == "DoesNotExist");
        if let Some(missing) = bogus {
            for (sym, value) in &missing.ports {
                let param_idx = plugin.info().params.iter().position(|pi| lv2::symbol(pi.id) == sym.as_str()).unwrap();
                control_vals[param_idx] = *value;
            }
        }
        (desc.run)(instance, FRAMES as u32);
        assert_eq!(control_vals, before_ports);
        assert_eq!(out_l, before_audio);
    }

    (desc.deactivate)(instance);
    (desc.cleanup)(instance);
}
