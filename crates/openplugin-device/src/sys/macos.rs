//! macOS: CoreAudio. Only macOS work edits this file; see `sys/mod.rs`.
//!
//! Devices come from the HAL. One `kAudioUnitSubType_HALOutput` unit plays or
//! records. The unit is pinned to the device chosen at open, so a later change
//! of the default device does not move the stream.

use std::collections::BTreeMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::mem::{offset_of, size_of};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use crate::stream::{BuildInput, BuildOutput, InputSide, OutputSide, Status};
use crate::{DeviceError, DeviceInfo, StreamFormat, StreamRequest};

const fn four(text: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*text)
}

// AudioHardware.h / AudioHardwareBase.h. Scopes and selectors are four-character codes.
const SYSTEM: u32 = 1; // kAudioObjectSystemObject
const ELEMENT_MAIN: u32 = 0; // kAudioObjectPropertyElementMain
const SCOPE_GLOBAL: u32 = four(b"glob");
const SCOPE_INPUT: u32 = four(b"inpt");
const SCOPE_OUTPUT: u32 = four(b"outp");
const SEL_DEVICES: u32 = four(b"dev#");
const SEL_DEFAULT_INPUT: u32 = four(b"dIn ");
const SEL_DEFAULT_OUTPUT: u32 = four(b"dOut");
const SEL_TRANSLATE: u32 = four(b"uidd");
const SEL_NAME: u32 = four(b"lnam");
const SEL_UID: u32 = four(b"uid ");
const SEL_ALIVE: u32 = four(b"livn");
const SEL_RATE: u32 = four(b"nsrt");
const SEL_OVERLOAD: u32 = four(b"over");
const SEL_STOPPED: u32 = four(b"stpd"); // kAudioDevicePropertyIOStoppedAbnormally
const SEL_FRAMES: u32 = four(b"fsiz");
const SEL_FRAME_RANGE: u32 = four(b"fsz#");
const SEL_VARIABLE: u32 = four(b"vfsz");
const SEL_CONFIG: u32 = four(b"slay");
const SEL_HOG: u32 = four(b"oink");

// CoreAudioBaseTypes.h. Little-endian macOS: kAudioFormatFlagsNativeEndian is 0,
// so native packed float is kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked.
const LINEAR_PCM: u32 = four(b"lpcm");
const FLOAT_PACKED: u32 = (1 << 0) | (1 << 3);
const CF_UTF8: u32 = 0x0800_0100; // kCFStringEncodingUTF8

// AUComponent.h / AudioUnitProperties.h / AudioOutputUnit.h.
const UNIT_TYPE_OUTPUT: u32 = four(b"auou");
const UNIT_SUBTYPE_HAL: u32 = four(b"ahal");
const UNIT_MANUFACTURER: u32 = four(b"appl");
const PROP_STREAM_FORMAT: u32 = 8;
const PROP_MAX_FRAMES: u32 = 14;
const PROP_RENDER_CALLBACK: u32 = 23;
const PROP_CURRENT_DEVICE: u32 = 2000;
const PROP_ENABLE_IO: u32 = 2003;
const PROP_INPUT_CALLBACK: u32 = 2005;
const AU_GLOBAL: u32 = 0;
const AU_INPUT: u32 = 1;
const AU_OUTPUT: u32 = 2;
const ERR_UNAUTHORIZED: i32 = -10847; // kAudioUnitErr_Unauthorized
const ERR_FORMAT: i32 = -10868; // kAudioUnitErr_FormatNotSupported
const ERR_TOO_MANY: i32 = -10874; // kAudioUnitErr_TooManyFramesToProcess
const ERR_PARAM: i32 = -50; // kAudio_ParamError
const ERR_DEVICE_FORMAT: i32 = four(b"!dat") as i32; // kAudioDeviceUnsupportedFormatError
const ERR_PERMISSION: i32 = four(b"!hog") as i32; // kAudioDevicePermissionsError
const ERR_BAD_DEVICE: i32 = four(b"!dev") as i32; // kAudioHardwareBadDeviceError
const ERR_BAD_OBJECT: i32 = four(b"!obj") as i32; // kAudioHardwareBadObjectError

// AVCaptureDevice.h. Restricted and Denied are the system saying no.
const AUTH_RESTRICTED: isize = 1;
const AUTH_DENIED: isize = 2;

const _: () = assert!(cfg!(target_endian = "little"));

#[repr(C)]
#[derive(Clone, Copy)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ValueRange {
    minimum: f64,
    maximum: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AudioBuffer {
    number_channels: u32,
    data_byte_size: u32,
    data: *mut c_void,
}

/// `AudioBufferList` with its one declared slot. The HAL writes further slots
/// in the same stride; readers check the byte length before using them.
#[repr(C)]
struct AudioBufferList {
    number_buffers: u32,
    buffers: [AudioBuffer; 1],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct StreamDesc {
    sample_rate: f64,
    format_id: u32,
    format_flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels_per_frame: u32,
    bits_per_channel: u32,
    reserved: u32,
}

#[repr(C)]
struct ComponentDesc {
    component_type: u32,
    component_sub_type: u32,
    component_manufacturer: u32,
    component_flags: u32,
    component_flags_mask: u32,
}

type RenderProc = unsafe extern "C" fn(*mut c_void, *mut u32, *const c_void, u32, u32, *mut c_void) -> i32;

#[repr(C)]
struct RenderCallback {
    proc: RenderProc,
    reference: *mut c_void,
}

// Sizes from the macOS 14 SDK headers, checked with clang for arm64 and x86_64.
const _: () = assert!(size_of::<Address>() == 12);
const _: () = assert!(size_of::<ValueRange>() == 16);
const _: () = assert!(size_of::<AudioBuffer>() == 16 && offset_of!(AudioBuffer, data) == 8);
const _: () = assert!(size_of::<AudioBufferList>() == 24 && offset_of!(AudioBufferList, buffers) == 8);
const _: () = assert!(size_of::<StreamDesc>() == 40);
const _: () = assert!(size_of::<ComponentDesc>() == 20);
const _: () = assert!(size_of::<RenderCallback>() == 16);

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyDataSize(object: u32, address: *const Address, qualifier_size: u32, qualifier: *const c_void, size: *mut u32) -> i32;
    fn AudioObjectGetPropertyData(object: u32, address: *const Address, qualifier_size: u32, qualifier: *const c_void, size: *mut u32, data: *mut c_void) -> i32;
    fn AudioObjectSetPropertyData(object: u32, address: *const Address, qualifier_size: u32, qualifier: *const c_void, size: u32, data: *const c_void) -> i32;
    fn AudioObjectAddPropertyListener(
        object: u32,
        address: *const Address,
        listener: unsafe extern "C" fn(u32, u32, *const Address, *mut c_void) -> i32,
        client: *mut c_void,
    ) -> i32;
    fn AudioObjectRemovePropertyListener(
        object: u32,
        address: *const Address,
        listener: unsafe extern "C" fn(u32, u32, *const Address, *mut c_void) -> i32,
        client: *mut c_void,
    ) -> i32;
}

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioComponentFindNext(previous: *mut c_void, desc: *const ComponentDesc) -> *mut c_void;
    fn AudioComponentInstanceNew(component: *mut c_void, out: *mut *mut c_void) -> i32;
    fn AudioComponentInstanceDispose(instance: *mut c_void) -> i32;
    fn AudioUnitInitialize(unit: *mut c_void) -> i32;
    fn AudioUnitUninitialize(unit: *mut c_void) -> i32;
    fn AudioUnitGetProperty(unit: *mut c_void, property: u32, scope: u32, element: u32, data: *mut c_void, size: *mut u32) -> i32;
    fn AudioUnitSetProperty(unit: *mut c_void, property: u32, scope: u32, element: u32, data: *const c_void, size: u32) -> i32;
    fn AudioUnitRender(unit: *mut c_void, flags: *mut u32, time: *const c_void, bus: u32, frames: u32, data: *mut c_void) -> i32;
    fn AudioOutputUnitStart(unit: *mut c_void) -> i32;
    fn AudioOutputUnitStop(unit: *mut c_void) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(allocator: *const c_void, text: *const c_char, encoding: u32) -> *const c_void;
    fn CFStringGetCStringPtr(string: *const c_void, encoding: u32) -> *const c_char;
    fn CFStringGetLength(string: *const c_void) -> isize;
    fn CFStringGetMaximumSizeForEncoding(length: isize, encoding: u32) -> isize;
    fn CFStringGetCString(string: *const c_void, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
    fn CFRelease(value: *const c_void);
}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_msgSend(receiver: *mut c_void, selector: *mut c_void, argument: *mut c_void) -> isize;
}

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeAudio: *mut c_void;
}

fn address(selector: u32, scope: u32) -> Address {
    Address { selector, scope, element: ELEMENT_MAIN }
}

/// Map a HAL or AudioUnit status. Numbers are the codes in AudioHardwareBase.h,
/// CoreAudioBaseTypes.h and AUComponent.h.
fn device_error(call: &'static str, code: i32) -> DeviceError {
    match code {
        ERR_FORMAT | ERR_DEVICE_FORMAT => DeviceError::FormatRefused,
        ERR_UNAUTHORIZED | ERR_PERMISSION => DeviceError::NotAllowed,
        ERR_BAD_DEVICE | ERR_BAD_OBJECT => DeviceError::UnknownDevice,
        _ => DeviceError::Os { call, code },
    }
}

fn check(call: &'static str, status: i32) -> Result<(), DeviceError> {
    if status == 0 { Ok(()) } else { Err(device_error(call, status)) }
}

/// Output asks the HAL unit to convert. Input does not, so a rate other than
/// the device's is refused.
fn choose_rate(output: bool, device_rate: f64, requested: Option<f64>) -> Result<f64, DeviceError> {
    if !device_rate.is_finite() || device_rate <= 0.0 {
        return Err(DeviceError::FormatRefused);
    }
    match requested {
        None => Ok(device_rate),
        Some(rate) if output || rate == device_rate => Ok(rate),
        Some(_) => Err(DeviceError::FormatRefused),
    }
}

/// `kAudioDevicePropertyBufferFrameSizeRange` is inclusive.
fn clamp_block(requested: u32, minimum: f64, maximum: f64) -> Option<u32> {
    if !minimum.is_finite() || !maximum.is_finite() || minimum > maximum {
        return None;
    }
    let low = minimum.ceil();
    let high = maximum.floor();
    if low > high || low < 0.0 || high > f64::from(u32::MAX) {
        return None;
    }
    let low = low as u32;
    let high = high as u32;
    Some(requested.clamp(low, high))
}

/// Interleaved native-endian `f32`, one frame per packet.
/// `FillOutASBDForLPCM` in CoreAudioBaseTypes.h with float, packed, interleaved.
fn interleaved_f32(sample_rate: f64, channels: u32) -> StreamDesc {
    let bytes = channels.saturating_mul(4);
    StreamDesc {
        sample_rate,
        format_id: LINEAR_PCM,
        format_flags: FLOAT_PACKED,
        bytes_per_packet: bytes,
        frames_per_packet: 1,
        bytes_per_frame: bytes,
        channels_per_frame: channels,
        bits_per_channel: 32,
        reserved: 0,
    }
}

/// What a device notification does. The listener does not read the property:
/// overload is sent from the I/O thread, and a read can take the HAL lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Notice {
    Stop,
    Glitch,
    Ignore,
}

fn notification_effect(selector: u32) -> Notice {
    match selector {
        SEL_OVERLOAD => Notice::Glitch,
        // Alive, nominal rate, or IO stopped outside the normal path.
        // A rate change stops too: the listener cannot check that an output
        // still delivers the stream's rate, so the caller opens a new stream.
        SEL_ALIVE | SEL_RATE | SEL_STOPPED => Notice::Stop,
        _ => Notice::Ignore,
    }
}

/// `true` when this release is the last stream that asked for a block size.
/// The process has one buffer size, so an earlier stream must not put the old
/// value back while another stream still holds it.
fn restore_on_release(holders: u32) -> bool {
    holders == 1
}

/// `kAudioDevicePropertyHogMode`: -1 means every process may use the device.
fn held_by_other(hog: i32, ours: i32) -> bool {
    hog != -1 && hog != ours
}

/// AVAuthorizationStatus Restricted and Denied. Other values do not block.
fn permission_blocks(status: isize) -> bool {
    status == AUTH_RESTRICTED || status == AUTH_DENIED
}

/// Samples to pull when `frames` fits in a buffer of `capacity_frames`.
/// A block larger than the size told at open still fits when that buffer was
/// sized to the device's maximum.
fn pull_samples(frames: u32, channels: u16, capacity_frames: u32) -> Option<usize> {
    if frames == 0 || capacity_frames == 0 || frames > capacity_frames {
        return None;
    }
    let capacity = usize::try_from(capacity_frames).ok()?.checked_mul(usize::from(channels))?;
    sample_count(frames, channels, capacity)
}

/// Whole frames in `byte_size`, in samples, and never past `capacity_samples`.
/// `AudioUnitRender` writes the used byte count back into `AudioBuffer`.
fn whole_frames(byte_size: u32, channels: u16, capacity_samples: usize) -> usize {
    let frame_bytes = u32::from(channels).saturating_mul(4);
    if frame_bytes == 0 {
        return 0;
    }
    let frames = byte_size / frame_bytes;
    let Some(samples) = usize::try_from(frames).ok().and_then(|count| count.checked_mul(usize::from(channels))) else {
        return 0;
    };
    samples.min(capacity_samples)
}

/// Samples to hand on, and whether that is shorter than the block that was asked for.
/// A short block, including an empty one, is a glitch. Only a non-empty one is delivered.
fn delivered_block(asked: usize, byte_size: u32, channels: u16) -> (usize, bool) {
    let got = whole_frames(byte_size, channels, asked);
    (got, got < asked)
}

/// Sample count for `frames` of interleaved `channels`, or `None` when it does
/// not fit in `capacity` or in `AudioBuffer::mDataByteSize` (`UInt32`).
fn sample_count(frames: u32, channels: u16, capacity: usize) -> Option<usize> {
    if frames == 0 || channels == 0 {
        return None;
    }
    let samples = usize::from(channels).checked_mul(frames as usize)?;
    let bytes = samples.checked_mul(4)?;
    if samples > capacity || u32::try_from(bytes).is_err() {
        return None;
    }
    Some(samples)
}

/// Sum of `mNumberChannels`. A short buffer is not a list.
fn channels_in_configuration(bytes: &[u8]) -> Option<u16> {
    if bytes.len() < 4 {
        return None;
    }
    let count = u32::from_ne_bytes(bytes[0..4].try_into().ok()?) as usize;
    if count == 0 {
        return Some(0);
    }
    let need = 8usize.checked_add(count.checked_mul(size_of::<AudioBuffer>())?)?;
    if bytes.len() < need {
        return None;
    }
    let mut total = 0u32;
    for index in 0..count {
        let at = 8 + index * size_of::<AudioBuffer>();
        let channels = u32::from_ne_bytes(bytes[at..at + 4].try_into().ok()?);
        total = total.checked_add(channels)?;
    }
    u16::try_from(total).ok()
}

fn read_pod<T: Copy + Default>(object: u32, selector: u32, scope: u32) -> Result<T, i32> {
    let mut value = T::default();
    let mut size = size_of::<T>() as u32;
    let address = address(selector, scope);
    // SAFETY: `value` is a live POD of `size` bytes. The HAL writes at most `size` bytes.
    let status = unsafe { AudioObjectGetPropertyData(object, &address, 0, null(), &mut size, (&mut value as *mut T).cast()) };
    if status != 0 || size as usize != size_of::<T>() {
        Err(if status == 0 { ERR_PARAM } else { status })
    } else {
        Ok(value)
    }
}

fn read_u32(object: u32, selector: u32, scope: u32) -> Result<u32, i32> {
    read_pod(object, selector, scope)
}

fn read_f64(object: u32, selector: u32, scope: u32) -> Result<f64, i32> {
    read_pod(object, selector, scope)
}

fn write_u32(object: u32, selector: u32, scope: u32, value: u32) -> i32 {
    let address = address(selector, scope);
    // SAFETY: `value` lives for this call. The HAL reads 4 bytes and does not keep the pointer.
    unsafe { AudioObjectSetPropertyData(object, &address, 0, null(), 4, (&value as *const u32).cast()) }
}

fn unit_set(unit: *mut c_void, property: u32, scope: u32, element: u32, data: *const c_void, size: u32) -> i32 {
    // SAFETY: `data` points at `size` initialized bytes that live for the call. `unit` is an open instance.
    unsafe { AudioUnitSetProperty(unit, property, scope, element, data, size) }
}

fn unit_set_u32(unit: *mut c_void, property: u32, scope: u32, element: u32, value: u32) -> i32 {
    unit_set(unit, property, scope, element, (&value as *const u32).cast(), 4)
}

fn unit_get_u32(unit: *mut c_void, property: u32, scope: u32, element: u32) -> Result<u32, i32> {
    let mut value = 0u32;
    let mut size = 4u32;
    // SAFETY: `value` is a live u32. The unit writes at most 4 bytes.
    let status = unsafe { AudioUnitGetProperty(unit, property, scope, element, (&mut value as *mut u32).cast(), &mut size) };
    if status != 0 { Err(status) } else { Ok(value) }
}

fn cf_string(string: *mut c_void) -> Option<String> {
    if string.is_null() {
        return None;
    }
    // SAFETY: `string` is a live CFString. The direct pointer, when present, stays valid until release.
    let direct = unsafe { CFStringGetCStringPtr(string, CF_UTF8) };
    if !direct.is_null() {
        // SAFETY: `CFStringGetCStringPtr` returned a NUL-terminated string that lives until release.
        let text = unsafe { CStr::from_ptr(direct) }.to_string_lossy().into_owned();
        return (!text.is_empty()).then_some(text);
    }
    // SAFETY: length and the copy below use the same live CFString.
    let length = unsafe { CFStringGetLength(string) };
    if length <= 0 || length > 4096 {
        return None;
    }
    // SAFETY: `length` is that CFString's length. The call does not keep a pointer.
    let max = unsafe { CFStringGetMaximumSizeForEncoding(length, CF_UTF8) };
    if max <= 0 || max > 16_384 {
        return None;
    }
    let mut buffer = vec![0u8; (max as usize) + 1];
    // SAFETY: the buffer is writable and includes a byte for the terminating NUL.
    let ok = unsafe { CFStringGetCString(string, buffer.as_mut_ptr().cast(), buffer.len() as isize, CF_UTF8) };
    if ok == 0 {
        return None;
    }
    // SAFETY: a successful `CFStringGetCString` wrote a NUL inside `buffer`.
    let text = unsafe { CStr::from_ptr(buffer.as_ptr().cast()) }.to_string_lossy().into_owned();
    (!text.is_empty()).then_some(text)
}

fn property_string(object: u32, selector: u32) -> Option<String> {
    let mut string: *mut c_void = null_mut();
    let mut size = size_of::<*mut c_void>() as u32;
    let address = address(selector, SCOPE_GLOBAL);
    // SAFETY: `string` is an out-parameter for one CFStringRef. On success the caller owns a release.
    let status = unsafe { AudioObjectGetPropertyData(object, &address, 0, null(), &mut size, (&mut string as *mut *mut c_void).cast()) };
    if status != 0 || string.is_null() {
        return None;
    }
    let text = cf_string(string);
    // SAFETY: the HAL returned a +1 CFString. This is its one release.
    unsafe { CFRelease(string) };
    text
}

fn device_ids() -> Result<Vec<u32>, i32> {
    let address = address(SEL_DEVICES, SCOPE_GLOBAL);
    let mut size = 0u32;
    // SAFETY: the system object is `kAudioObjectSystemObject`. Size is an out-parameter.
    let status = unsafe { AudioObjectGetPropertyDataSize(SYSTEM, &address, 0, null(), &mut size) };
    if status != 0 {
        return Err(status);
    }
    if size == 0 {
        return Ok(Vec::new());
    }
    if size > 4096 * 4 || size % 4 != 0 {
        return Err(ERR_PARAM);
    }
    let mut ids = vec![0u32; (size / 4) as usize];
    // SAFETY: `ids` holds `size` bytes. The HAL writes device ids, or fails.
    let status = unsafe { AudioObjectGetPropertyData(SYSTEM, &address, 0, null(), &mut size, ids.as_mut_ptr().cast()) };
    if status != 0 {
        return Err(status);
    }
    ids.truncate((size / 4) as usize);
    Ok(ids)
}

fn configuration(device: u32, scope: u32) -> Option<u16> {
    let address = address(SEL_CONFIG, scope);
    let mut size = 0u32;
    // SAFETY: size query only. A failure here means this device left; the caller skips it.
    let status = unsafe { AudioObjectGetPropertyDataSize(device, &address, 0, null(), &mut size) };
    if status != 0 || !(4..=65_536).contains(&size) {
        return None;
    }
    let mut bytes = vec![0u8; size as usize];
    // SAFETY: `bytes` is `size` long and writable. The HAL fills an AudioBufferList or fails.
    let status = unsafe { AudioObjectGetPropertyData(device, &address, 0, null(), &mut size, bytes.as_mut_ptr().cast()) };
    if status != 0 {
        return None;
    }
    bytes.truncate(size as usize);
    channels_in_configuration(&bytes).filter(|channels| *channels > 0)
}

fn nominal_rate(device: u32, direction: u32) -> Option<(f64, u32)> {
    for scope in [SCOPE_GLOBAL, direction] {
        if let Ok(rate) = read_f64(device, SEL_RATE, scope) {
            if rate.is_finite() && rate > 0.0 {
                return Some((rate, scope));
            }
        }
    }
    None
}

fn one_device(device: u32, direction: u32, default_id: u32) -> Option<DeviceInfo> {
    let channels = configuration(device, direction)?;
    let (sample_rate, _) = nominal_rate(device, direction)?;
    let id = property_string(device, SEL_UID)?;
    let name = property_string(device, SEL_NAME)?;
    Some(DeviceInfo { id, name, is_default: device == default_id && default_id != 0, channels, sample_rate })
}

fn list_devices(direction: u32, default_selector: u32) -> Result<Vec<DeviceInfo>, DeviceError> {
    let ids = device_ids().map_err(|_| DeviceError::NoSystem)?;
    let default_id = read_u32(SYSTEM, default_selector, SCOPE_GLOBAL).unwrap_or(0);
    let mut devices: Vec<DeviceInfo> = Vec::new();
    for device in ids {
        if device == 0 {
            continue;
        }
        if let Some(info) = one_device(device, direction, default_id) {
            if devices.iter().any(|other| other.id == info.id) {
                continue;
            }
            devices.push(info);
        }
    }
    Ok(devices)
}

pub(crate) fn outputs() -> Result<Vec<DeviceInfo>, DeviceError> {
    list_devices(SCOPE_OUTPUT, SEL_DEFAULT_OUTPUT)
}

pub(crate) fn inputs() -> Result<Vec<DeviceInfo>, DeviceError> {
    list_devices(SCOPE_INPUT, SEL_DEFAULT_INPUT)
}

fn device_for_uid(uid: &str) -> Result<u32, DeviceError> {
    let Ok(text) = CString::new(uid) else {
        return Err(DeviceError::UnknownDevice);
    };
    // SAFETY: `text` is a NUL-terminated C string. A null allocator selects the default.
    let cf = unsafe { CFStringCreateWithCString(null_mut(), text.as_ptr(), CF_UTF8) };
    if cf.is_null() {
        return Err(DeviceError::UnknownDevice);
    }
    let mut id = 0u32;
    let mut size = 4u32;
    let address = address(SEL_TRANSLATE, SCOPE_GLOBAL);
    // SAFETY: the qualifier is the CFStringRef the header takes for `kAudioHardwarePropertyTranslateUIDToDevice`.
    let status = unsafe {
        AudioObjectGetPropertyData(SYSTEM, &address, size_of::<*const c_void>() as u32, (&cf as *const *const c_void).cast(), &mut size, (&mut id as *mut u32).cast())
    };
    // SAFETY: `CFStringCreateWithCString` returned a +1 reference.
    unsafe { CFRelease(cf) };
    if status != 0 {
        return Err(device_error("AudioObjectGetPropertyData", status));
    }
    if id == 0 { Err(DeviceError::UnknownDevice) } else { Ok(id) }
}

/// The system says the user or a profile has denied the microphone.
/// `authorizationStatusForMediaType:` does not prompt and does not open a device.
fn microphone_denied() -> bool {
    // SAFETY: class and selector are static C strings. A missing class means we cannot ask.
    let class = unsafe { objc_getClass(c"AVCaptureDevice".as_ptr()) };
    if class.is_null() {
        return false;
    }
    // SAFETY: the selector name is a static C string.
    let selector = unsafe { sel_registerName(c"authorizationStatusForMediaType:".as_ptr()) };
    // SAFETY: `AVMediaTypeAudio` is the AVFoundation constant for audio input.
    let media = unsafe { AVMediaTypeAudio };
    if media.is_null() {
        return false;
    }
    // SAFETY: the method returns AVAuthorizationStatus (an NSInteger) and does not prompt.
    let status = unsafe { objc_msgSend(class, selector, media) };
    permission_blocks(status)
}

/// No channels in the asked direction. A named id is the other direction.
/// The default simply is not there. `sys/mod.rs` requires `UnknownDevice` for the id.
fn missing_device(named: bool) -> DeviceError {
    if named { DeviceError::UnknownDevice } else { DeviceError::NoDevice }
}

fn resolve_device(output: bool, request: &StreamRequest) -> Result<u32, DeviceError> {
    if let Some(id) = request.device.as_deref() {
        return device_for_uid(id);
    }
    let selector = if output { SEL_DEFAULT_OUTPUT } else { SEL_DEFAULT_INPUT };
    let device = read_u32(SYSTEM, selector, SCOPE_GLOBAL).map_err(|_| DeviceError::NoDevice)?;
    if device == 0 { Err(DeviceError::NoDevice) } else { Ok(device) }
}

/// Listener context. Freed after `AudioObjectRemovePropertyListener` returns.
/// The header does not say whether that call waits for a listener already
/// running. A counter in this box cannot cover a call that has not entered yet.
struct Shared {
    status: Arc<Status>,
    closed: AtomicBool,
    heard: AtomicU32,
}

struct Callback {
    output: Option<OutputSide>,
    input: Option<InputSide>,
    samples: Vec<f32>,
    status: Arc<Status>,
    channels: u16,
    /// Frames the pull buffer can hold. Unused for output.
    capacity_frames: u32,
    unit: *mut c_void,
}

struct Engine {
    unit: *mut c_void,
    started: bool,
    initialized: bool,
    device: u32,
    direction: u32,
    /// Scope where `kAudioDevicePropertyNominalSampleRate` was read.
    rate_scope: u32,
    /// This stream is one holder of the process-wide block size.
    holds_frame_size: bool,
    shared: Option<Box<Shared>>,
    callback: Option<Box<Callback>>,
}

pub(crate) struct Stream {
    engine: Engine,
}

// SAFETY: `AudioOutputUnitStop` on this thread returns after the last callback.
// Listeners are removed before the callback memory is freed. `Status` is only
// atomics. Moving the stream moves the boxes and not the heap they point at.
unsafe impl Send for Stream {}

impl Drop for Stream {
    fn drop(&mut self) {
        self.engine.shutdown();
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Engine {
    fn shutdown(&mut self) {
        if let Some(shared) = self.shared.as_ref() {
            shared.closed.store(true, Ordering::Release);
        }
        if self.started && !self.unit.is_null() {
            // AudioOutputUnitStop from a thread other than the I/O thread calls
            // AudioDeviceStop and returns only after the HAL has stopped, so the
            // callback is not entered again (Doug Wyatt, Core Audio, Apple,
            // coreaudio-api, December 2005; the contract is about the call returning).
            // SAFETY: `unit` is a started HAL output instance. This is not the I/O thread's callback.
            unsafe { AudioOutputUnitStop(self.unit) };
            self.started = false;
        }
        if self.holds_frame_size {
            release_block(self.device);
            self.holds_frame_size = false;
        }
        self.remove_listeners();
        if self.initialized && !self.unit.is_null() {
            // SAFETY: the unit was initialized and callbacks have stopped.
            unsafe { AudioUnitUninitialize(self.unit) };
            self.initialized = false;
        }
        if !self.unit.is_null() {
            // SAFETY: this is the one dispose of an instance `AudioComponentInstanceNew` returned.
            unsafe { AudioComponentInstanceDispose(self.unit) };
            self.unit = null_mut();
        }
        self.callback.take();
        self.shared.take();
    }

    fn shared_ptr(&self) -> *mut c_void {
        self.shared.as_deref().map(|shared| shared as *const Shared as *mut c_void).unwrap_or(null_mut())
    }

    fn remove_listeners(&mut self) {
        let Some(shared) = self.shared.as_ref() else {
            return;
        };
        let client = shared.as_ref() as *const Shared as *mut c_void;
        let heard = shared.heard.swap(0, Ordering::AcqRel);
        let rate_scope = self.rate_scope;
        for (bit, selector, scope) in [(1u32, SEL_ALIVE, SCOPE_GLOBAL), (2, SEL_RATE, rate_scope), (4, SEL_OVERLOAD, SCOPE_GLOBAL), (8, SEL_STOPPED, SCOPE_GLOBAL)] {
            if heard & bit == 0 {
                continue;
            }
            let address = address(selector, scope);
            // SAFETY: the listener and client match the registration. The shared box is still alive.
            unsafe { AudioObjectRemovePropertyListener(self.device, &address, device_changed, client) };
        }
    }
}

/// Property listener. Overload is dispatched on the I/O thread and may share
/// this call, so the body only touches atomics: no property read, no allocation.
/// `AudioHardware.h` names that notification as the one sent from the IO thread.
unsafe extern "C" fn device_changed(_object: u32, count: u32, addresses: *const Address, client: *mut c_void) -> i32 {
    if client.is_null() || addresses.is_null() || count == 0 {
        return 0;
    }
    // SAFETY: `client` is the Shared box. It stays allocated until RemovePropertyListener has returned.
    let shared = unsafe { &*client.cast::<Shared>() };
    if !shared.closed.load(Ordering::Acquire) {
        let count = (count as usize).min(16);
        // SAFETY: `count` is at most the HAL's length and at most 16. Each entry is an Address.
        let list = unsafe { std::slice::from_raw_parts(addresses, count) };
        for heard in list {
            match notification_effect(heard.selector) {
                Notice::Glitch => shared.status.glitch(),
                Notice::Stop => shared.status.stop(),
                Notice::Ignore => {}
            }
        }
    }
    0
}

unsafe extern "C" fn render_output(reference: *mut c_void, _flags: *mut u32, _time: *const c_void, _bus: u32, frames: u32, data: *mut c_void) -> i32 {
    if reference.is_null() || data.is_null() {
        return ERR_PARAM;
    }
    // SAFETY: `reference` is the Callback box stored before start. Stop returns only after this function has left.
    let callback = unsafe { &mut *reference.cast::<Callback>() };
    if frames == 0 {
        return 0;
    }
    // SAFETY: the HAL passes an AudioBufferList. Only the declared slot is read, and only when the count is 1.
    let (data_ptr, data_byte_size, number_channels) = {
        let list = unsafe { &*data.cast::<AudioBufferList>() };
        if list.number_buffers != 1 {
            callback.status.stop();
            return ERR_PARAM;
        }
        let buffer = &list.buffers[0];
        (buffer.data, buffer.data_byte_size, buffer.number_channels)
    };
    let Some(samples) = sample_count(frames, callback.channels, usize::MAX) else {
        callback.status.stop();
        return ERR_TOO_MANY;
    };
    let bytes = (samples * 4) as u32;
    if data_ptr.is_null() || data_byte_size < bytes || number_channels != u32::from(callback.channels) {
        callback.status.stop();
        return ERR_PARAM;
    }
    // SAFETY: the HAL owns `data_ptr` for `data_byte_size` bytes, which covers `samples` f32 values.
    let slice = unsafe { std::slice::from_raw_parts_mut(data_ptr.cast::<f32>(), samples) };
    if let Some(output) = callback.output.as_mut() {
        output.render(slice);
    }
    0
}

unsafe extern "C" fn render_input(reference: *mut c_void, flags: *mut u32, time: *const c_void, bus: u32, frames: u32, _data: *mut c_void) -> i32 {
    if reference.is_null() || flags.is_null() || time.is_null() {
        return ERR_PARAM;
    }
    // SAFETY: same lifetime as `render_output`: the box stays put until Stop has returned.
    let callback = unsafe { &mut *reference.cast::<Callback>() };
    if frames == 0 {
        return 0;
    }
    let Some(samples) = pull_samples(frames, callback.channels, callback.capacity_frames) else {
        callback.status.stop();
        return ERR_TOO_MANY;
    };
    callback.samples[..samples].fill(0.0);
    let pointer = callback.samples.as_mut_ptr();
    let mut list = AudioBufferList {
        number_buffers: 1,
        buffers: [AudioBuffer { number_channels: u32::from(callback.channels), data_byte_size: (samples * 4) as u32, data: pointer.cast() }],
    };
    // SAFETY: `list` describes `samples` initialized f32s in the buffer allocated before start. `unit` is the open input unit.
    let status = unsafe { AudioUnitRender(callback.unit, flags, time, bus, frames, (&mut list as *mut AudioBufferList).cast()) };
    if status != 0 {
        callback.status.glitch();
        return status;
    }
    let written = list.buffers[0].data_byte_size;
    let (samples, short) = delivered_block(samples, written, callback.channels);
    if short {
        callback.status.glitch();
    }
    if samples == 0 {
        return 0;
    }
    // SAFETY: `samples` is whole frames, at most the bytes `AudioUnitRender` wrote, inside `callback.samples`.
    let slice = unsafe { std::slice::from_raw_parts(pointer, samples) };
    if let Some(input) = callback.input.as_mut() {
        input.deliver(slice);
    }
    0
}

fn new_unit() -> Result<*mut c_void, DeviceError> {
    let desc = ComponentDesc {
        component_type: UNIT_TYPE_OUTPUT,
        component_sub_type: UNIT_SUBTYPE_HAL,
        component_manufacturer: UNIT_MANUFACTURER,
        component_flags: 0,
        component_flags_mask: 0,
    };
    // SAFETY: `desc` is a complete AudioComponentDescription. A null previous starts the search.
    let component = unsafe { AudioComponentFindNext(null_mut(), &desc) };
    if component.is_null() {
        return Err(DeviceError::NoSystem);
    }
    let mut unit = null_mut();
    // SAFETY: `component` came from FindNext. `unit` is the out-parameter.
    let status = unsafe { AudioComponentInstanceNew(component, &mut unit) };
    if status != 0 || unit.is_null() {
        if !unit.is_null() {
            // SAFETY: a non-null instance on failure is still ours to dispose.
            unsafe { AudioComponentInstanceDispose(unit) };
        }
        return Err(if status == 0 { DeviceError::NoSystem } else { device_error("AudioComponentInstanceNew", status) });
    }
    Ok(unit)
}

fn set_io(unit: *mut c_void, output: bool) -> Result<(), DeviceError> {
    if output {
        // Output stays output-only, so a duplex device does not open the microphone.
        check("AudioUnitSetProperty", unit_set_u32(unit, PROP_ENABLE_IO, AU_OUTPUT, 0, 1))?;
        check("AudioUnitSetProperty", unit_set_u32(unit, PROP_ENABLE_IO, AU_INPUT, 1, 0))?;
    } else {
        // Input: enable element 1, disable element 0. Scopes are the ones EnableIO documents.
        check("AudioUnitSetProperty", unit_set_u32(unit, PROP_ENABLE_IO, AU_INPUT, 1, 1))?;
        check("AudioUnitSetProperty", unit_set_u32(unit, PROP_ENABLE_IO, AU_OUTPUT, 0, 0))?;
    }
    Ok(())
}

fn frame_scope(device: u32, direction: u32) -> Result<u32, i32> {
    if read_u32(device, SEL_FRAMES, SCOPE_GLOBAL).is_ok() {
        Ok(SCOPE_GLOBAL)
    } else {
        read_u32(device, SEL_FRAMES, direction).map(|_| direction)
    }
}

/// The one `kAudioDevicePropertyBufferFrameSize` of this process on one device.
/// The first stream that asks stores the previous value, even when the wish is
/// already the current size. Later streams only count as holders. The previous
/// value is written when the last holder closes.
/// A stream dropped inside its own callback keeps its count until the program ends.
struct FrameHold {
    holders: u32,
    original: u32,
    scope: u32,
}

static FRAME_HOLDS: Mutex<BTreeMap<u32, FrameHold>> = Mutex::new(BTreeMap::new());

fn frame_holds() -> std::sync::MutexGuard<'static, BTreeMap<u32, FrameHold>> {
    FRAME_HOLDS.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn claim_block(engine: &mut Engine, requested: Option<u32>) -> Result<u32, DeviceError> {
    // The size is read under the lock. A last stream can close between a read
    // and the lock, and the closed size would then be stored as the original.
    let mut holds = frame_holds();
    let scope = frame_scope(engine.device, engine.direction).map_err(|code| device_error("AudioObjectGetPropertyData", code))?;
    let current = read_u32(engine.device, SEL_FRAMES, scope).map_err(|code| device_error("AudioObjectGetPropertyData", code))?;
    let Some(want) = requested else {
        return Ok(current);
    };
    if let Some(hold) = holds.get_mut(&engine.device) {
        // This program already chose the size. Do not write a second one.
        hold.holders = hold.holders.saturating_add(1);
        engine.holds_frame_size = true;
        return Ok(current);
    }
    // A missing range or a refused write leaves the device's own size and holds nothing.
    // The wish is never the reason for an error.
    let Ok(range) = read_pod::<ValueRange>(engine.device, SEL_FRAME_RANGE, scope) else {
        return Ok(current);
    };
    let Some(frames) = clamp_block(want, range.minimum, range.maximum) else {
        return Ok(current);
    };
    if frames != current && write_u32(engine.device, SEL_FRAMES, scope, frames) != 0 {
        return Ok(current);
    }
    holds.insert(engine.device, FrameHold { holders: 1, original: current, scope });
    engine.holds_frame_size = true;
    Ok(frames)
}

fn release_block(device: u32) {
    let mut holds = frame_holds();
    let last = holds.get(&device).is_some_and(|hold| restore_on_release(hold.holders));
    if last {
        if let Some(FrameHold { original, scope, .. }) = holds.remove(&device) {
            // Still holding the map, so a new stream cannot save this write as its original.
            let _ = write_u32(device, SEL_FRAMES, scope, original);
        }
    } else if let Some(hold) = holds.get_mut(&device) {
        hold.holders = hold.holders.saturating_sub(1);
    }
}

fn slice_limit(unit: *mut c_void, ceiling: u32) -> Result<u32, DeviceError> {
    check("AudioUnitSetProperty", unit_set_u32(unit, PROP_MAX_FRAMES, AU_GLOBAL, 0, ceiling))?;
    let value = unit_get_u32(unit, PROP_MAX_FRAMES, AU_GLOBAL, 0).map_err(|code| device_error("AudioUnitGetProperty", code))?;
    if value == 0 { Err(DeviceError::FormatRefused) } else { Ok(value) }
}

/// Largest block the device may hand over: the inclusive range maximum, or the
/// variable-size ceiling when that is larger.
fn largest_block(device: u32, scope: u32, block: u32) -> u32 {
    let mut ceiling = block;
    if let Ok(largest) = read_u32(device, SEL_VARIABLE, scope) {
        if largest > ceiling {
            ceiling = largest;
        }
    }
    if let Ok(range) = read_pod::<ValueRange>(device, SEL_FRAME_RANGE, scope) {
        if let Some(high) = clamp_block(u32::MAX, range.minimum, range.maximum) {
            if high > ceiling {
                ceiling = high;
            }
        }
    }
    ceiling
}

/// `(max_frames told to the caller, frames the input pull buffer can hold)`.
/// Output reports the slice read back after setting it from the opening block.
/// Input raises the slice to the device maximum so a later, larger block still
/// renders, and still tells the caller the opening block.
fn max_frames(unit: *mut c_void, device: u32, scope: u32, block: u32, output: bool) -> Result<(u32, u32), DeviceError> {
    if output {
        let mut ceiling = block;
        if let Ok(largest) = read_u32(device, SEL_VARIABLE, scope) {
            if largest > ceiling {
                ceiling = largest;
            }
        }
        return Ok((slice_limit(unit, ceiling)?, 0));
    }
    let ceiling = largest_block(device, scope, block);
    let read_back = match slice_limit(unit, ceiling) {
        Ok(value) => value,
        Err(_) if ceiling != block => slice_limit(unit, block)?,
        Err(error) => return Err(error),
    };
    let reported = block.min(read_back);
    if reported == 0 {
        return Err(DeviceError::FormatRefused);
    }
    Ok((reported, read_back))
}

fn listen(engine: &mut Engine, selector: u32, scope: u32, bit: u32) -> Result<(), DeviceError> {
    let client = engine.shared_ptr();
    if client.is_null() {
        return Err(DeviceError::NoSystem);
    }
    let address = address(selector, scope);
    // SAFETY: `client` is the Shared box, which Drop keeps until the listener has left.
    check("AudioObjectAddPropertyListener", unsafe { AudioObjectAddPropertyListener(engine.device, &address, device_changed, client) })?;
    if let Some(shared) = engine.shared.as_ref() {
        shared.heard.fetch_or(bit, Ordering::Release);
    }
    Ok(())
}

struct Prepared {
    engine: Engine,
    format: StreamFormat,
    /// Frames `render_input` can pull. Zero for an output.
    capacity_frames: u32,
}

fn prepare(output: bool, request: &StreamRequest, status: Arc<Status>) -> Result<Prepared, DeviceError> {
    let device = resolve_device(output, request)?;
    let direction = if output { SCOPE_OUTPUT } else { SCOPE_INPUT };
    // A named device with no channels in this direction is the other direction.
    // That is UnknownDevice, and the device is not opened. An output never asks
    // about the microphone.
    let channels = match configuration(device, direction) {
        Some(channels) => channels,
        None => return Err(missing_device(request.device.is_some())),
    };
    if !output && microphone_denied() {
        return Err(DeviceError::NotAllowed);
    }
    let (device_rate, rate_scope) = nominal_rate(device, direction).ok_or(DeviceError::FormatRefused)?;
    let sample_rate = choose_rate(output, device_rate, request.sample_rate)?;
    if let Ok(hog) = read_pod::<i32>(device, SEL_HOG, SCOPE_GLOBAL) {
        if held_by_other(hog, std::process::id() as i32) {
            return Err(DeviceError::Busy);
        }
    }
    let unit = new_unit()?;
    let mut engine = Engine { unit, started: false, initialized: false, device, direction, rate_scope, holds_frame_size: false, shared: None, callback: None };
    let (frames, capacity_frames) = configure(&mut engine, output, device_rate, sample_rate, channels, request.block_frames, status)?;
    Ok(Prepared { engine, format: StreamFormat { sample_rate, channels, max_frames: frames }, capacity_frames })
}

fn configure(
    engine: &mut Engine,
    output: bool,
    device_rate: f64,
    sample_rate: f64,
    channels: u16,
    block_frames: Option<u32>,
    status: Arc<Status>,
) -> Result<(u32, u32), DeviceError> {
    let unit = engine.unit;
    let device = engine.device;
    let direction = engine.direction;
    set_io(unit, output)?;
    check("AudioUnitSetProperty", unit_set_u32(unit, PROP_CURRENT_DEVICE, AU_GLOBAL, 0, device))?;
    set_io(unit, output)?;
    let (scope, element) = if output { (AU_INPUT, 0) } else { (AU_OUTPUT, 1) };
    let desc = interleaved_f32(sample_rate, u32::from(channels));
    check("AudioUnitSetProperty", unit_set(unit, PROP_STREAM_FORMAT, scope, element, (&desc as *const StreamDesc).cast(), size_of::<StreamDesc>() as u32))?;
    let block = claim_block(engine, block_frames)?;
    let (frames, capacity) = max_frames(unit, device, direction, block, output)?;
    engine.shared = Some(Box::new(Shared { status, closed: AtomicBool::new(false), heard: AtomicU32::new(0) }));
    let rate_scope = engine.rate_scope;
    listen(engine, SEL_ALIVE, SCOPE_GLOBAL, 1)?;
    listen(engine, SEL_RATE, rate_scope, 2)?;
    listen(engine, SEL_OVERLOAD, SCOPE_GLOBAL, 4)?;
    listen(engine, SEL_STOPPED, SCOPE_GLOBAL, 8)?;
    // Read again now that the listener is in. A change before this was missed,
    // and the listener does not read the property itself.
    let now = read_f64(device, SEL_RATE, rate_scope).map_err(|_| DeviceError::UnknownDevice)?;
    if now.to_bits() != device_rate.to_bits() {
        return Err(DeviceError::FormatRefused);
    }
    Ok((frames, capacity))
}

fn store_callback(engine: &mut Engine, callback: Callback, proc: RenderProc, property: u32, scope: u32, element: u32) -> Result<(), DeviceError> {
    engine.callback = Some(Box::new(callback));
    let Some(callback) = engine.callback.as_mut() else {
        return Err(DeviceError::NoSystem);
    };
    let procs = RenderCallback { proc, reference: callback.as_mut() as *mut Callback as *mut c_void };
    check("AudioUnitSetProperty", unit_set(engine.unit, property, scope, element, (&procs as *const RenderCallback).cast(), size_of::<RenderCallback>() as u32))?;
    Ok(())
}

fn start(engine: &mut Engine) -> Result<(), DeviceError> {
    // SAFETY: the unit is configured, the callback is set, and nothing is started yet.
    check("AudioUnitInitialize", unsafe { AudioUnitInitialize(engine.unit) })?;
    engine.initialized = true;
    // SAFETY: initialize succeeded. Start is paired with Stop in Drop.
    check("AudioOutputUnitStart", unsafe { AudioOutputUnitStart(engine.unit) })?;
    engine.started = true;
    Ok(())
}

pub(crate) fn open_output(request: &StreamRequest, status: Arc<Status>, build: BuildOutput<'_>) -> Result<(Stream, StreamFormat), DeviceError> {
    let Prepared { mut engine, format, .. } = prepare(true, request, Arc::clone(&status))?;
    let side = build(format);
    let callback = Callback { output: Some(side), input: None, samples: Vec::new(), status, channels: format.channels, capacity_frames: 0, unit: engine.unit };
    store_callback(&mut engine, callback, render_output, PROP_RENDER_CALLBACK, AU_INPUT, 0)?;
    start(&mut engine)?;
    Ok((Stream { engine }, format))
}

pub(crate) fn open_input(request: &StreamRequest, status: Arc<Status>, build: BuildInput<'_>) -> Result<(Stream, StreamFormat), DeviceError> {
    let Prepared { mut engine, format, capacity_frames } = prepare(false, request, Arc::clone(&status))?;
    let side = build(format);
    let samples = sample_count(capacity_frames, format.channels, usize::MAX).ok_or(DeviceError::FormatRefused)?;
    let callback = Callback {
        output: None,
        input: Some(side),
        samples: vec![0.0; samples],
        status,
        channels: format.channels,
        capacity_frames,
        unit: engine.unit,
    };
    store_callback(&mut engine, callback, render_input, PROP_INPUT_CALLBACK, AU_GLOBAL, 0)?;
    start(&mut engine)?;
    Ok((Stream { engine }, format))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_and_permission_codes_follow_the_headers() {
        // AUComponent.h: kAudioUnitErr_FormatNotSupported = -10868.
        // AudioHardwareBase.h: kAudioDeviceUnsupportedFormatError = '!dat'.
        assert_eq!(device_error("AudioUnitSetProperty", -10868), DeviceError::FormatRefused);
        assert_eq!(device_error("AudioObjectSetPropertyData", i32::from_be_bytes(*b"!dat")), DeviceError::FormatRefused);
        // AUComponent.h: kAudioUnitErr_Unauthorized = -10847.
        // AudioHardwareBase.h: kAudioDevicePermissionsError = '!hog' ("the process doesn't have permission").
        assert_eq!(device_error("AudioUnitInitialize", -10847), DeviceError::NotAllowed);
        assert_eq!(device_error("AudioOutputUnitStart", i32::from_be_bytes(*b"!hog")), DeviceError::NotAllowed);
        // AudioHardwareBase.h: '!dev' and '!obj' mean the id is not a device or an object.
        assert_eq!(device_error("AudioObjectGetPropertyData", i32::from_be_bytes(*b"!dev")), DeviceError::UnknownDevice);
        assert_eq!(device_error("AudioObjectGetPropertyData", i32::from_be_bytes(*b"!obj")), DeviceError::UnknownDevice);
        // AudioHardwareBase.h: kAudioHardwareUnspecifiedError = 'what', which is not one of the named cases.
        assert_eq!(
            device_error("AudioOutputUnitStart", i32::from_be_bytes(*b"what")),
            DeviceError::Os { call: "AudioOutputUnitStart", code: i32::from_be_bytes(*b"what") }
        );
        // CoreAudioBaseTypes.h: -54 is a file permission, not the microphone.
        assert_eq!(device_error("AudioUnitInitialize", -54), DeviceError::Os { call: "AudioUnitInitialize", code: -54 });
    }

    #[test]
    fn the_hal_converts_output_rate_and_refuses_a_different_input_rate() {
        assert_eq!(choose_rate(true, 48_000.0, Some(44_100.0)), Ok(44_100.0));
        assert_eq!(choose_rate(true, 48_000.0, None), Ok(48_000.0));
        assert_eq!(choose_rate(false, 48_000.0, None), Ok(48_000.0));
        assert_eq!(choose_rate(false, 48_000.0, Some(48_000.0)), Ok(48_000.0));
        assert_eq!(choose_rate(false, 48_000.0, Some(44_100.0)), Err(DeviceError::FormatRefused));
        assert_eq!(choose_rate(true, 0.0, None), Err(DeviceError::FormatRefused));
    }

    #[test]
    fn block_frames_stay_inside_the_inclusive_range() {
        // AudioHardware.h: the range is the inclusive minimum and maximum.
        assert_eq!(clamp_block(256, 32.0, 4096.0), Some(256));
        assert_eq!(clamp_block(1, 32.0, 4096.0), Some(32));
        assert_eq!(clamp_block(9000, 32.0, 4096.0), Some(4096));
        assert_eq!(clamp_block(100, 100.0, 100.0), Some(100));
        assert_eq!(clamp_block(1, 2.2, 3.8), Some(3));
        assert!(clamp_block(64, 100.0, 10.0).is_none());
    }

    #[test]
    fn interleaved_f32_matches_linear_pcm() {
        // CoreAudioBaseTypes.h: kAudioFormatLinearPCM = 'lpcm', float is bit 0, packed is bit 3,
        // native endian is clear on little-endian, one frame per packet, 32 bits a channel.
        let format = interleaved_f32(48_000.0, 2);
        assert_eq!(format.sample_rate, 48_000.0);
        assert_eq!(format.format_id, u32::from_be_bytes(*b"lpcm"));
        assert_eq!(format.format_flags, 9);
        assert_eq!(format.bytes_per_packet, 8);
        assert_eq!(format.frames_per_packet, 1);
        assert_eq!(format.bytes_per_frame, 8);
        assert_eq!(format.channels_per_frame, 2);
        assert_eq!(format.bits_per_channel, 32);
        assert_eq!(format.reserved, 0);
    }

    #[test]
    fn a_device_notification_stops_or_counts_a_glitch() {
        // AudioHardware.h. The listener does not read the property: a nominal-rate
        // change stops, because nothing here shows that an output still delivers
        // its stream rate afterwards. 'stpd' is IO stopped outside the normal path.
        assert_eq!(notification_effect(four(b"over")), Notice::Glitch);
        assert_eq!(notification_effect(four(b"livn")), Notice::Stop);
        assert_eq!(notification_effect(four(b"nsrt")), Notice::Stop);
        assert_eq!(notification_effect(four(b"stpd")), Notice::Stop);
        assert_eq!(notification_effect(four(b"fsiz")), Notice::Ignore);
    }

    #[test]
    #[ignore = "needs a sound card"]
    fn two_wishes_leave_the_block_size_where_they_found_it() {
        // Silence only. Sizes come from the device, not from a fixed number.
        // A wish equal to the current size still counts, so a second stream
        // cannot replace it. Dropping one holder does not put the old size
        // back while another holder is open.
        let play = |request: &StreamRequest| crate::open_output(request, |_| |_: &mut [f32]| ());
        let device = crate::outputs().unwrap().into_iter().find(|device| device.is_default).unwrap();
        let on_device = |block_frames| StreamRequest { device: Some(device.id.clone()), block_frames, ..StreamRequest::default() };
        let id = device_for_uid(&device.id).unwrap();
        let scope = frame_scope(id, SCOPE_OUTPUT).unwrap();
        let current = read_u32(id, SEL_FRAMES, scope).unwrap();
        let range: ValueRange = read_pod(id, SEL_FRAME_RANGE, scope).unwrap();
        let twice = clamp_block(current.saturating_mul(2), range.minimum, range.maximum).unwrap();
        let half = clamp_block(current / 2, range.minimum, range.maximum).unwrap();
        assert_ne!(twice, current, "the device range has no block above the current size");
        assert_ne!(half, current, "the device range has no block below the current size");
        let before = play(&on_device(None)).unwrap();
        let original = before.format().max_frames;
        drop(before);

        let a = play(&on_device(Some(current))).unwrap();
        let b = play(&on_device(Some(twice))).unwrap();
        println!("current {current}, twice {twice}: A {}, B {}", a.format().max_frames, b.format().max_frames);
        assert_eq!(b.format().max_frames, current);
        drop(a);
        drop(b);

        let a = play(&on_device(Some(twice))).unwrap();
        let asked = a.format().max_frames;
        assert_eq!(asked, twice);
        let b = play(&on_device(Some(half))).unwrap();
        drop(a);
        let still = play(&on_device(None)).unwrap();
        println!("after dropping the {twice} stream, a stream with no wish has {}", still.format().max_frames);
        assert_eq!(still.format().max_frames, twice);
        drop(still);
        drop(b);

        let after = play(&on_device(None)).unwrap();
        println!("block size before {original}, after {}", after.format().max_frames);
        assert_eq!(after.format().max_frames, original);
    }

    #[test]
    #[ignore = "needs a sound card"]
    fn an_input_id_is_not_an_output() {
        // Listing inputs does not open one. The output open must refuse an
        // input-only id and must not start that device.
        let output_ids: std::collections::BTreeSet<_> = crate::outputs().unwrap().into_iter().map(|device| device.id).collect();
        let Some(input) = crate::inputs().unwrap().into_iter().find(|device| !output_ids.contains(&device.id)) else {
            println!("every input is also an output");
            return;
        };
        let request = StreamRequest { device: Some(input.id.clone()), ..StreamRequest::default() };
        let error = crate::open_output(&request, |_| |_: &mut [f32]| ()).err();
        println!("input id {} refused as an output: {error:?}", input.id);
        assert_eq!(error, Some(DeviceError::UnknownDevice));
    }

    #[test]
    fn a_larger_block_arrives_in_slices_of_at_most_max_frames() {
        // The opening told the caller 4 frames. A later block of 10 frames of
        // stereo still fits a 4096-frame pull buffer and is handed on in slices
        // of at most 4 frames (8 samples).
        assert_eq!(pull_samples(1_000, 2, 4_096), Some(2_000));
        assert_eq!(pull_samples(4_097, 2, 4_096), None);
        let status = Arc::new(Status::new());
        let (send, sizes) = std::sync::mpsc::channel();
        let format = StreamFormat { sample_rate: 48_000.0, channels: 2, max_frames: 4 };
        let mut side = InputSide::new(format, status, Box::new(move |input: &[f32]| send.send(input.len()).unwrap()));
        side.deliver(&[0.0; 20]);
        assert_eq!(sizes.try_iter().collect::<Vec<_>>(), [8, 8, 4]);
    }

    #[test]
    fn a_short_render_keeps_only_the_bytes_the_unit_wrote() {
        // Stereo f32 is 8 bytes a frame. Asked for 8 samples: 32 bytes is all of them.
        assert_eq!(delivered_block(8, 32, 2), (8, false));
        // 16 bytes is one frame, which is short of 8 samples, and that frame is kept.
        assert_eq!(delivered_block(8, 16, 2), (4, true));
        // 24 bytes is 3 frames, 6 samples. Asked for 100, so it is short.
        assert_eq!(whole_frames(24, 2, 100), 6);
        assert_eq!(delivered_block(100, 24, 2), (6, true));
        // More bytes than the pull buffer: keep only what the buffer holds, and that is short.
        assert_eq!(whole_frames(80, 2, 20), 20);
        assert_eq!(delivered_block(40, 80, 2), (20, true));
        // 4 bytes is not a whole stereo frame, so none of it is delivered, and it is a glitch.
        assert_eq!(delivered_block(8, 4, 2), (0, true));
        assert_eq!(delivered_block(8, 0, 2), (0, true));
    }

    #[test]
    fn a_named_id_of_the_other_direction_is_unknown() {
        // sys/mod.rs: the id of a device of the other direction is UnknownDevice.
        // No device in that direction at all is NoDevice. Neither opens the device.
        assert_eq!(missing_device(true), DeviceError::UnknownDevice);
        assert_eq!(missing_device(false), DeviceError::NoDevice);
    }

    #[test]
    fn hog_and_microphone_status_follow_the_headers() {
        // AudioHardware.h: hog mode -1 is available to every process.
        assert!(!held_by_other(-1, 100));
        assert!(!held_by_other(100, 100));
        assert!(held_by_other(200, 100));
        // AVCaptureDevice.h: Restricted = 1, Denied = 2. NotDetermined = 0, Authorized = 3.
        assert!(!permission_blocks(0));
        assert!(permission_blocks(1));
        assert!(permission_blocks(2));
        assert!(!permission_blocks(3));
    }

    #[test]
    fn a_buffer_is_used_only_when_its_bytes_fit() {
        // 128 frames of stereo f32 are 1024 bytes, which fits a UInt32 byte size and a 256-sample buffer.
        assert_eq!(sample_count(128, 2, 256), Some(256));
        assert_eq!(sample_count(128, 2, 255), None);
        assert_eq!(sample_count(0, 2, 256), None);
        assert_eq!(sample_count(8, 0, 256), None);
        // u32::MAX frames of stereo f32 do not fit in AudioBuffer.mDataByteSize.
        assert_eq!(sample_count(u32::MAX, 2, usize::MAX), None);
    }

    #[test]
    fn stream_configuration_channels_are_the_sum_of_the_buffers() {
        // AudioBufferList on LP64: count at byte 0, first AudioBuffer at byte 8, 16 bytes apart.
        // mNumberChannels is the first field. Two buffers of 2 and 1 channels sum to 3.
        let mut bytes = vec![0u8; 8 + 32];
        bytes[0..4].copy_from_slice(&2u32.to_ne_bytes());
        bytes[8..12].copy_from_slice(&2u32.to_ne_bytes());
        bytes[24..28].copy_from_slice(&1u32.to_ne_bytes());
        assert_eq!(channels_in_configuration(&bytes), Some(3));
        assert_eq!(channels_in_configuration(&0u32.to_ne_bytes()), Some(0));
        let mut short = [0u8; 8];
        short[0..4].copy_from_slice(&1u32.to_ne_bytes());
        assert_eq!(channels_in_configuration(&short), None);
        assert_eq!(channels_in_configuration(&[]), None);
    }
}
