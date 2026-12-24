//! `Levels` and the push into `MeterRelay` run in `process`: they must neither allocate nor free.
//!
//! The counting allocator counts only on the thread that armed it. The probe at the start proves
//! that it sees an allocation and a free.

use openplugin_core::{Levels, MeterRelay};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::hint::black_box;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static CALLS: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

fn count() {
    if ARMED.try_with(|a| a.get()).unwrap_or(false) {
        let _ = CALLS.try_with(|c| c.set(c.get() + 1));
    }
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        count();
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static A: Counting = Counting;

fn calls(f: impl FnOnce()) -> usize {
    CALLS.with(|c| c.set(0));
    ARMED.with(|a| a.set(true));
    f();
    ARMED.with(|a| a.set(false));
    CALLS.with(|c| c.get())
}

#[test]
fn levels_and_push_allocate_nothing() {
    assert_eq!(
        calls(|| drop(black_box(Box::new(1u64)))),
        2,
        "the counter sees an allocation and a free"
    );
    let (mut left, mut right) = ([0.5f32; 512], [f32::NAN; 512]);
    let io: [&mut [f32]; 2] = [&mut left, &mut right];
    let mut levels = Levels::default();
    let relay = MeterRelay::new();
    let counted = calls(|| {
        for block in 0..100 {
            levels.input(&io, 512);
            levels.reduction(3.0);
            levels.output(&io, 512);
            relay.push(levels.frame());
            if block % 7 == 0 {
                black_box(relay.take());
            }
        }
    });
    assert_eq!(counted, 0);
}
