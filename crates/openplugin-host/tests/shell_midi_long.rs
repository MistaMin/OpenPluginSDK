//! Long MIDI (a whole SysEx) through the shell ABI 15 calls: in at its sample
//! offset, out at the block offset, the cap, the order among events of one
//! offset, a block skipped by a state call, and no allocation.
//!
//! One `#[test]`: the allocator counts while armed, and the plugins share a log.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use openplugin_core::layout::NotePorts;
use openplugin_core::midi::{LONG_MAX, LONG_QUEUE_MESSAGES, LongQueue};
use openplugin_core::{Category, Plugin, PluginInfo};
use openplugin_host::shell::{self, *};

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
static HOLD: AtomicBool = AtomicBool::new(false);
static INSIDE: AtomicBool = AtomicBool::new(false);
/// What `Echo` sends instead of its input, once: a message the shell must refuse.
static BAD_OUT: Mutex<Vec<u8>> = Mutex::new(Vec::new());

fn take_log() -> Vec<String> {
    std::mem::take(&mut *LOG.lock().unwrap())
}

static INFO: PluginInfo = PluginInfo::new("com.example.shell-long", "Shell Long", "Test", "0.1.0", Category::Utility, &[]);

/// Sends every long message back out at the offset it came in, and logs what it gets.
struct Echo {
    queue: LongQueue,
    read: usize,
    bad: Vec<u8>,
    /// Never ends its drain when set.
    endless: bool,
}

impl Default for Echo {
    fn default() -> Self {
        Self { queue: LongQueue::new(), read: 0, bad: Vec::new(), endless: false }
    }
}

impl Plugin for Echo {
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
    fn save_state(&mut self) -> Option<Vec<u8>> {
        INSIDE.store(true, Ordering::SeqCst);
        while HOLD.load(Ordering::SeqCst) {
            std::thread::yield_now();
        }
        Some(vec![1])
    }
    fn midi(&mut self, _: usize, msg: [u8; 3]) {
        // The test's side door (controller 100): what this block sends.
        if msg[1] == 100 {
            self.endless = msg[2] == 2;
            self.read = 0;
            self.bad = std::mem::take(&mut *BAD_OUT.lock().unwrap());
            return;
        }
        if let Ok(mut log) = LOG.try_lock() {
            log.push(format!("midi {msg:?}"));
        }
    }
    fn midi_long(&mut self, offset: usize, msg: &[u8]) {
        if msg.len() < 16 {
            LOG.lock().unwrap().push(format!("long {offset} {msg:?}"));
        }
        self.queue.push(0, msg);
    }
    fn pull_midi_long(&mut self) -> Option<(u32, &[u8])> {
        if self.endless {
            return Some((0, &[0xF0, 0xF7]));
        }
        if !self.bad.is_empty() {
            // Handed out once; `process` forgets it.
            let first = self.read != usize::MAX;
            self.read = usize::MAX;
            return first.then_some((0, &self.bad[..]));
        }
        if self.read >= self.queue.len() {
            self.queue.clear();
            self.read = 0;
            return None;
        }
        self.read += 1;
        self.queue.get(self.read - 1)
    }
    fn process(&mut self, _: &mut [&mut [f32]], frames: usize) {
        // The measured blocks stay out of the log: `format!` allocates.
        if !ARMED.with(|a| a.get()) {
            LOG.lock().unwrap().push(format!("block {frames}"));
        }
        if self.read == usize::MAX {
            self.bad.clear();
        }
    }
}

/// Implements the three-byte calls only.
#[derive(Default)]
struct Short;

impl Plugin for Short {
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
    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        LOG.lock().unwrap().push(format!("on {offset} {note} {velocity}"));
    }
    fn midi(&mut self, _: usize, msg: [u8; 3]) {
        LOG.lock().unwrap().push(format!("midi {msg:?}"));
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
}

fn sysex(len: usize, fill: u8) -> Vec<u8> {
    let mut msg = vec![fill; len];
    msg[0] = 0xF0;
    msg[len - 1] = 0xF7;
    msg
}

fn put(instance: *mut ShellInstance, msg: &[u8]) -> u32 {
    unsafe { midi_long_in(instance, msg.as_ptr(), msg.len() as u32) }
}

fn long(offset: u32, handle: u32) -> OpEvent {
    OpEvent { offset, kind: EVENT_MIDI_LONG, index: handle, ..OpEvent::default() }
}

fn door(value: u8) -> OpEvent {
    OpEvent { kind: EVENT_MIDI, midi: [0xB0, 100, value, 0], ..OpEvent::default() }
}

fn run(instance: *mut ShellInstance, frames: u32, events: &[OpEvent]) -> u32 {
    let mut out = [0.0f32; 256];
    let outs = [out.as_mut_ptr()];
    let args = OpProcess {
        struct_size: std::mem::size_of::<OpProcess>() as u32,
        frames,
        inputs: std::ptr::null(),
        input_channels: 0,
        output_channels: 1,
        outputs: outs.as_ptr(),
        sidechain: std::ptr::null(),
        sidechain_channels: 0,
        event_count: events.len() as u32,
        events: if events.is_empty() { std::ptr::null() } else { events.as_ptr() },
        transport: std::ptr::null(),
    };
    unsafe { process_events(instance, &args) }
}

/// The long output of the last block: offset and bytes.
fn out(instance: *mut ShellInstance) -> Vec<(u32, Vec<u8>)> {
    let mut list = Vec::new();
    loop {
        let (mut offset, mut size) = (0u32, 0u32);
        let bytes = unsafe { midi_long_out(instance, list.len() as u32, &mut offset, &mut size) };
        if bytes.is_null() {
            return list;
        }
        list.push((offset, unsafe { std::slice::from_raw_parts(bytes, size as usize) }.to_vec()));
    }
}

#[test]
fn long_midi_through_the_shell() {
    assert_eq!(ABI, 15);
    let i = create::<Echo>(48_000.0, 256, 1);

    // Round trip at the cap, at its offset, with the host's order kept at one offset.
    let at_cap = sysex(LONG_MAX, 0x11);
    let small = [0xF0, 0x7E, 0x01, 0x02, 0xF7];
    let three = [0xF0, 0x05, 0xF7];
    let (a, b, c) = (put(i, &small), put(i, &at_cap), put(i, &three));
    assert_eq!((a, b, c), (0, 1, 2));
    let cc = OpEvent { offset: 40, kind: EVENT_MIDI, midi: [0xB0, 1, 2, 0], ..OpEvent::default() };
    take_log();
    assert_eq!(run(i, 64, &[long(40, c), cc, long(40, a), long(9, b), long(40, 77)]), 1);
    assert_eq!(
        take_log(),
        ["block 9", "block 31", "long 0 [240, 5, 247]", "midi [176, 1, 2]", "long 0 [240, 126, 1, 2, 247]", "block 24"],
        "delivered at the sample offset, in the host's order; a three-byte SysEx is long, never midi(); an unknown handle is skipped"
    );
    assert_eq!(out(i), [(9, at_cap.clone()), (40, three.to_vec()), (40, small.to_vec())], "byte for byte, at the block offset");
    assert_eq!(unsafe { midi_dropped(i) }, 0);
    assert_eq!(run(i, 64, &[long(0, 0)]), 1);
    assert_eq!(out(i), [], "handles end with the block; the output list is the last block's");

    // Refused whole on the way in: over the cap, malformed, null, a wrong size.
    let over = sysex(LONG_MAX + 1, 0x11);
    assert_eq!(put(i, &over), MIDI_LONG_REFUSED);
    for bad in [&[][..], &[0xF7], &[0xF0], &[0xF0, 1, 2], &[0xF0, 0x90, 0xF7], &[0x90, 1, 2]] {
        assert_eq!(put(i, bad), MIDI_LONG_REFUSED, "{bad:?}");
    }
    assert_eq!(unsafe { midi_long_in(i, std::ptr::null(), 4) }, MIDI_LONG_REFUSED);
    assert_eq!(unsafe { midi_long_in(i, small.as_ptr(), u32::MAX) }, MIDI_LONG_REFUSED);
    assert_eq!(unsafe { midi_long_in(std::ptr::null_mut(), small.as_ptr(), 5) }, MIDI_LONG_REFUSED);
    assert!(unsafe { midi_long_out(i, 0, std::ptr::null_mut(), std::ptr::null_mut()) }.is_null());
    // ... and the next message still works.
    let next = put(i, &small);
    assert_eq!(next, 0);
    assert_eq!(run(i, 64, &[long(3, next)]), 1);
    assert_eq!(out(i), [(3, small.to_vec())]);

    // A block's storage full by bytes, then by count: whole messages refused.
    assert_eq!((put(i, &at_cap), put(i, &at_cap), put(i, &three)), (0, 1, MIDI_LONG_REFUSED));
    assert_eq!(run(i, 64, &[]), 1);
    for n in 0..LONG_QUEUE_MESSAGES as u32 {
        assert_eq!(put(i, &three), n);
    }
    assert_eq!(put(i, &three), MIDI_LONG_REFUSED);
    assert_eq!(run(i, 64, &[]), 1);

    // Refused whole on the way out, and counted: over the cap, then not a SysEx.
    for bad in [over.clone(), vec![0xF0, 1, 2]] {
        *BAD_OUT.lock().unwrap() = bad;
        assert_eq!(run(i, 64, &[door(1)]), 1);
        assert_eq!((out(i), unsafe { midi_dropped(i) }), (vec![], 1), "dropped whole, never cut");
    }
    let next = put(i, &small);
    assert_eq!(run(i, 64, &[long(63, next)]), 1);
    assert_eq!(out(i), [(63, small.to_vec())], "the next one still leaves");

    // No allocation with the storage full, in, through the block and out.
    let mut seen = 0;
    let count = allocations(|| {
        let (x, y) = (put(i, &at_cap), put(i, &at_cap));
        run(i, 64, &[long(1, x), long(50, y)]);
        let (mut offset, mut size) = (0u32, 0u32);
        while !unsafe { midi_long_out(i, seen, &mut offset, &mut size) }.is_null() {
            seen += 1;
        }
    });
    assert_eq!((count, seen), (0, 2), "allocations on the audio thread, messages out");
    let probe = allocations(|| drop(std::hint::black_box(vec![0u8; 64])));
    assert!(probe >= 1, "the counting allocator sees an allocation");

    // A block skipped by a state call copies nothing away: the message arrives with the next
    // block. What the block before it sent is not handed out a second time.
    let first = put(i, &three);
    assert_eq!(run(i, 64, &[long(3, first)]), 1);
    assert_eq!(out(i), [(3, three.to_vec())]);
    let handle = put(i, &small);
    HOLD.store(true, Ordering::SeqCst);
    INSIDE.store(false, Ordering::SeqCst);
    let address = i as usize;
    let saver = std::thread::spawn(move || {
        let mut needed = 0u32;
        unsafe { shell::save_state(address as *mut ShellInstance, std::ptr::null_mut(), 0, &mut needed) };
    });
    while !INSIDE.load(Ordering::SeqCst) {
        std::thread::yield_now();
    }
    take_log();
    assert_eq!(run(i, 64, &[long(20, handle)]), 1);
    assert_eq!(take_log(), [] as [&str; 0], "the block was skipped");
    HOLD.store(false, Ordering::SeqCst);
    saver.join().unwrap();
    assert_eq!(out(i), [], "the state call is over: the skipped block has no output, not the one before's again");
    let later = put(i, &three);
    assert_eq!(run(i, 64, &[long(5, later)]), 1);
    assert_eq!(take_log(), ["long 0 [240, 126, 1, 2, 247]", "block 5", "long 0 [240, 5, 247]", "block 59"]);
    assert_eq!(out(i), [(0, small.to_vec()), (5, three.to_vec())]);

    // A plugin that never ends its drain cannot hold the block.
    assert_eq!(run(i, 64, &[door(2)]), 1);
    assert_eq!(out(i).len(), LONG_QUEUE_MESSAGES);
    unsafe { destroy(i) };

    // A plugin with only the three-byte calls: notes as before, nothing for a long message;
    // a SysEx of two or three bytes reaches `midi` through the default `midi_long`.
    let s = create::<Short>(48_000.0, 256, 1);
    let handle = put(s, &small);
    let (fits, empty) = (put(s, &three), put(s, &[0xF0, 0xF7]));
    let on = OpEvent { offset: 7, kind: EVENT_NOTE_ON, note: 60, velocity: 100, ..OpEvent::default() };
    take_log();
    assert_eq!(run(s, 64, &[long(7, handle), on, cc, long(9, fits), long(9, empty)]), 1);
    assert_eq!(take_log(), ["on 0 60 100", "midi [240, 5, 247]", "midi [240, 247, 0]", "midi [176, 1, 2]"]);
    assert_eq!(out(s), []);
    unsafe { destroy(s) };
}
