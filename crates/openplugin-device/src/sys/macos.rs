//! macOS: CoreAudio. Only macOS work edits this file; see `sys/mod.rs`.
//!
//! Devices come from the HAL. One `kAudioUnitSubType_HALOutput` unit plays or
//! records. The unit is pinned to the device chosen at open, so a later change
//! of the default device does not move the stream.

use std::ffi::{c_char, c_void, CStr, CString};
use std::mem::{offset_of, size_of};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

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
    fn CFStringCreateWithCString(allocator: *mut c_void, text: *const c_char, encoding: u32) -> *mut c_void;
    fn CFStringGetCStringPtr(string: *mut c_void, encoding: u32) -> *const c_char;
    fn CFStringGetLength(string: *mut c_void) -> isize;
    fn CFStringGetMaximumSizeForEncoding(length: isize, encoding: u32) -> isize;
    fn CFStringGetCString(string: *mut c_void, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
    fn CFRelease(value: *mut c_void);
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

/// The output unit keeps delivering `stream_rate` while it converts. Input
/// delivers the device rate. A difference means the stream format is gone.
fn rate_change_stops(stream_rate: f64, delivered_rate: f64) -> bool {
    delivered_rate != stream_rate
}

/// `kAudioDevicePropertyDeviceIsAlive`: 0 means the device is unusable.
fn device_is_lost(alive: u32) -> bool {
    alive == 0
}

/// `kAudioDevicePropertyHogMode`: -1 means every process may use the device.
fn held_by_other(hog: i32, ours: i32) -> bool {
    hog != -1 && hog != ours
}

/// AVAuthorizationStatus Restricted and Denied. Other values do not block.
fn permission_blocks(status: isize) -> bool {
    status == AUTH_RESTRICTED || status == AUTH_DENIED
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
        AudioObjectGetPropertyData(SYSTEM, &address, size_of::<*mut c_void>() as u32, (&cf as *const *mut c_void).cast(), &mut size, (&mut id as *mut u32).cast())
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

fn resolve_device(output: bool, request: &StreamRequest) -> Result<u32, DeviceError> {
    if let Some(id) = request.device.as_deref() {
        return device_for_uid(id);
    }
    let selector = if output { SEL_DEFAULT_OUTPUT } else { SEL_DEFAULT_INPUT };
    let device = read_u32(SYSTEM, selector, SCOPE_GLOBAL).map_err(|_| DeviceError::NoDevice)?;
    if device == 0 { Err(DeviceError::NoDevice) } else { Ok(device) }
}

/// Listener context. It outlives `AudioObjectRemovePropertyListener`: removal
/// can return while a call that already entered is still running.
struct Shared {
    status: Arc<Status>,
    inside: AtomicUsize,
    closed: AtomicBool,
    /// Output converts, so a rate notification still delivers `stream_rate`.
    converts: AtomicBool,
    stream_rate: AtomicU64,
    heard: AtomicU32,
}

struct Callback {
    output: Option<OutputSide>,
    input: Option<InputSide>,
    samples: Vec<f32>,
    status: Arc<Status>,
    channels: u16,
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
    saved_frames: Option<(u32, u32)>,
    shared: Option<Box<Shared>>,
    callback: Option<Box<Callback>>,
}

pub(crate) struct Stream {
    engine: Engine,
}

// SAFETY: `AudioOutputUnitStop` on this thread returns after the last callback.
// Listeners are removed and drained, or their box is leaked, before the callback
// memory is freed. `Status` is only atomics. Moving the stream moves the boxes
// and not the heap they point at.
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
        if let Some((scope, frames)) = self.saved_frames.take() {
            let _ = write_u32(self.device, SEL_FRAMES, scope, frames);
        }
        self.remove_listeners();
        if let Some(shared) = self.shared.as_ref() {
            let mut spins = 0u32;
            while shared.inside.load(Ordering::Acquire) != 0 {
                std::thread::yield_now();
                spins += 1;
                if spins > 1_000_000 {
                    // Still inside a listener. Keep the allocation so that call is not use-after-free.
                    std::mem::forget(self.shared.take());
                    break;
                }
            }
        }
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
        for (bit, selector, scope) in [(1u32, SEL_ALIVE, SCOPE_GLOBAL), (2, SEL_RATE, rate_scope), (4, SEL_OVERLOAD, SCOPE_GLOBAL)] {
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
    // SAFETY: `client` is the Shared box registered with the listener, kept alive until after removal drains.
    let shared = unsafe { &*client.cast::<Shared>() };
    shared.inside.fetch_add(1, Ordering::Acquire);
    if !shared.closed.load(Ordering::Acquire) {
        let count = (count as usize).min(16);
        // SAFETY: `count` is at most the HAL's length and at most 16. Each entry is an Address.
        let list = unsafe { std::slice::from_raw_parts(addresses, count) };
        let stream = f64::from_bits(shared.stream_rate.load(Ordering::Acquire));
        let converts = shared.converts.load(Ordering::Acquire);
        for heard in list {
            match heard.selector {
                SEL_OVERLOAD => shared.status.glitch(),
                // DeviceIsAlive changed. It starts ready; 0 is the header's unusable value.
                SEL_ALIVE => {
                    if device_is_lost(0) {
                        shared.status.stop();
                    }
                }
                SEL_RATE => {
                    // Output keeps converting, so the callback still gets `stream`.
                    // Input delivers the device rate, which this notification says moved.
                    let delivered = if converts { stream } else { f64::NAN };
                    if rate_change_stops(stream, delivered) {
                        shared.status.stop();
                    }
                }
                _ => {}
            }
        }
    }
    shared.inside.fetch_sub(1, Ordering::Release);
    0
}

fn flush_denormals() {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        // SAFETY: FPCR.FZ (bit 24) is the per-thread flush-to-zero flag. No memory is shared.
        // `mrs` writes the register before `orr` reads it, so it is not a Rust input.
        std::arch::asm!(
            "mrs {value}, fpcr",
            "orr {value}, {value}, {bit}",
            "msr fpcr, {value}",
            value = out(reg) _,
            bit = in(reg) 1u64 << 24,
        );
    }
    #[cfg(target_arch = "x86_64")]
    unsafe {
        // SAFETY: MXCSR FTZ (bit 15) and DAZ (bit 6) are per-thread. 0x8040 is those bits.
        // Intel SDM: STMXCSR stores the register and LDMXCSR loads it.
        let mut mxcsr = 0u32;
        std::arch::asm!("stmxcsr [{mxcsr}]", mxcsr = in(reg) &mut mxcsr, options(nostack, preserves_flags));
        mxcsr |= 0x8040;
        std::arch::asm!("ldmxcsr [{mxcsr}]", mxcsr = in(reg) &mxcsr, options(nostack, preserves_flags, readonly));
    }
}

unsafe extern "C" fn render_output(reference: *mut c_void, _flags: *mut u32, _time: *const c_void, _bus: u32, frames: u32, data: *mut c_void) -> i32 {
    if reference.is_null() || data.is_null() {
        return ERR_PARAM;
    }
    flush_denormals();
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
    flush_denormals();
    // SAFETY: same lifetime as `render_output`: the box stays put until Stop has returned.
    let callback = unsafe { &mut *reference.cast::<Callback>() };
    if frames == 0 {
        return 0;
    }
    let Some(samples) = sample_count(frames, callback.channels, callback.samples.len()) else {
        callback.status.stop();
        return ERR_TOO_MANY;
    };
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
    // SAFETY: `AudioUnitRender` wrote `samples` f32s at `pointer`, which is inside `callback.samples`.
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

fn apply_block(engine: &mut Engine, requested: Option<u32>) -> Result<u32, DeviceError> {
    let scope = frame_scope(engine.device, engine.direction).map_err(|code| device_error("AudioObjectGetPropertyData", code))?;
    let current = read_u32(engine.device, SEL_FRAMES, scope).map_err(|code| device_error("AudioObjectGetPropertyData", code))?;
    let Some(want) = requested else {
        return Ok(current);
    };
    let range: ValueRange = read_pod(engine.device, SEL_FRAME_RANGE, scope).map_err(|code| device_error("AudioObjectGetPropertyData", code))?;
    let frames = clamp_block(want, range.minimum, range.maximum).ok_or(DeviceError::FormatRefused)?;
    if frames != current {
        check("AudioObjectSetPropertyData", write_u32(engine.device, SEL_FRAMES, scope, frames))?;
        engine.saved_frames = Some((scope, current));
    }
    Ok(frames)
}

fn max_frames(unit: *mut c_void, device: u32, scope: u32, block: u32) -> Result<u32, DeviceError> {
    let mut ceiling = block;
    if let Ok(largest) = read_u32(device, SEL_VARIABLE, scope) {
        if largest > ceiling {
            ceiling = largest;
        }
    }
    check("AudioUnitSetProperty", unit_set_u32(unit, PROP_MAX_FRAMES, AU_GLOBAL, 0, ceiling))?;
    let value = unit_get_u32(unit, PROP_MAX_FRAMES, AU_GLOBAL, 0).map_err(|code| device_error("AudioUnitGetProperty", code))?;
    if value == 0 { Err(DeviceError::FormatRefused) } else { Ok(value) }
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
}

fn prepare(output: bool, request: &StreamRequest, status: Arc<Status>) -> Result<Prepared, DeviceError> {
    let device = resolve_device(output, request)?;
    if !output && microphone_denied() {
        return Err(DeviceError::NotAllowed);
    }
    let direction = if output { SCOPE_OUTPUT } else { SCOPE_INPUT };
    let channels = configuration(device, direction).ok_or(DeviceError::NoDevice)?;
    let (device_rate, rate_scope) = nominal_rate(device, direction).ok_or(DeviceError::FormatRefused)?;
    let sample_rate = choose_rate(output, device_rate, request.sample_rate)?;
    if let Ok(hog) = read_pod::<i32>(device, SEL_HOG, SCOPE_GLOBAL) {
        if held_by_other(hog, std::process::id() as i32) {
            return Err(DeviceError::Busy);
        }
    }
    let unit = new_unit()?;
    let mut engine = Engine { unit, started: false, initialized: false, device, direction, rate_scope, saved_frames: None, shared: None, callback: None };
    let frames = configure(&mut engine, output, sample_rate, channels, request.block_frames, status)?;
    Ok(Prepared { engine, format: StreamFormat { sample_rate, channels, max_frames: frames } })
}

fn configure(engine: &mut Engine, output: bool, sample_rate: f64, channels: u16, block_frames: Option<u32>, status: Arc<Status>) -> Result<u32, DeviceError> {
    let unit = engine.unit;
    let device = engine.device;
    let direction = engine.direction;
    set_io(unit, output)?;
    check("AudioUnitSetProperty", unit_set_u32(unit, PROP_CURRENT_DEVICE, AU_GLOBAL, 0, device))?;
    set_io(unit, output)?;
    let (scope, element) = if output { (AU_INPUT, 0) } else { (AU_OUTPUT, 1) };
    let desc = interleaved_f32(sample_rate, u32::from(channels));
    check("AudioUnitSetProperty", unit_set(unit, PROP_STREAM_FORMAT, scope, element, (&desc as *const StreamDesc).cast(), size_of::<StreamDesc>() as u32))?;
    let block = apply_block(engine, block_frames)?;
    let frames = max_frames(unit, device, direction, block)?;
    engine.shared = Some(Box::new(Shared {
        status,
        inside: AtomicUsize::new(0),
        closed: AtomicBool::new(false),
        converts: AtomicBool::new(output),
        stream_rate: AtomicU64::new(sample_rate.to_bits()),
        heard: AtomicU32::new(0),
    }));
    let rate_scope = engine.rate_scope;
    listen(engine, SEL_ALIVE, SCOPE_GLOBAL, 1)?;
    listen(engine, SEL_RATE, rate_scope, 2)?;
    listen(engine, SEL_OVERLOAD, SCOPE_GLOBAL, 4)?;
    Ok(frames)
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
    let Prepared { mut engine, format } = prepare(true, request, Arc::clone(&status))?;
    let side = build(format);
    let callback = Callback { output: Some(side), input: None, samples: Vec::new(), status, channels: format.channels, unit: engine.unit };
    store_callback(&mut engine, callback, render_output, PROP_RENDER_CALLBACK, AU_INPUT, 0)?;
    start(&mut engine)?;
    Ok((Stream { engine }, format))
}

pub(crate) fn open_input(request: &StreamRequest, status: Arc<Status>, build: BuildInput<'_>) -> Result<(Stream, StreamFormat), DeviceError> {
    let Prepared { mut engine, format } = prepare(false, request, Arc::clone(&status))?;
    let side = build(format);
    let samples = sample_count(format.max_frames, format.channels, usize::MAX).ok_or(DeviceError::FormatRefused)?;
    let callback = Callback { output: None, input: Some(side), samples: vec![0.0; samples], status, channels: format.channels, unit: engine.unit };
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
    fn a_rate_change_stops_only_when_the_delivered_rate_differs() {
        // Output keeps converting, so the delivered rate is still the stream rate.
        assert!(!rate_change_stops(44_100.0, 44_100.0));
        assert!(rate_change_stops(44_100.0, 48_000.0));
        // Input delivers the device rate. A changed device rate is not the stream format.
        assert!(rate_change_stops(48_000.0, 44_100.0));
        // An unknown delivered rate is not the stream format.
        assert!(rate_change_stops(48_000.0, f64::NAN));
    }

    #[test]
    fn alive_hog_and_microphone_status_follow_the_headers() {
        // AudioHardwareBase.h: 0 means unusable, 1 means ready.
        assert!(device_is_lost(0));
        assert!(!device_is_lost(1));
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
