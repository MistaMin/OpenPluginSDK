//! Proof of the several-buses work (road map 1.2) for aux outputs, through the
//! entry points of CLAP, LV2 and the shell ABI the VST3, Audio Unit and AAX
//! shells call: a click sent to the second aux output is there, at its sample,
//! and every other bus is silent.

use std::ffi::c_void;

use example_aux_outputs::{DrumOuts, SNARE};
use openplugin::core::Plugin;
use openplugin::targets::clap_abi::*;
use openplugin::targets::lv2::{self, PortMap};
use openplugin::host::shell::{OpAux, OpAuxBus, OpEvent, OpProcess, AUX_ROLE_AUX, EVENT_NOTE_ON as SHELL_NOTE_ON};
use openplugin::targets::ClapAdapter;

const FRAMES: usize = 64;

/// What every format must give for: a main click (key 60) at sample 3, then a
/// Snare click at sample 5, full velocity. The first splits the block.
fn assert_click(main: [&[f32]; 2], kick: &[f32], snare: &[f32]) {
    for frame in 0..FRAMES {
        let main_want = if frame == 3 { 1.0 } else { 0.0 };
        assert_eq!(main[0][frame], main_want, "main left, frame {frame}");
        assert_eq!(main[1][frame], main_want, "main right, frame {frame}");
        assert_eq!(kick[frame], 0.0, "Kick, frame {frame}");
        assert_eq!(snare[frame], if frame == 5 { 1.0 } else { 0.0 }, "Snare, frame {frame}");
    }
}

// ---- CLAP ----

struct Notes(Vec<clap_event_note>);

unsafe extern "C" fn notes_size(list: *const clap_input_events) -> u32 {
    unsafe { &*((*list).ctx as *const Notes) }.0.len() as u32
}

unsafe extern "C" fn notes_get(list: *const clap_input_events, index: u32) -> *const clap_event_header {
    unsafe { &*((*list).ctx as *const Notes) }.0.get(index as usize).map_or(std::ptr::null(), |event| &event.header)
}

fn note_on(time: u32, key: u8) -> clap_event_note {
    let header = clap_event_header { size: std::mem::size_of::<clap_event_note>() as u32, time, space_id: 0, type_: EVENT_NOTE_ON, flags: 0 };
    clap_event_note { header, note_id: -1, port_index: 0, channel: 0, key: i16::from(key), velocity: 1.0 }
}

fn port(data: &mut [*mut f32]) -> clap_audio_buffer {
    clap_audio_buffer { data32: data.as_mut_ptr(), data64: std::ptr::null_mut(), channel_count: data.len() as u32, latency: 0, constant_mask: !0 }
}

#[test]
fn clap_lists_the_buses_and_clicks_on_the_snare_only() {
    let mut adapter = ClapAdapter::new(DrumOuts::default());
    let plugin = adapter.as_plugin();
    let ports = unsafe { &*((*plugin).get_extension.unwrap()(plugin, EXT_AUDIO_PORTS.as_ptr().cast()) as *const clap_plugin_audio_ports) };
    assert_eq!(unsafe { ports.count.unwrap()(plugin, true) }, 0);
    assert_eq!(unsafe { ports.count.unwrap()(plugin, false) }, 3);
    let mut seen = Vec::new();
    for index in 0..3 {
        let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
        assert!(unsafe { ports.get.unwrap()(plugin, index, false, &mut info) });
        let name = unsafe { std::ffi::CStr::from_ptr(info.name.as_ptr()) }.to_str().unwrap().to_owned();
        seen.push((info.id, name, info.channel_count, info.flags & AUDIO_PORT_IS_MAIN != 0));
    }
    assert_eq!(seen, [(0, "Audio Out".to_owned(), 2, true), (1, "Kick".to_owned(), 1, false), (2, "Snare".to_owned(), 1, false)]);
    // The host can use listed buses only: there is no fourth.
    let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
    assert!(!unsafe { ports.get.unwrap()(plugin, 3, false, &mut info) });

    assert!(adapter.activate(48_000.0, 1, FRAMES as u32));
    // Old data in every buffer: what the plugin does not write must come back silent.
    let mut audio = vec![vec![0.5_f32; FRAMES]; 4];
    let pointers: Vec<*mut f32> = audio.iter_mut().map(|channel| channel.as_mut_ptr()).collect();
    let (mut main, mut kick, mut snare) = ([pointers[0], pointers[1]], [pointers[2]], [pointers[3]]);
    let mut outputs = [port(&mut main), port(&mut kick), port(&mut snare)];
    let notes = Notes(vec![note_on(3, 60), note_on(5, SNARE)]);
    let events = clap_input_events { ctx: &notes as *const Notes as *mut c_void, size: Some(notes_size), get: Some(notes_get) };
    let block = clap_process {
        steady_time: 0,
        frames_count: FRAMES as u32,
        transport: std::ptr::null(),
        audio_inputs: std::ptr::null(),
        audio_outputs: outputs.as_mut_ptr(),
        audio_inputs_count: 0,
        audio_outputs_count: 3,
        in_events: &events,
        out_events: std::ptr::null(),
    };
    assert_eq!(unsafe { (*plugin).process.unwrap()(plugin, &block) }, PROCESS_CONTINUE);
    assert_click([&audio[0], &audio[1]], &audio[2], &audio[3]);
    assert_eq!(outputs[2].constant_mask, 0, "a written port is not marked constant");
}

// ---- LV2 ----

#[test]
fn lv2_has_a_port_per_aux_channel_and_clicks_on_the_snare_only() {
    let probe = DrumOuts::default();
    let map = PortMap::of(&probe);
    assert_eq!((map.sidechain, lv2::aux_outputs(&probe)), (0, 2));
    let ttl = lv2::plugin_ttl(&probe, false);
    for (offset, symbol, name) in [(0, "aux_out_1_1", "Kick 1"), (1, "aux_out_2_1", "Snare 1")] {
        let want = format!("lv2:index {} ; lv2:symbol \"{symbol}\" ; lv2:name \"{name}\"", map.aux_out_first() + offset);
        assert!(ttl.contains(&want), "{want} is missing from:\n{ttl}");
    }
    assert!(!ttl.contains("aux_out_3"), "only listed buses get ports");

    lv2::set_creator(|| Box::new(DrumOuts::default()) as Box<dyn Plugin>);
    let desc = unsafe { &*lv2::descriptor(0) };
    let (urid_feature, _map_holder) = urid_map();
    let features = [&urid_feature as *const lv2::Lv2Feature, std::ptr::null()];
    let instance = (desc.instantiate)(desc, 48_000.0, std::ptr::null(), features.as_ptr());
    assert!(!instance.is_null());
    let mut audio = vec![vec![0.5_f32; FRAMES]; 4];
    // An instrument: main out at 0 and 1; the aux outputs follow the latency port.
    for (channel, index) in [0, 1, map.aux_out_first(), map.aux_out_first() + 1].into_iter().enumerate() {
        (desc.connect_port)(instance, index, audio[channel].as_mut_ptr().cast());
    }
    let mut sequence = midi_sequence(&[(3, 60), (5, SNARE)]);
    (desc.connect_port)(instance, map.atom_in().unwrap(), sequence.as_mut_ptr().cast());
    (desc.activate)(instance);
    (desc.run)(instance, FRAMES as u32);
    (desc.cleanup)(instance);
    assert_click([&audio[0], &audio[1]], &audio[2], &audio[3]);
}

const URID_SEQUENCE: u32 = 1;
const URID_MIDI: u32 = 2;
const URID_FRAME_TIME: u32 = 3;

#[repr(C)]
struct UridMap {
    handle: *mut c_void,
    map: extern "C" fn(*mut c_void, *const std::ffi::c_char) -> u32,
}

extern "C" fn map_uri(_handle: *mut c_void, uri: *const std::ffi::c_char) -> u32 {
    match unsafe { std::ffi::CStr::from_ptr(uri) }.to_bytes() {
        b"http://lv2plug.in/ns/ext/atom#Sequence" => URID_SEQUENCE,
        b"http://lv2plug.in/ns/ext/midi#MidiEvent" => URID_MIDI,
        b"http://lv2plug.in/ns/ext/atom#frameTime" => URID_FRAME_TIME,
        other => 100 + other.iter().map(|byte| u32::from(*byte)).sum::<u32>(),
    }
}

fn urid_map() -> (lv2::Lv2Feature, Box<UridMap>) {
    let mut holder = Box::new(UridMap { handle: std::ptr::null_mut(), map: map_uri });
    let feature = lv2::Lv2Feature { uri: c"http://lv2plug.in/ns/ext/urid#map".as_ptr(), data: (&mut *holder as *mut UridMap).cast() };
    (feature, holder)
}

/// An `atom:Sequence` of note-ons (frame, key) at full velocity, 8-byte aligned.
fn midi_sequence(notes: &[(i64, u8)]) -> Vec<u64> {
    let mut bytes = Vec::new();
    let body = 8 + notes.len() * 24;
    bytes.extend_from_slice(&(body as u32).to_ne_bytes());
    bytes.extend_from_slice(&URID_SEQUENCE.to_ne_bytes());
    bytes.extend_from_slice(&URID_FRAME_TIME.to_ne_bytes());
    bytes.extend_from_slice(&0_u32.to_ne_bytes());
    for (frame, key) in notes {
        bytes.extend_from_slice(&frame.to_ne_bytes());
        bytes.extend_from_slice(&3_u32.to_ne_bytes());
        bytes.extend_from_slice(&URID_MIDI.to_ne_bytes());
        bytes.extend_from_slice(&[0x90, *key, 127, 0, 0, 0, 0, 0]);
    }
    bytes.chunks(8).map(|chunk| u64::from_ne_bytes(chunk.try_into().unwrap())).collect()
}

// ---- the shell ABI (VST3, Audio Unit, AAX) ----

fn shell_note(offset: u32, note: u8) -> OpEvent {
    let mut event: OpEvent = unsafe { std::mem::zeroed() };
    event.kind = SHELL_NOTE_ON;
    event.offset = offset;
    event.note = note;
    event.velocity = 127;
    event
}

#[test]
fn shell_lists_the_buses_and_clicks_on_the_snare_only() {
    use example_aux_outputs::*;
    assert_eq!(op_shell_has_bus_list(), 1);
    assert_eq!((op_shell_aux_bus_count(1), op_shell_aux_bus_count(0)), (0, 2));
    let mut bus: OpAuxBus = unsafe { std::mem::zeroed() };
    for (index, name) in ["Kick", "Snare"].into_iter().enumerate() {
        assert_eq!(unsafe { op_shell_aux_bus(0, index as u32, &mut bus) }, 1);
        assert_eq!(std::ffi::CStr::from_bytes_until_nul(&bus.name).unwrap().to_str().unwrap(), name);
        assert_eq!((bus.bus.channels, bus.role), (1, AUX_ROLE_AUX));
    }
    assert_eq!(unsafe { op_shell_aux_bus(0, 2, &mut bus) }, 0, "no third bus");

    let instance = unsafe { op_shell_create(48_000.0, FRAMES as u32, 2) };
    let mut audio = vec![vec![0.5_f32; FRAMES]; 4];
    let pointers: Vec<*mut f32> = audio.iter_mut().map(|channel| channel.as_mut_ptr()).collect();
    let events = [shell_note(3, 60), shell_note(5, SNARE)];
    let mut args: OpProcess = unsafe { std::mem::zeroed() };
    args.struct_size = std::mem::size_of::<OpProcess>() as u32;
    args.frames = FRAMES as u32;
    args.output_channels = 2;
    args.outputs = pointers.as_ptr();
    args.event_count = 2;
    args.events = events.as_ptr();
    let mut aux = OpAux {
        struct_size: std::mem::size_of::<OpAux>() as u32,
        input_channels: 0,
        inputs: std::ptr::null(),
        output_channels: 2,
        outputs: pointers[2..].as_ptr(),
    };
    assert_eq!(unsafe { op_shell_process_aux(instance, &args, &aux) }, 1);
    assert_click([&audio[0], &audio[1]], &audio[2], &audio[3]);

    // A bus the plugin did not list is refused, and nothing is written.
    let extra = [pointers[2], pointers[3], pointers[3]];
    aux.output_channels = 3;
    aux.outputs = extra.as_ptr();
    audio[2].fill(0.5);
    assert_eq!(unsafe { op_shell_process_aux(instance, &args, &aux) }, 0);
    assert!(audio[2].iter().all(|sample| *sample == 0.5));

    // A bus the host switched off (a null channel) is skipped; the other keeps its place.
    let kick_off = [std::ptr::null_mut(), pointers[3]];
    aux.output_channels = 2;
    aux.outputs = kick_off.as_ptr();
    let kick_then_snare = [shell_note(1, KICK), shell_note(5, SNARE)];
    args.events = kick_then_snare.as_ptr();
    audio[3].fill(0.5);
    assert_eq!(unsafe { op_shell_process_aux(instance, &args, &aux) }, 1);
    assert!(audio[2].iter().all(|sample| *sample == 0.5), "the switched-off bus is not written");
    assert_eq!((audio[3][1], audio[3][5]), (0.0, 1.0));
    unsafe { op_shell_destroy(instance) };
}
