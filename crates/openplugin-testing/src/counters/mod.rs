//! What the processor did, from the system's own counters.
//!
//! Each platform file provides `process_counters` and `thread_cpu_time` (docs/PLATFORMS.md).

use std::time::Duration;

#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
#[path = "linux.rs"]
mod sys;
#[cfg(all(target_os = "macos", target_pointer_width = "64"))]
#[path = "macos.rs"]
mod sys;
#[cfg(not(all(any(target_os = "linux", target_os = "macos"), target_pointer_width = "64")))]
#[path = "unsupported.rs"]
mod sys;

/// Instructions and clock cycles this process has used since it started
/// ([`process_counters`]). Take it before and after some work and subtract.
///
/// ```
/// use openplugin_testing::process_counters;
///
/// if let Some(before) = process_counters() {
///     let sum: u64 = (0..10_000).map(std::hint::black_box).sum();
///     let after = process_counters().unwrap();
///     println!("{} instructions for {sum}", after.instructions - before.instructions);
/// }
/// ```
#[non_exhaustive]
#[derive(Clone, Copy, Debug)]
pub struct CpuCounters {
    /// Instructions finished. Almost the same in every run, on a busy machine too.
    pub instructions: u64,
    /// Clock cycles used. They change with the clock speed and with what is in the caches.
    pub cycles: u64,
}

/// The processor's counters for the whole process, every thread included. So measure in a test
/// binary that runs one thread: `cargo test --release -- --test-threads=1`.
///
/// Only macOS has them without special rights. `None` elsewhere, when the system refuses, and
/// when it gives zeros, as a virtual machine may.
pub fn process_counters() -> Option<CpuCounters> {
    let (instructions, cycles) = sys::process_counters()?;
    (instructions > 0 || cycles > 0).then_some(CpuCounters { instructions, cycles })
}

/// The processor time the calling thread has used. It stands still while the thread waits or
/// another program has the core, so it says more than a clock on a busy machine.
///
/// macOS and Linux, 64-bit. `None` elsewhere.
///
/// ```
/// use openplugin_testing::thread_cpu_time;
///
/// if let Some(before) = thread_cpu_time() {
///     assert!(thread_cpu_time().unwrap() >= before);
/// }
/// ```
pub fn thread_cpu_time() -> Option<Duration> {
    sys::thread_cpu_time()
}
