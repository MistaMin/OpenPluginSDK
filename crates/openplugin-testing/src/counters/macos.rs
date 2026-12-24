#![allow(unsafe_code)]

use std::ffi::{c_int, c_void};
use std::mem::{offset_of, size_of, zeroed};
use std::time::Duration;

const RUSAGE_INFO_V4: c_int = 4;
const CLOCK_THREAD_CPUTIME_ID: u32 = 16;

/// `struct rusage_info_v4` of `<sys/resource.h>`.
#[repr(C)]
#[allow(dead_code)]
struct RusageInfoV4 {
    uuid: [u8; 16],
    user_time: u64,
    system_time: u64,
    pkg_idle_wkups: u64,
    interrupt_wkups: u64,
    pageins: u64,
    wired_size: u64,
    resident_size: u64,
    phys_footprint: u64,
    proc_start_abstime: u64,
    proc_exit_abstime: u64,
    child_user_time: u64,
    child_system_time: u64,
    child_pkg_idle_wkups: u64,
    child_interrupt_wkups: u64,
    child_pageins: u64,
    child_elapsed_abstime: u64,
    diskio_bytesread: u64,
    diskio_byteswritten: u64,
    cpu_time_qos_default: u64,
    cpu_time_qos_maintenance: u64,
    cpu_time_qos_background: u64,
    cpu_time_qos_utility: u64,
    cpu_time_qos_legacy: u64,
    cpu_time_qos_user_initiated: u64,
    cpu_time_qos_user_interactive: u64,
    billed_system_time: u64,
    serviced_system_time: u64,
    logical_writes: u64,
    lifetime_max_phys_footprint: u64,
    instructions: u64,
    cycles: u64,
    billed_energy: u64,
    serviced_energy: u64,
    interval_max_phys_footprint: u64,
    runnable_time: u64,
}

// The kernel writes this many bytes, whatever the struct above says.
const _: () = assert!(size_of::<RusageInfoV4>() == 296 && offset_of!(RusageInfoV4, instructions) == 248);

#[repr(C)]
struct Timespec {
    seconds: i64,
    nanoseconds: i64,
}

unsafe extern "C" {
    fn proc_pid_rusage(pid: c_int, flavor: c_int, buffer: *mut c_void) -> c_int;
    fn clock_gettime(clock: u32, time: *mut Timespec) -> c_int;
}

pub fn process_counters() -> Option<(u64, u64)> {
    // SAFETY: the struct is plain integers and has the size the flavour asks for (asserted above).
    let (status, info) = unsafe {
        let mut info: RusageInfoV4 = zeroed();
        let status = proc_pid_rusage(std::process::id() as c_int, RUSAGE_INFO_V4, (&raw mut info).cast());
        (status, info)
    };
    (status == 0).then_some((info.instructions, info.cycles))
}

pub fn thread_cpu_time() -> Option<Duration> {
    let mut time = Timespec { seconds: 0, nanoseconds: 0 };
    // SAFETY: `Timespec` is the system's `struct timespec` on 64-bit targets.
    let status = unsafe { clock_gettime(CLOCK_THREAD_CPUTIME_ID, &raw mut time) };
    (status == 0).then(|| Duration::new(time.seconds as u64, time.nanoseconds as u32))
}
