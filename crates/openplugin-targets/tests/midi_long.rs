//! Long MIDI (a whole SysEx) through the exported CLAP and LV2 entries: in at
//! its sample offset, out byte for byte at the time the plugin gave, the cap,
//! the order among events of one time, and no allocation.
//!
//! One `#[test]`: the allocator counts while armed, and the plugin logs to a static.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::ffi::{c_char, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use common::plugins::SYNTH_INFO;
use common::*;
use openplugin_core::midi::{LONG_MAX, LONG_QUEUE_MESSAGES, LongQueue};
use openplugin_core::mpe::MpeZones;
use openplugin_core::{NotePorts, Plugin, PluginInfo};
use openplugin_targets::clap_abi::*;
use openplugin_targets::{ClapAdapter, lv2};

thread_local! {
    static ARMED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ARMED.try_with(|a| a.get()).unwrap_or(false) {
            ALLOCATIONS.fetch_add(1, Ordering::SeqCst);
        }
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Allocations `body` made on this thread.
fn allocations(body: impl FnOnce()) -> usize {
    ALLOCATIONS.store(0, Ordering::SeqCst);
    ARMED.with(|a| a.set(true));
    body();
    ARMED.with(|a| a.set(false));
    ALLOCATIONS.load(Ordering::SeqCst)
}

static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
static MPE: AtomicBool = AtomicBool::new(false);
static HOLD: AtomicBool = AtomicBool::new(false);
static INSIDE: AtomicBool = AtomicBool::new(false);
/// What `Echo` sends once, after controller 100: a message the entry must refuse.
static BAD_OUT: Mutex<Vec<u8>> = Mutex::new(Vec::new());

fn log(line: impl FnOnce() -> String) {
    // The measured blocks stay out of the log: `format!` allocates.
    if !ARMED.with(|a| a.get()) {
        LOG.lock().unwrap().push(line());
    }
}

fn take_log() -> Vec<String> {
    std::mem::take(&mut *LOG.lock().unwrap())
}

/// Samples of the block processed so far: where in the block a call arrived.
static POS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// The next plugin made is `Short`.
static SHORT_ONLY: AtomicBool = AtomicBool::new(false);

/// Only the three-byte calls.
struct Short;

impl Plugin for Short {
    fn info(&self) -> &'static PluginInfo {
        &SYNTH_INFO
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
    fn midi(&mut self, _: usize, msg: [u8; 3]) {
        log(|| format!("midi {msg:?}"));
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
}

/// Sends every message back out at the offset of the call it came in, and logs what it
/// gets with the block sample.
struct Echo {
    long: LongQueue,
    read: usize,
    short: [(u32, [u8; 3]); 8],
    shorts: usize,
    bad: Vec<u8>,
    bad_sent: bool,
    /// Never ends its long drain when set.
    endless: bool,
}

impl Default for Echo {
    fn default() -> Self {
        Self { long: LongQueue::new(), read: 0, short: [(0, [0; 3]); 8], shorts: 0, bad: Vec::new(), bad_sent: false, endless: false }
    }
}

impl Plugin for Echo {
    fn info(&self) -> &'static PluginInfo {
        &SYNTH_INFO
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
    fn mpe_input(&self) -> Option<MpeZones> {
        MPE.load(Ordering::SeqCst).then_some(MpeZones::LOWER_15)
    }
    fn save_state(&mut self) -> Option<Vec<u8>> {
        INSIDE.store(true, Ordering::SeqCst);
        while HOLD.load(Ordering::SeqCst) {
            std::thread::yield_now();
        }
        Some(vec![1])
    }
    fn load_state(&mut self, _: &[u8]) -> bool {
        true
    }
    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        if msg[1] == 100 {
            self.endless = msg[2] == 2;
            self.bad = std::mem::take(&mut *BAD_OUT.lock().unwrap());
            return;
        }
        let at = POS.load(Ordering::SeqCst);
        log(|| format!("midi@{at} {msg:?}"));
        if self.shorts < self.short.len() {
            self.short[self.shorts] = (offset as u32, msg);
            self.shorts += 1;
        }
    }
    fn midi_long(&mut self, offset: usize, msg: &[u8]) {
        let at = POS.load(Ordering::SeqCst);
        log(|| format!("long@{at}+{offset} {} {:?}", msg.len(), &msg[..msg.len().min(3)]));
        self.long.push(offset as u32, msg);
    }
    fn pull_midi(&mut self) -> Option<(u32, [u8; 3])> {
        if self.shorts == 0 {
            return None;
        }
        let first = self.short[0];
        self.short.copy_within(1.., 0);
        self.shorts -= 1;
        Some(first)
    }
    fn pull_midi_long(&mut self) -> Option<(u32, &[u8])> {
        if self.endless {
            return Some((0, &[0xF0, 0xF7]));
        }
        if !self.bad.is_empty() && !self.bad_sent {
            self.bad_sent = true;
            return Some((0, &self.bad[..]));
        }
        if self.read >= self.long.len() {
            // The block is over.
            self.long.clear();
            self.read = 0;
            self.bad.clear();
            self.bad_sent = false;
            return None;
        }
        self.read += 1;
        self.long.get(self.read - 1)
    }
    fn process(&mut self, _: &mut [&mut [f32]], frames: usize) {
        POS.fetch_add(frames as u32, Ordering::SeqCst);
    }
}

fn sysex(len: usize, fill: u8) -> Vec<u8> {
    let mut msg = vec![fill; len];
    msg[0] = 0xF0;
    msg[len - 1] = 0xF7;
    msg
}

const SMALL: [u8; 5] = [0xF0, 0x7E, 0x01, 0x02, 0xF7];
const THREE: [u8; 3] = [0xF0, 0x05, 0xF7];
const CC: [u8; 3] = [0xB0, 1, 2];
const FRAMES: u32 = 64;

// ---- CLAP ------------------------------------------------------------------

#[repr(C, align(8))]
struct Slot([u8; 64]);

impl Slot {
    fn from<T>(event: &T) -> Self {
        let mut slot = Slot([0; 64]);
        assert!(std::mem::size_of::<T>() <= slot.0.len());
        unsafe { std::ptr::copy_nonoverlapping(event as *const T as *const u8, slot.0.as_mut_ptr(), std::mem::size_of::<T>()) };
        slot
    }
}

unsafe extern "C" fn size(list: *const clap_input_events) -> u32 {
    unsafe { &*((*list).ctx as *const Vec<Slot>) }.len() as u32
}

unsafe extern "C" fn get(list: *const clap_input_events, index: u32) -> *const clap_event_header {
    let slots = unsafe { &*((*list).ctx as *const Vec<Slot>) };
    slots[index as usize].0.as_ptr() as *const clap_event_header
}

fn header<T>(time: u32, type_: u16) -> clap_event_header {
    clap_event_header { size: std::mem::size_of::<T>() as u32, time, space_id: 0, type_, flags: 0 }
}

fn clap_long(time: u32, msg: &[u8]) -> Slot {
    clap_long_sized(time, msg.as_ptr(), msg.len() as u32)
}

fn clap_long_sized(time: u32, buffer: *const u8, size: u32) -> Slot {
    Slot::from(&clap_event_midi_sysex { header: header::<clap_event_midi_sysex>(time, EVENT_MIDI_SYSEX), port_index: 0, buffer, size })
}

fn clap_short(time: u32, data: [u8; 3]) -> Slot {
    Slot::from(&clap_event_midi { header: header::<clap_event_midi>(time, EVENT_MIDI), port_index: 0, data })
}

/// What the plugin pushed: the time, and a SysEx's bytes by the pointer it gave (read
/// after `process` returned) or a three-byte message.
struct Sink {
    seen: Vec<(u32, *const u8, u32, [u8; 3])>,
    limit: usize,
}

unsafe extern "C" fn try_push(list: *const clap_output_events, event: *const clap_event_header) -> bool {
    let sink = unsafe { &mut *((*list).ctx as *mut Sink) };
    if sink.seen.len() >= sink.limit {
        return false;
    }
    let header = unsafe { &*event };
    if header.type_ == EVENT_MIDI_SYSEX {
        let event = unsafe { &*(event as *const clap_event_midi_sysex) };
        sink.seen.push((header.time, event.buffer, event.size, [0; 3]));
    } else if header.type_ == EVENT_MIDI {
        let event = unsafe { &*(event as *const clap_event_midi) };
        sink.seen.push((header.time, std::ptr::null(), 0, event.data));
    }
    true
}

/// One CLAP block; the output events as (time, bytes).
fn clap_block(plugin: *const clap_plugin, slots: &Vec<Slot>, sink: &mut Sink) -> i32 {
    sink.seen.clear();
    POS.store(0, Ordering::SeqCst);
    let events = clap_input_events { ctx: slots as *const Vec<Slot> as *mut c_void, size: Some(size), get: Some(get) };
    let out = clap_output_events { ctx: sink as *mut Sink as *mut c_void, try_push: Some(try_push) };
    let mut left = [0.0f32; FRAMES as usize];
    let mut right = [0.0f32; FRAMES as usize];
    let mut channels = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut output = clap_audio_buffer { data32: channels.as_mut_ptr(), data64: std::ptr::null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
    let process = clap_process {
        steady_time: 0,
        frames_count: FRAMES,
        transport: std::ptr::null(),
        audio_inputs: std::ptr::null(),
        audio_outputs: &mut output,
        audio_inputs_count: 0,
        audio_outputs_count: 1,
        in_events: &events,
        out_events: &out,
    };
    unsafe { (*plugin).process.unwrap()(plugin, &process) }
}

fn sent(sink: &Sink) -> Vec<(u32, Vec<u8>)> {
    sink.seen
        .iter()
        .map(|(time, bytes, len, short)| {
            (
                *time,
                if bytes.is_null() {
                    short.to_vec()
                } else {
                    unsafe { std::slice::from_raw_parts(*bytes, *len as usize) }.to_vec()
                },
            )
        })
        .collect()
}

unsafe extern "C" fn write_bytes(_: *const clap_ostream, _: *const c_void, size: u64) -> i64 {
    size as i64
}

fn clap_part() {
    let at_cap = sysex(LONG_MAX, 0x11);
    let over = sysex(LONG_MAX + 1, 0x11);
    let adapter = ClapAdapter::new(Echo::default());
    let plugin = adapter.as_plugin();
    assert!(unsafe { (*plugin).activate.unwrap()(plugin, 48_000.0, 1, FRAMES) });
    let mut sink = Sink { seen: Vec::with_capacity(256), limit: 256 };

    // Round trip at the cap, at its sample, the host's order kept at one time; the
    // three-byte SysEx is long, never `midi`.
    take_log();
    let slots = vec![clap_long(9, &at_cap), clap_long(40, &THREE), clap_short(40, CC), clap_long(40, &SMALL)];
    assert_eq!(clap_block(plugin, &slots, &mut sink), PROCESS_CONTINUE);
    assert_eq!(
        take_log(),
        [
            format!("long@9+0 {LONG_MAX} [240, 17, 17]"),
            "long@40+0 3 [240, 5, 247]".into(),
            "midi@40 [176, 1, 2]".into(),
            "long@40+0 5 [240, 126, 1]".into()
        ]
    );
    assert_eq!(
        sent(&sink),
        [(9, at_cap.clone()), (40, CC.to_vec()), (40, THREE.to_vec()), (40, SMALL.to_vec())],
        "byte for byte; at one time the three-byte message first"
    );

    // Refused whole on the way in; the message after them still arrives.
    let slots = vec![
        clap_long(1, &over),
        clap_long(2, &[]),
        clap_long(3, &[0xF7]),
        clap_long(4, &[0xF0, 1, 2]),
        clap_long(5, &[0xF0, 0x90, 0xF7]),
        clap_long_sized(6, std::ptr::null(), 5),
        clap_long_sized(7, SMALL.as_ptr(), u32::MAX),
        clap_long(8, &SMALL),
    ];
    assert_eq!(clap_block(plugin, &slots, &mut sink), PROCESS_CONTINUE);
    assert_eq!(take_log(), ["long@8+0 5 [240, 126, 1]"]);
    assert_eq!(sent(&sink), [(8, SMALL.to_vec())]);

    // Refused whole on the way out: over the cap, then not a SysEx.
    for bad in [over.clone(), vec![0xF0, 1, 2]] {
        *BAD_OUT.lock().unwrap() = bad;
        assert_eq!(clap_block(plugin, &vec![clap_short(0, [0xB0, 100, 1]), clap_long(5, &SMALL)], &mut sink), PROCESS_CONTINUE);
        assert_eq!(sent(&sink), [(5, SMALL.to_vec())], "the bad one dropped whole, the next one sent");
    }

    // A host list that is full: nothing written past it, and the next block is whole again.
    sink.limit = 1;
    assert_eq!(clap_block(plugin, &vec![clap_long(1, &SMALL), clap_long(2, &THREE)], &mut sink), PROCESS_CONTINUE);
    assert_eq!(sent(&sink), [(1, SMALL.to_vec())]);
    sink.limit = 256;
    assert_eq!(clap_block(plugin, &vec![clap_long(2, &THREE)], &mut sink), PROCESS_CONTINUE);
    assert_eq!(sent(&sink), [(2, THREE.to_vec())]);

    // More events than the schedule holds: the long message past it is dropped, nothing breaks.
    let mut slots: Vec<Slot> = (0..300).map(|_| clap_short(0, [0xB0, 100, 0])).collect();
    slots.push(clap_long(1, &SMALL));
    assert_eq!(clap_block(plugin, &slots, &mut sink), PROCESS_CONTINUE);
    assert_eq!(sent(&sink), []);

    // No allocation with a block's storage full.
    let slots = vec![clap_long(1, &at_cap), clap_long(50, &at_cap), clap_long(51, &THREE)];
    let count = allocations(|| {
        clap_block(plugin, &slots, &mut sink);
    });
    assert_eq!((count, sink.seen.len()), (0, 2), "allocations in the block; the third did not fit the block's storage");

    // A block skipped by a state call: the bytes were copied, the message comes with the next block.
    HOLD.store(true, Ordering::SeqCst);
    INSIDE.store(false, Ordering::SeqCst);
    let address = plugin as usize;
    let saver = std::thread::spawn(move || {
        let plugin = address as *const clap_plugin;
        let stream = clap_ostream { ctx: std::ptr::null_mut(), write: Some(write_bytes) };
        let state = unsafe { ((*plugin).get_extension.unwrap())(plugin, EXT_STATE.as_ptr() as *const c_char) as *const clap_plugin_state };
        unsafe { (*state).save.unwrap()(plugin, &stream) };
    });
    while !INSIDE.load(Ordering::SeqCst) {
        std::thread::yield_now();
    }
    take_log();
    {
        let gone = SMALL.to_vec();
        assert_eq!(clap_block(plugin, &vec![clap_long(20, &gone)], &mut sink), PROCESS_CONTINUE);
    }
    assert_eq!(take_log(), [] as [&str; 0], "the block was skipped");
    HOLD.store(false, Ordering::SeqCst);
    saver.join().unwrap();
    assert_eq!(clap_block(plugin, &vec![clap_long(5, &THREE)], &mut sink), PROCESS_CONTINUE);
    assert_eq!(take_log(), ["long@0+0 5 [240, 126, 1]", "long@5+0 3 [240, 5, 247]"]);
    assert_eq!(sent(&sink), [(0, SMALL.to_vec()), (5, THREE.to_vec())]);

    // A plugin that never ends its drain cannot hold the block.
    assert_eq!(clap_block(plugin, &vec![clap_short(0, [0xB0, 100, 2])], &mut sink), PROCESS_CONTINUE);
    assert_eq!(sink.seen.len(), LONG_QUEUE_MESSAGES);
    drop(adapter);

    // A raw three-byte event that is a whole SysEx goes the long way too, never twice.
    let adapter = ClapAdapter::new(Echo::default());
    let plugin = adapter.as_plugin();
    assert!(unsafe { (*plugin).activate.unwrap()(plugin, 48_000.0, 1, FRAMES) });
    take_log();
    assert_eq!(clap_block(plugin, &vec![clap_short(3, THREE), clap_short(4, [0xF0, 0xF7, 0])], &mut sink), PROCESS_CONTINUE);
    assert_eq!(take_log(), ["long@3+0 3 [240, 5, 247]", "long@4+0 2 [240, 247]"]);
    drop(adapter);

    // A plugin with only `midi` gets a SysEx of two or three bytes there, however the host
    // sent it, and nothing longer.
    let adapter = ClapAdapter::new(Short);
    let plugin = adapter.as_plugin();
    assert!(unsafe { (*plugin).activate.unwrap()(plugin, 48_000.0, 1, FRAMES) });
    take_log();
    let slots = vec![clap_long(1, &THREE), clap_short(2, THREE), clap_long(3, &[0xF0, 0xF7]), clap_long(4, &SMALL), clap_short(5, CC)];
    assert_eq!(clap_block(plugin, &slots, &mut sink), PROCESS_CONTINUE);
    assert_eq!(take_log(), ["midi [240, 5, 247]", "midi [240, 5, 247]", "midi [240, 247, 0]", "midi [176, 1, 2]"]);
    drop(adapter);

    // An MPE plugin still gets the long message.
    MPE.store(true, Ordering::SeqCst);
    let adapter = ClapAdapter::new(Echo::default());
    let plugin = adapter.as_plugin();
    assert!(unsafe { (*plugin).activate.unwrap()(plugin, 48_000.0, 1, FRAMES) });
    take_log();
    assert_eq!(clap_block(plugin, &vec![clap_long(3, &SMALL)], &mut sink), PROCESS_CONTINUE);
    assert_eq!(take_log(), ["long@3+0 5 [240, 126, 1]"]);
    drop(adapter);
    MPE.store(false, Ordering::SeqCst);
}

// ---- LV2 -------------------------------------------------------------------

struct Rig {
    desc: &'static lv2::Lv2Descriptor,
    instance: *mut c_void,
    out: OutSeq,
    midi: u32,
}

impl Rig {
    fn new(host: &mut Host, out_bytes: usize) -> Self {
        lv2::set_creator(|| {
            if SHORT_ONLY.load(Ordering::SeqCst) {
                Box::new(Short)
            } else {
                Box::new(Echo::default()) as Box<dyn Plugin>
            }
        });
        let desc = unsafe { &*lv2::descriptor(0) };
        let instance = (desc.instantiate)(desc, 48_000.0, std::ptr::null(), host.features());
        assert!(!instance.is_null());
        let mut rig = Self { desc, instance, out: OutSeq::new(out_bytes), midi: host.urid(MIDI_EVENT) };
        (desc.connect_port)(instance, 5, rig.out.buf.ptr());
        (desc.activate)(instance);
        rig
    }

    fn run(&mut self, input: &mut AtomBuf) {
        self.out.reset();
        POS.store(0, Ordering::SeqCst);
        (self.desc.connect_port)(self.instance, 4, input.ptr());
        (self.desc.run)(self.instance, FRAMES);
        assert!(self.out.sentinel_intact(), "the output sequence was overrun");
    }

    /// One block with these MIDI events; what came out as (frame, bytes).
    fn block(&mut self, host: &mut Host, events: &[(i64, &[u8])]) -> Vec<(i64, Vec<u8>)> {
        let mut seq = Seq::new(host);
        for (frame, data) in events {
            seq.midi(host, *frame, data);
        }
        self.run(&mut seq.buf());
        let midi = self.midi;
        self.out.events().into_iter().map(|(frame, kind, data)| (assert_eq!(kind, midi), (frame, data)).1).collect()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        (self.desc.cleanup)(self.instance);
    }
}

fn lv2_part() {
    let at_cap = sysex(LONG_MAX, 0x11);
    let over = sysex(LONG_MAX + 1, 0x11);
    let mut host = Host::new();
    let mut rig = Rig::new(&mut host, 32_768);

    // Round trip at the cap, at its sample, the host's order kept at one frame; the
    // three-byte SysEx is long, never `midi`.
    take_log();
    let got = rig.block(&mut host, &[(9, &at_cap), (40, &THREE), (40, &CC), (40, &SMALL)]);
    assert_eq!(
        take_log(),
        [
            format!("long@9+0 {LONG_MAX} [240, 17, 17]"),
            "long@40+0 3 [240, 5, 247]".into(),
            "midi@40 [176, 1, 2]".into(),
            "long@40+0 5 [240, 126, 1]".into()
        ]
    );
    assert_eq!(got, [(9, at_cap.clone()), (40, CC.to_vec()), (40, THREE.to_vec()), (40, SMALL.to_vec())], "byte for byte; at one frame the three-byte message first");
    // Events of different lengths: each padded to 8 bytes, and the size says so.
    assert_eq!(rig.out.size() as usize, 8 + (16 + LONG_MAX) + (16 + 8) * 3);

    // Refused whole on the way in; the message after them still arrives.
    let got = rig.block(&mut host, &[(1, &over), (2, &[0xF0]), (3, &[0xF0, 1, 2]), (4, &[0xF0, 0x90, 0xF7]), (8, &SMALL)]);
    assert_eq!(take_log(), ["long@8+0 5 [240, 126, 1]"]);
    assert_eq!(got, [(8, SMALL.to_vec())]);

    // Refused whole on the way out: over the cap, then not a SysEx.
    for bad in [over.clone(), vec![0xF0, 1, 2]] {
        *BAD_OUT.lock().unwrap() = bad;
        let got = rig.block(&mut host, &[(0, &[0xB0, 100, 1]), (5, &SMALL)]);
        assert_eq!(got, [(5, SMALL.to_vec())], "the bad one dropped whole, the next one sent");
    }

    // No allocation with a block's storage full.
    let mut seq = Seq::new(&mut host);
    seq.midi(&mut host, 1, &at_cap).midi(&mut host, 50, &at_cap);
    let mut input = seq.buf();
    let count = allocations(|| rig.run(&mut input));
    assert_eq!((count, rig.out.events().len()), (0, 2), "allocations in the block, messages out");

    // A plugin that never ends its drain cannot hold the block.
    assert_eq!(rig.block(&mut host, &[(0, &[0xB0, 100, 2])]).len(), LONG_QUEUE_MESSAGES);
    drop(rig);

    // A port too small for the message: dropped whole, the smaller one after it written.
    let mut rig = Rig::new(&mut host, 8 + 24 + 24);
    let got = rig.block(&mut host, &[(1, &at_cap), (2, &SMALL), (3, &CC)]);
    assert_eq!(got, [(2, SMALL.to_vec()), (3, CC.to_vec())]);
    drop(rig);

    // A plugin with only `midi` gets a SysEx of two or three bytes there, as before long
    // MIDI, and nothing longer.
    SHORT_ONLY.store(true, Ordering::SeqCst);
    let mut rig = Rig::new(&mut host, 4096);
    take_log();
    rig.block(&mut host, &[(1, &THREE), (3, &[0xF0, 0xF7]), (4, &SMALL), (5, &CC)]);
    assert_eq!(take_log(), ["midi [240, 5, 247]", "midi [240, 247, 0]", "midi [176, 1, 2]"]);
    drop(rig);
    SHORT_ONLY.store(false, Ordering::SeqCst);

    // An MPE plugin still gets the long message.
    MPE.store(true, Ordering::SeqCst);
    let mut rig = Rig::new(&mut host, 4096);
    take_log();
    rig.block(&mut host, &[(3, &SMALL)]);
    assert_eq!(take_log(), ["long@3+0 5 [240, 126, 1]"]);
    drop(rig);
    MPE.store(false, Ordering::SeqCst);

    // The TTL asks the host for ports that hold a block's long MIDI.
    let ttl = lv2::plugin_ttl(&Echo::default(), false);
    assert_eq!(ttl.matches("<http://lv2plug.in/ns/ext/resize-port#minimumSize> 32768 ;").count(), 2, "{ttl}");
}

#[test]
fn long_midi_through_clap_and_lv2() {
    let probe = allocations(|| drop(std::hint::black_box(vec![0u8; 64])));
    assert!(probe >= 1, "the counting allocator sees an allocation");
    clap_part();
    lv2_part();
}
