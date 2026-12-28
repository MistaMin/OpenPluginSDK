//! A plugin's MIDI output, three-byte and long, leaves every kind of block at the sample it was
//! sent: 32-bit, 64-bit, and with a bus list, through the CLAP entry and through the shell ABI.
//! A plugin with a bus list is offered as 32-bit: its further buses have no 64-bit call.

use std::ffi::c_void;

use openplugin_core::midi::LongQueue;
use openplugin_core::{BusInfo, BusList, Category, NotePorts, Plugin, PluginInfo, SpeakerLayout};
use openplugin_targets::clap_abi::*;
use openplugin_host::shell::{self, OpAux, OpEvent, OpMidiEvent, OpProcess, OpProcess64};
use openplugin_targets::ClapAdapter;

const FRAMES: usize = 64;
const CC: [u8; 3] = [0xB0, 1, 2];
const SYSEX: [u8; 5] = [0xF0, 0x7E, 0x01, 0x02, 0xF7];

static INFO: PluginInfo = PluginInfo::new("com.opengrid.test.midi-out-paths", "Echo", "Test", "1.0.0", Category::Utility, &[]);
static LIST: BusList = BusList::new(&[], &[BusInfo::aux("aux", SpeakerLayout::Mono)]);

/// Sends every message back at the offset of the call it came in.
#[derive(Default)]
struct Echo<const WIDE: bool, const LISTED: bool> {
    short: Option<(u32, [u8; 3])>,
    long: LongQueue,
    read: usize,
}

impl<const WIDE: bool, const LISTED: bool> Plugin for Echo<WIDE, LISTED> {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn note_ports(&self) -> NotePorts {
        NotePorts { input: true, output: true }
    }
    fn supports_f64(&self) -> bool {
        WIDE
    }
    fn bus_list(&self) -> Option<&'static BusList> {
        LISTED.then_some(&LIST)
    }
    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        self.short = Some((offset as u32, msg));
    }
    fn midi_long(&mut self, offset: usize, msg: &[u8]) {
        self.long.push(offset as u32, msg);
    }
    fn pull_midi(&mut self) -> Option<(u32, [u8; 3])> {
        self.short.take()
    }
    fn pull_midi_long(&mut self) -> Option<(u32, &[u8])> {
        if self.read >= self.long.len() {
            self.long.clear();
            self.read = 0;
            return None;
        }
        self.read += 1;
        self.long.get(self.read - 1)
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
}

/// The host's two input events: `CC` at sample 10 and `SYSEX` at sample 40.
struct Events {
    short: clap_event_midi,
    long: clap_event_midi_sysex,
}

unsafe extern "C" fn size(_: *const clap_input_events) -> u32 {
    2
}

unsafe extern "C" fn get(list: *const clap_input_events, index: u32) -> *const clap_event_header {
    let events = unsafe { &*((*list).ctx as *const Events) };
    if index == 0 { &events.short.header } else { &events.long.header }
}

/// What the plugin pushed: the sample and the first status byte.
unsafe extern "C" fn try_push(list: *const clap_output_events, event: *const clap_event_header) -> bool {
    let sent = unsafe { &mut *((*list).ctx as *mut Vec<(u32, u8)>) };
    let header = unsafe { &*event };
    match header.type_ {
        EVENT_MIDI => sent.push((header.time, unsafe { (*(event as *const clap_event_midi)).data[0] })),
        EVENT_MIDI_SYSEX => sent.push((header.time, unsafe { *(*(event as *const clap_event_midi_sysex)).buffer })),
        _ => {}
    }
    true
}

/// One CLAP block on `f32` or `f64` buffers: the status and what came out.
fn clap_block<const WIDE: bool, const LISTED: bool>(wide: bool) -> (i32, Vec<(u32, u8)>) {
    let mut adapter = ClapAdapter::new(Echo::<WIDE, LISTED>::default());
    let plugin = adapter.as_plugin();
    assert!(adapter.activate(48_000.0, 1, FRAMES as u32));
    let header = |time, type_, size: usize| clap_event_header { size: size as u32, time, space_id: 0, type_, flags: 0 };
    let events = Events {
        short: clap_event_midi { header: header(10, EVENT_MIDI, size_of::<clap_event_midi>()), port_index: 0, data: CC },
        long: clap_event_midi_sysex {
            header: header(40, EVENT_MIDI_SYSEX, size_of::<clap_event_midi_sysex>()),
            port_index: 0,
            buffer: SYSEX.as_ptr(),
            size: SYSEX.len() as u32,
        },
    };
    let mut sent: Vec<(u32, u8)> = Vec::new();
    let input = clap_input_events { ctx: &events as *const Events as *mut c_void, size: Some(size), get: Some(get) };
    let output = clap_output_events { ctx: &mut sent as *mut Vec<(u32, u8)> as *mut c_void, try_push: Some(try_push) };
    let (mut narrow, mut doubles) = ([[0.0_f32; FRAMES]; 2], [[0.0_f64; FRAMES]; 2]);
    let mut ptr32 = narrow.each_mut().map(|channel| channel.as_mut_ptr());
    let mut ptr64 = doubles.each_mut().map(|channel| channel.as_mut_ptr());
    let mut main = clap_audio_buffer {
        data32: if wide { std::ptr::null_mut() } else { ptr32.as_mut_ptr() },
        data64: if wide { ptr64.as_mut_ptr() } else { std::ptr::null_mut() },
        channel_count: 2,
        latency: 0,
        constant_mask: 0,
    };
    let block = clap_process {
        steady_time: 0,
        frames_count: FRAMES as u32,
        transport: std::ptr::null(),
        audio_inputs: std::ptr::null(),
        audio_outputs: &mut main,
        audio_inputs_count: 0,
        audio_outputs_count: 1,
        in_events: &input,
        out_events: &output,
    };
    let status = unsafe { (*plugin).process.unwrap()(plugin, &block) };
    (status, sent)
}

/// The same block through the shell ABI: `f32`, `f64`, or `f32` with the further output.
#[derive(Clone, Copy, PartialEq)]
enum Call {
    Narrow,
    Wide,
    Aux,
}

fn shell_block<const WIDE: bool, const LISTED: bool>(call: Call) -> Vec<(u32, u8)> {
    let instance = shell::create::<Echo<WIDE, LISTED>>(48_000.0, FRAMES as u32, 2);
    let handle = unsafe { shell::midi_long_in(instance, SYSEX.as_ptr(), SYSEX.len() as u32) };
    let events = [
        OpEvent { offset: 10, kind: shell::EVENT_MIDI, midi: [CC[0], CC[1], CC[2], 0], ..OpEvent::default() },
        OpEvent { offset: 40, kind: shell::EVENT_MIDI_LONG, index: handle, ..OpEvent::default() },
    ];
    let (mut narrow, mut doubles) = ([[0.0_f32; FRAMES]; 3], [[0.0_f64; FRAMES]; 2]);
    let ptr32 = narrow.each_mut().map(|channel| channel.as_mut_ptr());
    let ptr64 = doubles.each_mut().map(|channel| channel.as_mut_ptr());
    let args = OpProcess {
        struct_size: size_of::<OpProcess>() as u32,
        frames: FRAMES as u32,
        inputs: std::ptr::null(),
        input_channels: 0,
        output_channels: 2,
        outputs: ptr32.as_ptr(),
        sidechain: std::ptr::null(),
        sidechain_channels: 0,
        event_count: 2,
        events: events.as_ptr(),
        transport: std::ptr::null(),
    };
    let ran = match call {
        Call::Narrow => unsafe { shell::process_events(instance, &args) },
        Call::Wide => {
            let wide = OpProcess64 {
                struct_size: size_of::<OpProcess64>() as u32,
                frames: FRAMES as u32,
                inputs: std::ptr::null(),
                input_channels: 0,
                output_channels: 2,
                outputs: ptr64.as_ptr(),
                sidechain: std::ptr::null(),
                sidechain_channels: 0,
                event_count: 2,
                events: events.as_ptr(),
                transport: std::ptr::null(),
            };
            unsafe { shell::process_events_f64(instance, &wide) }
        }
        Call::Aux => {
            let further = [ptr32[2]];
            let aux = OpAux { struct_size: size_of::<OpAux>() as u32, input_channels: 0, inputs: std::ptr::null(), output_channels: 1, outputs: further.as_ptr() };
            unsafe { shell::process_aux(instance, &args, &aux) }
        }
    };
    assert_eq!(ran, 1);
    let mut short = [OpMidiEvent::default(); 8];
    let count = unsafe { shell::midi_out(instance, short.as_mut_ptr(), 8) } as usize;
    let mut sent: Vec<(u32, u8)> = short[..count].iter().map(|event| (event.offset, event.data[0])).collect();
    let (mut offset, mut size) = (0, 0);
    let bytes = unsafe { shell::midi_long_out(instance, 0, &mut offset, &mut size) };
    if !bytes.is_null() {
        assert_eq!(unsafe { std::slice::from_raw_parts(bytes, size as usize) }, SYSEX);
        sent.push((offset, SYSEX[0]));
    }
    unsafe { shell::destroy(instance) };
    sent
}

const SENT: [(u32, u8); 2] = [(10, 0xB0), (40, 0xF0)];

#[test]
fn clap_sends_midi_from_every_kind_of_block() {
    assert_eq!(clap_block::<false, false>(false), (PROCESS_CONTINUE, SENT.to_vec()));
    assert_eq!(clap_block::<true, false>(false), (PROCESS_CONTINUE, SENT.to_vec()));
    assert_eq!(clap_block::<true, false>(true), (PROCESS_CONTINUE, SENT.to_vec()));
    assert_eq!(clap_block::<false, true>(false), (PROCESS_CONTINUE, SENT.to_vec()));
}

#[test]
fn the_shell_sends_midi_from_every_kind_of_block() {
    assert_eq!(shell_block::<false, false>(Call::Narrow), SENT);
    assert_eq!(shell_block::<true, false>(Call::Wide), SENT);
    assert_eq!(shell_block::<false, false>(Call::Wide), SENT);
    assert_eq!(shell_block::<true, true>(Call::Aux), SENT);
    assert_eq!(shell_block::<true, true>(Call::Wide), SENT);
}

#[test]
fn a_plugin_with_a_bus_list_is_offered_as_32_bit() {
    assert_eq!((shell::supports_f64::<Echo<true, false>>(), shell::supports_f64::<Echo<true, true>>()), (1, 0));
    assert_eq!(clap_block::<true, true>(true), (PROCESS_ERROR, Vec::new()));
    assert_eq!(clap_block::<true, true>(false), (PROCESS_CONTINUE, SENT.to_vec()));
}
