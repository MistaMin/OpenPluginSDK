//! Linux: the ALSA sequencer, loaded from `libasound.so.2`. Only Linux work
//! edits this file; see `midi_sys/mod.rs`.
//!
//! The audio code in `sys/linux.rs` has its own loader. This one is separate.
//! `RTLD_NOW` is 2 and `RTLD_LOCAL` is 0 (man dlopen); those are not the macOS
//! values. The library is not closed: the function pointers stay in use.

use std::ffi::{CStr, c_char, c_long, c_void};
use std::sync::Arc;
use std::sync::OnceLock;

use crate::midi::{Inbox, accept_alsa_event, alsa_connect_error, is_alsa_input, unique_names};
use crate::stream::Status;
use crate::{DeviceError, MidiPort};

const RTLD_NOW: i32 = 2;
const RTLD_LOCAL: i32 = 0;
const OPEN_DUPLEX: i32 = 3;
const NONBLOCK: i32 = 1;
const CAP_WRITE: u32 = 1 << 1;
const CAP_SUBS_WRITE: u32 = 1 << 6;
const TYPE_MIDI_GENERIC: u32 = 1 << 1;
const CLIENT_SYSTEM: i32 = 0;
const PORT_ANNOUNCE: i32 = 1;
const CLIENT_EXIT: u8 = 61;
const PORT_EXIT: u8 = 64;
const POLLIN: i16 = 1;
const EINTR: i32 = 4;
const EPERM: i32 = 1;
const EACCES: i32 = 13;

#[repr(C)]
struct SeqAddr {
    client: u8,
    port: u8,
}

#[repr(C)]
struct SeqEvent {
    type_: u8,
    flags: u8,
    tag: u8,
    queue: u8,
    time_tick: u32,
    time_pad: u32,
    source: SeqAddr,
    dest: SeqAddr,
    data: [u8; 12],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

const _: () = {
    assert!(size_of::<SeqEvent>() == 28);
    assert!(align_of::<SeqEvent>() == 4);
    assert!(std::mem::offset_of!(SeqEvent, source) == 12);
    assert!(std::mem::offset_of!(SeqEvent, data) == 16);
    assert!(size_of::<PollFd>() == 8);
    assert!(std::mem::offset_of!(PollFd, events) == 4);
    assert!(std::mem::offset_of!(PollFd, revents) == 6);
};

/// `CLIENT_EXIT` carries the client in `data.addr`. `PORT_EXIT` carries the
/// client and the port (include/uapi/sound/asequencer.h).
fn endpoint_gone(event_type: u8, data0: u8, data1: u8, client: u8, port: u8) -> bool {
    match event_type {
        CLIENT_EXIT => data0 == client,
        PORT_EXIT => data0 == client && data1 == port,
        _ => false,
    }
}

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn pipe(fds: *mut i32) -> i32;
    fn poll(fds: *mut PollFd, count: usize, timeout: i32) -> i32;
    fn read(fd: i32, buffer: *mut c_void, count: usize) -> isize;
    fn write(fd: i32, buffer: *const c_void, count: usize) -> isize;
    fn close(fd: i32) -> i32;
    fn __errno_location() -> *mut i32;
}

fn errno() -> i32 {
    // SAFETY: __errno_location returns this thread's errno (man errno).
    unsafe { *__errno_location() }
}

macro_rules! sym {
    ($lib:expr, $name:literal) => {{
        // SAFETY: `$name` is a NUL-terminated literal. A non-null dlsym result
        // is the function of that name in libasound.so.2, and a function
        // pointer is the same size as the dlsym pointer.
        let found = unsafe { dlsym($lib, concat!($name, "\0").as_ptr().cast()) };
        if found.is_null() {
            return None;
        }
        unsafe { std::mem::transmute_copy(&found) }
    }};
}

#[derive(Clone, Copy)]
struct Alsa {
    open: unsafe extern "C" fn(*mut *mut c_void, *const u8, i32, i32) -> i32,
    close: unsafe extern "C" fn(*mut c_void) -> i32,
    poll_count: unsafe extern "C" fn(*mut c_void, i16) -> i32,
    poll_fill: unsafe extern "C" fn(*mut c_void, *mut PollFd, u32, i16) -> i32,
    set_client_name: unsafe extern "C" fn(*mut c_void, *const u8) -> i32,
    create_port: unsafe extern "C" fn(*mut c_void, *const u8, u32, u32) -> i32,
    delete_port: unsafe extern "C" fn(*mut c_void, i32) -> i32,
    connect_from: unsafe extern "C" fn(*mut c_void, i32, i32, i32) -> i32,
    disconnect_from: unsafe extern "C" fn(*mut c_void, i32, i32, i32) -> i32,
    client_malloc: unsafe extern "C" fn(*mut *mut c_void) -> i32,
    client_free: unsafe extern "C" fn(*mut c_void),
    client_set: unsafe extern "C" fn(*mut c_void, i32),
    client_next: unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32,
    client_get: unsafe extern "C" fn(*mut c_void) -> i32,
    client_name: unsafe extern "C" fn(*mut c_void) -> *const u8,
    port_malloc: unsafe extern "C" fn(*mut *mut c_void) -> i32,
    port_free: unsafe extern "C" fn(*mut c_void),
    port_set_client: unsafe extern "C" fn(*mut c_void, i32),
    port_set_port: unsafe extern "C" fn(*mut c_void, i32),
    port_next: unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32,
    port_get_port: unsafe extern "C" fn(*const c_void) -> i32,
    port_name: unsafe extern "C" fn(*const c_void) -> *const u8,
    port_cap: unsafe extern "C" fn(*const c_void) -> u32,
    event_input: unsafe extern "C" fn(*mut c_void, *mut *mut SeqEvent) -> i32,
    event_pending: unsafe extern "C" fn(*mut c_void, i32) -> i32,
    free_event: unsafe extern "C" fn(*mut SeqEvent) -> i32,
    midi_new: unsafe extern "C" fn(usize, *mut *mut c_void) -> i32,
    midi_free: unsafe extern "C" fn(*mut c_void),
    midi_no_status: unsafe extern "C" fn(*mut c_void, i32),
    midi_decode: unsafe extern "C" fn(*mut c_void, *mut u8, c_long, *const SeqEvent) -> c_long,
    midi_reset: unsafe extern "C" fn(*mut c_void),
}

fn alsa() -> Result<Alsa, DeviceError> {
    static LOADED: OnceLock<Option<Alsa>> = OnceLock::new();
    LOADED.get_or_init(load_alsa).ok_or(DeviceError::NoSystem)
}

fn load_alsa() -> Option<Alsa> {
    // SAFETY: the path is NUL-terminated. RTLD_NOW resolves every symbol now
    // and RTLD_LOCAL keeps them out of the global namespace (man dlopen).
    // The handle is leaked on purpose: the pointers below stay valid.
    let lib = unsafe { dlopen(c"libasound.so.2".as_ptr(), RTLD_NOW | RTLD_LOCAL) };
    if lib.is_null() {
        return None;
    }
    Some(Alsa {
        open: sym!(lib, "snd_seq_open"),
        close: sym!(lib, "snd_seq_close"),
        poll_count: sym!(lib, "snd_seq_poll_descriptors_count"),
        poll_fill: sym!(lib, "snd_seq_poll_descriptors"),
        set_client_name: sym!(lib, "snd_seq_set_client_name"),
        create_port: sym!(lib, "snd_seq_create_simple_port"),
        delete_port: sym!(lib, "snd_seq_delete_simple_port"),
        connect_from: sym!(lib, "snd_seq_connect_from"),
        disconnect_from: sym!(lib, "snd_seq_disconnect_from"),
        client_malloc: sym!(lib, "snd_seq_client_info_malloc"),
        client_free: sym!(lib, "snd_seq_client_info_free"),
        client_set: sym!(lib, "snd_seq_client_info_set_client"),
        client_next: sym!(lib, "snd_seq_query_next_client"),
        client_get: sym!(lib, "snd_seq_client_info_get_client"),
        client_name: sym!(lib, "snd_seq_client_info_get_name"),
        port_malloc: sym!(lib, "snd_seq_port_info_malloc"),
        port_free: sym!(lib, "snd_seq_port_info_free"),
        port_set_client: sym!(lib, "snd_seq_port_info_set_client"),
        port_set_port: sym!(lib, "snd_seq_port_info_set_port"),
        port_next: sym!(lib, "snd_seq_query_next_port"),
        port_get_port: sym!(lib, "snd_seq_port_info_get_port"),
        port_name: sym!(lib, "snd_seq_port_info_get_name"),
        port_cap: sym!(lib, "snd_seq_port_info_get_capability"),
        event_input: sym!(lib, "snd_seq_event_input"),
        event_pending: sym!(lib, "snd_seq_event_input_pending"),
        free_event: sym!(lib, "snd_seq_free_event"),
        midi_new: sym!(lib, "snd_midi_event_new"),
        midi_free: sym!(lib, "snd_midi_event_free"),
        midi_no_status: sym!(lib, "snd_midi_event_no_status"),
        midi_decode: sym!(lib, "snd_midi_event_decode"),
        midi_reset: sym!(lib, "snd_midi_event_reset_decode"),
    })
}

fn copy_name(ptr: *const u8) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: alsa returns a NUL-terminated name that lives until the info
    // container is changed. It is copied before that happens.
    unsafe { CStr::from_ptr(ptr.cast()) }.to_string_lossy().into_owned()
}

fn open_error(code: i32) -> DeviceError {
    if code < 0 && (-code == EPERM || -code == EACCES) {
        DeviceError::NotAllowed
    } else {
        DeviceError::NoSystem
    }
}

struct Seq {
    alsa: Alsa,
    handle: *mut c_void,
}

impl Drop for Seq {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: `handle` was returned by snd_seq_open and is closed once.
            unsafe { (self.alsa.close)(self.handle) };
            self.handle = std::ptr::null_mut();
        }
    }
}

fn open_seq(alsa: Alsa, mode: i32) -> Result<Seq, DeviceError> {
    // Without a sequencer, ALSA would write a line on every call.
    let _quiet = crate::sys::quiet();
    let mut handle = std::ptr::null_mut();
    // SAFETY: `handle` is a live output. "default" is the sequencer name
    // snd_seq_open takes (seq.h).
    let status = unsafe { (alsa.open)(&mut handle, c"default".as_ptr().cast(), OPEN_DUPLEX, mode) };
    if status < 0 || handle.is_null() {
        return Err(open_error(status));
    }
    Ok(Seq { alsa, handle })
}

struct Listed {
    id: String,
    name: String,
    client: u8,
    port: u8,
}

fn list_ports(api: Alsa) -> Result<Vec<Listed>, DeviceError> {
    let seq = open_seq(api, 0)?;
    let mut client_info = std::ptr::null_mut();
    let mut port_info = std::ptr::null_mut();
    // SAFETY: both outputs are live. A failure frees whichever was allocated
    // before returning. The containers are freed at the end of this function.
    let status = unsafe { (api.client_malloc)(&mut client_info) };
    if status < 0 || client_info.is_null() {
        return Err(DeviceError::Os { call: "snd_seq_client_info_malloc", code: status });
    }
    let status = unsafe { (api.port_malloc)(&mut port_info) };
    if status < 0 || port_info.is_null() {
        unsafe { (api.client_free)(client_info) };
        return Err(DeviceError::Os { call: "snd_seq_port_info_malloc", code: status });
    }
    let mut found = Vec::new();
    // SAFETY: the info pointers were just allocated and are freed below.
    // set_client(-1) starts the client query (seq.h).
    unsafe { (api.client_set)(client_info, -1) };
    for _ in 0..512 {
        let status = unsafe { (api.client_next)(seq.handle, client_info) };
        if status < 0 {
            break;
        }
        let client = unsafe { (api.client_get)(client_info) };
        if client == CLIENT_SYSTEM {
            continue;
        }
        let Some(client_id) = u8::try_from(client).ok() else { continue };
        let client_name = copy_name(unsafe { (api.client_name)(client_info) });
        let client_name = if client_name.is_empty() { "client".to_string() } else { client_name };
        unsafe {
            (api.port_set_client)(port_info, client);
            (api.port_set_port)(port_info, -1);
        }
        for _ in 0..256 {
            let status = unsafe { (api.port_next)(seq.handle, port_info) };
            if status < 0 {
                break;
            }
            let capability = unsafe { (api.port_cap)(port_info) };
            if !is_alsa_input(capability) {
                continue;
            }
            let port = unsafe { (api.port_get_port)(port_info) };
            let Some(port_id) = u8::try_from(port).ok() else { continue };
            let port_name = copy_name(unsafe { (api.port_name)(port_info) });
            let port_name = if port_name.is_empty() { "port".to_string() } else { port_name };
            found.push(Listed { id: format!("{client_name}: {port_name}"), name: port_name, client: client_id, port: port_id });
        }
    }
    unsafe {
        (api.port_free)(port_info);
        (api.client_free)(client_info);
    }
    let ids = unique_names(&found.iter().map(|port| port.id.clone()).collect::<Vec<_>>());
    for (port, id) in found.iter_mut().zip(ids) {
        port.id = id;
    }
    Ok(found)
}

fn reader(api: Alsa, seq: *mut c_void, parser: *mut c_void, stop: i32, mut inbox: Inbox, client: u8, port: u8) {
    // SAFETY: `parser` was created for this thread. Running status is turned
    // off so each decoded message carries its status byte (seq_midi_event.h).
    unsafe {
        (api.midi_no_status)(parser, 1);
        (api.midi_reset)(parser);
    }
    let mut fds = [PollFd { fd: -1, events: 0, revents: 0 }; 5];
    // SAFETY: `seq` is the open sequencer. POLLIN asks for input descriptors.
    // At most four are copied into the stack array; the stop pipe is the last.
    let n = unsafe { (api.poll_count)(seq, POLLIN) };
    if (1..=4).contains(&n) {
        let filled = unsafe { (api.poll_fill)(seq, fds.as_mut_ptr(), n as u32, POLLIN) };
        if filled == n {
            fds[n as usize] = PollFd { fd: stop, events: POLLIN, revents: 0 };
            while inbox.is_connected() {
                for fd in &mut fds[..=n as usize] {
                    fd.revents = 0;
                }
                // SAFETY: the filled descriptors plus the stop pipe are live.
                // A negative return is EINTR, which retries, or a real error,
                // which ends the thread instead of spinning.
                let ready = unsafe { poll(fds.as_mut_ptr(), n as usize + 1, -1) };
                if ready < 0 {
                    if errno() == EINTR {
                        continue;
                    }
                    inbox.disconnect();
                    break;
                }
                if fds[n as usize].revents != 0 {
                    let mut byte = [0u8; 8];
                    unsafe { read(stop, byte.as_mut_ptr().cast(), byte.len()) };
                    break;
                }
                drain(&api, seq, parser, &mut inbox, client, port);
            }
        }
    }
    // SAFETY: this thread is the only user of the parser, and it is done.
    // The stop pipe stays open: Drop writes to it and closes both ends after
    // join. Closing the read end here would make that write raise SIGPIPE.
    unsafe { (api.midi_free)(parser) };
}

fn drain(api: &Alsa, seq: *mut c_void, parser: *mut c_void, inbox: &mut Inbox, client: u8, port: u8) {
    // alsa-lib keeps events in its own buffer after `poll` has seen the fd.
    // A cap would leave a note-off there until some later wake-up. Drain
    // until the buffer is empty, or the input has stopped.
    while inbox.is_connected() {
        // SAFETY: `seq` is the open sequencer. `event` is set on success and
        // freed before the next call, including its variable-length data.
        let pending = unsafe { (api.event_pending)(seq, 1) };
        if pending <= 0 {
            return;
        }
        let mut event = std::ptr::null_mut();
        // SAFETY: `seq` is open. On success `event` points at an event that
        // is freed below, including its variable-length data.
        let status = unsafe { (api.event_input)(seq, &mut event) };
        if status < 0 || event.is_null() {
            return;
        }
        deliver(api, parser, inbox, event, client, port);
        // SAFETY: `event` was returned by snd_seq_event_input just above.
        unsafe { (api.free_event)(event) };
    }
}

fn deliver(api: &Alsa, parser: *mut c_void, inbox: &mut Inbox, event: *mut SeqEvent, client: u8, port: u8) {
    // SAFETY: `event` was returned by snd_seq_event_input and is a snd_seq_event
    // (28 bytes, include/uapi/sound/asequencer.h). It is not used after free.
    let view = unsafe { &*event };
    if endpoint_gone(view.type_, view.data[0], view.data[1], client, port) {
        inbox.disconnect();
        return;
    }
    if view.source.client != client || view.source.port != port {
        return;
    }
    // System exclusive is refused before the decoder. A long one does not fit
    // the buffer, and a later piece would come back as running status.
    accept_alsa_event(view.type_, || {
        let mut buffer = [0u8; 256];
        // SAFETY: `parser` decodes into `buffer`, whose length is passed. A
        // negative count is an error and is not turned into a slice. The length
        // argument is C `long` (seq_midi_event.h).
        let count = unsafe { (api.midi_decode)(parser, buffer.as_mut_ptr(), buffer.len() as c_long, event) };
        if count >= 1 {
            let count = count as usize;
            if count <= buffer.len() {
                inbox.push(&buffer[..count]);
            }
        } else if count < 0 {
            // SAFETY: `parser` is the decoder created for this thread.
            unsafe { (api.midi_reset)(parser) };
        }
    });
}

/// The sequencer and the decoder. The reader thread is their only user
/// until it is joined, so the raw pointers may move to that thread.
struct ReaderStart {
    seq: *mut c_void,
    parser: *mut c_void,
}

// SAFETY: the reader is the only user of these two pointers until Drop joins
// it. After the join, Drop uses the same addresses from `MidiInput`.
unsafe impl Send for ReaderStart {}

impl ReaderStart {
    fn run(self, api: Alsa, stop: i32, inbox: Inbox, client: u8, port: u8) {
        reader(api, self.seq, self.parser, stop, inbox, client, port);
    }
}

struct Owned {
    api: Alsa,
    seq: *mut c_void,
    port: i32,
    parser: *mut c_void,
    read_fd: i32,
    write_fd: i32,
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: these are the handles this value still owns. Each is
        // released once: the parser, the port, the sequencer, and both pipe
        // ends. A null or -1 means that handle was moved to the reader.
        unsafe {
            if !self.parser.is_null() {
                (self.api.midi_free)(self.parser);
            }
            if self.port >= 0 && !self.seq.is_null() {
                (self.api.delete_port)(self.seq, self.port);
            }
            if !self.seq.is_null() {
                (self.api.close)(self.seq);
            }
            if self.read_fd >= 0 {
                close(self.read_fd);
            }
            if self.write_fd >= 0 {
                close(self.write_fd);
            }
        }
    }
}

pub(crate) struct MidiInput {
    api: Alsa,
    seq: *mut c_void,
    port: i32,
    source_client: i32,
    source_port: i32,
    read_fd: i32,
    write_fd: i32,
    thread: Option<std::thread::JoinHandle<()>>,
    status: Arc<Status>,
}

// SAFETY: the sequencer handle is used by the reader thread until it is
// joined, and only then by Drop. The status is an atomic. The join handle is
// moved with this value. Drop from the reader thread does not join it.
unsafe impl Send for MidiInput {}

impl MidiInput {
    pub(crate) fn running(&self) -> bool {
        self.status.is_running()
    }

    pub(crate) fn is_connected(&self) -> bool {
        self.status.is_running()
    }
}

impl Drop for MidiInput {
    fn drop(&mut self) {
        if self.status.runs_here() {
            self.status.stop();
            return;
        }
        self.status.stop();
        if self.write_fd >= 0 {
            let byte = [1u8];
            // SAFETY: `write_fd` is the write end of the stop pipe. One byte
            // wakes the reader, which then exits. The read happens before join.
            unsafe { write(self.write_fd, byte.as_ptr().cast(), 1) };
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        // SAFETY: the reader has been joined, so it no longer uses the
        // sequencer or the parser. The port and both subscriptions are
        // removed, the sequencer is closed, and both ends of the stop pipe
        // are closed. The read end was left open so the wake-up write above
        // could not raise SIGPIPE.
        unsafe {
            if !self.seq.is_null() {
                (self.api.disconnect_from)(self.seq, self.port, self.source_client, self.source_port);
                (self.api.disconnect_from)(self.seq, self.port, CLIENT_SYSTEM, PORT_ANNOUNCE);
                (self.api.delete_port)(self.seq, self.port);
                (self.api.close)(self.seq);
                self.seq = std::ptr::null_mut();
            }
            if self.write_fd >= 0 {
                close(self.write_fd);
                self.write_fd = -1;
            }
            if self.read_fd >= 0 {
                close(self.read_fd);
                self.read_fd = -1;
            }
        }
    }
}

pub(crate) fn midi_inputs() -> Result<Vec<MidiPort>, DeviceError> {
    let ports = list_ports(alsa()?)?;
    Ok(ports.into_iter().map(|port| MidiPort { id: port.id, name: port.name }).collect())
}

pub(crate) fn open_midi_input(id: &str, inbox: Inbox) -> Result<MidiInput, DeviceError> {
    let api = alsa()?;
    let Some(found) = list_ports(api)?.into_iter().find(|port| port.id == id) else {
        return Err(DeviceError::UnknownDevice);
    };
    let state = inbox.status();
    let opened = open_seq(api, NONBLOCK)?;
    let mut owned = Owned { api, seq: opened.handle, port: -1, parser: std::ptr::null_mut(), read_fd: -1, write_fd: -1 };
    std::mem::forget(opened);
    // SAFETY: `seq` is open. The client name is informational.
    unsafe { (api.set_client_name)(owned.seq, c"openplugin-device".as_ptr().cast()) };
    // SAFETY: the name is NUL-terminated. The returned port number is deleted
    // by Owned if this function returns an error.
    let port = unsafe { (api.create_port)(owned.seq, c"in".as_ptr().cast(), CAP_WRITE | CAP_SUBS_WRITE, TYPE_MIDI_GENERIC) };
    if port < 0 {
        return Err(DeviceError::Os { call: "snd_seq_create_simple_port", code: port });
    }
    owned.port = port;
    // SAFETY: `seq` is open and `port` was just created. The announce
    // subscription is first, so a source that leaves before the next call is
    // still announced. Closing the sequencer removes both.
    let status = unsafe { (api.connect_from)(owned.seq, port, CLIENT_SYSTEM, PORT_ANNOUNCE) };
    if status < 0 {
        return Err(alsa_connect_error(status));
    }
    // SAFETY: same sequencer and port as the call above. `found` is a port
    // from the list just taken.
    let status = unsafe { (api.connect_from)(owned.seq, port, found.client as i32, found.port as i32) };
    if status < 0 {
        return Err(alsa_connect_error(status));
    }
    let mut parser = std::ptr::null_mut();
    let status = unsafe { (api.midi_new)(256, &mut parser) };
    if status < 0 || parser.is_null() {
        return Err(DeviceError::Os { call: "snd_midi_event_new", code: status });
    }
    owned.parser = parser;
    let mut fds = [-1i32; 2];
    // SAFETY: `fds` holds both ends of the new pipe. Owned closes them on failure.
    let status = unsafe { pipe(fds.as_mut_ptr()) };
    if status != 0 {
        return Err(DeviceError::Os { call: "pipe", code: errno() });
    }
    owned.read_fd = fds[0];
    owned.write_fd = fds[1];
    let polls = unsafe { (api.poll_count)(owned.seq, POLLIN) };
    if !(1..=4).contains(&polls) {
        return Err(DeviceError::Os { call: "snd_seq_poll_descriptors_count", code: polls });
    }
    let seq = owned.seq;
    let read_fd = owned.read_fd;
    let write_fd = owned.write_fd;
    let source_client = found.client as i32;
    let source_port = found.port as i32;
    let start = ReaderStart { seq, parser };
    let client = found.client;
    let port_id = found.port;
    let thread = std::thread::Builder::new().name("openplugin-midi".to_string()).spawn(move || {
        start.run(api, read_fd, inbox, client, port_id);
    });
    let Ok(thread) = thread else {
        return Err(DeviceError::NoSystem);
    };
    owned.seq = std::ptr::null_mut();
    owned.port = -1;
    owned.parser = std::ptr::null_mut();
    owned.read_fd = -1;
    owned.write_fd = -1;
    Ok(MidiInput { api, seq, port, source_client, source_port, read_fd, write_fd, thread: Some(thread), status: state })
}

#[cfg(test)]
mod tests {
    use super::endpoint_gone;

    #[test]
    fn an_exit_on_the_announce_port_names_the_port() {
        // asequencer.h: CLIENT_EXIT is 61 and its data address starts with the
        // client. PORT_EXIT is 64 and the next byte is the port.
        assert!(endpoint_gone(61, 4, 0, 4, 1));
        assert!(!endpoint_gone(61, 5, 0, 4, 1));
        assert!(endpoint_gone(64, 4, 1, 4, 1));
        assert!(!endpoint_gone(64, 4, 2, 4, 1));
        assert!(!endpoint_gone(6, 4, 1, 4, 1));
    }
}
