//! MIDI input that is the same on every system: the port list, the open
//! handle, and the splitter that turns a byte stream into messages.
//!
//! A message is one to three bytes and starts with a status byte. The lengths
//! are the ones in the MIDI 1.0 specification: channel voice, system common
//! and system real-time. A real-time byte is delivered at once and leaves the
//! message around it alone. An undefined status byte is dropped. System
//! exclusive is not delivered.

use std::sync::Arc;
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, AtomicUsize};

use crate::stream::Status;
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
///
/// Drop it outside every MIDI callback. On macOS, dropping a different input
/// from inside a callback hangs in CoreMIDI. Dropping this input from inside
/// its own callback does not wait: that callback stops and is not called
/// again, and the port stays open until the program ends.
pub struct MidiInput {
    inner: midi_sys::MidiInput,
}

impl MidiInput {
    /// `false` once the device is gone or the callback panicked. It never
    /// turns `true` again: drop the input and open it again.
    ///
    /// Ask it regularly. A device that is unplugged and plugged back in
    /// between two calls is not noticed, because that absence was never seen.
    /// Not for a MIDI callback: this may ask the system. `Debug` prints the
    /// stored state and does not ask.
    pub fn is_connected(&self) -> bool {
        self.inner.is_connected()
    }
}

impl std::fmt::Debug for MidiInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The stored flag only. `is_connected` may ask the system.
        f.debug_struct("MidiInput").field("connected", &self.inner.running()).finish()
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
/// Drop the [`MidiInput`] outside every MIDI callback. Dropping it from inside
/// its own callback stops that callback and leaves the port open until the
/// program ends. On macOS, dropping a different input from inside a callback
/// hangs in CoreMIDI.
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
    let status = Arc::new(Status::new());
    let inbox = Inbox::new(Box::new(on_message), Arc::clone(&status));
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
    status: Arc<Status>,
    splitter: Splitter,
}

impl Inbox {
    pub(crate) fn new(callback: MidiCallback, status: Arc<Status>) -> Self {
        Self { callback, status, splitter: Splitter::new() }
    }

    pub(crate) fn status(&self) -> Arc<Status> {
        Arc::clone(&self.status)
    }

    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn is_connected(&self) -> bool {
        self.status.is_running()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn disconnect(&self) {
        self.status.stop();
    }

    /// Feed one packet. Does not allocate, lock or unwind. Once the input has
    /// stopped, later messages in this packet are not delivered.
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        if !self.status.is_running() {
            return;
        }
        let Inbox { callback, status, splitter } = self;
        let mut rest = bytes;
        status.run(
            std::iter::from_fn(|| {
                loop {
                    let (&byte, tail) = rest.split_first()?;
                    rest = tail;
                    if let Some(message) = splitter.one(byte) {
                        return Some(message);
                    }
                }
            }),
            |message| callback(message.as_slice()),
        );
    }
}

impl Drop for Inbox {
    fn drop(&mut self) {
        // The callback may own the `MidiInput`. Free it while this thread is
        // marked inside, so that drop does not wait for itself.
        self.status.enter(|| self.callback = Box::new(|_| ()));
    }
}

/// Counts entries into the Windows callback so `Drop` can wait for it.
/// `midiInClose` does not promise that the callback has returned.
/// The status lives here, not only in the inbox: `MIM_CLOSE` can arrive on
/// another thread while a message is handled.
#[cfg(windows)]
pub(crate) struct Slot {
    entered: AtomicUsize,
    busy: AtomicBool,
    status: Arc<Status>,
    inbox: std::cell::UnsafeCell<Inbox>,
}

#[cfg(windows)]
impl Slot {
    pub(crate) fn new(inbox: Inbox) -> Self {
        let status = inbox.status();
        Self { entered: AtomicUsize::new(0), busy: AtomicBool::new(false), status, inbox: std::cell::UnsafeCell::new(inbox) }
    }

    /// Count this system callback until the guard drops, including the work
    /// before [`Slot::push`]. Drop waits for that count.
    pub(crate) fn hold(&self) -> SlotHold<'_> {
        self.entered.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        SlotHold(self)
    }

    pub(crate) fn push(&self, bytes: &[u8]) {
        // Two callbacks can overlap. The flag keeps a single `&mut Inbox`.
        // A message that arrives while one is in progress is dropped.
        if self.busy.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return;
        }
        let _clear = BusyClear(&self.busy);
        // SAFETY: `busy` was false and is now true, so this is the only
        // `&mut Inbox`. Drop waits until `entered` is zero before freeing
        // the slot, and does not touch the inbox. `disconnect` does not
        // borrow it.
        unsafe { (*self.inbox.get()).push(bytes) };
    }

    pub(crate) fn disconnect(&self) {
        self.status.stop();
    }

    pub(crate) fn wait_until_idle(&self) {
        while self.entered.load(std::sync::atomic::Ordering::Acquire) != 0 {
            std::thread::yield_now();
        }
    }
}

/// Decrements [`Slot`]'s callback count when the system callback returns.
#[cfg(windows)]
pub(crate) struct SlotHold<'a>(&'a Slot);

#[cfg(windows)]
impl Drop for SlotHold<'_> {
    fn drop(&mut self) {
        self.0.entered.fetch_sub(1, std::sync::atomic::Ordering::Release);
    }
}

/// Clears [`Slot`]'s busy flag when `push` returns, including on a panic.
#[cfg(windows)]
struct BusyClear<'a>(&'a AtomicBool);

#[cfg(windows)]
impl Drop for BusyClear<'_> {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// `true` for `SND_SEQ_EVENT_SYSEX` (130, asequencer.h). Those bytes are not
/// decoded: a long system exclusive does not fit the decode buffer, and a
/// later piece would be read as running status.
#[cfg(any(target_os = "linux", test))]
fn is_alsa_sysex(event_type: u8) -> bool {
    event_type == 130
}

/// Runs `deliver` unless the event is system exclusive. The decoder stays
/// inside `deliver`, so a system exclusive is never decoded.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn accept_alsa_event(event_type: u8, deliver: impl FnOnce()) {
    if !is_alsa_sysex(event_type) {
        deliver();
    }
}

/// Whether an open Windows input is still in `listed`.
/// Each item is the device name, its interface path, and the public id.
/// The path distinguishes two devices that share a name. A listed port of
/// the same name whose path could not be read still counts. An open input
/// that itself has no path matches the id (the name plus its counter).
#[cfg(any(windows, test))]
pub(crate) fn windows_input_present<'a>(name: &str, interface: Option<&str>, id: &str, listed: impl IntoIterator<Item = (&'a str, Option<&'a str>, &'a str)>) -> bool {
    listed.into_iter().any(|(listed_name, listed_interface, listed_id)| match interface {
        Some(path) => listed_name == name && (listed_interface.is_none() || listed_interface == Some(path)),
        None => listed_id == id,
    })
}

/// Whether to keep the input. `caps_failed` above zero means a caps call
/// failed, so a missing match is not final and the stored state stands.
#[cfg(any(windows, test))]
pub(crate) fn windows_input_stays<'a>(
    name: &str,
    interface: Option<&str>,
    id: &str,
    listed: impl IntoIterator<Item = (&'a str, Option<&'a str>, &'a str)>,
    caps_failed: u32,
) -> bool {
    caps_failed > 0 || windows_input_present(name, interface, id, listed)
}

/// An input another program may subscribe to. `seq.h`: bit 0 is read, bit 5
/// is subscribe-read, bit 7 is no-export ("routing not allowed").
#[cfg(any(target_os = "linux", test))]
pub(crate) fn is_alsa_input(capability: u32) -> bool {
    const READ: u32 = 1 << 0;
    const SUBS_READ: u32 = 1 << 5;
    const NO_EXPORT: u32 = 1 << 7;
    capability & NO_EXPORT == 0 && capability & (READ | SUBS_READ) == READ | SUBS_READ
}

/// `snd_seq_connect_from` errors. `ENOENT` and `ENODEV` are a missing port.
/// The kernel also returns `EINVAL` (22) when the client or port is not there
/// (`seq_clientmgr.c`).
#[cfg(any(target_os = "linux", test))]
pub(crate) fn alsa_connect_error(code: i32) -> DeviceError {
    match -code {
        2 | 19 | 22 => DeviceError::UnknownDevice,
        1 | 13 => DeviceError::NotAllowed,
        16 => DeviceError::Busy,
        _ => DeviceError::Os { call: "snd_seq_connect_from", code },
    }
}

/// One short message. `len` is 1, 2 or 3.
struct Message {
    len: u8,
    data: [u8; 3],
}

impl Message {
    fn single(status: u8) -> Self {
        Self { len: 1, data: [status, 0, 0] }
    }

    fn as_slice(&self) -> &[u8] {
        &self.data[..self.len as usize]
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

    #[cfg(test)]
    fn push(&mut self, bytes: &[u8], emit: &mut dyn FnMut(&[u8])) {
        for &byte in bytes {
            if let Some(message) = self.one(byte) {
                emit(message.as_slice());
            }
        }
    }

    fn one(&mut self, byte: u8) -> Option<Message> {
        // Real-time messages are one byte and may sit inside another message.
        if byte >= 0xF8 {
            return data_len(byte).map(|_| Message::single(byte));
        }
        if byte >= 0x80 {
            self.sysex = false;
            self.have = 0;
            self.need = 0;
            self.run = 0;
            if byte == 0xF0 {
                self.sysex = true;
                return None;
            }
            let extra = data_len(byte)?;
            if extra == 0 {
                return Some(Message::single(byte));
            }
            self.current = byte;
            self.need = extra;
            // Only a channel message leaves running status behind.
            if byte < 0xF0 {
                self.run = byte;
            }
            return None;
        }
        if self.sysex || (self.need == 0 && self.run == 0) {
            return None;
        }
        if self.need == 0 {
            let extra = data_len(self.run)?;
            self.current = self.run;
            self.need = extra;
            self.have = 0;
        }
        if (self.have as usize) < self.data.len() {
            self.data[self.have as usize] = byte;
        }
        self.have = self.have.saturating_add(1);
        if self.have < self.need {
            return None;
        }
        let message = self.finish();
        self.have = 0;
        self.need = 0;
        Some(message)
    }

    fn finish(&self) -> Message {
        let mut data = [self.current, 0, 0];
        if self.need >= 1 {
            data[1] = self.data[0];
        }
        if self.need >= 2 {
            data[2] = self.data[1];
        }
        Message { len: self.need + 1, data }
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
        use std::sync::atomic::{AtomicUsize, Ordering};
        let status = Arc::new(Status::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&calls);
        let mut inbox = Inbox::new(
            Box::new(move |_| {
                let n = seen.fetch_add(1, Ordering::AcqRel) + 1;
                assert_eq!(n, 1, "called after a panic");
                panic!("the panic of this test");
            }),
            Arc::clone(&status),
        );
        inbox.push(&[0x90, 0x3C, 0x40, 0x3E, 0x40]);
        assert!(!status.is_running());
        inbox.push(&[0x90, 0x3C, 0x40]);
        assert!(!inbox.is_connected());
        assert_eq!(calls.load(Ordering::Acquire), 1);
    }

    #[test]
    fn a_stop_inside_the_callback_drops_the_rest_of_the_packet() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let status = Arc::new(Status::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&calls);
        let flag = Arc::clone(&status);
        let mut inbox = Inbox::new(
            Box::new(move |message| {
                seen.fetch_add(1, Ordering::AcqRel);
                assert_eq!(message, &[0x90, 0x3C, 0x40]);
                flag.stop();
            }),
            status,
        );
        // Two notes in one packet. Running status makes the second.
        inbox.push(&[0x90, 0x3C, 0x40, 0x3E, 0x40]);
        assert_eq!(calls.load(Ordering::Acquire), 1);
    }

    #[test]
    fn a_system_exclusive_event_does_not_reach_the_splitter() {
        // asequencer.h: SND_SEQ_EVENT_SYSEX is 130. A later piece of a long
        // one is bare data, and running status would play it as notes.
        let fragment = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0xF7];
        assert_eq!(feed(&[&[0x90, 0x3C, 0x40], &fragment]).len(), 4);
        let mut decoded = false;
        let mut out = Vec::new();
        // The same decision `deliver` uses. A system exclusive must not decode.
        accept_alsa_event(130, || {
            decoded = true;
            out.push(fragment.to_vec());
        });
        accept_alsa_event(6, || out.push(vec![0x90, 0x3C, 0x40]));
        assert!(!decoded);
        assert_eq!(out, vec![vec![0x90, 0x3C, 0x40]]);
    }

    #[test]
    fn two_equal_names_follow_the_device_that_is_still_plugged() {
        // Both were "USB". The second's id was "USB 2". After the first is
        // unplugged, the survivor is listed as id "USB" with the same path.
        let after = [("USB", Some("B"), "USB")];
        assert!(windows_input_present("USB", Some("B"), "USB 2", after));
        assert!(!windows_input_present("USB", Some("A"), "USB", after));
        // No interface path: the id with its counter is the match.
        let same = [("USB", None, "USB 2")];
        assert!(windows_input_present("USB", None, "USB 2", same));
        assert!(!windows_input_present("USB", None, "USB", same));
        // Opened with path B. A later list of the same name has no path.
        let no_path = [("USB", None, "USB")];
        assert!(windows_input_present("USB", Some("B"), "USB 2", no_path));
        let two = [("USB", None, "USB"), ("USB", None, "USB 2")];
        assert!(windows_input_present("USB", Some("B"), "USB 2", two));
        // One caps call failed and this path is not among the ports that were read.
        assert!(windows_input_stays("USB", Some("B"), "USB 2", [("Pad", Some("P"), "Pad")], 1));
        // A complete list that does not contain it stops the input.
        assert!(!windows_input_stays("USB", Some("B"), "USB 2", [("Pad", Some("P"), "Pad")], 0));
    }

    #[test]
    fn an_unexported_port_is_not_an_input_and_a_missing_port_is_unknown() {
        // seq.h bit 7 is SND_SEQ_PORT_CAP_NO_EXPORT.
        assert!(is_alsa_input((1 << 0) | (1 << 5)));
        assert!(!is_alsa_input((1 << 0) | (1 << 5) | (1 << 7)));
        assert!(!is_alsa_input(1 << 0));
        // errno: ENOENT 2, ENODEV 19, EINVAL 22, EPERM 1, EACCES 13, EBUSY 16.
        assert_eq!(alsa_connect_error(-2), DeviceError::UnknownDevice);
        assert_eq!(alsa_connect_error(-19), DeviceError::UnknownDevice);
        assert_eq!(alsa_connect_error(-22), DeviceError::UnknownDevice);
        assert_eq!(alsa_connect_error(-1), DeviceError::NotAllowed);
        assert_eq!(alsa_connect_error(-13), DeviceError::NotAllowed);
        assert_eq!(alsa_connect_error(-16), DeviceError::Busy);
        assert_eq!(alsa_connect_error(-5), DeviceError::Os { call: "snd_seq_connect_from", code: -5 });
    }
}
