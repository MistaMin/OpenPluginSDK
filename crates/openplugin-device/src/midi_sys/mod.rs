//! The switch that picks one system's MIDI file. Work for one platform edits
//! only that platform's file (docs/PLATFORMS.md).
//!
//! Every platform file provides:
//!
//! - `midi_inputs()`: the ports a keyboard or another program sends from, in
//!   the system's order. No port is an empty list. No MIDI system is
//!   [`NoSystem`](crate::DeviceError::NoSystem). Ids are unique.
//! - `open_midi_input(id, inbox)`: connect that port. [`Inbox::push`](crate::midi::Inbox::push)
//!   is called on the system's MIDI thread with the bytes of one packet. On an
//!   error nothing is left open.
//! - `MidiInput`: `Send`. Its `Drop` disconnects and waits until the MIDI
//!   thread has left the callback, unless the drop runs on that thread: then
//!   it does not wait. Drop an input outside every MIDI callback. `is_connected`
//!   is false once it has seen the device gone or the callback panicked, and
//!   it stays false. It is not for a MIDI callback.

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

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
compile_error!("openplugin-device supports macOS, Linux and Windows");
