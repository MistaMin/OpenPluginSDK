//! Runs the default output of this machine. It plays silence only. Ignored by
//! default, because a build machine has no sound card:
//! `cargo test -p openplugin-device --test hardware -- --ignored --test-threads=1`
//!
//! A microphone is opened only when `OPENPLUGIN_TEST_INPUT` holds a part of
//! its name. The test keeps numbers and no sound.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use openplugin_device::{Stream, StreamFormat, StreamRequest, inputs, open_input, open_output, outputs};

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

impl Seen {
    /// Called first in a callback, with the length of its buffer.
    fn note(&self, zero: Instant, heap_at_start: &mut Option<u64>, format: StreamFormat, samples: usize) {
        let now = zero.elapsed().as_nanos() as u64;
        let heap = HEAP_CALLS.with(Cell::get);
        self.heap_calls.store(heap - *heap_at_start.get_or_insert(heap), SeqCst);
        let channels = usize::from(format.channels);
        if samples == 0 || samples % channels != 0 || samples / channels > format.max_frames as usize {
            self.broken_buffers.fetch_add(1, SeqCst);
        }
        let before = self.frames.fetch_add((samples / channels) as u64, SeqCst);
        if self.calls.fetch_add(1, SeqCst) == 0 {
            self.first.store(now, SeqCst);
        }
        self.latest.store(now, SeqCst);
        self.frames_before.store(before, SeqCst);
    }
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
            shared.note(zero, &mut heap_at_start, format, out.len());
            if out.iter().any(|&sample| sample != 0.0) {
                shared.broken_buffers.fetch_add(1, SeqCst);
            }
        }
    })
    .unwrap();
    let (format, glitches) = wait_and_drop(stream, &seen, time);
    (format, seen, glitches)
}

fn wait_and_drop(stream: Stream, seen: &Seen, time: Duration) -> (StreamFormat, u64) {
    std::thread::sleep(time);
    assert!(stream.is_running());
    let format = stream.format();
    let glitches = stream.glitches();
    drop(stream);
    let calls = seen.calls.load(SeqCst);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(seen.calls.load(SeqCst), calls, "the callback ran after the stream was dropped");
    (format, glitches)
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

#[test]
#[ignore = "needs a sound card"]
fn a_stream_dropped_in_its_own_callback_never_calls_it_again() {
    let (slot, calls) = (Arc::new(Mutex::new(None::<Stream>)), Arc::new(AtomicU64::new(0)));
    let (own, seen) = (Arc::clone(&slot), Arc::clone(&calls));
    let stream = open_output(&StreamRequest::default(), move |_| {
        move |_: &mut [f32]| {
            if let Some(stream) = own.lock().unwrap().take() {
                drop(stream);
                seen.store(1, SeqCst);
            } else {
                seen.fetch_add(u64::from(seen.load(SeqCst) > 0), SeqCst);
            }
        }
    })
    .unwrap();
    *slot.lock().unwrap() = Some(stream);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(calls.load(SeqCst), 1);
    // The device is free for the next stream.
    let (format, seen, glitches) = run(&StreamRequest::default(), Duration::from_secs(1));
    check(format, &seen, glitches);
}

#[test]
#[ignore = "opens the microphone that OPENPLUGIN_TEST_INPUT names"]
fn the_named_input_hears_the_room() {
    let Ok(part) = std::env::var("OPENPLUGIN_TEST_INPUT") else {
        println!("OPENPLUGIN_TEST_INPUT is not set: no microphone was opened");
        return;
    };
    let devices = inputs().unwrap();
    println!("inputs: {devices:#?}");
    let named: Vec<_> = devices.iter().filter(|device| device.name.contains(&part)).collect();
    assert_eq!(named.len(), 1, "{part:?} must name one input");
    println!("records from {:?}", named[0].name);

    let seen = Arc::new(Seen::default());
    let shared = Arc::clone(&seen);
    let (send, levels) = std::sync::mpsc::channel();
    let zero = Instant::now();
    let request = StreamRequest { device: Some(named[0].id.clone()), ..Default::default() };
    let stream = open_input(&request, move |format| {
        let mut heap_at_start = None;
        let mut level = Level { report: send, count: 0, zeros: 0, silent_start: 0, sum: 0.0, squares: 0.0, peak: 0.0 };
        move |input: &[f32]| {
            shared.note(zero, &mut heap_at_start, format, input.len());
            level.add(input);
        }
    })
    .unwrap();
    std::thread::sleep(Duration::from_secs(1));
    let first_second = stream.glitches();
    let (format, glitches) = wait_and_drop(stream, &seen, Duration::from_secs(2));
    println!("{first_second} glitches in the first second");
    check(format, &seen, glitches);

    let (count, zeros, silent_start, mean, deviation, peak) = levels.try_recv().expect("the stream did not free its callback");
    let decibels = |level: f64| 20.0 * level.log10();
    println!(
        "noise {:.1} dBFS, peak {:.1} dBFS, mean {mean:.6}, {zeros} of {count} samples are exactly 0, {silent_start} of them before the first sound",
        decibels(deviation),
        decibels(peak)
    );
    // A microphone that is muted or blocked gives exact zeros or one constant value.
    assert!(deviation > 1e-6, "the input is digital silence");
    assert!(peak <= 1.0, "a sample is louder than full scale: {peak}");
}

/// Adds up what an input hears, and sends the numbers when the callback is freed.
struct Level {
    report: std::sync::mpsc::Sender<(u64, u64, u64, f64, f64, f64)>,
    count: u64,
    zeros: u64,
    /// Exact zeros before the first other sample: the device was still starting.
    silent_start: u64,
    sum: f64,
    squares: f64,
    peak: f64,
}

impl Level {
    fn add(&mut self, input: &[f32]) {
        for &sample in input {
            let sample = f64::from(sample);
            self.count += 1;
            self.zeros += u64::from(sample == 0.0);
            self.sum += sample;
            self.squares += sample * sample;
            self.peak = self.peak.max(sample.abs());
            if self.peak == 0.0 {
                self.silent_start = self.count;
            }
        }
    }
}

impl Drop for Level {
    fn drop(&mut self) {
        let count = self.count.max(1) as f64;
        let mean = self.sum / count;
        let deviation = (self.squares / count - mean * mean).max(0.0).sqrt();
        let _ = self.report.send((self.count, self.zeros, self.silent_start, mean, deviation, self.peak));
    }
}

#[test]
fn the_level_of_a_known_signal_is_right() {
    let (report, levels) = std::sync::mpsc::channel();
    let mut level = Level { report, count: 0, zeros: 0, silent_start: 0, sum: 0.0, squares: 0.0, peak: 0.0 };
    level.add(&[0.0]);
    level.add(&[0.0, 0.5, -0.5, 0.5]);
    level.add(&[-0.5, 0.0, 0.0]);
    drop(level);
    let (count, zeros, silent_start, mean, deviation, peak) = levels.try_recv().unwrap();
    assert_eq!((count, zeros, silent_start, mean, peak), (8, 4, 2, 0.0, 0.5));
    assert!((deviation - (1.0f64 / 8.0).sqrt()).abs() < 1e-12);
}
