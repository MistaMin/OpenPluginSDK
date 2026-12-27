//! Module: openplugin-device
//! Purpose: Lists and opens the machine's audio devices and MIDI inputs for a standalone plugin.
//! Dependencies: none; the system calls are declared by hand in `sys/` and `midi_sys/`.
//! Entry: `outputs`, `inputs`, `open_output`, `open_input`, `Stream`, `midi_inputs`, `open_midi_input`.
//! Audio thread: audio callbacks run on the system's audio thread, MIDI callbacks on its MIDI thread.
//!
//! Audio devices straight from the operating system: CoreAudio on macOS,
//! WASAPI on Windows, ALSA on Linux. MIDI inputs use CoreMIDI, winmm and the ALSA sequencer.
//!
//! A stream takes a function that makes the callback. It is called once, with
//! the format the device really runs at, before the first block:
//!
//! ```no_run
//! use openplugin_device::{open_output, StreamRequest};
//!
//! let stream = open_output(&StreamRequest::default(), |format| {
//!     let step = 220.0 / format.sample_rate;
//!     let channels = usize::from(format.channels);
//!     let mut phase = 0.0f64;
//!     move |out: &mut [f32]| {
//!         for frame in out.chunks_exact_mut(channels) {
//!             frame.fill((phase * std::f64::consts::TAU).sin() as f32 * 0.1);
//!             phase = (phase + step).fract();
//!         }
//!     }
//! })?;
//! std::thread::sleep(std::time::Duration::from_secs(1));
//! assert!(stream.is_running());
//! # Ok::<(), openplugin_device::DeviceError>(())
//! ```
//!
//! The crate never changes a device's own settings, such as its sample rate:
//! other programs use the device too.

#![deny(missing_docs)]
#![allow(unsafe_code)]

mod midi;
mod midi_sys;
mod stream;
mod sys;

pub use midi::{MidiInput, MidiPort, midi_inputs, open_midi_input};
pub use stream::Stream;

use stream::{InputSide, OutputSide, Status};
use std::sync::Arc;

/// One audio device, as [`outputs`] or [`inputs`] lists it.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct DeviceInfo {
    /// The system's own name for the device. It stays the same across restarts
    /// where the system allows it; pass it in [`StreamRequest::device`].
    pub id: String,
    /// The name to show to a person.
    pub name: String,
    /// Whether the system uses this device when a program names none.
    pub is_default: bool,
    /// Channels in the direction it was listed for.
    pub channels: u16,
    /// The rate the device runs at now, in Hz.
    pub sample_rate: f64,
}

/// What to open. The default is the system's default device at its own rate and block size.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StreamRequest {
    /// A [`DeviceInfo::id`], or `None` for the default device.
    pub device: Option<String>,
    /// The stream's rate in Hz, or `None` for the rate the device runs at. The
    /// system converts when the two differ; the device's own rate stays.
    pub sample_rate: Option<f64>,
    /// The block size to ask for. It is a wish: read [`StreamFormat::max_frames`].
    /// Streams on one device can share its block size, and then the first one
    /// decides: to change it, drop the old stream before opening the new one.
    pub block_frames: Option<u32>,
}

/// What a stream really runs at. It does not change while the stream is open.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct StreamFormat {
    /// Rate in Hz of the samples in the callback.
    pub sample_rate: f64,
    /// Interleaved channels in the callback's buffer.
    pub channels: u16,
    /// Most frames one callback gets. It may get fewer, and a different number each time.
    pub max_frames: u32,
}

/// Why a device call failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeviceError {
    /// The machine has no audio system this crate can reach.
    NoSystem,
    /// There is no device in this direction.
    NoDevice,
    /// No device has the requested id.
    UnknownDevice,
    /// Another program holds the device.
    Busy,
    /// The system or the user does not allow it, for example access to a microphone.
    NotAllowed,
    /// The device cannot run at the requested rate, or the request is not a usable number.
    FormatRefused,
    /// Any other failure: the system call and the code it returned.
    Os {
        /// The system call that failed.
        call: &'static str,
        /// Its error code, as the system gives it.
        code: i32,
    },
}

impl std::fmt::Display for DeviceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSystem => f.write_str("this machine has no audio system to open"),
            Self::NoDevice => f.write_str("there is no audio device"),
            Self::UnknownDevice => f.write_str("the audio device is not there"),
            Self::Busy => f.write_str("another program is using the audio device"),
            Self::NotAllowed => f.write_str("the system does not allow access to the audio device"),
            Self::FormatRefused => f.write_str("the audio device refuses this format"),
            Self::Os { call, code } => write!(f, "{call} failed with code {code}"),
        }
    }
}

impl std::error::Error for DeviceError {}

/// The devices that play, the default one first. An empty list means the
/// machine has none. Not for the audio thread.
pub fn outputs() -> Result<Vec<DeviceInfo>, DeviceError> {
    sys::outputs().map(default_first)
}

/// The devices that record, the default one first. Listing them asks for no
/// permission; [`open_input`] may. Not for the audio thread.
pub fn inputs() -> Result<Vec<DeviceInfo>, DeviceError> {
    sys::inputs().map(default_first)
}

/// Open a device for playing and start it.
///
/// `build` gets the final format and returns the callback. The callback fills
/// interleaved samples; the buffer arrives silent. It runs on the system's
/// audio thread, so it must not allocate, lock or block. A sample that is not
/// finite is played as silence. If the callback panics, the stream stays
/// silent and [`Stream::is_running`] turns `false`.
pub fn open_output<F>(request: &StreamRequest, build: impl FnOnce(StreamFormat) -> F) -> Result<Stream, DeviceError>
where
    F: FnMut(&mut [f32]) + Send + 'static,
{
    let request = &checked(request)?;
    let status = Arc::new(Status::new());
    let shared = Arc::clone(&status);
    let (inner, format) = sys::open_output(request, Arc::clone(&status), Box::new(move |format| OutputSide::new(format, shared, Box::new(build(format)))))?;
    Ok(Stream::new(inner, format, status))
}

/// Open a device for recording and start it.
///
/// `build` gets the final format and returns the callback, which reads
/// interleaved samples under the same rules as in [`open_output`]. An input
/// and an output are two streams with two clocks: a program that joins them
/// needs a queue between them. macOS asks the user for the microphone.
pub fn open_input<F>(request: &StreamRequest, build: impl FnOnce(StreamFormat) -> F) -> Result<Stream, DeviceError>
where
    F: FnMut(&[f32]) + Send + 'static,
{
    let request = &checked(request)?;
    let status = Arc::new(Status::new());
    let shared = Arc::clone(&status);
    let (inner, format) = sys::open_input(request, Arc::clone(&status), Box::new(move |format| InputSide::new(format, shared, Box::new(build(format)))))?;
    Ok(Stream::new(inner, format, status))
}

fn default_first(mut devices: Vec<DeviceInfo>) -> Vec<DeviceInfo> {
    devices.sort_by_key(|device| !device.is_default);
    devices
}

/// The largest block to ask a system for: some take any number and then really
/// make a buffer of that length.
const MAX_BLOCK_FRAMES: u32 = 8192;

fn checked(request: &StreamRequest) -> Result<StreamRequest, DeviceError> {
    let rate_ok = request.sample_rate.is_none_or(|rate| (1_000.0..=1_000_000.0).contains(&rate));
    if !rate_ok || request.block_frames == Some(0) {
        return Err(DeviceError::FormatRefused);
    }
    Ok(StreamRequest { block_frames: request.block_frames.map(|frames| frames.min(MAX_BLOCK_FRAMES)), ..request.clone() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_huge_block_is_cut_and_the_rest_of_the_request_stays() {
        let request = |block_frames| StreamRequest { device: Some("id".into()), sample_rate: Some(44_100.0), block_frames };
        assert_eq!(checked(&request(Some(u32::MAX))), Ok(request(Some(8192))));
        assert_eq!(checked(&request(Some(256))), Ok(request(Some(256))));
        assert_eq!(checked(&request(None)), Ok(request(None)));
        assert_eq!(checked(&request(Some(0))), Err(DeviceError::FormatRefused));
    }
}
