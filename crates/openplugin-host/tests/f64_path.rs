//! The 64-bit path: the converting default is bit-exact with the f32 path,
//! native f64 samples pass through `HostSession` unchanged, and every f64
//! call is allocation-free.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};

use openplugin_core::{Category, IoConfig, ParamInfo, Plugin, PluginInfo, SpeakerLayout, Unit};
use openplugin_host::HostSession;

/// The conformance kit's host block sizes (`openplugin_testing::HOST_BLOCK_SIZES`).
const BLOCKS: [usize; 11] = [1, 2, 3, 7, 16, 64, 333, 512, 1024, 4096, 8192];
const FRAMES: usize = 64;

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db)];
static INFO: PluginInfo = PluginInfo::new(
    "com.example.f64-path",
    "F64 Path",
    "Example",
    "1.0.0",
    Category::Utility,
    &PARAMS,
);
static SIDE_LAYOUTS: [IoConfig; 2] = [
    IoConfig {
        input: SpeakerLayout::Stereo,
        output: SpeakerLayout::Stereo,
        sidechain: Some(SpeakerLayout::Stereo),
    },
    IoConfig {
        input: SpeakerLayout::Stereo,
        output: SpeakerLayout::Stereo,
        sidechain: Some(SpeakerLayout::Mono),
    },
];

// ---- realtime allocator check ------------------------------------------------

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

fn note_alloc() {
    let _ = COUNT.try_with(|count| {
        let (allocations, frees) = count.get();
        count.set((allocations + 1, frees));
    });
}

fn note_free() {
    let _ = COUNT.try_with(|count| {
        let (allocations, frees) = count.get();
        count.set((allocations, frees + 1));
    });
}

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ARMED.try_with(|armed| armed.get()).unwrap_or(false) {
            note_alloc();
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if ARMED.try_with(|armed| armed.get()).unwrap_or(false) {
            note_alloc();
        }
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if ARMED.try_with(|armed| armed.get()).unwrap_or(false) {
            note_alloc();
            note_free();
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ARMED.try_with(|armed| armed.get()).unwrap_or(false) {
            note_free();
        }
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn measured<T>(what: &str, body: impl FnOnce() -> T) -> T {
    COUNT.with(|count| count.set((0, 0)));
    ARMED.with(|armed| armed.set(true));
    let value = body();
    ARMED.with(|armed| armed.set(false));
    assert_eq!(COUNT.with(|count| count.get()), (0, 0), "{what} allocated or freed");
    value
}

fn assert_allocator_counts() {
    COUNT.with(|count| count.set((0, 0)));
    ARMED.with(|armed| armed.set(true));
    let probe = vec![0u8; 64];
    let allocated = COUNT.with(|count| count.get()).0;
    drop(probe);
    let freed = COUNT.with(|count| count.get()).1;
    ARMED.with(|armed| armed.set(false));
    assert!(allocated >= 1, "the allocation counter did not move");
    assert!(freed >= 1, "the free counter did not move");
}

// ---- test plugins ------------------------------------------------------------

struct Gain {
    gain: f32,
    latency: usize,
    offline: Arc<AtomicBool>,
    offline_seen: Arc<AtomicBool>,
}

impl Gain {
    fn new(gain: f32) -> Self {
        Self {
            gain,
            latency: 0,
            offline: Arc::new(AtomicBool::new(false)),
            offline_seen: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl Plugin for Gain {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }

    fn prepare(&mut self, _: f32, _: usize, _: usize) {}

    fn reset(&mut self) {}

    fn set_offline(&mut self, offline: bool) {
        self.offline.store(offline, Ordering::Release);
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id != "gain" {
            return false;
        }
        self.gain = PARAMS[0].clamp(value);
        true
    }

    fn param(&self, id: &str) -> Option<f32> {
        (id == "gain").then_some(self.gain)
    }

    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        self.offline_seen.store(self.offline.load(Ordering::Acquire), Ordering::Release);
        for channel in io {
            for sample in &mut channel[..frames] {
                *sample *= self.gain;
            }
        }
    }

    fn latency(&self) -> usize {
        self.latency
    }
}

struct SideGain {
    gain: f32,
    side_gain: f32,
}

impl Plugin for SideGain {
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

    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        for channel in io {
            for sample in &mut channel[..frames] {
                *sample *= self.gain;
            }
        }
    }

    fn process_buses(&mut self, io: &mut [&mut [f32]], sidechain: Option<&[&[f32]]>, frames: usize) {
        let side_gain = self.side_gain;
        for (index, channel) in io.iter_mut().enumerate() {
            for (i, sample) in channel[..frames].iter_mut().enumerate() {
                *sample *= self.gain;
                if let Some(side) = sidechain {
                    if let Some(side) = side.get(index) {
                        *sample += side[i] * side_gain;
                    }
                }
            }
        }
    }

    fn supported_layouts(&self) -> &'static [IoConfig] {
        &SIDE_LAYOUTS
    }
}

struct Native {
    calls: Arc<AtomicUsize>,
}

impl Plugin for Native {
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

    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        // A marker: if the f64 call ever fell back to this path the output
        // would not be the input bits.
        for channel in io {
            for sample in &mut channel[..frames] {
                *sample = -999.0;
            }
        }
    }

    fn supports_f64(&self) -> bool {
        true
    }

    fn process_f64(&mut self, _io: &mut [&mut [f64]], _frames: usize) {
        // A no-op leaves the input bits untouched, which the bit-exactness
        // test checks; the counter proves this method ran.
        self.calls.fetch_add(1, Ordering::AcqRel);
    }
}

struct NativeSide {
    calls: Arc<AtomicUsize>,
}

impl Plugin for NativeSide {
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

    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}

    fn supports_f64(&self) -> bool {
        true
    }

    fn process_f64(&mut self, io: &mut [&mut [f64]], frames: usize) {
        for channel in io {
            for sample in &mut channel[..frames] {
                *sample = -777.0;
            }
        }
    }

    fn process_buses_f64(
        &mut self,
        io: &mut [&mut [f64]],
        sidechain: Option<&[&[f64]]>,
        frames: usize,
    ) {
        self.calls.fetch_add(1, Ordering::AcqRel);
        for (index, channel) in io.iter_mut().enumerate() {
            for (i, sample) in channel[..frames].iter_mut().enumerate() {
                *sample = sidechain
                    .and_then(|side| side.get(index))
                    .map_or(-1.0, |side| side[i]);
            }
        }
    }

    fn supported_layouts(&self) -> &'static [IoConfig] {
        &SIDE_LAYOUTS
    }
}

struct SaveBlock {
    block: Arc<AtomicBool>,
    started: Arc<AtomicBool>,
    release: Arc<Barrier>,
}

impl Plugin for SaveBlock {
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

    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}

    fn save_state(&mut self) -> Option<Vec<u8>> {
        if self.block.load(Ordering::Acquire) {
            self.started.store(true, Ordering::Release);
            self.release.wait();
        }
        Some(vec![1, 2, 3])
    }
}

// ---- checks ------------------------------------------------------------------

fn f32_input(frames: usize, seed: u32) -> Vec<f32> {
    (0..frames)
        .map(|i| {
            let bits = (i as u32).wrapping_mul(2_654_435_761).wrapping_add(seed);
            (bits >> 8) as f32 / 16_777_216.0
        })
        .collect()
}

fn assert_same_as_f32(actual: &[f64], expected: &[f32], what: &str) {
    assert_eq!(actual.len(), expected.len(), "{what}: length");
    for (i, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(
            actual.to_bits(),
            f64::from(*expected).to_bits(),
            "{what}: sample {i}"
        );
    }
}

#[test]
fn converting_default_matches_the_f32_path_at_every_kit_block_size() {
    for frames in BLOCKS {
        let input_l = f32_input(frames, 1);
        let input_r = f32_input(frames, 99);
        let mut l32 = input_l.clone();
        let mut r32 = input_r.clone();
        let mut l64: Vec<f64> = input_l.iter().map(|&sample| f64::from(sample)).collect();
        let mut r64: Vec<f64> = input_r.iter().map(|&sample| f64::from(sample)).collect();

        let f32_session = HostSession::new(Box::new(Gain::new(0.75)), 48_000.0, frames, 2).unwrap();
        let f64_session = HostSession::new(Box::new(Gain::new(0.75)), 48_000.0, frames, 2).unwrap();
        assert!(f32_session.process_planar(&mut [&mut l32[..], &mut r32[..]]));
        assert!(f64_session.process_planar_f64(&mut [&mut l64[..], &mut r64[..]]));
        assert_same_as_f32(&l64, &l32, "left");
        assert_same_as_f32(&r64, &r32, "right");
    }
}

#[test]
fn converting_default_rounds_other_f64_input_as_f32() {
    let input: Vec<f64> = (0..FRAMES)
        .map(|i| 1.0 + (i as f64 + 1.0) * 1.0e-9)
        .collect();
    let mut left = input.clone();
    let mut right = input.clone();
    let session = HostSession::new(Box::new(Gain::new(0.75)), 48_000.0, FRAMES, 2).unwrap();
    assert!(session.process_planar_f64(&mut [&mut left[..], &mut right[..]]));
    for i in 0..FRAMES {
        let expected = f64::from((input[i] as f32) * 0.75);
        assert_eq!(left[i].to_bits(), expected.to_bits(), "left sample {i}");
        assert_eq!(right[i].to_bits(), expected.to_bits(), "right sample {i}");
    }
}

#[test]
fn native_f64_samples_pass_through_the_session_bit_exactly() {
    let calls = Arc::new(AtomicUsize::new(0));
    let session = HostSession::new(
        Box::new(Native { calls: Arc::clone(&calls) }),
        48_000.0,
        8,
        2,
    )
    .unwrap();
    let left_bits = [
        0x3ff0_0000_0000_0001,
        0x3ff0_0000_0000_0002,
        0x3fef_ffff_ffff_ffff,
        0x0000_0000_0000_0001,
        0x8000_0000_0000_0000,
        0x4340_0000_0000_0000,
        0x3ff0_0000_0000_0000,
        0xbff0_0000_0000_0000,
    ];
    let right_bits = [
        0x3ff8_0000_0000_0001,
        0x3ff8_0000_0000_0002,
        0x3fe0_0000_0000_0001,
        0x0000_0000_0000_0002,
        0x8000_0000_0000_0001,
        0x4340_0000_0000_0001,
        0x3ff8_0000_0000_0000,
        0xbff8_0000_0000_0000,
    ];
    let mut left: Vec<f64> = left_bits.iter().copied().map(f64::from_bits).collect();
    let mut right: Vec<f64> = right_bits.iter().copied().map(f64::from_bits).collect();
    let expected_left = left.clone();
    let expected_right = right.clone();
    assert!(session.process_planar_f64(&mut [&mut left[..], &mut right[..]]));
    assert!(calls.load(Ordering::Acquire) > 0, "the native method was not called");
    for i in 0..8 {
        assert_eq!(left[i].to_bits(), expected_left[i].to_bits(), "left sample {i}");
        assert_eq!(right[i].to_bits(), expected_right[i].to_bits(), "right sample {i}");
    }
}

#[test]
fn native_f64_sidechain_reaches_process_buses_f64_bit_exactly() {
    let calls = Arc::new(AtomicUsize::new(0));
    let session = HostSession::new(
        Box::new(NativeSide { calls: Arc::clone(&calls) }),
        48_000.0,
        4,
        2,
    )
    .unwrap();
    let side_l = [
        f64::from_bits(0x3ff0_0000_0000_0001),
        f64::from_bits(0x3ff0_0000_0000_0002),
        f64::from_bits(0x3fef_ffff_ffff_ffff),
        f64::from_bits(0x0000_0000_0000_0001),
    ];
    let side_r = [
        f64::from_bits(0x3ff8_0000_0000_0001),
        f64::from_bits(0x3ff8_0000_0000_0002),
        f64::from_bits(0x3fe0_0000_0000_0001),
        f64::from_bits(0x0000_0000_0000_0002),
    ];
    let mut left = [0.0f64; 4];
    let mut right = [0.0f64; 4];
    assert!(session.process_with_sidechain_f64(
        &mut [&mut left[..], &mut right[..]],
        &[&side_l[..], &side_r[..]],
    ));
    assert!(calls.load(Ordering::Acquire) > 0, "the native bus method was not called");
    for i in 0..4 {
        assert_eq!(left[i].to_bits(), side_l[i].to_bits(), "left sample {i}");
        assert_eq!(right[i].to_bits(), side_r[i].to_bits(), "right sample {i}");
    }
}

#[test]
fn converting_sidechain_matches_the_f32_path() {
    let input_l = f32_input(FRAMES, 7);
    let input_r = f32_input(FRAMES, 11);
    let side_l = f32_input(FRAMES, 13);
    let side_r = f32_input(FRAMES, 17);
    let mut l32 = input_l.clone();
    let mut r32 = input_r.clone();
    let mut l64: Vec<f64> = input_l.iter().map(|&sample| f64::from(sample)).collect();
    let mut r64: Vec<f64> = input_r.iter().map(|&sample| f64::from(sample)).collect();
    let side64_l: Vec<f64> = side_l.iter().map(|&sample| f64::from(sample)).collect();
    let side64_r: Vec<f64> = side_r.iter().map(|&sample| f64::from(sample)).collect();

    let f32_session = HostSession::new(
        Box::new(SideGain { gain: 0.5, side_gain: 0.25 }),
        48_000.0,
        FRAMES,
        2,
    )
    .unwrap();
    let f64_session = HostSession::new(
        Box::new(SideGain { gain: 0.5, side_gain: 0.25 }),
        48_000.0,
        FRAMES,
        2,
    )
    .unwrap();
    assert!(f32_session.process_with_sidechain(
        &mut [&mut l32[..], &mut r32[..]],
        &[&side_l[..], &side_r[..]],
    ));
    assert!(f64_session.process_with_sidechain_f64(
        &mut [&mut l64[..], &mut r64[..]],
        &[&side64_l[..], &side64_r[..]],
    ));
    assert_same_as_f32(&l64, &l32, "sidechain left");
    assert_same_as_f32(&r64, &r32, "sidechain right");
}

#[test]
fn latency_and_offline_match_the_f32_call() {
    let mut gain64 = Gain::new(0.5);
    gain64.latency = 37;
    let offline64 = Arc::clone(&gain64.offline_seen);
    let session64 = HostSession::new(Box::new(gain64), 48_000.0, FRAMES, 2).unwrap();
    assert_eq!(session64.latency(), 37);
    session64.set_offline(true);
    let mut left64 = [0.5f64; FRAMES];
    let mut right64 = [0.25f64; FRAMES];
    assert!(session64.process_stereo_f64(&mut left64, &mut right64));
    assert!(offline64.load(Ordering::Acquire), "offline was not applied");
    assert_eq!(session64.latency(), 37, "the f64 call changed latency");

    // The f32 call on the same plug-in state does exactly the same.
    let mut gain32 = Gain::new(0.5);
    gain32.latency = 37;
    let offline32 = Arc::clone(&gain32.offline_seen);
    let session32 = HostSession::new(Box::new(gain32), 48_000.0, FRAMES, 2).unwrap();
    assert_eq!(session32.latency(), 37);
    session32.set_offline(true);
    let mut left32 = [0.5f32; FRAMES];
    let mut right32 = [0.25f32; FRAMES];
    assert!(session32.process_stereo(&mut left32, &mut right32));
    assert!(offline32.load(Ordering::Acquire), "f32 offline was not applied");
    assert_eq!(session32.latency(), 37);
    assert_same_as_f32(&left64, &left32, "offline left");
    assert_same_as_f32(&right64, &right32, "offline right");

    session64.set_offline(false);
    assert!(session64.process_stereo_f64(&mut left64, &mut right64));
    assert!(!offline64.load(Ordering::Acquire));
    assert_eq!(session64.latency(), 37);
}

/// The same state-gate scenario through one of the two calls: a save holds
/// the plug-in, the block must pass dry and count one dry block. Returns
/// `(dry_blocks, the block passed through unchanged)`.
fn gate_run(use_f64: bool) -> (u64, bool) {
    let block = Arc::new(AtomicBool::new(false));
    let started = Arc::new(AtomicBool::new(false));
    let release = Arc::new(Barrier::new(2));
    let session = Arc::new(
        HostSession::new(
            Box::new(SaveBlock {
                block: Arc::clone(&block),
                started: Arc::clone(&started),
                release: Arc::clone(&release),
            }),
            48_000.0,
            FRAMES,
            2,
        )
        .unwrap(),
    );
    block.store(true, Ordering::Release);
    let saving = {
        let session = Arc::clone(&session);
        std::thread::spawn(move || session.save_bytes())
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !started.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(started.load(Ordering::Acquire), "the save never reached the plugin");

    let passed = if use_f64 {
        let mut left = [0.5f64; FRAMES];
        let mut right = [0.25f64; FRAMES];
        session.process_stereo_f64(&mut left, &mut right)
            && left == [0.5f64; FRAMES]
            && right == [0.25f64; FRAMES]
    } else {
        let mut left = [0.5f32; FRAMES];
        let mut right = [0.25f32; FRAMES];
        session.process_stereo(&mut left, &mut right)
            && left == [0.5f32; FRAMES]
            && right == [0.25f32; FRAMES]
    };
    let dry = session.dry_blocks();

    release.wait();
    assert!(saving.join().unwrap().is_some());
    (dry, passed)
}

#[test]
fn state_gate_skips_an_f64_block_exactly_like_an_f32_block() {
    let f64 = gate_run(true);
    let f32 = gate_run(false);
    assert_eq!(f64, f32, "the f64 gate behaved differently from the f32 gate");
    assert_eq!(f64.0, 1, "the skipped block was not counted");
    assert!(f64.1, "a skipped block must pass dry");
}

#[test]
fn f64_calls_allocate_nothing() {
    assert_allocator_counts();

    let session = HostSession::new(
        Box::new(SideGain { gain: 0.5, side_gain: 0.25 }),
        48_000.0,
        FRAMES,
        2,
    )
    .unwrap();
    let mut left = [0.5f64; FRAMES];
    let mut right = [0.25f64; FRAMES];
    measured("process_stereo_f64", || {
        assert!(session.process_stereo_f64(&mut left, &mut right));
    });

    let mut planar_l = [0.5f64; FRAMES];
    let mut planar_r = [0.25f64; FRAMES];
    measured("process_planar_f64", || {
        assert!(session.process_planar_f64(&mut [&mut planar_l[..], &mut planar_r[..]]));
    });

    let mut interleaved = [0.5f64; FRAMES * 2];
    measured("process_interleaved_f64", || {
        assert!(session.process_interleaved_f64(&mut interleaved, 2));
    });

    let side_l = [0.125f64; FRAMES];
    let side_r = [0.25f64; FRAMES];
    measured("process_with_sidechain_f64", || {
        assert!(session.process_with_sidechain_f64(
            &mut [&mut planar_l[..], &mut planar_r[..]],
            &[&side_l[..], &side_r[..]],
        ));
    });

    let native = HostSession::new(
        Box::new(NativeSide { calls: Arc::new(AtomicUsize::new(0)) }),
        48_000.0,
        FRAMES,
        2,
    )
    .unwrap();
    measured("native process_with_sidechain_f64", || {
        assert!(native.process_with_sidechain_f64(
            &mut [&mut planar_l[..], &mut planar_r[..]],
            &[&side_l[..], &side_r[..]],
        ));
    });

    let mut direct = Gain::new(0.5);
    let mut direct_l = [0.5f64; FRAMES];
    let mut direct_r = [0.25f64; FRAMES];
    measured("Plugin::process_f64", || {
        direct.process_f64(&mut [&mut direct_l[..], &mut direct_r[..]], FRAMES);
    });
}

#[test]
fn the_trait_default_converts_exactly_like_the_f32_path() {
    for frames in BLOCKS {
        let input_l = f32_input(frames, 21);
        let input_r = f32_input(frames, 22);
        let mut l32 = input_l.clone();
        let mut r32 = input_r.clone();
        let mut l64: Vec<f64> = input_l.iter().map(|&sample| f64::from(sample)).collect();
        let mut r64: Vec<f64> = input_r.iter().map(|&sample| f64::from(sample)).collect();

        let mut gain32 = Gain::new(0.75);
        gain32.process(&mut [&mut l32[..], &mut r32[..]], frames);
        let mut gain64 = Gain::new(0.75);
        gain64.process_f64(&mut [&mut l64[..], &mut r64[..]], frames);
        assert_same_as_f32(&l64, &l32, "trait default left");
        assert_same_as_f32(&r64, &r32, "trait default right");
    }
}

#[test]
fn the_trait_default_rounds_other_input_as_f32() {
    let input: Vec<f64> = (0..FRAMES)
        .map(|i| 1.0 + (i as f64 + 1.0) * 1.0e-9)
        .collect();
    let mut left = input.clone();
    let mut right = input.clone();
    let mut gain = Gain::new(0.75);
    gain.process_f64(&mut [&mut left[..], &mut right[..]], FRAMES);
    for i in 0..FRAMES {
        let expected = f64::from((input[i] as f32) * 0.75);
        assert_eq!(left[i].to_bits(), expected.to_bits(), "left sample {i}");
        assert_eq!(right[i].to_bits(), expected.to_bits(), "right sample {i}");
    }
}

#[test]
fn the_trait_bus_default_drops_the_sidechain_like_the_f32_default() {
    let frames = FRAMES;
    let input = f32_input(frames, 41);
    let side = f32_input(frames, 42);
    let side64: Vec<f64> = side.iter().map(|&sample| f64::from(sample)).collect();
    let mut l32 = input.clone();
    let mut l64: Vec<f64> = input.iter().map(|&sample| f64::from(sample)).collect();
    let mut gain32 = Gain::new(0.75);
    gain32.process_buses(&mut [&mut l32[..]], Some(&[&side[..]]), frames);
    let mut gain64 = Gain::new(0.75);
    gain64.process_buses_f64(&mut [&mut l64[..]], Some(&[&side64[..]]), frames);
    assert_same_as_f32(&l64, &l32, "bus default");
}

#[test]
fn a_selected_layout_sizes_the_f64_buses_too() {
    let plugin = NativeSide { calls: Arc::new(AtomicUsize::new(0)) };
    // One main channel and a stereo sidechain, then stereo with a mono sidechain.
    let session = HostSession::new(Box::new(plugin), 48_000.0, FRAMES, 1).unwrap();
    assert!(session.select_layout(1));
    let (mut left, mut right) = ([0.5; FRAMES], [0.5; FRAMES]);
    assert!(session.process_stereo_f64(&mut left, &mut right));
    assert_eq!((left, right), ([-1.0; FRAMES], [-1.0; FRAMES]), "no sidechain given");
    let side = [0.25; FRAMES];
    assert!(session.process_with_sidechain_f64(&mut [&mut left[..], &mut right[..]], &[&side[..]]));
    assert_eq!((left, right), ([0.25; FRAMES], [-1.0; FRAMES]), "the sidechain has one channel");
}

#[test]
fn the_host_stereo_and_interleaved_f64_calls_match_their_f32_calls() {
    for frames in [1usize, 7, 64, 333, 1024] {
        let input_l = f32_input(frames, 51);
        let input_r = f32_input(frames, 52);
        let mut l32 = input_l.clone();
        let mut r32 = input_r.clone();
        let mut l64: Vec<f64> = input_l.iter().map(|&sample| f64::from(sample)).collect();
        let mut r64: Vec<f64> = input_r.iter().map(|&sample| f64::from(sample)).collect();
        let session32 = HostSession::new(Box::new(Gain::new(0.75)), 48_000.0, frames, 2).unwrap();
        let session64 = HostSession::new(Box::new(Gain::new(0.75)), 48_000.0, frames, 2).unwrap();
        assert!(session32.process_stereo(&mut l32, &mut r32));
        assert!(session64.process_stereo_f64(&mut l64, &mut r64));
        assert_same_as_f32(&l64, &l32, "stereo left");
        assert_same_as_f32(&r64, &r32, "stereo right");

        // Interleaved: frame-major, two channels.
        let mut interleaved32 = Vec::with_capacity(frames * 2);
        let mut interleaved64 = Vec::with_capacity(frames * 2);
        for (l, r) in input_l.iter().zip(&input_r) {
            interleaved32.push(*l);
            interleaved32.push(*r);
            interleaved64.push(f64::from(*l));
            interleaved64.push(f64::from(*r));
        }
        assert!(session32.process_interleaved(&mut interleaved32, 2));
        assert!(session64.process_interleaved_f64(&mut interleaved64, 2));
        for (i, sample) in interleaved64.iter().enumerate() {
            assert_eq!(
                sample.to_bits(),
                f64::from(interleaved32[i]).to_bits(),
                "interleaved sample {i} at {frames} frames"
            );
        }
    }
}
