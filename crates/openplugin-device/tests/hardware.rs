//! Runs the default output of this machine. It plays silence only. Ignored by
//! default, because a build machine has no sound card:
//! `cargo test -p openplugin-device --test hardware -- --ignored --test-threads=1`

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::Arc;
use std::time::{Duration, Instant};

use openplugin_device::{StreamFormat, StreamRequest, open_output, outputs};

thread_local!(static HEAP_CALLS: Cell<u64> = const { Cell::new(0) });

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = HEAP_CALLS.try_with(|calls| calls.set(calls.get() + 1));
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        let _ = HEAP_CALLS.try_with(|calls| calls.set(calls.get() + 1));
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[derive(Default)]
struct Seen {
    calls: AtomicU64,
    frames: AtomicU64,
    /// Heap calls on the audio thread between its first callback and its latest.
    heap_calls: AtomicU64,
    broken_buffers: AtomicU64,
    /// Nanoseconds from the start of the test to the first and to the latest callback.
    first: AtomicU64,
    latest: AtomicU64,
    /// Frames asked for before the latest callback.
    frames_before: AtomicU64,
}

/// Play silence and write down what the audio thread does. Atomics only: a
/// `Mutex` may use the heap when it is first locked.
fn run(request: &StreamRequest, time: Duration) -> (StreamFormat, Arc<Seen>, u64) {
    let seen = Arc::new(Seen::default());
    let shared = Arc::clone(&seen);
    let zero = Instant::now();
    let stream = open_output(request, move |format| {
        let mut heap_at_start = None;
        move |out: &mut [f32]| {
            let now = zero.elapsed().as_nanos() as u64;
            let heap = HEAP_CALLS.with(Cell::get);
            let start = *heap_at_start.get_or_insert(heap);
            shared.heap_calls.store(heap - start, SeqCst);
            let channels = usize::from(format.channels);
            let whole = out.len() % channels == 0 && !out.is_empty() && out.len() / channels <= format.max_frames as usize;
            if !whole || out.iter().any(|&sample| sample != 0.0) {
                shared.broken_buffers.fetch_add(1, SeqCst);
            }
            let before = shared.frames.fetch_add((out.len() / channels) as u64, SeqCst);
            if shared.calls.fetch_add(1, SeqCst) == 0 {
                shared.first.store(now, SeqCst);
            }
            shared.latest.store(now, SeqCst);
            shared.frames_before.store(before, SeqCst);
        }
    })
    .unwrap();
    std::thread::sleep(time);
    assert!(stream.is_running());
    let format = stream.format();
    let glitches = stream.glitches();
    drop(stream);
    let calls = seen.calls.load(SeqCst);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(seen.calls.load(SeqCst), calls, "the callback ran after the stream was dropped");
    (format, seen, glitches)
}

fn check(format: StreamFormat, seen: &Seen, glitches: u64) {
    assert!(seen.calls.load(SeqCst) > 1, "the callback did not run");
    let seconds = (seen.latest.load(SeqCst) - seen.first.load(SeqCst)) as f64 / 1e9;
    let rate = seen.frames_before.load(SeqCst) as f64 / seconds;
    println!("{format:?}: {} calls, {} frames, {rate:.0} frames a second, {glitches} glitches", seen.calls.load(SeqCst), seen.frames.load(SeqCst));
    assert_eq!(seen.broken_buffers.load(SeqCst), 0, "a buffer was empty, too long, cut inside a frame, or not silent");
    assert_eq!(seen.heap_calls.load(SeqCst), 0, "the audio thread used the heap between callbacks");
    assert!((rate / format.sample_rate - 1.0).abs() < 0.05, "{rate} frames a second at {} Hz", format.sample_rate);
}

#[test]
#[ignore = "needs a sound card"]
fn the_default_output_runs_at_its_rate_and_stops_on_drop() {
    let (format, seen, glitches) = run(&StreamRequest::default(), Duration::from_secs(3));
    let device = outputs().unwrap().remove(0);
    assert!(device.is_default);
    assert_eq!(format.sample_rate, device.sample_rate);
    check(format, &seen, glitches);
}

#[test]
#[ignore = "needs a sound card"]
fn another_rate_is_converted_and_the_device_keeps_its_own() {
    let before = outputs().unwrap().remove(0);
    let other = if before.sample_rate == 48_000.0 { 44_100.0 } else { 48_000.0 };
    let request = StreamRequest { device: Some(before.id.clone()), sample_rate: Some(other), block_frames: Some(256) };
    let (format, seen, glitches) = run(&request, Duration::from_secs(3));
    assert_eq!(format.sample_rate, other);
    check(format, &seen, glitches);
    assert_eq!(outputs().unwrap().remove(0), before);
}

#[test]
#[ignore = "needs a sound card"]
fn a_stream_opens_and_closes_many_times() {
    for _ in 0..20 {
        let stream = open_output(&StreamRequest::default(), |_| |_: &mut [f32]| ()).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        assert!(stream.is_running());
    }
}

#[test]
#[ignore = "needs a sound card"]
fn a_callback_that_panics_stops_the_stream_and_not_the_program() {
    let stream = open_output(&StreamRequest::default(), |_| |_: &mut [f32]| panic!("the panic of this test")).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(!stream.is_running());
}
