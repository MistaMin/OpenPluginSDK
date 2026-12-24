#![allow(unsafe_code)]

use std::ffi::c_int;
use std::time::Duration;

const CLOCK_THREAD_CPUTIME_ID: c_int = 3;

#[repr(C)]
struct Timespec {
    seconds: i64,
    nanoseconds: i64,
}

unsafe extern "C" {
    fn clock_gettime(clock: c_int, time: *mut Timespec) -> c_int;
}

pub fn process_counters() -> Option<(u64, u64)> {
    None
}

pub fn thread_cpu_time() -> Option<Duration> {
    let mut time = Timespec { seconds: 0, nanoseconds: 0 };
    // SAFETY: `Timespec` is the system's `struct timespec` on 64-bit targets.
    let status = unsafe { clock_gettime(CLOCK_THREAD_CPUTIME_ID, &raw mut time) };
    (status == 0).then(|| Duration::new(time.seconds as u64, time.nanoseconds as u32))
}
