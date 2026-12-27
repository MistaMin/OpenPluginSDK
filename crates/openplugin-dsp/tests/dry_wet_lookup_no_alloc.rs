//! `DryWet::mix` and `LookupTable::value` must not allocate, deallocate or reallocate.
//!
//! A counting `#[global_allocator]` forwards to `System` and counts only on the
//! thread that armed it, as in `tests/dither_no_alloc.rs`. A probe first proves
//! the counter sees an allocation, so the test cannot pass vacuously.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use openplugin_dsp::{DryWet, LookupTable};

thread_local! {
    // Armed per thread: the test harness's own threads never add to the count.
    // `const` initialisation, so reading it inside the allocator never allocates.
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
fn audio_thread_calls_do_not_allocate() {
    // Probe: the counter must see an allocation and a free.
    arm();
    drop(std::hint::black_box(Box::new([0u8; 64])));
    let (a, d) = disarm();
    assert!(a >= 1 && d >= 1, "allocator hook is not live");

    let mut dw = DryWet::prepare(2, 64, 48_000.0);
    dw.set_latency(37);
    let table = LookupTable::new(257, -1.0..=1.0, |x| x.tanh()).unwrap();
    let dry_l = vec![0.25f32; 512];
    let dry_r = vec![-0.25f32; 512];
    let mut wet_l = vec![0.5f32; 512];
    let mut wet_r = vec![-0.5f32; 512];

    arm();
    for _ in 0..8 {
        dw.set_mix(0.3);
        let _ = dw.mix_value();
        let _ = dw.latency();
        dw.set_latency(37);
        dw.mix(&[&dry_l[..256], &dry_r[..256]], &mut [&mut wet_l[..256], &mut wet_r[..256]]);
        dw.mix(&[&dry_l[256..], &dry_r[256..]], &mut [&mut wet_l[256..], &mut wet_r[256..]]);
        dw.set_mix(f32::NAN);
        dw.snap();
        dw.reset();
        let mut sum = 0.0f32;
        for x in [-2.0f32, -1.0, -0.5, 0.0, 0.25, 0.5, 1.0, 2.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            sum += table.value(x);
        }
        std::hint::black_box(sum);
    }
    let (a, d) = disarm();
    assert_eq!((a, d), (0, 0), "audio-thread calls allocated {a} / freed {d}");
}
