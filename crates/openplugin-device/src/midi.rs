//! MIDI input that is the same on every system: the port list, the open
//! handle, and the splitter that turns a byte stream into messages.
//!
//! A message is one to three bytes and starts with a status byte. The lengths
//! are the ones in the MIDI 1.0 specification: channel voice, system common
//! and system real-time. A real-time byte is delivered at once and leaves the
//! message around it alone. An undefined status byte is dropped. System
//! exclusive is not delivered.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(any(target_os = "macos", windows, test))]
use std::sync::atomic::AtomicUsize;

use crate::{DeviceError, midi_sys};

/// The callback a platform calls with one message.
pub(crate) type MidiCallback = Box<dyn FnMut(&[u8]) + Send>;

/// One MIDI input port, as [`midi_inputs`] lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct MidiPort {
    /// The id to pass to [`open_midi_input`]. It stays usable for as long as
    /// the system keeps this port; what it is made of depends on the system.
    pub id: String,
    /// The name to show to a person.
    pub name: String,
}

/// An open MIDI input. Dropping it disconnects the port. After the drop
/// returns, the callback does not run again.
pub struct MidiInput {
    inner: midi_sys::MidiInput,
}

impl MidiInput {
    /// `false` once the device is gone or the callback panicked. It never
    /// turns `true` again: drop the input and open it again.
    pub fn is_connected(&self) -> bool {
        self.inner.is_connected()
    }
}

impl std::fmt::Debug for MidiInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MidiInput").field("connected", &self.is_connected()).finish()
    }
}

/// The ports a keyboard or another program sends from. Empty when there is none.
///
/// Not for the MIDI thread.
pub fn midi_inputs() -> Result<Vec<MidiPort>, DeviceError> {
    midi_sys::midi_inputs()
}

/// Open a port. `on_message` gets one complete message per call.
///
/// The slice is one to three bytes, starting with a status byte, and is valid
/// only for the call. System exclusive is left out. The callback runs on the
/// system's MIDI thread, so it must not allocate, lock or block. If it panics,
/// [`MidiInput::is_connected`] turns `false` and it is not called again.
///
/// ```no_run
/// use openplugin_device::open_midi_input;
///
/// let input = open_midi_input("port", |message| {
///     let _status = message[0];
/// })?;
/// assert!(input.is_connected());
/// # Ok::<(), openplugin_device::DeviceError>(())
/// ```
pub fn open_midi_input(id: &str, on_message: impl FnMut(&[u8]) + Send + 'static) -> Result<MidiInput, DeviceError> {
    let connected = Arc::new(AtomicBool::new(true));
    let inbox = Inbox::new(Box::new(on_message), Arc::clone(&connected));
    Ok(MidiInput { inner: midi_sys::open_midi_input(id, inbox)? })
}

/// How many data bytes follow `status` for a defined short message.
///
/// `None` is system exclusive, an undefined status, or a data byte. The
/// numbers are the MIDI 1.0 status table.
pub(crate) fn data_len(status: u8) -> Option<u8> {
    match status {
        0x80..=0xBF | 0xE0..=0xEF | 0xF2 => Some(2),
        0xC0..=0xDF | 0xF1 | 0xF3 => Some(1),
        0xF6 | 0xF8 | 0xFA | 0xFB | 0xFC | 0xFE | 0xFF => Some(0),
        _ => None,
    }
}

/// Gives each port a unique id. The first keeps `name`. The next one with the
/// same name gets `name 2`, then `name 3`, and so on.
#[cfg(any(windows, target_os = "linux", test))]
pub(crate) fn unique_names(names: &[String]) -> Vec<String> {
    let mut used = std::collections::BTreeSet::new();
    let mut ids = Vec::with_capacity(names.len());
    for name in names {
        let mut id = name.clone();
        let mut n = 2u32;
        while !used.insert(id.clone()) {
            id = format!("{name} {n}");
            n += 1;
        }
        ids.push(id);
    }
    ids
}

/// The caller's callback and the splitter, with the panic guard. A platform
/// calls [`Inbox::push`] and never the callback itself.
pub(crate) struct Inbox {
    callback: MidiCallback,
    connected: Arc<AtomicBool>,
    splitter: Splitter,
}

impl Inbox {
    pub(crate) fn new(callback: MidiCallback, connected: Arc<AtomicBool>) -> Self {
        Self { callback, connected, splitter: Splitter::new() }
    }

    pub(crate) fn flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.connected)
    }

    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    #[cfg(any(windows, target_os = "linux"))]
    pub(crate) fn disconnect(&self) {
        self.connected.store(false, Ordering::Release);
    }

    /// Feed one packet. Does not allocate, lock or unwind.
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        if !self.connected.load(Ordering::Acquire) {
            return;
        }
        let Inbox { callback, connected, splitter } = self;
        if catch_unwind(AssertUnwindSafe(|| splitter.push(bytes, callback))).is_err() {
            connected.store(false, Ordering::Release);
        }
    }
}

/// Counts entries into the system callback so `Drop` can wait for it.
#[cfg(any(target_os = "macos", windows))]
pub(crate) struct Slot {
    entered: AtomicUsize,
    inbox: std::cell::UnsafeCell<Inbox>,
}

#[cfg(any(target_os = "macos", windows))]
impl Slot {
    pub(crate) fn new(inbox: Inbox) -> Self {
        Self { entered: AtomicUsize::new(0), inbox: std::cell::UnsafeCell::new(inbox) }
    }

    /// Count this system callback until the guard drops, including the work
    /// before [`Slot::push`]. Drop waits for that count.
    pub(crate) fn hold(&self) -> SlotHold<'_> {
        self.entered.fetch_add(1, Ordering::AcqRel);
        SlotHold(self)
    }

    pub(crate) fn push(&self, bytes: &[u8]) {
        // SAFETY: the system calls this slot from one callback at a time.
        // Drop waits until `entered` is zero before freeing it, and does not
        // touch the inbox until then. `hold` covers the rest of the callback.
        unsafe { (*self.inbox.get()).push(bytes) };
    }

    #[cfg(windows)]
    pub(crate) fn disconnect(&self) {
        // SAFETY: same as [`Slot::push`]. This only stores an atomic.
        unsafe { (*self.inbox.get()).disconnect() };
    }

    pub(crate) fn wait_until_idle(&self) {
        while self.entered.load(Ordering::Acquire) != 0 {
            std::thread::yield_now();
        }
    }
}

/// Decrements [`Slot`]'s callback count when the system callback returns.
#[cfg(any(target_os = "macos", windows))]
pub(crate) struct SlotHold<'a>(&'a Slot);

#[cfg(any(target_os = "macos", windows))]
impl Drop for SlotHold<'_> {
    fn drop(&mut self) {
        self.0.entered.fetch_sub(1, Ordering::Release);
    }
}

/// Running status, a message split across packets, and system exclusive.
struct Splitter {
    /// Last channel status, or 0 when running status is clear.
    run: u8,
    current: u8,
    need: u8,
    have: u8,
    data: [u8; 2],
    sysex: bool,
}

impl Splitter {
    const fn new() -> Self {
        Self { run: 0, current: 0, need: 0, have: 0, data: [0; 2], sysex: false }
    }

    fn push(&mut self, bytes: &[u8], emit: &mut dyn FnMut(&[u8])) {
        for &byte in bytes {
            self.one(byte, emit);
        }
    }

    fn one(&mut self, byte: u8, emit: &mut dyn FnMut(&[u8])) {
        // Real-time messages are one byte and may sit inside another message.
        if byte >= 0xF8 {
            if data_len(byte).is_some() {
                emit(&[byte]);
            }
            return;
        }
        if byte >= 0x80 {
            self.sysex = false;
            self.have = 0;
            self.need = 0;
            self.run = 0;
            if byte == 0xF0 {
                self.sysex = true;
                return;
            }
            let Some(extra) = data_len(byte) else {
                return;
            };
            if extra == 0 {
                emit(&[byte]);
                return;
            }
            self.current = byte;
            self.need = extra;
            // Only a channel message leaves running status behind.
            if byte < 0xF0 {
                self.run = byte;
            }
            return;
        }
        if self.sysex || (self.need == 0 && self.run == 0) {
            return;
        }
        if self.need == 0 {
            let Some(extra) = data_len(self.run) else {
                return;
            };
            self.current = self.run;
            self.need = extra;
            self.have = 0;
        }
        if (self.have as usize) < self.data.len() {
            self.data[self.have as usize] = byte;
        }
        self.have = self.have.saturating_add(1);
        if self.have < self.need {
            return;
        }
        self.emit_current(emit);
        self.have = 0;
        self.need = 0;
    }

    fn emit_current(&self, emit: &mut dyn FnMut(&[u8])) {
        let extra = self.need as usize;
        if extra > self.data.len() {
            return;
        }
        let mut msg = [0u8; 3];
        msg[0] = self.current;
        let mut i = 0;
        while i < extra {
            msg[i + 1] = self.data[i];
            i += 1;
        }
        emit(&msg[..extra + 1]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(parts: &[&[u8]]) -> Vec<Vec<u8>> {
        let mut splitter = Splitter::new();
        let mut out = Vec::new();
        for part in parts {
            splitter.push(part, &mut |msg| out.push(msg.to_vec()));
        }
        out
    }

    fn one(bytes: &[u8]) -> Vec<Vec<u8>> {
        feed(&[bytes])
    }

    #[test]
    fn channel_messages_have_the_spec_length() {
        assert_eq!(one(&[0x90, 0x3C, 0x40]), vec![vec![0x90, 0x3C, 0x40]]);
        assert_eq!(one(&[0x80, 0x3C, 0x40]), vec![vec![0x80, 0x3C, 0x40]]);
        assert_eq!(one(&[0xA0, 0x3C, 0x10]), vec![vec![0xA0, 0x3C, 0x10]]);
        assert_eq!(one(&[0xB0, 0x07, 0x7F]), vec![vec![0xB0, 0x07, 0x7F]]);
        assert_eq!(one(&[0xC0, 0x05]), vec![vec![0xC0, 0x05]]);
        assert_eq!(one(&[0xD0, 0x40]), vec![vec![0xD0, 0x40]]);
        assert_eq!(one(&[0xE0, 0x00, 0x40]), vec![vec![0xE0, 0x00, 0x40]]);
        // A note-on with velocity 0 is still a note-on.
        assert_eq!(one(&[0x90, 0x3C, 0x00]), vec![vec![0x90, 0x3C, 0x00]]);
    }

    #[test]
    fn the_status_byte_picks_the_length_from_the_midi_spec() {
        for status in 0x80..0xC0 {
            assert_eq!(data_len(status), Some(2), "{status:#x}");
        }
        for status in 0xC0..0xE0 {
            assert_eq!(data_len(status), Some(1), "{status:#x}");
        }
        for status in 0xE0..0xF0 {
            assert_eq!(data_len(status), Some(2), "{status:#x}");
        }
        assert_eq!(data_len(0xF1), Some(1));
        assert_eq!(data_len(0xF2), Some(2));
        assert_eq!(data_len(0xF3), Some(1));
        assert_eq!(data_len(0xF6), Some(0));
        for status in [0xF8, 0xFA, 0xFB, 0xFC, 0xFE, 0xFF] {
            assert_eq!(data_len(status), Some(0), "{status:#x}");
        }
        for status in [0xF0, 0xF4, 0xF5, 0xF7, 0xF9, 0xFD] {
            assert_eq!(data_len(status), None, "{status:#x}");
        }
    }

    #[test]
    fn running_status_repeats_the_channel_message() {
        assert_eq!(one(&[0x90, 0x3C, 0x40, 0x3E, 0x40]), vec![vec![0x90, 0x3C, 0x40], vec![0x90, 0x3E, 0x40]]);
        assert_eq!(one(&[0xC0, 0x01, 0x02]), vec![vec![0xC0, 0x01], vec![0xC0, 0x02]]);
    }

    #[test]
    fn a_clock_inside_a_note_is_its_own_message() {
        assert_eq!(one(&[0x90, 0x3C, 0xF8, 0x40]), vec![vec![0xF8], vec![0x90, 0x3C, 0x40]]);
        assert_eq!(one(&[0x90, 0x3C, 0x40, 0xF8, 0x3E, 0x40]), vec![vec![0x90, 0x3C, 0x40], vec![0xF8], vec![0x90, 0x3E, 0x40]]);
        // Undefined real-time bytes are dropped and do not break the note.
        assert_eq!(one(&[0x90, 0xF9, 0x3C, 0x40]), vec![vec![0x90, 0x3C, 0x40]]);
        assert_eq!(one(&[0xFA, 0xFD, 0xFB]), vec![vec![0xFA], vec![0xFB]]);
    }

    #[test]
    fn system_common_messages_and_the_bytes_that_are_dropped() {
        assert_eq!(one(&[0xF6]), vec![vec![0xF6]]);
        assert_eq!(one(&[0xF2, 0x00, 0x08]), vec![vec![0xF2, 0x00, 0x08]]);
        assert_eq!(one(&[0xF1, 0x21]), vec![vec![0xF1, 0x21]]);
        assert_eq!(one(&[0xF3, 0x02]), vec![vec![0xF3, 0x02]]);
        assert_eq!(one(&[0xF8, 0xFA, 0xFB, 0xFC, 0xFE, 0xFF]), vec![vec![0xF8], vec![0xFA], vec![0xFB], vec![0xFC], vec![0xFE], vec![0xFF]]);
        // System common clears running status. The data bytes after it go.
        assert_eq!(one(&[0x90, 0x3C, 0x40, 0xF6, 0x3E, 0x40]), vec![vec![0x90, 0x3C, 0x40], vec![0xF6]]);
        // No status yet: a data byte is not a message.
        assert_eq!(one(&[0x3C, 0x40]), Vec::<Vec<u8>>::new());
        // Undefined system common is dropped, not given a guessed length.
        assert_eq!(one(&[0xF4, 0x01, 0x02, 0x90, 0x3C, 0x40]), vec![vec![0x90, 0x3C, 0x40]]);
        assert_eq!(one(&[0xF5, 0x90, 0x3C, 0x40]), vec![vec![0x90, 0x3C, 0x40]]);
        // A new status abandons the unfinished message. A stray end-of-exclusive too.
        assert_eq!(one(&[0x90, 0x3C, 0x80, 0x3C, 0x00]), vec![vec![0x80, 0x3C, 0x00]]);
        assert_eq!(one(&[0xF7, 0x90, 0x3C, 0x40]), vec![vec![0x90, 0x3C, 0x40]]);
    }

    #[test]
    fn system_exclusive_is_left_out_even_across_packets() {
        assert_eq!(one(&[0xF0, 0x01, 0x02, 0xF7]), Vec::<Vec<u8>>::new());
        assert_eq!(feed(&[&[0xF0, 0x01], &[0x02, 0xF7]]), Vec::<Vec<u8>>::new());
        assert_eq!(one(&[0xF0, 0x01, 0x02, 0x90, 0x3C, 0x40]), vec![vec![0x90, 0x3C, 0x40]]);
        assert_eq!(one(&[0xF0, 0x01, 0xF8, 0x02, 0xF7]), vec![vec![0xF8]]);
        assert_eq!(feed(&[&[0x90, 0x3C], &[0x40]]), vec![vec![0x90, 0x3C, 0x40]]);
    }

    #[test]
    fn the_same_stream_cut_at_every_place_gives_the_same_messages() {
        // Note, clock inside it, running status, sysex with a clock, tune
        // request, a data byte, an undefined status, start, running program change.
        let bytes = [0x90, 0x3C, 0xF8, 0x40, 0x3E, 0x40, 0xF0, 0x01, 0xF8, 0x02, 0xF7, 0xF6, 0x11, 0xF4, 0x00, 0xFA, 0xC0, 0x01, 0x02];
        let expected = [vec![0xF8], vec![0x90, 0x3C, 0x40], vec![0x90, 0x3E, 0x40], vec![0xF8], vec![0xF6], vec![0xFA], vec![0xC0, 0x01], vec![0xC0, 0x02]];
        assert_eq!(one(&bytes), expected);
        for cut in 0..=bytes.len() {
            assert_eq!(feed(&[&bytes[..cut], &bytes[cut..]]), expected, "cut at {cut}");
        }
        let singles: Vec<[u8; 1]> = bytes.iter().copied().map(|byte| [byte]).collect();
        let parts: Vec<&[u8]> = singles.iter().map(|byte| byte.as_slice()).collect();
        assert_eq!(feed(&parts), expected);
    }

    #[test]
    fn duplicate_port_names_get_a_counter() {
        let names = ["USB".to_string(), "Pad".to_string(), "USB".to_string(), "USB 2".to_string()];
        assert_eq!(unique_names(&names), ["USB", "Pad", "USB 2", "USB 2 2"]);
    }

    #[test]
    fn a_panic_in_the_callback_stops_it() {
        let connected = Arc::new(AtomicBool::new(true));
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&calls);
        let mut inbox = Inbox::new(
            Box::new(move |_| {
                let n = seen.fetch_add(1, Ordering::AcqRel) + 1;
                assert_eq!(n, 1, "called after a panic");
                panic!("the panic of this test");
            }),
            Arc::clone(&connected),
        );
        inbox.push(&[0x90, 0x3C, 0x40]);
        assert!(!connected.load(Ordering::Acquire));
        inbox.push(&[0x90, 0x3C, 0x40]);
        assert!(!inbox.is_connected());
        assert_eq!(calls.load(Ordering::Acquire), 1);
    }
}
