//! The one ARA call for the audio thread, `Link::generation`, must neither
//! allocate nor free, while the main thread changes the model under it.
//!
//! A counting global allocator forwards to `System` and counts only on a thread
//! that armed it, as in `worker_no_alloc.rs`. The probe at the start proves the
//! counters see an allocation and a free.

use openplugin_core::ara::{entry, DocumentKey};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
}
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static FREES: AtomicUsize = AtomicUsize::new(0);

struct Counting;

fn armed() -> bool {
    ARMED.try_with(|a| a.get()).unwrap_or(false)
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if armed() {
            ALLOCS.fetch_add(1, Ordering::SeqCst);
        }
        unsafe { System.alloc(l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        if armed() {
            ALLOCS.fetch_add(1, Ordering::SeqCst);
        }
        unsafe { System.alloc_zeroed(l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        if armed() {
            ALLOCS.fetch_add(1, Ordering::SeqCst);
        }
        unsafe { System.realloc(p, l, n) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if armed() {
            FREES.fetch_add(1, Ordering::SeqCst);
        }
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static A: Counting = Counting;

fn measure<R>(f: impl FnOnce() -> R) -> (R, usize, usize) {
    ALLOCS.store(0, Ordering::SeqCst);
    FREES.store(0, Ordering::SeqCst);
    ARMED.with(|a| a.set(true));
    let r = f();
    ARMED.with(|a| a.set(false));
    (r, ALLOCS.load(Ordering::SeqCst), FREES.load(Ordering::SeqCst))
}

#[test]
fn generation_allocates_nothing_while_the_model_changes() {
    let (_, a, f) = measure(|| drop(vec![1u8; 64]));
    assert!(a >= 1 && f >= 1, "the counters see an allocation and a free");

    let doc = DocumentKey(0xA110C);
    entry::open(doc, None);
    let id = entry::link_new();
    entry::link_bind(id, doc, 0, 0);
    let audio_side = entry::link(id).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    // The main thread edits the document as fast as it can meanwhile.
    let editing = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let mut n = 0u64;
            while !stop.load(Ordering::Relaxed) {
                n += 1;
                entry::source_set(doc, entry::SourceFields { key: n, persistent_id: format!("s{n}"), ..Default::default() });
                entry::source_remove(doc, n);
            }
        })
    };
    // Until the generation has moved 100 times (a condition, not a count of
    // loops: a slow machine just takes longer), or 20 seconds.
    let (seen, allocs, frees) = measure(|| {
        let start = Instant::now();
        let mut last = audio_side.generation();
        let mut moves = 0;
        while moves < 100 && start.elapsed() < Duration::from_secs(20) {
            let g = audio_side.generation();
            assert!(g >= last);
            moves += usize::from(g != last);
            last = g;
        }
        moves
    });
    stop.store(true, Ordering::Relaxed);
    editing.join().unwrap();
    assert_eq!((allocs, frees), (0, 0), "generation() allocated or freed");
    assert!(seen >= 100, "the generation moved while the document changed ({seen})");
    drop(audio_side);
    entry::link_free(id);
    entry::close(doc);
}
