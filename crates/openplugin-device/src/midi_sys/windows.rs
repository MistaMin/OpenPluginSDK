//! Windows: winmm MIDI input. Only Windows work edits this file; see `midi_sys/mod.rs`.
//!
//! `MIDIINCAPSW` is packed (`mmsystem.h` includes `pshpack1.h`). The id is the
//! device name, because the port number changes when a device is plugged in.
//! The callback does not call `midiIn…`: that can lock up (midiInProc).

use std::ffi::c_void;
use std::sync::Arc;

use crate::midi::{Inbox, Slot, data_len, unique_names, windows_input_stays};
use crate::stream::Status;
use crate::{DeviceError, MidiPort};

const MIM_CLOSE: u32 = 0x3C2;
const MIM_DATA: u32 = 0x3C3;
const MMSYSERR_BADDEVICEID: u32 = 2;
const MMSYSERR_ALLOCATED: u32 = 4;
const MMSYSERR_NODRIVER: u32 = 6;
const CALLBACK_FUNCTION: u32 = 0x0003_0000;
const MAX_DEVICES: u32 = 256;
/// mmddk.h: `DRV_RESERVED` is 0x800. These are `+ 12` and `+ 13`.
const DRV_QUERYDEVICEINTERFACE: u32 = 0x80C;
const DRV_QUERYDEVICEINTERFACESIZE: u32 = 0x80D;
/// A device-interface path longer than this is treated as a failed query.
const MAX_INTERFACE_BYTES: u32 = 1024;

#[repr(C, packed)]
struct MidiInCapsW {
    mid: u16,
    pid: u16,
    driver_version: u32,
    name: [u16; 32],
    support: u32,
}

const _: () = {
    assert!(size_of::<MidiInCapsW>() == 76);
    assert!(std::mem::offset_of!(MidiInCapsW, name) == 8);
    assert!(std::mem::offset_of!(MidiInCapsW, support) == 72);
};

#[link(name = "winmm")]
unsafe extern "system" {
    fn midiInGetNumDevs() -> u32;
    fn midiInGetDevCapsW(device: usize, caps: *mut MidiInCapsW, size: u32) -> u32;
    fn midiInOpen(out: *mut *mut c_void, device: u32, callback: usize, instance: usize, flags: u32) -> u32;
    fn midiInClose(handle: *mut c_void) -> u32;
    fn midiInStart(handle: *mut c_void) -> u32;
    fn midiInStop(handle: *mut c_void) -> u32;
    fn midiInReset(handle: *mut c_void) -> u32;
    fn midiInMessage(handle: *mut c_void, message: u32, param1: usize, param2: usize) -> u32;
}

fn map_mm(call: &'static str, code: u32) -> DeviceError {
    match code {
        MMSYSERR_BADDEVICEID | MMSYSERR_NODRIVER => DeviceError::UnknownDevice,
        MMSYSERR_ALLOCATED => DeviceError::Busy,
        _ => DeviceError::Os { call, code: code as i32 },
    }
}

/// One short message from a `MIM_DATA` word. The low byte is the status
/// (midiInProc). The length comes from that status. System exclusive and an
/// undefined status are `None`.
fn short_message(word: u32) -> Option<(usize, [u8; 3])> {
    let raw = word.to_le_bytes();
    let extra = data_len(raw[0])?;
    Some((extra as usize + 1, [raw[0], raw[1], raw[2]]))
}

fn wide_text(chars: &[u16]) -> String {
    let end = chars.iter().position(|unit| *unit == 0).unwrap_or(chars.len());
    String::from_utf16_lossy(&chars[..end])
}

fn wide_name(chars: &[u16]) -> String {
    let text = wide_text(chars);
    if text.is_empty() { "MIDI".to_string() } else { text }
}

/// The Plug and Play interface path, or nothing when the query fails.
/// A missing path falls back to the name and its counter.
fn device_interface(index: u32) -> Option<String> {
    // The device number is cast to HMIDIIN. mmddk.h and midiInMessage:
    // DRV_QUERYDEVICEINTERFACESIZE writes a byte count, including the null.
    let handle = index as usize as *mut c_void;
    let mut bytes = 0u32;
    // SAFETY: `bytes` is a live u32. The message is handled by winmm and is
    // not sent to the driver (Microsoft, "Obtaining a Device Interface Name").
    let status = unsafe { midiInMessage(handle, DRV_QUERYDEVICEINTERFACESIZE, &mut bytes as *mut u32 as usize, 0) };
    if status != 0 || !(2..=MAX_INTERFACE_BYTES).contains(&bytes) || bytes % 2 != 0 {
        return None;
    }
    let mut units = vec![0u16; bytes as usize / 2];
    // SAFETY: `units` is `bytes` long, the size just returned. The message
    // writes a null-terminated UTF-16 interface path (mmddk.h 0x80C).
    let status = unsafe { midiInMessage(handle, DRV_QUERYDEVICEINTERFACE, units.as_mut_ptr() as usize, bytes as usize) };
    if status != 0 {
        return None;
    }
    let text = wide_text(&units);
    if text.is_empty() { None } else { Some(text) }
}

struct Listed {
    id: String,
    name: String,
    index: u32,
    interface: Option<String>,
}

struct Scan {
    ports: Vec<Listed>,
    /// Caps calls that failed. Any failure means the list is not complete.
    caps_failed: u32,
}

fn scan() -> Result<Scan, DeviceError> {
    // SAFETY: midiInGetNumDevs has no arguments (mmeapi.h).
    let count = unsafe { midiInGetNumDevs() }.min(MAX_DEVICES);
    let mut names = Vec::with_capacity(count as usize);
    let mut indexes = Vec::with_capacity(count as usize);
    let mut paths = Vec::with_capacity(count as usize);
    let mut caps_failed = 0u32;
    for index in 0..count {
        let mut caps = MidiInCapsW { mid: 0, pid: 0, driver_version: 0, name: [0; 32], support: 0 };
        // SAFETY: `caps` is a MIDIINCAPSW of the size the header packs to 76.
        // The index is below the count just returned.
        let status = unsafe { midiInGetDevCapsW(index as usize, &mut caps, size_of::<MidiInCapsW>() as u32) };
        // A device that disappears while the list is made is a gap, not an
        // error. An empty list is a machine with no inputs.
        if status != 0 {
            caps_failed += 1;
            continue;
        }
        let name = caps.name;
        let name = wide_name(&name);
        paths.push(device_interface(index));
        names.push(name);
        indexes.push(index);
    }
    let ids = unique_names(&names);
    let ports = indexes
        .into_iter()
        .zip(names)
        .zip(paths)
        .zip(ids)
        .map(|(((index, name), interface), id)| Listed { id, name, index, interface })
        .collect();
    Ok(Scan { ports, caps_failed })
}

fn ports() -> Result<Vec<Listed>, DeviceError> {
    Ok(scan()?.ports)
}

extern "system" fn callback(_handle: *mut c_void, message: u32, instance: usize, param: usize, _param2: usize) {
    if instance == 0 {
        return;
    }
    // SAFETY: `instance` is the Slot passed to midiInOpen. Drop waits until
    // this callback has returned before freeing it. The count starts here,
    // before any message is handled.
    let slot = unsafe { &*std::ptr::with_exposed_provenance::<Slot>(instance) };
    let _hold = slot.hold();
    if message == MIM_CLOSE {
        slot.disconnect();
        return;
    }
    if message != MIM_DATA {
        return;
    }
    let Some((len, bytes)) = short_message(param as u32) else { return };
    slot.push(&bytes[..len]);
}

fn release_slot(slot: *mut Slot) {
    // SAFETY: `slot` came from Box::into_raw, and the callback is not in it:
    // open failed before the device was started, or Drop already closed it
    // and waited.
    unsafe {
        (*slot).wait_until_idle();
        drop(Box::from_raw(slot));
    }
}

fn caps_name(device: usize) -> Result<String, DeviceError> {
    let mut caps = MidiInCapsW { mid: 0, pid: 0, driver_version: 0, name: [0; 32], support: 0 };
    // SAFETY: `caps` is a MIDIINCAPSW of the size the header packs to 76.
    // `device` is an index or a handle from midiInOpen (mmeapi.h).
    let status = unsafe { midiInGetDevCapsW(device, &mut caps, size_of::<MidiInCapsW>() as u32) };
    if status != 0 {
        return Err(map_mm("midiInGetDevCapsW", status));
    }
    let name = caps.name;
    Ok(wide_name(&name))
}

pub(crate) struct MidiInput {
    handle: *mut c_void,
    slot: *mut Slot,
    id: String,
    name: String,
    interface: Option<String>,
    status: Arc<Status>,
}

// SAFETY: the handle is only used from Drop, on this thread. The slot is
// used by the winmm callback and by Drop, which stops the device and waits
// until the callback has returned. The callback does not call winmm.
unsafe impl Send for MidiInput {}

impl MidiInput {
    pub(crate) fn running(&self) -> bool {
        self.status.is_running()
    }

    pub(crate) fn is_connected(&self) -> bool {
        if !self.status.is_running() {
            return false;
        }
        let scan = match scan() {
            Ok(scan) => scan,
            // A list that could not be read is not "gone".
            Err(_) => return true,
        };
        let stays = windows_input_stays(
            &self.name,
            self.interface.as_deref(),
            &self.id,
            scan.ports.iter().map(|port| (port.name.as_str(), port.interface.as_deref(), port.id.as_str())),
            scan.caps_failed,
        );
        if stays {
            return true;
        }
        self.status.stop();
        false
    }
}

impl Drop for MidiInput {
    fn drop(&mut self) {
        if self.status.runs_here() {
            self.status.stop();
            return;
        }
        self.status.stop();
        if !self.handle.is_null() {
            // SAFETY: `handle` was returned by midiInOpen and is stopped,
            // reset and closed here, and nowhere else. These calls are not
            // made from the callback.
            unsafe {
                midiInStop(self.handle);
                midiInReset(self.handle);
                midiInClose(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
        release_slot(self.slot);
        self.slot = std::ptr::null_mut();
    }
}

pub(crate) fn midi_inputs() -> Result<Vec<MidiPort>, DeviceError> {
    Ok(ports()?.into_iter().map(|port| MidiPort { id: port.id, name: port.name }).collect())
}

pub(crate) fn open_midi_input(id: &str, inbox: Inbox) -> Result<MidiInput, DeviceError> {
    let Some(found) = ports()?.into_iter().find(|port| port.id == id) else {
        return Err(DeviceError::UnknownDevice);
    };
    let state = inbox.status();
    let slot = Box::into_raw(Box::new(Slot::new(inbox)));
    let mut handle = std::ptr::null_mut();
    // SAFETY: `handle` is a live output. The callback and `slot` stay valid
    // until Drop closes the device and waits. CALLBACK_FUNCTION selects the
    // function form of midiInOpen (mmsyscom.h).
    let status = unsafe { midiInOpen(&mut handle, found.index, callback as *const () as usize, slot as usize, CALLBACK_FUNCTION) };
    if status != 0 || handle.is_null() {
        release_slot(slot);
        return Err(map_mm("midiInOpen", status));
    }
    // The index can change between the list and midiInOpen, and then another
    // device is opened. The handle's name is the one that was opened.
    let opened = match caps_name(handle as usize) {
        Ok(name) => name,
        Err(error) => {
            // SAFETY: `handle` was just opened and is not started. Closing it
            // here is not the callback.
            unsafe { midiInClose(handle) };
            release_slot(slot);
            return Err(error);
        }
    };
    if opened != found.name {
        // SAFETY: `handle` was just opened and is not started. Closing it
        // here is not the callback.
        unsafe { midiInClose(handle) };
        release_slot(slot);
        return Err(DeviceError::UnknownDevice);
    }
    // SAFETY: `handle` was just opened. On failure it is closed before the
    // slot is freed, so a callback still inside midiInOpen has returned.
    let status = unsafe { midiInStart(handle) };
    if status != 0 {
        // SAFETY: `handle` was just opened and `midiInStart` failed. Closing
        // it here is not the callback. The slot is freed after the close.
        unsafe { midiInClose(handle) };
        release_slot(slot);
        return Err(map_mm("midiInStart", status));
    }
    Ok(MidiInput { handle, slot, id: found.id, name: found.name, interface: found.interface, status: state })
}

#[cfg(test)]
mod tests {
    use super::{map_mm, short_message};
    use crate::DeviceError;

    #[test]
    fn a_short_message_is_the_low_bytes_of_the_word() {
        // midiInProc: the low byte of MIM_DATA is the status, then the data.
        let (len, bytes) = short_message(0x0040_3C90).unwrap();
        assert_eq!(&bytes[..len], &[0x90, 0x3C, 0x40]);
        let (len, bytes) = short_message(0x0000_05C0).unwrap();
        assert_eq!(&bytes[..len], &[0xC0, 0x05]);
        let (len, bytes) = short_message(0x0000_00F8).unwrap();
        assert_eq!(&bytes[..len], &[0xF8]);
        // System exclusive is not a short message.
        assert!(short_message(0x0000_00F0).is_none());
        assert!(short_message(0x0000_00F4).is_none());
    }

    #[test]
    fn winmm_codes_match_the_header() {
        // mmeapi.h: MMSYSERR_BADDEVICEID 2, MMSYSERR_ALLOCATED 4, MMSYSERR_NODRIVER 6.
        assert_eq!(map_mm("midiInOpen", 2), DeviceError::UnknownDevice);
        assert_eq!(map_mm("midiInOpen", 6), DeviceError::UnknownDevice);
        assert_eq!(map_mm("midiInOpen", 4), DeviceError::Busy);
        assert_eq!(map_mm("midiInOpen", 1), DeviceError::Os { call: "midiInOpen", code: 1 });
    }
}
