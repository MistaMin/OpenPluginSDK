//! Proofs of the sampler example through the format entries: CLAP, LV2 and the
//! shell ABI (VST3, Audio Unit, AAX). Checks sample-offset placement of note
//! events, silence outside zones, pitch bend, `voice-info`, `NOTE_END` and zero
//! allocation on the audio path, using the same harness style as
//! `examples/expression_synth/tests/formats.rs`.

use std::cell::{Cell, RefCell};
use std::ffi::{c_void, CStr};

use example_sampler::{SamplerPlugin, VOICES};
use openplugin::core::{NoteRef, Plugin};
use openplugin::host::shell::{self, OpEvent, OpProcess};
use openplugin::targets::clap_abi::*;
use openplugin::targets::lv2::{self, Lv2Feature, PortMap};
use openplugin::targets::ClapAdapter;
use openplugin_testing::tone_amplitude;

openplugin_testing::install_allocator!();

const FRAMES: usize = 512;
const RATE: f64 = 48_000.0;

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, &v| m.max(v.abs()))
}

// ---- CLAP -----------------------------------------------------------------------

#[derive(Clone, Copy)]
#[repr(C, align(8))]
struct Slot([u8; 64]);

impl Slot {
    fn of<T>(event: &T) -> Self {
        assert!(std::mem::size_of::<T>() <= 64);
        let mut slot = Slot([0; 64]);
        unsafe { std::ptr::copy_nonoverlapping(event as *const T as *const u8, slot.0.as_mut_ptr(), std::mem::size_of::<T>()) };
        slot
    }
}

struct Events {
    slots: Vec<Slot>,
    list: clap_input_events,
}

unsafe extern "C" fn events_size(list: *const clap_input_events) -> u32 {
    unsafe { (*((*list).ctx as *const Vec<Slot>)).len() as u32 }
}

unsafe extern "C" fn events_get(list: *const clap_input_events, index: u32) -> *const clap_event_header {
    let slots = unsafe { &*((*list).ctx as *const Vec<Slot>) };
    slots.get(index as usize).map_or(std::ptr::null(), |s| s.0.as_ptr() as *const clap_event_header)
}

impl Events {
    fn new(slots: Vec<Slot>) -> Box<Self> {
        let mut events = Box::new(Self { slots, list: clap_input_events { ctx: std::ptr::null_mut(), size: Some(events_size), get: Some(events_get) } });
        events.list.ctx = (&mut events.slots) as *mut Vec<Slot> as *mut c_void;
        events
    }
}

fn header_at(type_: u16, size: usize, time: usize) -> clap_event_header {
    clap_event_header { size: size as u32, time: time as u32, space_id: 0, type_, flags: 0 }
}

fn note_at(type_: u16, time: usize, id: i32, channel: i16, key: i16, velocity: f64) -> Slot {
    Slot::of(&clap_event_note { header: header_at(type_, std::mem::size_of::<clap_event_note>(), time), note_id: id, port_index: 0, channel, key, velocity })
}

fn midi_at(time: usize, data: [u8; 3]) -> Slot {
    Slot::of(&clap_event_midi { header: header_at(EVENT_MIDI, std::mem::size_of::<clap_event_midi>(), time), port_index: 0, data })
}

struct Clap {
    adapter: ClapAdapter<SamplerPlugin>,
    plugin: *const clap_plugin,
    left: Box<[f32; FRAMES]>,
    right: Box<[f32; FRAMES]>,
    ptrs: Box<[*mut f32; 2]>,
}

impl Clap {
    fn new() -> Self {
        let mut adapter = ClapAdapter::new(SamplerPlugin::default());
        let plugin = adapter.as_plugin();
        assert!(unsafe { (*plugin).init.unwrap()(plugin) });
        assert!(adapter.activate(RATE, 1, FRAMES as u32));
        assert!(unsafe { (*plugin).start_processing.unwrap()(plugin) });
        let mut left = Box::new([0.0; FRAMES]);
        let mut right = Box::new([0.0; FRAMES]);
        let ptrs = Box::new([left.as_mut_ptr(), right.as_mut_ptr()]);
        Self { adapter, plugin, left, right, ptrs }
    }

    fn ext<T>(&self, id: &CStr) -> *const T {
        unsafe { (*self.plugin).get_extension.unwrap()(self.plugin, id.as_ptr()) as *const T }
    }

    fn block_out(&mut self, events: &Events, out: *const clap_output_events) -> i32 {
        let mut output = clap_audio_buffer { data32: self.ptrs.as_mut_ptr(), data64: std::ptr::null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
        let process = clap_process {
            steady_time: 0,
            frames_count: FRAMES as u32,
            transport: std::ptr::null(),
            audio_inputs: std::ptr::null(),
            audio_outputs: &mut output,
            audio_inputs_count: 0,
            audio_outputs_count: 1,
            in_events: &events.list,
            out_events: out,
        };
        let _ = (&self.adapter, &self.left, &self.right);
        unsafe { (*self.plugin).process.unwrap()(self.plugin, &process) }
    }

    fn block(&mut self, events: &Events) -> i32 {
        self.block_out(events, std::ptr::null())
    }
}

struct Out {
    ends: RefCell<Vec<(u32, NoteRef)>>,
    others: Cell<usize>,
    list: clap_output_events,
}

unsafe extern "C" fn out_push(list: *const clap_output_events, event: *const clap_event_header) -> bool {
    let out = unsafe { &*((*list).ctx as *const Out) };
    let header = unsafe { &*event };
    if header.type_ != EVENT_NOTE_END {
        out.others.set(out.others.get() + 1);
        return true;
    }
    assert_eq!(header.size as usize, std::mem::size_of::<clap_event_note>());
    let note = unsafe { &*(event as *const clap_event_note) };
    let mut ends = out.ends.borrow_mut();
    if ends.len() == ends.capacity() {
        return false;
    }
    ends.push((header.time, NoteRef::new(note.note_id, note.port_index, note.channel, note.key)));
    true
}

impl Out {
    fn new() -> Box<Self> {
        let mut out = Box::new(Self {
            ends: RefCell::new(Vec::with_capacity(128)),
            others: Cell::new(0),
            list: clap_output_events { ctx: std::ptr::null_mut(), try_push: Some(out_push) },
        });
        out.list.ctx = (&*out) as *const Out as *mut c_void;
        out
    }
}

#[test]
fn clap_note_events_land_on_header_time_and_outside_key_is_silent() {
    let mut clap = Clap::new();
    let time = 73usize;
    let vel = 0.8;
    let events = Events::new(vec![note_at(EVENT_NOTE_ON, time, 7, 0, 45, vel)]);
    assert_eq!(clap.block(&events), PROCESS_CONTINUE);
    assert!(clap.left[..time].iter().all(|&s| s == 0.0), "sound before CLAP event header.time {time}");
    assert!(peak(&clap.left[time..]) > 0.01, "no sound after CLAP event header.time");

    // Direct render of the same note at offset 73 gives the same samples.
    let mut direct = SamplerPlugin::default();
    direct.prepare(RATE as f32, FRAMES, 2);
    let vel_u8 = (vel * 127.0).round() as u8;
    direct.note_on(time, 45, vel_u8);
    let (mut dl, mut dr) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    direct.process(&mut [&mut dl, &mut dr], FRAMES);
    assert_eq!(&clap.left[..], &dl[..], "CLAP block with header.time differs from direct offset render");
    assert_eq!(&clap.right[..], &dr[..]);

    // Note outside every zone through CLAP: silent block.
    let mut clap2 = Clap::new();
    let outside = Events::new(vec![note_at(EVENT_NOTE_ON, 0, 9, 0, 120, 0.8), note_at(EVENT_NOTE_ON, 10, 10, 0, 10, 0.8)]);
    assert_eq!(clap2.block(&outside), PROCESS_CONTINUE);
    assert!(clap2.left.iter().all(|&s| s == 0.0) && clap2.right.iter().all(|&s| s == 0.0));
}

#[test]
fn clap_voice_info_pitch_bend_and_note_end() {
    let mut clap = Clap::new();
    let ext = clap.ext::<clap_plugin_voice_info>(c"clap.voice-info");
    assert!(!ext.is_null());
    let mut info = clap_voice_info { voice_count: 0, voice_capacity: 0, flags: 0 };
    assert!(unsafe { (*ext).get.unwrap()(clap.plugin, &mut info) });
    assert_eq!(info.voice_count as usize, VOICES);
    assert_eq!(info.voice_capacity as usize, VOICES);

    // Note 60 in soft zone (vel 0.5 -> 64 <= 95): pad fundamental = (48000/92) * 0.5 Hz at note 60.
    let f_note = (48_000.0 / 92.0) * 0.5;
    let mut audio = Vec::new();
    let on = Events::new(vec![note_at(EVENT_NOTE_ON, 0, 42, 0, 60, 0.5)]);
    assert_eq!(clap.block(&on), PROCESS_CONTINUE);
    for _ in 0..16 {
        clap.block(&Events::new(Vec::new()));
        audio.extend_from_slice(&clap.left[..]);
    }
    let before = &audio[1024..];
    let amp_base = tone_amplitude(before, f_note, RATE).unwrap_or(0.0);
    assert!(amp_base > 0.05, "expected pad fundamental missing before bend: {amp_base}");

    // Pitch bend max via CLAP MIDI event at sample offset 0: +2 semitones.
    let bend = Events::new(vec![midi_at(0, [0xE0, 0x7F, 0x7F])]);
    clap.block(&bend);
    let mut bent_audio = Vec::new();
    for _ in 0..16 {
        clap.block(&Events::new(Vec::new()));
        bent_audio.extend_from_slice(&clap.left[..]);
    }
    let f_bent_expected = f_note * 2f64.powf(2.0 / 12.0);
    let amp_bent = tone_amplitude(&bent_audio[1024..], f_bent_expected, RATE).unwrap_or(0.0);
    let amp_old_after = tone_amplitude(&bent_audio[1024..], f_note, RATE).unwrap_or(0.0);
    assert!(amp_bent > 0.05, "bent fundamental missing: {amp_bent}");
    assert!(amp_old_after < amp_bent * 0.2, "pitch did not move on MIDI bend: old {amp_old_after}, new {amp_bent}");

    // Note end: release note 42 (another note, key 45 on its own voice) -> one NOTE_END with id and key.
    let mut clap = Clap::new();
    let out = Out::new();
    let n_on = Events::new(vec![note_at(EVENT_NOTE_ON, 0, 42, 0, 45, 0.8), note_at(EVENT_NOTE_ON, 5, 43, 0, 46, 0.8)]);
    assert_eq!(clap.block_out(&n_on, &out.list), PROCESS_CONTINUE);
    let n_off = Events::new(vec![note_at(EVENT_NOTE_OFF, 3, 42, 0, 45, 0.0)]);
    assert_eq!(clap.block_out(&n_off, &out.list), PROCESS_CONTINUE);
    let quiet = Events::new(Vec::new());
    for _ in 0..120 {
        if !out.ends.borrow().is_empty() {
            break;
        }
        assert_eq!(clap.block_out(&quiet, &out.list), PROCESS_CONTINUE);
    }
    for _ in 0..20 {
        assert_eq!(clap.block_out(&quiet, &out.list), PROCESS_CONTINUE);
    }
    assert_eq!(out.ends.borrow().len(), 1, "expected one NOTE_END, got {:?}", *out.ends.borrow());
    let (_, end) = out.ends.borrow()[0];
    assert_eq!((end.id, end.key), (42, 45));
    assert_eq!(out.others.get(), 0);
}

// ---- LV2 ------------------------------------------------------------------------

#[repr(C)]
struct UridMap {
    handle: *mut c_void,
    map: unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char) -> u32,
}

unsafe extern "C" fn map_uri(handle: *mut c_void, uri: *const std::ffi::c_char) -> u32 {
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

struct Lv2 {
    desc: &'static lv2::Lv2Descriptor,
    instance: *mut c_void,
    #[allow(clippy::box_collection)]
    table: Box<Vec<String>>,
    _map: Box<UridMap>,
    _feature: Box<Lv2Feature>,
    _features: Box<[*const Lv2Feature; 2]>,
    audio: Box<[[f32; FRAMES]; 2]>,
    controls: Box<[f32; 8]>,
    atom: Box<[u64; 512]>,
}

impl Lv2 {
    fn new() -> Self {
        let mut table: Box<Vec<String>> = Box::default();
        let map = Box::new(UridMap { handle: (&mut *table) as *mut Vec<String> as *mut c_void, map: map_uri });
        let feature = Box::new(Lv2Feature { uri: c"http://lv2plug.in/ns/ext/urid#map".as_ptr(), data: (&*map) as *const UridMap as *mut c_void });
        let features = Box::new([&*feature as *const Lv2Feature, std::ptr::null()]);
        let desc = unsafe { &*example_sampler::lv2_descriptor(0) };
        let instance = (desc.instantiate)(desc, RATE, std::ptr::null(), features.as_ptr());
        assert!(!instance.is_null());
        let mut rig = Self {
            desc,
            instance,
            table,
            _map: map,
            _feature: feature,
            _features: features,
            audio: Box::new([[0.0; FRAMES]; 2]),
            controls: Box::new([-6.0, 0.005, 0.2, 0.0, 0.0, 0.0, 0.0, 0.0]),
            atom: Box::new([0; 512]),
        };
        let ports = PortMap::of(&SamplerPlugin::default());
        (desc.connect_port)(instance, 0, rig.audio[0].as_mut_ptr().cast());
        (desc.connect_port)(instance, 1, rig.audio[1].as_mut_ptr().cast());
        for k in 0..3 {
            (desc.connect_port)(instance, ports.first_param() + k as u32, (&mut rig.controls[k] as *mut f32).cast());
        }
        (desc.connect_port)(instance, ports.freewheel(), (&mut rig.controls[3] as *mut f32).cast());
        (desc.connect_port)(instance, ports.latency(), (&mut rig.controls[4] as *mut f32).cast());
        (desc.connect_port)(instance, ports.atom_in().expect("an atom input"), rig.atom.as_mut_ptr().cast());
        (desc.activate)(instance);
        rig
    }

    fn urid(&mut self, uri: &str) -> u32 {
        let c = std::ffi::CString::new(uri).unwrap();
        unsafe { map_uri((&mut *self.table) as *mut Vec<String> as *mut c_void, c.as_ptr()) }
    }

    fn sequence(&mut self, messages: &[[u8; 3]]) {
        let sequence = self.urid("http://lv2plug.in/ns/ext/atom#Sequence");
        let kind = self.urid("http://lv2plug.in/ns/ext/midi#MidiEvent");
        let mut body = Vec::new();
        for m in messages {
            body.extend_from_slice(&0i64.to_ne_bytes());
            body.extend_from_slice(&3u32.to_ne_bytes());
            body.extend_from_slice(&kind.to_ne_bytes());
            body.extend_from_slice(m);
            body.resize(body.len().div_ceil(8) * 8, 0);
        }
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(8 + body.len() as u32).to_ne_bytes());
        bytes.extend_from_slice(&sequence.to_ne_bytes());
        bytes.extend_from_slice(&[0u8; 8]);
        bytes.extend_from_slice(&body);
        let dst = unsafe { std::slice::from_raw_parts_mut(self.atom.as_mut_ptr() as *mut u8, 512 * 8) };
        dst.fill(0);
        dst[..bytes.len()].copy_from_slice(&bytes);
    }

    fn run(&mut self) {
        (self.desc.run)(self.instance, FRAMES as u32);
    }
}

impl Drop for Lv2 {
    fn drop(&mut self) {
        (self.desc.deactivate)(self.instance);
        (self.desc.cleanup)(self.instance);
    }
}

#[test]
fn lv2_midi_plays_and_releases_and_bends() {
    let mut lv = Lv2::new();
    lv.sequence(&[[0x90, 45, 100], [0x90, 120, 100]]);
    lv.run();
    assert!(peak(&lv.audio[0]) > 0.01, "LV2 note-on made no sound");
    assert_eq!(lv.audio[0], lv.audio[1]); // key 45 plays mono reed zone

    lv.sequence(&[[0xE0, 0x7F, 0x7F]]); // pitch bend does not crash or stop voice
    lv.run();
    assert!(peak(&lv.audio[0]) > 0.01);
    assert!(lv.audio[0].iter().all(|v| v.is_finite()));

    lv.sequence(&[[0x80, 45, 0], [0x80, 120, 0]]);
    for _ in 0..40 {
        lv.run();
    }
    assert!(peak(&lv.audio[0]) < 1e-4, "LV2 release did not decay to silence: {}", peak(&lv.audio[0]));
}

// ---- Shell ABI ------------------------------------------------------------------

struct Shell {
    instance: *mut c_void,
    out: Box<[[f32; FRAMES]; 2]>,
}

impl Shell {
    fn new() -> Self {
        let instance = unsafe { example_sampler::op_shell_create(RATE, FRAMES as u32, 2) };
        assert!(!instance.is_null());
        Self { instance, out: Box::new([[0.0; FRAMES]; 2]) }
    }

    fn block(&mut self, events: &[OpEvent]) -> u32 {
        let outputs = [self.out[0].as_mut_ptr(), self.out[1].as_mut_ptr()];
        let args = OpProcess {
            struct_size: std::mem::size_of::<OpProcess>() as u32,
            frames: FRAMES as u32,
            inputs: std::ptr::null(),
            input_channels: 0,
            output_channels: 2,
            outputs: outputs.as_ptr(),
            sidechain: std::ptr::null(),
            sidechain_channels: 0,
            event_count: events.len() as u32,
            events: events.as_ptr(),
            transport: std::ptr::null(),
        };
        unsafe { example_sampler::op_shell_process_events(self.instance, &args) }
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        unsafe { example_sampler::op_shell_destroy(self.instance) };
    }
}

#[test]
fn shell_events_land_on_offset_and_bend() {
    let mut s = Shell::new();
    let on = OpEvent { kind: shell::EVENT_NOTE_ON, offset: 41, channel: 0, note: 45, velocity: 100, ..OpEvent::default() };
    assert_eq!(s.block(&[on]), 1);
    assert!(s.out[0][..41].iter().all(|&v| v == 0.0), "shell note sounded before offset 41");
    assert!(peak(&s.out[0][41..]) > 0.01, "shell note silent after offset 41");

    // Outside-zone key in a fresh shell is silent.
    let mut s2 = Shell::new();
    let bad = OpEvent { kind: shell::EVENT_NOTE_ON, offset: 0, channel: 0, note: 10, velocity: 100, ..OpEvent::default() };
    assert_eq!(s2.block(&[bad]), 1);
    assert!(s2.out[0].iter().all(|&v| v == 0.0));

    // Pitch bend via shell MIDI event.
    let bend = OpEvent { kind: shell::EVENT_MIDI, offset: 10, midi: [0xE0, 0x7F, 0x7F, 0], ..OpEvent::default() };
    assert_eq!(s.block(&[bend]), 1);
    assert!(s.out[0].iter().all(|v| v.is_finite()) && peak(&s.out[0]) > 0.01);
}

// ---- No allocation on audio paths and through map swap on plugin -----------------

#[test]
fn format_audio_paths_do_not_allocate() {
    assert!(openplugin_testing::alloc::is_installed());

    let mut clap = Clap::new();
    let notes = Events::new(vec![note_at(EVENT_NOTE_ON, 3, 1, 0, 45, 0.8), note_at(EVENT_NOTE_ON, 9, 2, 0, 72, 0.5)]);
    let busy = Events::new(vec![
        note_at(EVENT_NOTE_ON, 17, 3, 1, 65, 0.7),
        midi_at(5, [0xE1, 0x10, 0x50]),
        note_at(EVENT_NOTE_OFF, 30, 1, 0, 45, 0.0),
        midi_at(12, [0xB1, 64, 100]),
        midi_at(40, [0xB1, 64, 0]),
    ]);
    let quiet = Events::new(Vec::new());
    let out = Out::new();
    let (_, ccounts) = openplugin_testing::alloc::measure(|| {
        for _ in 0..4 {
            assert_eq!(clap.block_out(&notes, &out.list), PROCESS_CONTINUE);
            assert_eq!(clap.block_out(&busy, &out.list), PROCESS_CONTINUE);
        }
        for _ in 0..60 {
            assert_eq!(clap.block_out(&quiet, &out.list), PROCESS_CONTINUE);
        }
    });
    assert_eq!((ccounts.allocs, ccounts.frees), (0, 0), "CLAP allocated or freed");

    let mut lv = Lv2::new();
    lv.sequence(&[[0x90, 45, 100], [0x90, 72, 60]]);
    let (_, lcounts) = openplugin_testing::alloc::measure(|| {
        for _ in 0..12 {
            lv.run();
        }
    });
    assert_eq!((lcounts.allocs, lcounts.frees), (0, 0), "LV2 allocated or freed");

    let mut s = Shell::new();
    let events = [
        OpEvent { kind: shell::EVENT_NOTE_ON, offset: 3, channel: 0, note: 45, velocity: 100, ..OpEvent::default() },
        OpEvent { kind: shell::EVENT_NOTE_ON, offset: 11, channel: 1, note: 72, velocity: 110, ..OpEvent::default() },
        OpEvent { kind: shell::EVENT_MIDI, offset: 20, midi: [0xE0, 0x40, 0x60, 0], ..OpEvent::default() },
        OpEvent { kind: shell::EVENT_NOTE_OFF, offset: 30, channel: 0, note: 45, velocity: 0, ..OpEvent::default() },
    ];
    let (_, scounts) = openplugin_testing::alloc::measure(|| {
        for _ in 0..8 {
            assert_eq!(s.block(&events), 1);
        }
    });
    assert_eq!((scounts.allocs, scounts.frees), (0, 0), "shell allocated or freed");

    // Map swap on the plugin while processing: 0 allocations and 0 frees on this thread.
    let mut plugin = SamplerPlugin::default();
    plugin.prepare(48_000.0, FRAMES, 2);
    let new_zones: Vec<_> = example_sampler::default_zones()
        .into_iter()
        .map(|mut z| {
            z.gain = 0.4;
            z
        })
        .collect();
    plugin.set_zones(new_zones).unwrap();
    let mut l = vec![0.0f32; FRAMES];
    let mut r = vec![0.0f32; FRAMES];
    let (_, mcounts) = openplugin_testing::alloc::measure(|| {
        for _ in 0..16 {
            plugin.process(&mut [&mut l, &mut r], FRAMES);
        }
    });
    assert_eq!((mcounts.allocs, mcounts.frees), (0, 0), "plugin process around map swap allocated/freed");
}
