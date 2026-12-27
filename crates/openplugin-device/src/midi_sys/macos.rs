//! macOS: CoreMIDI. Only macOS work edits this file; see `midi_sys/mod.rs`.
//!
//! One client is created on a thread that then runs its run loop, and it is
//! never disposed: disposing the last client can make the next
//! `MIDIClientCreate` fail (MIDIServices.h). Removal notifications arrive on
//! that run loop. The read proc does not take the map lock.

use std::ffi::{CStr, c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::midi::{Inbox, Slot};
use crate::{DeviceError, MidiPort};

const CF_STRING_UTF8: u32 = 0x0800_0100;
const MSG_OBJECT_REMOVED: i32 = 3;
const TYPE_SOURCE: i32 = 2;
const TYPE_EXTERNAL_SOURCE: i32 = 0x12;
const NOT_PERMITTED: i32 = -10844;
const SERVER_START: i32 = -10839;
const MESSAGE_SEND: i32 = -10838;
/// `MIDIPacketListAdd` documents this as the largest list, in bytes.
const MAX_LIST: usize = 65_536;

#[repr(C, packed(4))]
struct MidiPacket {
    time_lo: u32,
    time_hi: u32,
    length: u16,
    data: [u8; 256],
}

#[repr(C, packed(4))]
struct MidiPacketList {
    num_packets: u32,
    packet: MidiPacket,
}

#[repr(C)]
struct MidiNotification {
    message_id: i32,
    message_size: u32,
}

#[repr(C)]
struct MidiObjectAddRemove {
    message_id: i32,
    message_size: u32,
    parent: u32,
    parent_type: i32,
    child: u32,
    child_type: i32,
}

const _: () = {
    assert!(size_of::<MidiPacket>() == 268);
    assert!(align_of::<MidiPacket>() == 4);
    assert!(std::mem::offset_of!(MidiPacket, length) == 8);
    assert!(std::mem::offset_of!(MidiPacket, data) == 10);
    assert!(size_of::<MidiPacketList>() == 272);
    assert!(std::mem::offset_of!(MidiPacketList, packet) == 4);
    assert!(size_of::<MidiNotification>() == 8);
    assert!(size_of::<MidiObjectAddRemove>() == 24);
    assert!(std::mem::offset_of!(MidiObjectAddRemove, child) == 16);
    assert!(std::mem::offset_of!(MidiObjectAddRemove, child_type) == 20);
};

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(alloc: *const c_void, text: *const u8, encoding: u32) -> *const c_void;
    fn CFStringGetCString(string: *const c_void, buffer: *mut u8, size: isize, encoding: u32) -> u8;
    fn CFRelease(value: *const c_void);
    fn CFRunLoopGetCurrent() -> *mut c_void;
    fn CFRunLoopRun();
}

#[link(name = "CoreMIDI", kind = "framework")]
unsafe extern "C" {
    static kMIDIPropertyUniqueID: *const c_void;
    static kMIDIPropertyName: *const c_void;
    static kMIDIPropertyDisplayName: *const c_void;

    fn MIDIClientCreate(name: *const c_void, notify: Option<extern "C" fn(*const MidiNotification, *mut c_void)>, refcon: *mut c_void, out_client: *mut u32) -> i32;
    fn MIDIInputPortCreate(
        client: u32,
        name: *const c_void,
        read_proc: extern "C" fn(*const u8, *mut c_void, *mut c_void),
        refcon: *mut c_void,
        out_port: *mut u32,
    ) -> i32;
    fn MIDIPortConnectSource(port: u32, source: u32, refcon: *mut c_void) -> i32;
    fn MIDIPortDisconnectSource(port: u32, source: u32) -> i32;
    fn MIDIPortDispose(port: u32) -> i32;
    fn MIDIGetNumberOfSources() -> usize;
    fn MIDIGetSource(index: usize) -> u32;
    fn MIDIObjectGetIntegerProperty(object: u32, property: *const c_void, out: *mut i32) -> i32;
    fn MIDIObjectGetStringProperty(object: u32, property: *const c_void, out: *mut *const c_void) -> i32;
    fn MIDIObjectFindByUniqueID(unique_id: i32, out_object: *mut u32, out_type: *mut i32) -> i32;
}

fn map_status(call: &'static str, code: i32) -> DeviceError {
    match code {
        NOT_PERMITTED => DeviceError::NotAllowed,
        SERVER_START | MESSAGE_SEND => DeviceError::NoSystem,
        _ => DeviceError::Os { call, code },
    }
}

fn watch() -> &'static Mutex<std::collections::BTreeMap<u32, Vec<Arc<AtomicBool>>>> {
    static WATCH: OnceLock<Mutex<std::collections::BTreeMap<u32, Vec<Arc<AtomicBool>>>>> = OnceLock::new();
    WATCH.get_or_init(|| Mutex::new(std::collections::BTreeMap::new()))
}

fn lock_watch() -> std::sync::MutexGuard<'static, std::collections::BTreeMap<u32, Vec<Arc<AtomicBool>>>> {
    match watch().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn client() -> Result<u32, DeviceError> {
    static CLIENT: OnceLock<Result<u32, i32>> = OnceLock::new();
    match CLIENT.get_or_init(start_client) {
        Ok(id) => Ok(*id),
        Err(code) => Err(map_status("MIDIClientCreate", *code)),
    }
}

fn start_client() -> Result<u32, i32> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new().name("openplugin-midi".to_string()).spawn(move || {
        let mut created = 0u32;
        // SAFETY: the C string is NUL-terminated. A null allocator is the
        // process default (CFString.h). The string is released below.
        let name = unsafe { CFStringCreateWithCString(std::ptr::null(), c"openplugin-device".as_ptr().cast(), CF_STRING_UTF8) };
        if name.is_null() {
            let _ = tx.send(Err(SERVER_START));
            return;
        }
        // SAFETY: CFRunLoopGetCurrent makes this thread's run loop exist.
        // MIDIServices.h calls the notify proc on the run loop that was
        // current when MIDIClientCreate ran. `name` and `created` are valid.
        let status = unsafe {
            CFRunLoopGetCurrent();
            MIDIClientCreate(name, Some(notify), std::ptr::null_mut(), &mut created)
        };
        // SAFETY: `name` was created above and not released yet.
        unsafe { CFRelease(name) };
        if status != 0 || created == 0 {
            let _ = tx.send(Err(if status == 0 { SERVER_START } else { status }));
            return;
        }
        let _ = tx.send(Ok(created));
        // SAFETY: this thread's run loop was current at MIDIClientCreate.
        // The client is kept for the life of the process.
        unsafe { CFRunLoopRun() };
    });
    if spawned.is_err() {
        return Err(SERVER_START);
    }
    rx.recv().unwrap_or(Err(SERVER_START))
}

extern "C" fn notify(message: *const MidiNotification, _refcon: *mut c_void) {
    if message.is_null() {
        return;
    }
    // SAFETY: CoreMIDI passes a MIDINotification of `message_size` bytes
    // (MIDIServices.h). The add/remove struct is only read when the size
    // covers it.
    let head = unsafe { &*message };
    if head.message_id != MSG_OBJECT_REMOVED || (head.message_size as usize) < size_of::<MidiObjectAddRemove>() {
        return;
    }
    let note = unsafe { &*(message.cast::<MidiObjectAddRemove>()) };
    if note.child_type != TYPE_SOURCE && note.child_type != TYPE_EXTERNAL_SOURCE {
        return;
    }
    if let Some(flags) = lock_watch().get(&note.child) {
        for flag in flags {
            flag.store(false, Ordering::Release);
        }
    }
}

extern "C" fn read_proc(list: *const u8, refcon: *mut c_void, _source: *mut c_void) {
    if list.is_null() || refcon.is_null() {
        return;
    }
    // SAFETY: `refcon` is the Slot given to MIDIInputPortCreate. Drop waits
    // until this callback has returned before freeing it. CoreMIDI passes one
    // valid packet list; MIDIPacketListAdd caps a list at 65536 bytes.
    let slot = unsafe { &*refcon.cast::<Slot>() };
    let _hold = slot.hold();
    walk(list, MAX_LIST, &mut |bytes| slot.push(bytes));
}

/// The next packet, as `MIDIPacketNext` in MIDIServices.h. On ARM the packet
/// is 4-byte aligned. `at` is the start of this packet and `length` is its
/// data length. `None` if the offset would wrap.
fn next_packet(at: usize, length: usize) -> Option<usize> {
    let end = at.checked_add(10)?.checked_add(length)?;
    #[cfg(any(target_arch = "aarch64", target_arch = "arm"))]
    {
        Some(end.checked_add(3)? & !3)
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "arm")))]
    {
        Some(end)
    }
}

/// Deliver every packet whose bytes lie inside `len`. A length past that, or
/// past 65536, stops the walk. Nothing is guessed.
fn walk(base: *const u8, len: usize, emit: &mut dyn FnMut(&[u8])) {
    if base.is_null() || len < 4 {
        return;
    }
    // SAFETY: the caller guarantees `len` bytes at `base` are readable, or
    // `len` is the 65536-byte maximum and CoreMIDI passed a valid list.
    let num = unsafe { std::ptr::read_unaligned(base.cast::<u32>()) }.min(65_536);
    let mut at = 4usize;
    for _ in 0..num {
        let Some(length_at) = at.checked_add(8) else { return };
        let Some(data_at) = at.checked_add(10) else { return };
        if length_at.saturating_add(2) > len {
            return;
        }
        // SAFETY: the u16 length sits at offset 8 of the packet and was just
        // checked to lie inside `len`. It is 4-byte aligned on ARM, so it is
        // read unaligned.
        let length = unsafe { std::ptr::read_unaligned(base.add(length_at).cast::<u16>()) } as usize;
        if length > 65_536 {
            return;
        }
        let Some(data_end) = data_at.checked_add(length) else { return };
        if data_end > len {
            return;
        }
        if length > 0 {
            // SAFETY: `data_at..data_end` was checked against `len`.
            emit(unsafe { std::slice::from_raw_parts(base.add(data_at), length) });
        }
        let Some(next) = next_packet(at, length) else { return };
        if next <= at || next > len {
            return;
        }
        at = next;
    }
}

fn cf_string(text: &CStr) -> *const c_void {
    // SAFETY: `text` is NUL-terminated. A null allocator is the default.
    unsafe { CFStringCreateWithCString(std::ptr::null(), text.as_ptr().cast(), CF_STRING_UTF8) }
}

fn string_property(object: u32, property: *const c_void) -> Option<String> {
    if object == 0 || property.is_null() {
        return None;
    }
    let mut value = std::ptr::null();
    // SAFETY: `object` is a CoreMIDI object and `property` is one of the
    // kMIDIProperty symbols. On success `value` is a string we must release.
    let status = unsafe { MIDIObjectGetStringProperty(object, property, &mut value) };
    if status != 0 || value.is_null() {
        return None;
    }
    let mut buffer = [0u8; 512];
    // SAFETY: `value` is the string just returned. The buffer holds the
    // requested number of bytes, including the terminating NUL.
    let ok = unsafe { CFStringGetCString(value, buffer.as_mut_ptr(), buffer.len() as isize, CF_STRING_UTF8) };
    // SAFETY: `value` is still the string this function owns.
    unsafe { CFRelease(value) };
    if ok == 0 {
        return None;
    }
    let text = CStr::from_bytes_until_nul(&buffer).ok()?;
    let owned = text.to_string_lossy().into_owned();
    if owned.is_empty() { None } else { Some(owned) }
}

fn endpoint_name(object: u32) -> String {
    // SAFETY: the two symbols are the CoreMIDI property names.
    let display = unsafe { kMIDIPropertyDisplayName };
    let plain = unsafe { kMIDIPropertyName };
    string_property(object, display).or_else(|| string_property(object, plain)).unwrap_or_else(|| "MIDI".to_string())
}

fn unique_id(object: u32) -> Option<i32> {
    let mut value = 0i32;
    // SAFETY: kMIDIPropertyUniqueID is the integer property of that name.
    // `value` is a live i32. 0 is kMIDIInvalidUniqueID.
    let status = unsafe { MIDIObjectGetIntegerProperty(object, kMIDIPropertyUniqueID, &mut value) };
    if status != 0 || value == 0 { None } else { Some(value) }
}

fn release_slot(slot: *mut Slot) {
    if slot.is_null() {
        return;
    }
    // SAFETY: `slot` came from Box::into_raw. The read proc is not running:
    // either the port was never connected, or the caller waited until the
    // callback counter was zero.
    unsafe {
        (*slot).wait_until_idle();
        drop(Box::from_raw(slot));
    }
}

pub(crate) struct MidiInput {
    port: u32,
    source: u32,
    slot: *mut Slot,
    flag: Arc<AtomicBool>,
}

// SAFETY: the slot is used by the CoreMIDI read proc and by Drop. Drop
// disconnects the port and waits until the proc has returned. The port and
// source ids are only used from Drop.
unsafe impl Send for MidiInput {}

impl MidiInput {
    pub(crate) fn is_connected(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }
}

impl Drop for MidiInput {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::Release);
        // SAFETY: `port` and `source` were returned by CoreMIDI and are
        // disconnected and disposed on this path only.
        unsafe {
            MIDIPortDisconnectSource(self.port, self.source);
            MIDIPortDispose(self.port);
        }
        let mut guard = lock_watch();
        if let Some(flags) = guard.get_mut(&self.source) {
            flags.retain(|flag| !Arc::ptr_eq(flag, &self.flag));
            if flags.is_empty() {
                guard.remove(&self.source);
            }
        }
        drop(guard);
        release_slot(self.slot);
        self.slot = std::ptr::null_mut();
    }
}

pub(crate) fn midi_inputs() -> Result<Vec<MidiPort>, DeviceError> {
    client()?;
    // SAFETY: MIDIGetNumberOfSources returns a count. Each index below that
    // count is passed to MIDIGetSource (MIDIServices.h). A null source is skipped.
    let count = unsafe { MIDIGetNumberOfSources() }.min(4_096);
    let mut ports = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for index in 0..count {
        let source = unsafe { MIDIGetSource(index) };
        if source == 0 {
            continue;
        }
        let Some(uid) = unique_id(source) else { continue };
        let id = uid.to_string();
        if !seen.insert(id.clone()) {
            continue;
        }
        ports.push(MidiPort { id, name: endpoint_name(source) });
    }
    Ok(ports)
}

pub(crate) fn open_midi_input(id: &str, inbox: Inbox) -> Result<MidiInput, DeviceError> {
    let client = client()?;
    let uid: i32 = id.parse().map_err(|_| DeviceError::UnknownDevice)?;
    if uid == 0 {
        return Err(DeviceError::UnknownDevice);
    }
    let mut source = 0u32;
    let mut kind = 0i32;
    // SAFETY: `source` and `kind` are live outputs. A missing id is
    // kMIDIObjectNotFound, reported as UnknownDevice.
    let status = unsafe { MIDIObjectFindByUniqueID(uid, &mut source, &mut kind) };
    if status != 0 || source == 0 || (kind != TYPE_SOURCE && kind != TYPE_EXTERNAL_SOURCE) {
        return Err(DeviceError::UnknownDevice);
    }
    let flag = inbox.flag();
    let slot = Box::into_raw(Box::new(Slot::new(inbox)));
    let name = cf_string(c"openplugin-device");
    if name.is_null() {
        release_slot(slot);
        return Err(DeviceError::NoSystem);
    }
    let mut port = 0u32;
    // SAFETY: `client` is the process client, `name` is a live string, and
    // `slot` is the refCon the read proc casts back. `name` is released on
    // both paths below.
    let status = unsafe { MIDIInputPortCreate(client, name, read_proc, slot.cast(), &mut port) };
    unsafe { CFRelease(name) };
    if status != 0 || port == 0 {
        release_slot(slot);
        return Err(map_status("MIDIInputPortCreate", status));
    }
    lock_watch().entry(source).or_default().push(Arc::clone(&flag));
    // SAFETY: `port` was just created and `source` was found above.
    let status = unsafe { MIDIPortConnectSource(port, source, std::ptr::null_mut()) };
    if status != 0 {
        let mut guard = lock_watch();
        if let Some(flags) = guard.get_mut(&source) {
            flags.retain(|item| !Arc::ptr_eq(item, &flag));
            if flags.is_empty() {
                guard.remove(&source);
            }
        }
        drop(guard);
        // SAFETY: `port` is the port just created and not yet returned.
        unsafe { MIDIPortDispose(port) };
        release_slot(slot);
        return Err(map_status("MIDIPortConnectSource", status));
    }
    Ok(MidiInput { port, source, slot, flag })
}

#[cfg(test)]
mod tests {
    use super::{next_packet, walk};

    #[test]
    fn packet_next_matches_the_header() {
        // Data starts 10 bytes into the packet. On ARM, MIDIPacketNext aligns
        // the following packet to 4 bytes (MIDIServices.h).
        if cfg!(any(target_arch = "aarch64", target_arch = "arm")) {
            assert_eq!(next_packet(4, 0), Some(16));
            assert_eq!(next_packet(4, 1), Some(16));
            assert_eq!(next_packet(4, 2), Some(16));
            assert_eq!(next_packet(4, 3), Some(20));
        } else {
            assert_eq!(next_packet(4, 0), Some(14));
            assert_eq!(next_packet(4, 1), Some(15));
            assert_eq!(next_packet(4, 3), Some(17));
        }
    }

    #[test]
    fn a_packet_list_is_walked_like_midi_packet_next() {
        let mut bytes = [0u8; 128];
        bytes[0] = 2;
        bytes[12] = 3;
        bytes[14] = 0x90;
        bytes[15] = 0x3C;
        bytes[16] = 0x40;
        let second = next_packet(4, 3).unwrap();
        bytes[second + 8] = 1;
        bytes[second + 10] = 0xF8;
        let mut got = Vec::new();
        walk(bytes.as_ptr(), bytes.len(), &mut |packet| got.push(packet.to_vec()));
        assert_eq!(got, vec![vec![0x90, 0x3C, 0x40], vec![0xF8]]);
    }

    #[test]
    fn a_length_past_the_list_is_not_read() {
        let mut bytes = [0u8; 32];
        bytes[0] = 1;
        bytes[12] = 0xFF;
        bytes[13] = 0xFF;
        let mut got = Vec::new();
        walk(bytes.as_ptr(), bytes.len(), &mut |packet| got.push(packet.to_vec()));
        assert!(got.is_empty());
    }

    #[test]
    fn the_last_packet_is_delivered_when_alignment_runs_past_the_end() {
        // One note. Data ends at byte 17. On ARM the next packet is aligned
        // to 4 bytes, so it starts at 20, past this buffer.
        let mut bytes = [0u8; 17];
        bytes[0] = 1;
        bytes[12] = 3;
        bytes[14] = 0x90;
        bytes[15] = 0x3C;
        bytes[16] = 0x40;
        let mut got = Vec::new();
        walk(bytes.as_ptr(), bytes.len(), &mut |packet| got.push(packet.to_vec()));
        assert_eq!(got, vec![vec![0x90, 0x3C, 0x40]]);
    }
}
