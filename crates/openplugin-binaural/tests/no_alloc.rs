//! `Binaural::process`, `set_head`, `set_lfe_db` and `reset` do not allocate.
//!
//! A counting `#[global_allocator]` forwards to `System` and counts only on the
//! thread that armed it, as in the SDK's other `*_no_alloc.rs` tests. A probe
//! first proves the counter sees an allocation, so the test cannot pass
//! vacuously.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use openplugin_binaural::{Binaural, Head};
use openplugin_core::layout::SpeakerLayout;
use openplugin_core::MAX_AUDIO_CHANNELS;

thread_local! {
    static ARMED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn armed() -> bool {
    ARMED.try_with(|a| a.get()).unwrap_or(false)
}
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static DEALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

struct CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if armed() {
            ALLOCATIONS.fetch_add(1, Ordering::SeqCst);
        }
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if armed() {
            ALLOCATIONS.fetch_add(1, Ordering::SeqCst);
        }
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if armed() {
            DEALLOCATIONS.fetch_add(1, Ordering::SeqCst);
        }
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if armed() {
            ALLOCATIONS.fetch_add(1, Ordering::SeqCst);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL_ALLOCATOR: CountingAllocator = CountingAllocator;

fn arm() {
    ALLOCATIONS.store(0, Ordering::SeqCst);
    DEALLOCATIONS.store(0, Ordering::SeqCst);
    ARMED.with(|a| a.set(true));
}

fn disarm() -> (usize, usize) {
    ARMED.with(|a| a.set(false));
    (ALLOCATIONS.load(Ordering::SeqCst), DEALLOCATIONS.load(Ordering::SeqCst))
}

#[test]
fn process_and_set_head_do_not_allocate() {
    arm();
    drop(std::hint::black_box(Box::new([0u8; 64])));
    let (a, d) = disarm();
    assert!(a >= 1 && d >= 1, "allocator hook is not live");

    let mut b = Binaural::new(SpeakerLayout::Surround916, Head::Ku100, 48_000.0).unwrap();
    let channels = b.channels();
    let input: Vec<Vec<f32>> = (0..channels).map(|c| (0..512).map(|i| ((i + c * 7) as f32 * 0.01).sin() * 0.25).collect()).collect();
    let refs: Vec<&[f32]> = input.iter().map(Vec::as_slice).collect();
    let mut left = vec![0.0f32; 512];
    let mut right = vec![0.0f32; 512];

    arm();
    for block in [0usize, 1, 7, 64, 100] {
        for start in (0..512).step_by(block.max(1)) {
            let n = block.min(512 - start);
            let mut ins: [&[f32]; MAX_AUDIO_CHANNELS] = [&[]; MAX_AUDIO_CHANNELS];
            for (slot, c) in ins.iter_mut().zip(&refs) {
                *slot = &c[start..start + n];
            }
            b.process(&ins[..channels], &mut left[start..start + n], &mut right[start..start + n]);
            if start % 128 == 0 {
                b.set_head(if b.head() == Head::Ku100 { Head::Kemar } else { Head::Ku100 });
                b.set_lfe_db(-6.0);
            }
        }
    }
    b.set_head(Head::Kemar);
    b.set_lfe_db(0.0);
    b.process(&refs, &mut left, &mut right);
    b.reset();
    b.process(&refs, &mut left, &mut right);
    let (a, d) = disarm();
    assert_eq!((a, d), (0, 0), "process allocated {a} / freed {d}");
    assert!(left.iter().any(|&s| s != 0.0));
}
