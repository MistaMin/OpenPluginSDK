//! The switch that picks one system's file. Work for one platform edits only
//! that platform's file (docs/PLATFORMS.md).
//!
//! Every platform file provides:
//!
//! - `outputs()` and `inputs()`: the devices in the system's order, with
//!   exactly one `is_default` when the system names a default. No device is an
//!   empty list, no audio system is [`NoSystem`](crate::DeviceError::NoSystem).
//! - `open_output(request, status, build)` and `open_input(request, status,
//!   build)`: settle the format, call `build` with it once, start the device,
//!   and return the running stream with that format. `request` was checked:
//!   the rate is a sane number and the block is 1 to 8192 frames. The block is
//!   a wish and never the reason for an error. The id of a device of the other
//!   direction is an [`UnknownDevice`](crate::DeviceError::UnknownDevice), and
//!   that device is not opened. On an error nothing keeps running.
//! - `Stream`: `Send`. Its `Drop` stops the device and waits until the audio
//!   thread has left the callback for good.
//!
//! The audio thread calls only [`OutputSide::render`](crate::stream::OutputSide::render)
//! or [`InputSide::deliver`](crate::stream::InputSide::deliver). Between two
//! calls it does not allocate, lock, log or panic. It reports a lost device
//! with [`Status::stop`](crate::stream::Status::stop) and late samples with
//! [`Status::glitch`](crate::stream::Status::glitch). It leaves the CPU's
//! float mode alone: whoever runs a plugin sets that (`DenormalGuard`), and a
//! plugin may refuse it.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::*;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::*;

/// The number of the calling thread, never 0. `std` keeps its own in a
/// `thread_local`, and the first use of one allocates on a macOS audio thread.
#[cfg(unix)]
pub(crate) fn thread_number() -> usize {
    unsafe extern "C" {
        // `pthread_t` is a pointer on macOS and an unsigned long on Linux.
        safe fn pthread_self() -> usize;
    }
    pthread_self()
}

/// As above.
#[cfg(windows)]
pub(crate) fn thread_number() -> usize {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        safe fn GetCurrentThreadId() -> u32;
    }
    GetCurrentThreadId() as usize
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
compile_error!("openplugin-device supports macOS, Linux and Windows");
