//! The editor window of each system. Every file provides
//! `run_window(title, editor, poll, at_close) -> i32`: it shows the editor,
//! returns the exit code when the window closes, and runs `at_close` on
//! every way out, also where the system ends the process itself.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub(crate) use linux::run_window;
#[cfg(target_os = "macos")]
pub(crate) use macos::run_window;
#[cfg(windows)]
pub(crate) use windows::run_window;
