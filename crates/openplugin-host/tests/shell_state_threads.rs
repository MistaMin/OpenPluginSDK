//! `op_shell_save_state` / `op_shell_load_state` beside `op_shell_process` on
//! another thread.
//!
//! The rule under test (see `docs/SHELL.md`): a state call takes the plugin
//! object through a gate. In real time a block that meets a call which holds the
//! plugin for longer than the gate's spin is skipped (dry copy, still success);
//! offline it waits for the call. A call waits for a block already running, at
//! most `STATE_WAIT`, and then fails without changing anything. No block ever
//! runs against a half-restored plugin, and no saved blob is ever torn. The
//! notes of a skipped block are delivered by the next one.

#[path = "common/state_plugin.rs"]
mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use common::*;
use openplugin_host::block::{OpEvent, OpProcess, EVENT_NOTE_OFF, EVENT_NOTE_ON, EVENT_PARAM_PLAIN};
use openplugin_host::shell::{self, ShellInstance};

/// The tests share the hold flags of the plugin, so they run one at a time.
static SERIAL: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy)]
struct Handle(usize);

impl Handle {
    fn new() -> Self {
        let instance = shell::create::<Chunky>(48_000.0, 256, 2);
        assert!(!instance.is_null());
        Self(instance as usize)
    }
    fn ptr(self) -> *mut ShellInstance {
        self.0 as *mut ShellInstance
    }
}

fn block(instance: Handle) -> (u32, Vec<f32>) {
    let input = [1.0f32; 64];
    let mut out = vec![-9.0f32; 64];
    let ran = unsafe {
        shell::process(instance.ptr(), input.as_ptr(), input.as_ptr(), out.as_mut_ptr(), out.as_mut_ptr(), 64)
    };
    (ran, out)
}

fn wait_for(flag: &AtomicBool) {
    let start = Instant::now();
    while !flag.load(Ordering::SeqCst) {
        assert!(start.elapsed() < Duration::from_secs(5), "timed out waiting for a flag");
        thread::yield_now();
    }
}

#[test]
fn a_block_that_starts_during_a_save_is_dry_and_does_not_wait() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let a = Handle::new();
    assert!(load(a.ptr(), &session(&[0.0, 0.5], &chunk(3, b"x"))));
    assert_eq!(block(a).1[63], 3.0, "program 3 processes");

    HOLD_SAVE.store(true, Ordering::SeqCst);
    let saver = thread::spawn(move || save(a.ptr()));
    wait_for(&IN_SAVE);

    let (dry, met) = (shell::dry_blocks(a.ptr()), shell::waited_blocks(a.ptr()));
    for n in 0..51 {
        let (ran, out) = block(a);
        assert_eq!(ran, 1, "a skipped block still reports success");
        assert!(out.iter().all(|sample| *sample == 1.0), "block {n}: a skipped block is the input, not the plugin");
    }
    // A reset during the save is deferred, not performed under the saver.
    unsafe { shell::reset(a.ptr()) };
    // The gate's own counts, not a clock: every block met the call and was passed dry, and the
    // save still holds the plugin, so no block waited for its hold to end.
    assert_eq!(shell::waited_blocks(a.ptr()) - met, 51, "every block met the save at the gate");
    assert_eq!(shell::dry_blocks(a.ptr()) - dry, 51, "every block was passed dry");
    assert!(IN_SAVE.load(Ordering::SeqCst), "the save's hold ended while the blocks ran");

    HOLD_SAVE.store(false, Ordering::SeqCst);
    let saved = saver.join().unwrap();
    assert!(saved.starts_with(b"OPCH"));
    assert_eq!(block(a).1[63], 3.0, "the plugin runs again once the call ends");
    unsafe { shell::destroy(a.ptr()) };
}

/// One block through `op_shell_process_events`. Returns the first output channel.
fn events_block(instance: Handle, events: &[OpEvent]) -> Vec<f32> {
    let input = [1.0f32; 64];
    let mut out = vec![-9.0f32; 64];
    let inputs = [input.as_ptr()];
    let outputs = [out.as_mut_ptr()];
    let args = OpProcess {
        struct_size: std::mem::size_of::<OpProcess>() as u32,
        frames: 64,
        inputs: inputs.as_ptr(),
        input_channels: 1,
        output_channels: 1,
        outputs: outputs.as_ptr(),
        sidechain: std::ptr::null(),
        sidechain_channels: 0,
        event_count: events.len() as u32,
        events: events.as_ptr(),
        transport: std::ptr::null(),
    };
    assert_eq!(unsafe { shell::process_events(instance.ptr(), &args) }, 1);
    out
}

#[test]
fn the_notes_of_a_block_skipped_by_a_save_reach_the_next_block() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let a = Handle::new();
    NOTE_TRACE.store(0, Ordering::SeqCst);
    HOLD_SAVE.store(true, Ordering::SeqCst);
    let saver = thread::spawn(move || save(a.ptr()));
    wait_for(&IN_SAVE);

    // Listed out of order on purpose: the note-off is later in the block than the note-on.
    let events = [
        OpEvent { offset: 40, kind: EVENT_NOTE_OFF, note: 60, ..OpEvent::default() },
        OpEvent { offset: 8, kind: EVENT_NOTE_ON, note: 60, velocity: 100, ..OpEvent::default() },
        OpEvent { offset: 0, kind: EVENT_PARAM_PLAIN, index: 0, value: 6.0, ..OpEvent::default() },
    ];
    let out = events_block(a, &events);
    assert!(out.iter().all(|sample| *sample == 1.0), "the block during the save is dry");
    assert_eq!(NOTE_TRACE.load(Ordering::SeqCst), 0, "a skipped block does not enter the plugin");
    assert_eq!(unsafe { shell::get_plain(a.ptr(), 0) }, 6.0, "its parameter event reaches the plane");

    HOLD_SAVE.store(false, Ordering::SeqCst);
    saver.join().unwrap();
    assert_ne!(events_block(a, &[])[63], 1.0, "the plugin runs again, with the new gain");
    assert_eq!(NOTE_TRACE.load(Ordering::SeqCst), 0b01_10, "the note-on, then the note-off");
    events_block(a, &[]);
    assert_eq!(NOTE_TRACE.load(Ordering::SeqCst), 0b01_10, "each is delivered once");
    unsafe { shell::destroy(a.ptr()) };
}

#[test]
fn a_save_waits_for_a_block_in_flight() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let a = Handle::new();
    HOLD_PROCESS.store(true, Ordering::SeqCst);
    let audio = thread::spawn(move || block(a));
    wait_for(&IN_PROCESS);

    let done = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&done);
    let saver = thread::spawn(move || {
        let bytes = save(a.ptr());
        flag.store(true, Ordering::SeqCst);
        bytes
    });
    thread::sleep(Duration::from_millis(200));
    assert!(!done.load(Ordering::SeqCst), "the save ran inside a block");
    assert!(!IN_SAVE.load(Ordering::SeqCst), "save_state entered the plugin during process");

    HOLD_PROCESS.store(false, Ordering::SeqCst);
    let (ran, out) = audio.join().unwrap();
    assert_eq!(ran, 1);
    assert!(out.iter().all(|sample| *sample == 1.0));
    assert!(saver.join().unwrap().starts_with(b"OPCH"));
    unsafe { shell::destroy(a.ptr()) };
}

#[test]
fn a_call_gives_up_after_a_bounded_wait_and_changes_nothing() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let a = Handle::new();
    let before = save(a.ptr());
    HOLD_PROCESS.store(true, Ordering::SeqCst);
    let audio = thread::spawn(move || block(a));
    wait_for(&IN_PROCESS);

    let started = Instant::now();
    let loaded = load(a.ptr(), &session(&[9.0, 0.1], &chunk(7, b"late")));
    let waited = started.elapsed();
    assert!(!loaded, "a load that could not reach the plugin must fail");
    assert!(waited >= Duration::from_millis(1_500), "gave up early: {waited:?}");
    assert!(waited < Duration::from_secs(4), "the wait is not bounded: {waited:?}");
    let mut needed = 0u32;
    assert_eq!(
        unsafe { shell::save_state(a.ptr(), std::ptr::null_mut(), 0, &mut needed) },
        0,
        "a save that could not reach the plugin fails"
    );

    HOLD_PROCESS.store(false, Ordering::SeqCst);
    audio.join().unwrap();
    assert_eq!(save(a.ptr()), before, "the timed-out load changed the state");
    unsafe { shell::destroy(a.ptr()) };
}

/// An offline render beside a host that reads the state, through the calls the VST3 shell makes
/// (`getState` is two saves, a block is `op_shell_process_events`): no block comes out as its raw
/// input, and every state read is whole. A gate that lets a block pass for a call it could wait
/// for fails here.
#[test]
fn offline_no_block_is_the_raw_input_while_the_state_is_read() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let a = Handle::new();
    // Program 3: a processed block is 3.0 where the input is 1.0.
    assert!(load(a.ptr(), &session(&[0.0, 0.25], &chunk(3, b"render"))));
    let whole = save(a.ptr());
    unsafe { shell::set_offline(a.ptr(), 1) };

    let stop = AtomicBool::new(false);
    let started = Instant::now();
    let (blocks, raw, reads) = thread::scope(|scope| {
        let audio = scope.spawn(|| {
            let (mut blocks, mut raw) = (0usize, 0usize);
            while !stop.load(Ordering::SeqCst) {
                raw += usize::from(events_block(a, &[]).iter().any(|sample| *sample != 3.0));
                blocks += 1;
            }
            (blocks, raw)
        });
        let mut reads = 0usize;
        let mut torn = 0usize;
        // On until blocks have met reads at the gate, however the threads are scheduled.
        while (reads < 500 || shell::waited_blocks(a.ptr()) < 20) && started.elapsed() < Duration::from_secs(20) {
            torn += usize::from(save(a.ptr()) != whole);
            reads += 1;
        }
        stop.store(true, Ordering::SeqCst);
        let (blocks, raw) = audio.join().unwrap();
        assert_eq!(torn, 0, "{torn} of {reads} states read were not whole");
        (blocks, raw, reads)
    });
    assert!(shell::waited_blocks(a.ptr()) > 0, "no block met a read in {blocks} blocks and {reads} reads");
    assert_eq!(raw, 0, "{raw} of {blocks} blocks were not processed beside {reads} reads");
    assert_eq!(shell::dry_blocks(a.ptr()), 0);
    unsafe { shell::destroy(a.ptr()) };
}

/// The main thread alternates two states while another thread renders. Every
/// block is whole (one value across the block) and is the dry input or one of
/// the two states; every saved blob is exactly one of the two states.
#[test]
fn saves_and_loads_beside_process_never_tear() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let a = Handle::new();
    let state_a = session(&[0.0, 0.25], &chunk(2, b"alpha"));
    let state_b = session(&[6.0, 0.75], &chunk(3, b"beta"));
    let value_a = 2.0f32;
    let value_b = 3.0 * 10f32.powf(6.0 / 20.0);
    assert!(load(a.ptr(), &state_a));
    // The first loads settle the plane; sync once so the saved bytes are canonical.
    let canonical_a = save(a.ptr());
    assert!(load(a.ptr(), &state_b));
    let canonical_b = save(a.ptr());

    let stop = Arc::new(AtomicBool::new(false));
    let blocks = Arc::new(AtomicUsize::new(0));
    let dry = Arc::new(AtomicUsize::new(0));
    // Blocks that ran the plugin so far: the state threads go on until there are some,
    // however slowly the audio thread is scheduled.
    let wet = Arc::new(AtomicUsize::new(0));
    let audio = {
        let (stop, blocks, dry, wet) = (Arc::clone(&stop), Arc::clone(&blocks), Arc::clone(&dry), Arc::clone(&wet));
        thread::spawn(move || {
            let mut seen_a = 0usize;
            let mut seen_b = 0usize;
            let mut count = 0usize;
            while !stop.load(Ordering::SeqCst) {
                let (ran, out) = block(a);
                assert_eq!(ran, 1, "process failed during a state call");
                let first = out[0];
                assert!(out.iter().all(|sample| *sample == first), "a torn block: {out:?}");
                if (first - 1.0).abs() < 1e-4 {
                    dry.fetch_add(1, Ordering::Relaxed);
                } else if (first - value_a).abs() < 1e-3 {
                    seen_a += 1;
                } else if (first - value_b).abs() < 1e-3 {
                    seen_b += 1;
                } else {
                    panic!("a block ran with neither state: {first}");
                }
                wet.store(seen_a + seen_b, Ordering::SeqCst);
                count += 1;
                if count % 97 == 0 {
                    unsafe { shell::reset(a.ptr()) };
                }
                thread::yield_now();
            }
            blocks.store(count, Ordering::SeqCst);
            (seen_a, seen_b)
        })
    };

    let workers: Vec<_> = (0..2)
        .map(|_| {
            let (state_a, state_b) = (state_a.clone(), state_b.clone());
            let (canonical_a, canonical_b) = (canonical_a.clone(), canonical_b.clone());
            let wet = Arc::clone(&wet);
            thread::spawn(move || {
                let started = Instant::now();
                for round in 0.. {
                    if round >= 300 && (wet.load(Ordering::SeqCst) >= 8 || started.elapsed() > Duration::from_secs(20)) {
                        break;
                    }
                    assert!(load(a.ptr(), &state_a), "load A, round {round}");
                    let saved = save(a.ptr());
                    assert!(saved == canonical_a || saved == canonical_b, "torn save, round {round}");
                    assert!(load(a.ptr(), &state_b), "load B, round {round}");
                    let saved = save(a.ptr());
                    assert!(saved == canonical_a || saved == canonical_b, "torn save, round {round}");
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
    stop.store(true, Ordering::SeqCst);
    let (seen_a, seen_b) = audio.join().unwrap();
    assert!(blocks.load(Ordering::SeqCst) > 0);
    assert!(seen_a + seen_b > 0, "no block ran the plugin while the states changed");
    eprintln!(
        "blocks {}, dry {}, state A {seen_a}, state B {seen_b}",
        blocks.load(Ordering::SeqCst),
        dry.load(Ordering::SeqCst)
    );
    unsafe { shell::destroy(a.ptr()) };
}
