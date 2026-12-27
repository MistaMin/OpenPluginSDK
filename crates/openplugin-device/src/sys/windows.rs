//! Windows: WASAPI shared mode, event driven, interleaved `f32`.
//! Only Windows work edits this file; see `sys/mod.rs`.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;

use crate::stream::{BuildInput, BuildOutput, InputSide, OutputSide, Status};
use crate::{DeviceError, DeviceInfo, StreamFormat, StreamRequest};

// Layout sizes are what x86_64-w64-mingw32-gcc reports for the mingw-w64 headers.

/// `GUID` (`guiddef.h`).
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Guid(u32, u16, u16, [u8; 8]);

/// `PROPERTYKEY` (`wtypes.h`).
#[repr(C)]
#[derive(Clone, Copy)]
struct PropertyKey {
    fmtid: Guid,
    pid: u32,
}

/// `PROPVARIANT` (`propidl.h`): `vt` and three `WORD`s, then a 16-byte union.
#[repr(C)]
struct PropVariant {
    vt: u16,
    reserved1: u16,
    reserved2: u16,
    reserved3: u16,
    value: PropValue,
}

#[repr(C)]
union PropValue {
    text: *mut u16,
    /// `DECIMAL` makes the union 16 bytes.
    size: [u64; 2],
}

/// `WAVEFORMATEX` (`mmreg.h`). Packed: the header's size is 18.
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct WaveFormatEx {
    tag: u16,
    channels: u16,
    samples_per_sec: u32,
    avg_bytes_per_sec: u32,
    block_align: u16,
    bits_per_sample: u16,
    extra: u16,
}

/// `WAVEFORMATEXTENSIBLE` (`mmreg.h`). Packed: the header's size is 40.
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct WaveFormatExtensible {
    format: WaveFormatEx,
    valid_bits: u16,
    channel_mask: u32,
    subformat: Guid,
}

const _: () = assert!(size_of::<Guid>() == 16);
const _: () = assert!(size_of::<PropertyKey>() == 20);
const _: () = assert!(size_of::<PropVariant>() == 24);
const _: () = assert!(std::mem::offset_of!(PropVariant, value) == 8);
const _: () = assert!(size_of::<WaveFormatEx>() == 18);
const _: () = assert!(size_of::<WaveFormatExtensible>() == 40);
const _: () = assert!(std::mem::offset_of!(WaveFormatExtensible, channel_mask) == 20);
const _: () = assert!(std::mem::offset_of!(WaveFormatExtensible, subformat) == 24);
const _: () = assert!(size_of::<unsafe extern "system" fn(*mut c_void) -> u32>() == size_of::<usize>());

// `mmdeviceapi.h`, `audioclient.h`, `functiondiscoverykeys_devpkey.h`, `audiosessiontypes.h`.
const CLSID_MM_DEVICE_ENUMERATOR: Guid = Guid(0xbcde_0395, 0xe52f, 0x467c, [0x8e, 0x3d, 0xc4, 0x57, 0x92, 0x91, 0x69, 0x2e]);
const IID_IMM_DEVICE_ENUMERATOR: Guid = Guid(0xa956_64d2, 0x9614, 0x4f35, [0xa7, 0x46, 0xde, 0x8d, 0xb6, 0x36, 0x17, 0xe6]);
const IID_I_AUDIO_CLIENT: Guid = Guid(0x1cb9_ad4c, 0xdbfa, 0x4c32, [0xb1, 0x78, 0xc2, 0xf5, 0x68, 0xa7, 0x03, 0xb2]);
const IID_I_AUDIO_RENDER_CLIENT: Guid = Guid(0xf294_acfc, 0x3146, 0x4483, [0xa7, 0xbf, 0xad, 0xdc, 0xa7, 0xc2, 0x60, 0xe2]);
const IID_I_AUDIO_CAPTURE_CLIENT: Guid = Guid(0xc8ad_bd64, 0xe71e, 0x48a0, [0xa4, 0xde, 0x18, 0x5c, 0x39, 0x5c, 0xd3, 0x17]);
/// `IID_IMMEndpoint` (`mmdeviceapi.h`).
const IID_IMM_ENDPOINT: Guid = Guid(0x1be0_9788, 0x6894, 0x4089, [0x85, 0x86, 0x9a, 0x2a, 0x6c, 0x26, 0x5a, 0xc5]);
/// `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT` (`mmreg.h`).
const SUBTYPE_IEEE_FLOAT: Guid = Guid(0x0000_0003, 0x0000, 0x0010, [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]);
/// `PKEY_Device_FriendlyName` (`functiondiscoverykeys_devpkey.h`).
const PKEY_DEVICE_FRIENDLY_NAME: PropertyKey = PropertyKey { fmtid: Guid(0xa45c_254e, 0xdf1c, 0x4efd, [0x80, 0x20, 0x67, 0xd1, 0x46, 0xa8, 0x50, 0xe0]), pid: 14 };

/// `COINIT_APARTMENTTHREADED` (`objbase.h`). A thread this file initialises is an STA,
/// which is where `IAudioClient` is first used.
const COINIT_APARTMENT_THREADED: u32 = 0x2;
/// `RPC_E_CHANGED_MODE` (`winerror.h`). COM is already initialised in another mode.
const RPC_E_CHANGED_MODE: i32 = 0x8001_0106_u32 as i32;
/// `CLSCTX_ALL` (`wtypesbase.h`).
const CLSCTX_ALL: u32 = 0x17;
/// `DEVICE_STATE_ACTIVE` (`mmdeviceapi.h`). `GetDevice` also returns endpoints that are off.
const DEVICE_STATE_ACTIVE: u32 = 0x1;
/// `DEVICE_STATE_ACTIVE | DISABLED | NOTPRESENT | UNPLUGGED`.
#[cfg(test)]
const DEVICE_STATE_ALL: u32 = 0xF;
/// `eRender` and `eCapture` (`mmdeviceapi.h`).
const E_RENDER: i32 = 0;
const E_CAPTURE: i32 = 1;
/// `eConsole` (`mmdeviceapi.h`).
const E_CONSOLE: i32 = 0;
/// `AUDCLNT_SHAREMODE_SHARED` (`audiosessiontypes.h`).
const SHARE_MODE_SHARED: i32 = 0;
/// `AUDCLNT_STREAMFLAGS_EVENTCALLBACK`.
const STREAM_EVENT: u32 = 0x0004_0000;
/// `AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY`.
const STREAM_CONVERT: u32 = 0x8000_0000 | 0x0800_0000;
/// `AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY` and `AUDCLNT_BUFFERFLAGS_SILENT`.
const BUFFER_DISCONTINUITY: u32 = 0x1;
const BUFFER_SILENT: u32 = 0x2;
/// `WAVE_FORMAT_IEEE_FLOAT` and `WAVE_FORMAT_EXTENSIBLE` (`mmreg.h`).
const WAVE_IEEE_FLOAT: u16 = 0x0003;
const WAVE_EXTENSIBLE: u16 = 0xFFFE;
/// `VT_LPWSTR` and `VT_BSTR` (`wtypes.h`).
const VT_BSTR: u16 = 8;
const VT_LPWSTR: u16 = 31;
/// `MAKE_HRESULT(SEVERITY_ERROR, FACILITY_AUDCLNT, n)` (`audioclient.h`, `winerror.h`).
/// `AUDCLNT_E_DEVICE_INVALIDATED` is `AUDCLNT_ERR(0x4)`.
const AUDCLNT_E_DEVICE_INVALIDATED: i32 = 0x8889_0004_u32 as i32;
const AUDCLNT_E_UNSUPPORTED_FORMAT: i32 = 0x8889_0008_u32 as i32;
const AUDCLNT_E_DEVICE_IN_USE: i32 = 0x8889_000A_u32 as i32;
const AUDCLNT_E_SERVICE_NOT_RUNNING: i32 = 0x8889_0010_u32 as i32;
const AUDCLNT_E_BUFDURATION_PERIOD_NOT_EQUAL: i32 = 0x8889_0013_u32 as i32;
/// Size and period codes from `audioclient.h`: `AUDCLNT_ERR` of 0x6, 0x9, 0x15, 0x16, 0x19, 0x20.
const AUDCLNT_E_BUFFER_TOO_LARGE: i32 = 0x8889_0006_u32 as i32;
const AUDCLNT_E_INVALID_SIZE: i32 = 0x8889_0009_u32 as i32;
const AUDCLNT_E_INCORRECT_BUFFER_SIZE: i32 = 0x8889_0015_u32 as i32;
const AUDCLNT_E_BUFFER_SIZE_ERROR: i32 = 0x8889_0016_u32 as i32;
const AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED: i32 = 0x8889_0019_u32 as i32;
const AUDCLNT_E_INVALID_DEVICE_PERIOD: i32 = 0x8889_0020_u32 as i32;
/// `AUDCLNT_S_BUFFER_EMPTY` (`AUDCLNT_SUCCESS(1)`).
const AUDCLNT_S_BUFFER_EMPTY: i32 = 0x0889_0001;
const E_ACCESSDENIED: i32 = 0x8007_0005_u32 as i32;
/// `E_NOTFOUND`, which is `HRESULT_FROM_WIN32(ERROR_NOT_FOUND)` (`mmdeviceapi.h`).
const E_NOTFOUND: i32 = 0x8007_0490_u32 as i32;
const E_INVALIDARG: i32 = 0x8007_0057_u32 as i32;
const E_POINTER: i32 = 0x8000_4003_u32 as i32;
const REGDB_E_CLASSNOTREG: i32 = 0x8004_0154_u32 as i32;
/// `HRESULT_FROM_WIN32` of `ERROR_SERVICE_DISABLED`, `ERROR_SERVICE_NOT_ACTIVE`,
/// `RPC_S_SERVER_UNAVAILABLE` (`winerror.h`).
const SERVICE_DISABLED: i32 = 0x8007_0422_u32 as i32;
const SERVICE_NOT_ACTIVE: i32 = 0x8007_0426_u32 as i32;
const RPC_SERVER_UNAVAILABLE: i32 = 0x8007_06BA_u32 as i32;
/// `WAIT_OBJECT_0` and `WAIT_TIMEOUT` (`winbase.h`, `winerror.h`).
const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 258;
/// How long a missing buffer event waits before the device is checked.
const EVENT_WAIT_MS: u32 = 2_000;

// Vtable slots, including `IUnknown`, in the order `mmdeviceapi.h`, `propsys.h` and
// `audioclient.h` declare the methods.
const SLOT_QUERY_INTERFACE: usize = 0;
const SLOT_RELEASE: usize = 2;
const SLOT_GET_DATA_FLOW: usize = 3;
const SLOT_ENUM_ENDPOINTS: usize = 3;
const SLOT_GET_DEFAULT: usize = 4;
const SLOT_GET_DEVICE: usize = 5;
const SLOT_GET_COUNT: usize = 3;
const SLOT_ITEM: usize = 4;
const SLOT_ACTIVATE: usize = 3;
const SLOT_OPEN_PROPERTY_STORE: usize = 4;
const SLOT_GET_ID: usize = 5;
const SLOT_GET_STATE: usize = 6;
const SLOT_GET_VALUE: usize = 5;
const SLOT_INITIALIZE: usize = 3;
const SLOT_GET_BUFFER_SIZE: usize = 4;
const SLOT_GET_CURRENT_PADDING: usize = 6;
const SLOT_GET_MIX_FORMAT: usize = 8;
const SLOT_START: usize = 10;
const SLOT_STOP: usize = 11;
const SLOT_SET_EVENT_HANDLE: usize = 13;
const SLOT_GET_SERVICE: usize = 14;
const SLOT_RENDER_GET_BUFFER: usize = 3;
const SLOT_RENDER_RELEASE: usize = 4;
const SLOT_CAPTURE_GET_BUFFER: usize = 3;
const SLOT_CAPTURE_RELEASE: usize = 4;
const SLOT_GET_NEXT_PACKET: usize = 5;

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> i32;
    fn CoUninitialize();
    fn CoCreateInstance(clsid: *const Guid, outer: *mut c_void, context: u32, iid: *const Guid, out: *mut *mut c_void) -> i32;
    fn CoTaskMemFree(pointer: *mut c_void);
    fn PropVariantClear(value: *mut PropVariant) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateEventW(attributes: *mut c_void, manual_reset: i32, initial: i32, name: *const u16) -> *mut c_void;
    fn SetEvent(event: *mut c_void) -> i32;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn WaitForMultipleObjects(count: u32, handles: *const *mut c_void, wait_all: i32, milliseconds: u32) -> u32;
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const i8) -> *mut c_void;
    fn FreeLibrary(module: *mut c_void) -> i32;
    fn GetLastError() -> u32;
}

type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
type AvSet = unsafe extern "system" fn(*const u16, *mut u32) -> *mut c_void;
type AvRevert = unsafe extern "system" fn(*mut c_void) -> i32;

/// Method `slot` of a COM object. `F` is that method's function type.
unsafe fn com_method<F: Copy>(object: *mut c_void, slot: usize) -> F {
    // SAFETY: `object` points at a live COM interface, and `slot` is the method's
    // place in that interface's vtable. A function pointer is one machine word.
    unsafe {
        let table = *(object as *const *const usize);
        std::mem::transmute_copy::<usize, F>(&*table.add(slot))
    }
}

struct Release(*mut c_void);

impl Release {
    fn new(pointer: *mut c_void) -> Option<Self> {
        if pointer.is_null() { None } else { Some(Self(pointer)) }
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for Release {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer is one reference from a successful COM call. Slot 2 is
            // `IUnknown::Release` on every interface this file uses. It runs once.
            unsafe {
                let release: ReleaseFn = com_method(self.0, SLOT_RELEASE);
                release(self.0);
            }
            self.0 = null_mut();
        }
    }
}

struct TaskMem(*mut c_void);

impl Drop for TaskMem {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from `CoTaskMemAlloc` inside a COM method
            // (`GetId`, `GetMixFormat`). `CoTaskMemFree` is the matching free.
            unsafe { CoTaskMemFree(self.0) }
        }
    }
}

/// COM initialised by this call. `undo` is false when the thread was already
/// initialised: `RPC_E_CHANGED_MODE` is not a reference this call owns.
struct ComInit {
    undo: bool,
}

impl Drop for ComInit {
    fn drop(&mut self) {
        if self.undo {
            // SAFETY: `CoInitializeEx` returned success on this thread, so one
            // `CoUninitialize` balances it. A changed mode took no reference.
            unsafe { CoUninitialize() }
        }
    }
}

fn com_init() -> Result<ComInit, DeviceError> {
    // SAFETY: `CoInitializeEx` is thread-safe and the reserved pointer is null,
    // as `combaseapi.h` requires.
    let code = unsafe { CoInitializeEx(null_mut(), COINIT_APARTMENT_THREADED) };
    if code == RPC_E_CHANGED_MODE {
        Ok(ComInit { undo: false })
    } else if code >= 0 {
        Ok(ComInit { undo: true })
    } else {
        Err(error_of("CoInitializeEx", code))
    }
}

/// Why a WASAPI call failed. Codes are the header values, not names looked up at run time.
fn error_of(call: &'static str, code: i32) -> DeviceError {
    match code {
        AUDCLNT_E_DEVICE_IN_USE => DeviceError::Busy,
        E_ACCESSDENIED => DeviceError::NotAllowed,
        AUDCLNT_E_DEVICE_INVALIDATED => DeviceError::UnknownDevice,
        AUDCLNT_E_UNSUPPORTED_FORMAT => DeviceError::FormatRefused,
        E_NOTFOUND => DeviceError::NoDevice,
        AUDCLNT_E_SERVICE_NOT_RUNNING | REGDB_E_CLASSNOTREG | SERVICE_DISABLED | SERVICE_NOT_ACTIVE | RPC_SERVER_UNAVAILABLE => DeviceError::NoSystem,
        _ => DeviceError::Os { call, code },
    }
}

/// `GetDevice` failed. A missing service stays [`DeviceError::NoSystem`]. Any other
/// code means the text is not an endpoint id (`E_NOTFOUND` in `mmdeviceapi.h`).
fn unknown_device(code: i32) -> DeviceError {
    match error_of("GetDevice", code) {
        DeviceError::NoSystem => DeviceError::NoSystem,
        DeviceError::NotAllowed => DeviceError::NotAllowed,
        _ => DeviceError::UnknownDevice,
    }
}

fn failed(call: &'static str, code: i32) -> Result<(), DeviceError> {
    if code >= 0 { Ok(()) } else { Err(error_of(call, code)) }
}

/// What the callback runs at, chosen from the mix format and the request.
struct Choice {
    /// Rate of the samples in the callback.
    rate: f64,
    channels: u16,
    /// `dwChannelMask` from the mix format. Zero when the mix format has none.
    mask: u32,
    /// Rate passed to `IAudioClient::Initialize`.
    submit_rate: u32,
    /// The engine converts to the mix format.
    convert: bool,
}

struct Mix {
    rate: u32,
    channels: u16,
    mask: u32,
    /// Interleaved 32-bit float, the only format the callback speaks.
    float32: bool,
}

/// An integer Hz in the range [`open`](crate::open_output) already allows, or nothing.
fn whole_hertz(rate: f64) -> Option<u32> {
    if !rate.is_finite() || !(1_000.0..=1_000_000.0).contains(&rate) {
        return None;
    }
    let hz = rate as u32;
    if f64::from(hz) == rate { Some(hz) } else { None }
}

fn choose_format(mix: Mix, requested: Option<f64>) -> Result<Choice, DeviceError> {
    if mix.channels == 0 || mix.rate == 0 {
        return Err(DeviceError::FormatRefused);
    }
    let submit = match requested {
        Some(rate) => whole_hertz(rate).ok_or(DeviceError::FormatRefused)?,
        None => mix.rate,
    };
    let convert = !mix.float32 || submit != mix.rate;
    Ok(Choice { rate: f64::from(submit), channels: mix.channels, mask: mix.mask, submit_rate: submit, convert })
}

fn stream_flags(convert: bool) -> u32 {
    if convert { STREAM_EVENT | STREAM_CONVERT } else { STREAM_EVENT }
}

/// Buffer duration in 100-nanosecond units.
///
/// `IAudioClient::Initialize` documents the matching rounding for a frame count:
/// `(10000.0 * 1000 / sample_rate * frames) + 0.5`, truncated toward zero.
fn buffer_duration_hns(frames: u32, sample_rate: u32) -> Option<i64> {
    if sample_rate == 0 || frames == 0 {
        return None;
    }
    let hns = 10_000.0 * 1_000.0 / f64::from(sample_rate) * f64::from(frames) + 0.5;
    if hns < 1.0 || hns > i64::MAX as f64 { None } else { Some(hns as i64) }
}

/// `Initialize` rejected the buffer size or the period (`audioclient.h`).
/// A format, a busy device, or a missing service is a different error.
fn size_was_refused(code: i32) -> bool {
    matches!(
        code,
        AUDCLNT_E_BUFDURATION_PERIOD_NOT_EQUAL
            | AUDCLNT_E_BUFFER_TOO_LARGE
            | AUDCLNT_E_INVALID_SIZE
            | AUDCLNT_E_INCORRECT_BUFFER_SIZE
            | AUDCLNT_E_BUFFER_SIZE_ERROR
            | AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED
            | AUDCLNT_E_INVALID_DEVICE_PERIOD
            | E_INVALIDARG
    )
}

/// `eRender` is 0 and `eCapture` is 1 (`mmdeviceapi.h`). A different flow is another device.
fn direction_matches(actual: i32, wanted: i32) -> bool {
    actual == wanted
}

/// A capture packet that cannot be handed on whole.
///
/// `IAudioCaptureClient::GetBuffer` says the caller reads the whole packet or
/// none of it, and the pointer is the start of that packet (`audioclient.h`).
fn packet_dropped(frames: u32, max_frames: u32, channels: u16, aligned: bool) -> bool {
    // An empty packet is released before this is asked.
    !aligned || frames > max_frames || sample_len(frames, channels).is_none()
}

/// Frames still free in a render buffer: the buffer size minus `GetCurrentPadding`.
fn frames_free(buffer_frames: u32, padding: u32) -> Option<u32> {
    buffer_frames.checked_sub(padding)
}

/// An empty render queue after the first block has been submitted.
fn output_underrun(padding: u32, blocks_submitted: u32) -> bool {
    blocks_submitted > 0 && padding == 0
}

fn capture_discontinuity(flags: u32) -> bool {
    flags & BUFFER_DISCONTINUITY != 0
}

fn capture_silent(flags: u32) -> bool {
    flags & BUFFER_SILENT != 0
}

/// Interleaved `f32` samples in `frames`, or nothing when the product does not fit.
fn sample_len(frames: u32, channels: u16) -> Option<usize> {
    if channels == 0 {
        return None;
    }
    usize::from(channels).checked_mul(frames as usize)
}

fn float_format(rate: u32, channels: u16, mask: u32) -> Result<WaveFormatExtensible, DeviceError> {
    let Some(block) = channels.checked_mul(4) else {
        return Err(DeviceError::FormatRefused);
    };
    let Some(avg) = rate.checked_mul(u32::from(block)) else {
        return Err(DeviceError::FormatRefused);
    };
    Ok(WaveFormatExtensible {
        format: WaveFormatEx {
            tag: WAVE_EXTENSIBLE,
            channels,
            samples_per_sec: rate,
            avg_bytes_per_sec: avg,
            block_align: block,
            bits_per_sample: 32,
            // `sizeof(WAVEFORMATEXTENSIBLE) - sizeof(WAVEFORMATEX)`.
            extra: 22,
        },
        valid_bits: 32,
        channel_mask: mask,
        subformat: SUBTYPE_IEEE_FLOAT,
    })
}

fn read_mix(bytes: &[u8]) -> Result<Mix, DeviceError> {
    if bytes.len() < size_of::<WaveFormatEx>() {
        return Err(DeviceError::FormatRefused);
    }
    // SAFETY: `bytes` holds at least one `WAVEFORMATEX`. The struct is packed, so the
    // read is unaligned. The slice length was checked.
    let head = unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast::<WaveFormatEx>()) };
    let channels = head.channels;
    let rate = head.samples_per_sec;
    let mut mask = 0u32;
    let mut subformat = None;
    if head.tag == WAVE_EXTENSIBLE && head.extra >= 22 && bytes.len() >= size_of::<WaveFormatExtensible>() {
        // SAFETY: `cbSize` is at least 22 and the slice holds a whole `WAVEFORMATEXTENSIBLE`.
        let ext = unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast::<WaveFormatExtensible>()) };
        mask = ext.channel_mask;
        subformat = Some(ext.subformat);
    }
    let float_tag = head.tag == WAVE_IEEE_FLOAT || subformat == Some(SUBTYPE_IEEE_FLOAT);
    let block_ok = channels > 0 && head.block_align == channels.saturating_mul(4);
    Ok(Mix { rate, channels, mask, float32: float_tag && head.bits_per_sample == 32 && block_ok })
}

fn utf16_lossy(text: *const u16) -> String {
    if text.is_null() {
        return String::new();
    }
    let mut length = 0usize;
    // SAFETY: COM strings this file reads are NUL-terminated allocations. The scan
    // stops at 4096 so a missing NUL cannot walk off the end of a normal endpoint name.
    unsafe {
        while length < 4096 && *text.add(length) != 0 {
            length += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(text, length))
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

// ---- COM calls. Each slot is the method's place in the header. ----

fn create_enumerator() -> Result<Release, DeviceError> {
    let mut pointer = null_mut();
    // SAFETY: the class and interface ids are `CLSID_MMDeviceEnumerator` and
    // `IID_IMMDeviceEnumerator`. A failure leaves `pointer` null.
    let code = unsafe { CoCreateInstance(&CLSID_MM_DEVICE_ENUMERATOR, null_mut(), CLSCTX_ALL, &IID_IMM_DEVICE_ENUMERATOR, &mut pointer) };
    failed("CoCreateInstance", code)?;
    Release::new(pointer).ok_or(DeviceError::NoSystem)
}

fn enum_endpoints(enumerator: *mut c_void, flow: i32, state: u32) -> Result<Release, DeviceError> {
    let mut pointer = null_mut();
    // SAFETY: slot 3 is `EnumAudioEndpoints`. `state` is a `DEVICE_STATE_*` mask.
    let code = unsafe {
        let method: unsafe extern "system" fn(*mut c_void, i32, u32, *mut *mut c_void) -> i32 = com_method(enumerator, SLOT_ENUM_ENDPOINTS);
        method(enumerator, flow, state, &mut pointer)
    };
    failed("EnumAudioEndpoints", code)?;
    Release::new(pointer).ok_or(DeviceError::Os { call: "EnumAudioEndpoints", code: E_POINTER })
}

fn enum_active(enumerator: *mut c_void, flow: i32) -> Result<Release, DeviceError> {
    // Active endpoints only. An unplugged device is not in the list a caller sees.
    enum_endpoints(enumerator, flow, DEVICE_STATE_ACTIVE)
}

fn default_endpoint(enumerator: *mut c_void, flow: i32) -> Result<Release, DeviceError> {
    let mut pointer = null_mut();
    // SAFETY: slot 4 is `GetDefaultAudioEndpoint`. `eConsole` is the machine's default role.
    let code = unsafe {
        let method: unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> i32 = com_method(enumerator, SLOT_GET_DEFAULT);
        method(enumerator, flow, E_CONSOLE, &mut pointer)
    };
    if code == E_NOTFOUND {
        return Err(DeviceError::NoDevice);
    }
    failed("GetDefaultAudioEndpoint", code)?;
    Release::new(pointer).ok_or(DeviceError::NoDevice)
}

fn device_by_id(enumerator: *mut c_void, id: &str) -> Result<Release, DeviceError> {
    let wide_id = wide(id);
    let mut pointer = null_mut();
    // SAFETY: slot 5 is `GetDevice`. The id is a NUL-terminated UTF-16 copy of the
    // caller's text and lives until the call returns.
    let code = unsafe {
        let method: unsafe extern "system" fn(*mut c_void, *const u16, *mut *mut c_void) -> i32 = com_method(enumerator, SLOT_GET_DEVICE);
        method(enumerator, wide_id.as_ptr(), &mut pointer)
    };
    if code < 0 {
        return Err(unknown_device(code));
    }
    let device = Release::new(pointer).ok_or(DeviceError::UnknownDevice)?;
    // `GetDevice` succeeds for an endpoint in any state (`mmdeviceapi.h`).
    // `Activate` on one that is off then fails with `AUDCLNT_E_DEVICE_INVALIDATED`.
    match device_state(device.as_ptr()) {
        Ok(DEVICE_STATE_ACTIVE) => Ok(device),
        Ok(_) => Err(DeviceError::UnknownDevice),
        Err(state_code) => Err(unknown_device(state_code)),
    }
}

fn collection_count(collection: *mut c_void) -> Result<u32, DeviceError> {
    let mut count = 0u32;
    // SAFETY: slot 3 is `IMMDeviceCollection::GetCount`.
    let code = unsafe {
        let method: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32 = com_method(collection, SLOT_GET_COUNT);
        method(collection, &mut count)
    };
    failed("GetCount", code)?;
    Ok(count)
}

fn collection_item(collection: *mut c_void, index: u32) -> Result<Release, DeviceError> {
    let mut pointer = null_mut();
    // SAFETY: slot 4 is `IMMDeviceCollection::Item`.
    let code = unsafe {
        let method: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 = com_method(collection, SLOT_ITEM);
        method(collection, index, &mut pointer)
    };
    failed("Item", code)?;
    Release::new(pointer).ok_or(DeviceError::Os { call: "Item", code: E_POINTER })
}

fn activate_client(device: *mut c_void) -> Result<Release, DeviceError> {
    let mut pointer = null_mut();
    // SAFETY: slot 3 is `IMMDevice::Activate`. The activation parameters are null,
    // which asks for a normal `IAudioClient`.
    let code = unsafe {
        let method: unsafe extern "system" fn(*mut c_void, *const Guid, u32, *mut c_void, *mut *mut c_void) -> i32 = com_method(device, SLOT_ACTIVATE);
        method(device, &IID_I_AUDIO_CLIENT, CLSCTX_ALL, null_mut(), &mut pointer)
    };
    failed("Activate", code)?;
    Release::new(pointer).ok_or(DeviceError::Os { call: "Activate", code: E_POINTER })
}

fn device_id(device: *mut c_void) -> Result<String, DeviceError> {
    let mut text = null_mut();
    // SAFETY: slot 5 is `IMMDevice::GetId`. The string is freed with `CoTaskMemFree`.
    let code = unsafe {
        let method: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32 = com_method(device, SLOT_GET_ID);
        method(device, &mut text)
    };
    let _free = TaskMem(text.cast());
    failed("GetId", code)?;
    let id = utf16_lossy(text);
    if id.is_empty() { Err(DeviceError::Os { call: "GetId", code: E_POINTER }) } else { Ok(id) }
}

fn device_state(device: *mut c_void) -> Result<u32, i32> {
    let mut state = 0u32;
    // SAFETY: slot 6 is `IMMDevice::GetState`.
    let code = unsafe {
        let method: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32 = com_method(device, SLOT_GET_STATE);
        method(device, &mut state)
    };
    if code < 0 { Err(code) } else { Ok(state) }
}

fn query_interface(object: *mut c_void, iid: &Guid) -> Result<Release, i32> {
    let mut pointer = null_mut();
    // SAFETY: slot 0 is `IUnknown::QueryInterface`. A failure leaves `pointer` null.
    let code = unsafe {
        let method: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32 = com_method(object, SLOT_QUERY_INTERFACE);
        method(object, iid, &mut pointer)
    };
    if code < 0 {
        return Err(code);
    }
    Release::new(pointer).ok_or(E_POINTER)
}

/// `IMMEndpoint::GetDataFlow` (`mmdeviceapi.h`). `eRender` is 0 and `eCapture` is 1.
fn data_flow(device: *mut c_void) -> Result<i32, i32> {
    let endpoint = query_interface(device, &IID_IMM_ENDPOINT)?;
    let mut flow = 0i32;
    // SAFETY: slot 3 of `IMMEndpoint` is `GetDataFlow`. The pointer is the reference
    // `QueryInterface` just returned, and the local releases it.
    let code = unsafe {
        let method: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 = com_method(endpoint.as_ptr(), SLOT_GET_DATA_FLOW);
        method(endpoint.as_ptr(), &mut flow)
    };
    if code < 0 { Err(code) } else { Ok(flow) }
}

fn friendly_name(device: *mut c_void) -> Result<String, DeviceError> {
    let mut store = null_mut();
    // SAFETY: slot 4 is `OpenPropertyStore`. `STGM_READ` is 0 (`objbase.h`).
    let code = unsafe {
        let method: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 = com_method(device, SLOT_OPEN_PROPERTY_STORE);
        method(device, 0, &mut store)
    };
    let store = Release::new(store);
    failed("OpenPropertyStore", code)?;
    let store = store.ok_or(DeviceError::Os { call: "OpenPropertyStore", code: E_POINTER })?;
    let mut value = PropVariant { vt: 0, reserved1: 0, reserved2: 0, reserved3: 0, value: PropValue { size: [0, 0] } };
    // SAFETY: slot 5 is `IPropertyStore::GetValue`. The key is `PKEY_Device_FriendlyName`.
    let code = unsafe {
        let method: unsafe extern "system" fn(*mut c_void, *const PropertyKey, *mut PropVariant) -> i32 = com_method(store.as_ptr(), SLOT_GET_VALUE);
        method(store.as_ptr(), &PKEY_DEVICE_FRIENDLY_NAME, &mut value)
    };
    let name = if code >= 0 && (value.vt == VT_LPWSTR || value.vt == VT_BSTR) {
        // SAFETY: `vt` says the union holds a wide string. The pointer sits at the
        // start of the union, which is offset 8 of `PROPVARIANT`.
        Some(utf16_lossy(unsafe { value.value.text }))
    } else {
        None
    };
    // SAFETY: `GetValue` wrote a `PROPVARIANT` this call owns. `PropVariantClear`
    // frees the string and leaves the variant empty. It accepts an empty variant.
    unsafe { PropVariantClear(&mut value) };
    failed("GetValue", code)?;
    name.filter(|name| !name.is_empty()).ok_or(DeviceError::Os { call: "GetValue", code: E_POINTER })
}

fn mix_format_bytes(client: *mut c_void) -> Result<Vec<u8>, DeviceError> {
    let mut pointer = null_mut();
    // SAFETY: slot 8 is `GetMixFormat`. The format is a `CoTaskMemAlloc` block.
    let code = unsafe {
        let method: unsafe extern "system" fn(*mut c_void, *mut *mut u8) -> i32 = com_method(client, SLOT_GET_MIX_FORMAT);
        method(client, &mut pointer)
    };
    let _free = TaskMem(pointer.cast());
    failed("GetMixFormat", code)?;
    if pointer.is_null() {
        return Err(DeviceError::Os { call: "GetMixFormat", code: E_POINTER });
    }
    // SAFETY: a successful `GetMixFormat` returns a `WAVEFORMATEX` followed by `cbSize` bytes.
    let head = unsafe { std::ptr::read_unaligned(pointer.cast::<WaveFormatEx>()) };
    let length = size_of::<WaveFormatEx>().saturating_add(usize::from(head.extra));
    if head.extra > 256 || length < size_of::<WaveFormatEx>() {
        return Err(DeviceError::FormatRefused);
    }
    let mut bytes = vec![0u8; length];
    // SAFETY: `length` is `sizeof(WAVEFORMATEX) + cbSize`, the block `GetMixFormat` allocated,
    // and `cbSize` was rejected above 256.
    unsafe { std::ptr::copy_nonoverlapping(pointer, bytes.as_mut_ptr(), length) };
    Ok(bytes)
}

fn client_initialize(client: *mut c_void, flags: u32, duration: i64, format: *const WaveFormatEx) -> i32 {
    // SAFETY: slot 3 is `Initialize`. Shared mode sets the period to 0.
    // `IAudioClient::Initialize` says "In shared mode, always set this parameter to 0."
    // A failed call poisons this client, so the caller drops it and activates another.
    // The session GUID is null, which joins the process's default session.
    unsafe {
        let method: unsafe extern "system" fn(*mut c_void, i32, u32, i64, i64, *const WaveFormatEx, *const Guid) -> i32 = com_method(client, SLOT_INITIALIZE);
        method(client, SHARE_MODE_SHARED, flags, duration, 0, format, null())
    }
}

fn client_buffer_size(client: *mut c_void) -> Result<u32, DeviceError> {
    let mut frames = 0u32;
    // SAFETY: slot 4 is `GetBufferSize`, valid after `Initialize`.
    let code = unsafe {
        let method: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32 = com_method(client, SLOT_GET_BUFFER_SIZE);
        method(client, &mut frames)
    };
    failed("GetBufferSize", code)?;
    if frames == 0 {
        Err(DeviceError::Os { call: "GetBufferSize", code: E_INVALIDARG })
    } else {
        Ok(frames)
    }
}

fn client_padding(client: *mut c_void) -> Result<u32, i32> {
    let mut padding = 0u32;
    // SAFETY: slot 6 is `GetCurrentPadding`.
    let code = unsafe {
        let method: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32 = com_method(client, SLOT_GET_CURRENT_PADDING);
        method(client, &mut padding)
    };
    if code < 0 { Err(code) } else { Ok(padding) }
}

fn client_start(client: *mut c_void) -> i32 {
    // SAFETY: slot 10 is `Start`.
    unsafe {
        let method: unsafe extern "system" fn(*mut c_void) -> i32 = com_method(client, SLOT_START);
        method(client)
    }
}

fn client_stop(client: *mut c_void) -> i32 {
    // SAFETY: slot 11 is `Stop`. A stream that never started returns a failure, which the caller ignores.
    unsafe {
        let method: unsafe extern "system" fn(*mut c_void) -> i32 = com_method(client, SLOT_STOP);
        method(client)
    }
}

fn client_set_event(client: *mut c_void, event: *mut c_void) -> Result<(), DeviceError> {
    // SAFETY: slot 13 is `SetEventHandle`. The event is auto-reset, which event-driven
    // mode requires, and it stays open until the stream is dropped.
    let code = unsafe {
        let method: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 = com_method(client, SLOT_SET_EVENT_HANDLE);
        method(client, event)
    };
    failed("SetEventHandle", code)
}

fn client_service(client: *mut c_void, iid: &Guid) -> Result<Release, DeviceError> {
    let mut pointer = null_mut();
    // SAFETY: slot 14 is `GetService`. The id is the render or capture client.
    let code = unsafe {
        let method: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32 = com_method(client, SLOT_GET_SERVICE);
        method(client, iid, &mut pointer)
    };
    failed("GetService", code)?;
    Release::new(pointer).ok_or(DeviceError::Os { call: "GetService", code: E_POINTER })
}

fn render_get_buffer(render: *mut c_void, frames: u32, data: *mut *mut u8) -> i32 {
    // SAFETY: slot 3 is `IAudioRenderClient::GetBuffer`.
    unsafe {
        let method: unsafe extern "system" fn(*mut c_void, u32, *mut *mut u8) -> i32 = com_method(render, SLOT_RENDER_GET_BUFFER);
        method(render, frames, data)
    }
}

fn render_release(render: *mut c_void, frames: u32) -> i32 {
    // SAFETY: slot 4 is `IAudioRenderClient::ReleaseBuffer`. `frames` is the count
    // just passed to `GetBuffer`, and the flags are 0.
    unsafe {
        let method: unsafe extern "system" fn(*mut c_void, u32, u32) -> i32 = com_method(render, SLOT_RENDER_RELEASE);
        method(render, frames, 0)
    }
}

fn capture_get_buffer(capture: *mut c_void, data: *mut *mut u8, frames: *mut u32, flags: *mut u32) -> i32 {
    // SAFETY: slot 3 is `IAudioCaptureClient::GetBuffer`. The position outputs are null:
    // the header allows that when the caller does not want them.
    unsafe {
        let method: unsafe extern "system" fn(*mut c_void, *mut *mut u8, *mut u32, *mut u32, *mut u64, *mut u64) -> i32 = com_method(capture, SLOT_CAPTURE_GET_BUFFER);
        method(capture, data, frames, flags, null_mut(), null_mut())
    }
}

fn capture_release(capture: *mut c_void, frames: u32) -> i32 {
    // SAFETY: slot 4 is `IAudioCaptureClient::ReleaseBuffer`.
    unsafe {
        let method: unsafe extern "system" fn(*mut c_void, u32) -> i32 = com_method(capture, SLOT_CAPTURE_RELEASE);
        method(capture, frames)
    }
}

fn capture_packet(capture: *mut c_void, frames: *mut u32) -> i32 {
    // SAFETY: slot 5 is `GetNextPacketSize`.
    unsafe {
        let method: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32 = com_method(capture, SLOT_GET_NEXT_PACKET);
        method(capture, frames)
    }
}

/// `AUDCLNT_E_DEVICE_INVALIDATED` is [`DeviceError::UnknownDevice`] and
/// `E_NOTFOUND` is [`DeviceError::NoDevice`]. The list skips only those.
fn endpoint_left(error: &DeviceError) -> bool {
    matches!(error, DeviceError::UnknownDevice | DeviceError::NoDevice)
}

fn endpoints(flow: i32) -> Result<Vec<DeviceInfo>, DeviceError> {
    let _com = com_init()?;
    let enumerator = create_enumerator()?;
    let default_id = match default_endpoint(enumerator.as_ptr(), flow) {
        Ok(device) => Some(device_id(device.as_ptr())?),
        Err(DeviceError::NoDevice) => None,
        Err(error) => return Err(error),
    };
    let collection = enum_active(enumerator.as_ptr(), flow)?;
    let count = collection_count(collection.as_ptr())?;
    let mut devices = Vec::with_capacity(count as usize);
    for index in 0..count {
        // Skip a device that disappeared. Any other error is returned.
        let device = match collection_item(collection.as_ptr(), index) {
            Ok(device) => device,
            Err(error) if endpoint_left(&error) => continue,
            Err(error) => return Err(error),
        };
        let id = match device_id(device.as_ptr()) {
            Ok(id) => id,
            Err(error) if endpoint_left(&error) => continue,
            Err(error) => return Err(error),
        };
        let name = friendly_name(device.as_ptr()).unwrap_or_else(|_| id.clone());
        let client = match activate_client(device.as_ptr()) {
            Ok(client) => client,
            Err(error) if endpoint_left(&error) => continue,
            Err(error) => return Err(error),
        };
        let bytes = match mix_format_bytes(client.as_ptr()) {
            Ok(bytes) => bytes,
            Err(error) if endpoint_left(&error) => continue,
            Err(error) => return Err(error),
        };
        let mix = read_mix(&bytes)?;
        if mix.channels == 0 || mix.rate == 0 {
            continue;
        }
        devices.push(DeviceInfo { is_default: default_id.as_deref() == Some(id.as_str()), id, name, channels: mix.channels, sample_rate: f64::from(mix.rate) });
    }
    Ok(devices)
}

pub(crate) fn outputs() -> Result<Vec<DeviceInfo>, DeviceError> {
    endpoints(E_RENDER)
}

pub(crate) fn inputs() -> Result<Vec<DeviceInfo>, DeviceError> {
    endpoints(E_CAPTURE)
}

enum Side {
    Output(OutputSide),
    Input(InputSide),
}

enum Boot {
    Ready(StreamFormat),
    Failed(DeviceError),
    Started(Result<(), DeviceError>),
}

struct Handle(*mut c_void);

// SAFETY: `SetEvent` is safe from the thread that drops the stream while the audio
// thread waits on the same handle. `CloseHandle` runs only after that thread has joined.
unsafe impl Send for Handle {}

pub(crate) struct Stream {
    stop: Handle,
    event: Handle,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        if !self.stop.0.is_null() {
            // SAFETY: `stop` is the manual-reset event created for this stream.
            unsafe { SetEvent(self.stop.0) };
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        // SAFETY: both handles were created for this stream and the audio thread
        // has left `WaitForMultipleObjects`. Closing them here is the last use.
        unsafe {
            if !self.stop.0.is_null() {
                CloseHandle(self.stop.0);
            }
            if !self.event.0.is_null() {
                CloseHandle(self.event.0);
            }
        }
    }
}

/// Joins the audio thread and closes its events unless [`Stream`] took them.
/// The side sender is dropped before the join, so a panic in `build` cannot
/// leave the thread blocked in `recv`.
struct OpenGuard {
    thread: Option<JoinHandle<()>>,
    stop: *mut c_void,
    event: *mut c_void,
    side_tx: Option<Sender<Side>>,
}

impl Drop for OpenGuard {
    fn drop(&mut self) {
        self.side_tx.take();
        if let Some(thread) = self.thread.take() {
            if !self.stop.is_null() {
                // SAFETY: the stop event is still open. Signalling it unblocks the
                // audio thread if it is waiting, including during a failed open.
                unsafe { SetEvent(self.stop) };
            }
            let _ = thread.join();
        }
        // SAFETY: a null handle was never created. A non-null one is closed once,
        // after the thread that waited on it has joined.
        unsafe {
            if !self.stop.is_null() {
                CloseHandle(self.stop);
            }
            if !self.event.is_null() {
                CloseHandle(self.event);
            }
        }
    }
}

fn create_event(manual: bool) -> Result<*mut c_void, DeviceError> {
    // SAFETY: the security attributes and the name are null, so the event is unnamed
    // and inherits no ACL. A null return is a failure; `GetLastError` is the code.
    let handle = unsafe { CreateEventW(null_mut(), i32::from(manual), 0, null()) };
    if handle.is_null() {
        // SAFETY: `CreateEventW` just failed on this thread. `GetLastError` is that failure.
        let code = unsafe { GetLastError() } as i32;
        Err(DeviceError::Os { call: "CreateEventW", code })
    } else {
        Ok(handle)
    }
}

struct Engine {
    com: Option<ComInit>,
    library: *mut c_void,
    task: *mut c_void,
    revert: Option<AvRevert>,
    device: Option<Release>,
    client: Option<Release>,
    service: Option<Release>,
    started: bool,
    buffer_frames: u32,
    channels: u16,
    capture: bool,
}

impl Drop for Engine {
    fn drop(&mut self) {
        if self.started {
            if let Some(client) = self.client.as_ref() {
                client_stop(client.as_ptr());
            }
        }
        self.service.take();
        self.client.take();
        self.device.take();
        if let (Some(revert), task) = (self.revert, self.task) {
            if !task.is_null() {
                // SAFETY: `task` is the handle `AvSetMmThreadCharacteristicsW` returned
                // on this thread. Reverting it on the same thread is the documented pair.
                unsafe { revert(task) };
            }
        }
        if !self.library.is_null() {
            // SAFETY: `library` is the `LoadLibraryW` of `avrt.dll` on this thread,
            // after the task handle has been reverted.
            unsafe { FreeLibrary(self.library) };
        }
        self.com.take();
    }
}

impl Engine {
    fn blank() -> Self {
        Self {
            com: None,
            library: null_mut(),
            task: null_mut(),
            revert: None,
            device: None,
            client: None,
            service: None,
            started: false,
            buffer_frames: 0,
            channels: 0,
            capture: false,
        }
    }
}

fn boost_thread(engine: &mut Engine) {
    let name = [b'a' as u16, b'v' as u16, b'r' as u16, b't' as u16, b'.' as u16, b'd' as u16, b'l' as u16, b'l' as u16, 0];
    // SAFETY: the name is a NUL-terminated wide string. A null module means `avrt` is
    // absent, which is not an error: the stream still runs.
    let library = unsafe { LoadLibraryW(name.as_ptr()) };
    if library.is_null() {
        return;
    }
    engine.library = library;
    // SAFETY: `GetProcAddress` looks up the two exports by their documented C names
    // in `avrt.h`. A missing export leaves the pointer null and the stream continues.
    let (set, revert) =
        unsafe { (GetProcAddress(library, c"AvSetMmThreadCharacteristicsW".as_ptr()), GetProcAddress(library, c"AvRevertMmThreadCharacteristics".as_ptr())) };
    if set.is_null() || revert.is_null() {
        return;
    }
    // SAFETY: the addresses are `AvSetMmThreadCharacteristicsW` and
    // `AvRevertMmThreadCharacteristics`. Each function pointer is one machine word,
    // matching `avrt.h`.
    let (set, revert): (AvSet, AvRevert) = unsafe { (std::mem::transmute_copy(&set), std::mem::transmute_copy(&revert)) };
    let task_name = [b'P' as u16, b'r' as u16, b'o' as u16, b' ' as u16, b'A' as u16, b'u' as u16, b'd' as u16, b'i' as u16, b'o' as u16, 0];
    let mut index = 0u32;
    // SAFETY: the task name is the documented `"Pro Audio"` profile. A null return
    // means the profile was not applied; the stream still runs.
    let task = unsafe { set(task_name.as_ptr(), &mut index) };
    if !task.is_null() {
        engine.task = task;
        engine.revert = Some(revert);
    }
}

fn owned_format(mix_bytes: &[u8], choice: &Choice) -> Result<Vec<u8>, DeviceError> {
    if !choice.convert {
        return Ok(mix_bytes.to_vec());
    }
    let format = float_format(choice.submit_rate, choice.channels, choice.mask)?;
    let mut bytes = vec![0u8; size_of::<WaveFormatExtensible>()];
    // SAFETY: `bytes` is exactly one `WAVEFORMATEXTENSIBLE`. The write fills it.
    unsafe { std::ptr::write_unaligned(bytes.as_mut_ptr().cast(), format) };
    Ok(bytes)
}

fn open_client(device: *mut c_void, format: &[u8], flags: u32, duration: i64) -> Result<Release, DeviceError> {
    let client = activate_client(device)?;
    // SAFETY: `format` starts with a `WAVEFORMATEX`. When it is extensible, `cbSize`
    // tells `Initialize` how many bytes follow. The slice lives for this call.
    let code = client_initialize(client.as_ptr(), flags, duration, format.as_ptr().cast());
    failed("Initialize", code)?;
    Ok(client)
}

/// Ask for the wished duration with a period of 0, then for the engine default.
/// `IAudioClient::Initialize` says "In shared mode, always set this parameter to 0."
/// Only a size or period refusal is tried again. Each try is a new `IAudioClient`,
/// because a failed `Initialize` poisons the client (`audioclient.h`).
fn open_sized(device: *mut c_void, format: &[u8], flags: u32, duration: i64) -> Result<Release, DeviceError> {
    if duration == 0 {
        return open_client(device, format, flags, 0);
    }
    match open_client(device, format, flags, duration) {
        Ok(client) => Ok(client),
        Err(DeviceError::Os { code, .. }) if size_was_refused(code) => open_client(device, format, flags, 0),
        Err(error) => Err(error),
    }
}

struct Prepared {
    engine: Engine,
    format: StreamFormat,
}

fn prepare(request: &StreamRequest, event: *mut c_void, capture: bool) -> Result<Prepared, DeviceError> {
    let mut engine = Engine::blank();
    engine.capture = capture;
    engine.com = Some(com_init()?);
    boost_thread(&mut engine);
    let enumerator = create_enumerator()?;
    let flow = if capture { E_CAPTURE } else { E_RENDER };
    let device = match request.device.as_deref() {
        Some(id) => {
            let device = device_by_id(enumerator.as_ptr(), id)?;
            // Direction before `Activate`. The other direction is not opened.
            match data_flow(device.as_ptr()) {
                Ok(actual) if direction_matches(actual, flow) => device,
                Ok(_) => return Err(DeviceError::UnknownDevice),
                Err(code) => return Err(unknown_device(code)),
            }
        }
        None => default_endpoint(enumerator.as_ptr(), flow)?,
    };
    drop(enumerator);
    let probe = activate_client(device.as_ptr())?;
    let mix_bytes = mix_format_bytes(probe.as_ptr())?;
    drop(probe);
    let mix = read_mix(&mix_bytes)?;
    let choice = choose_format(mix, request.sample_rate)?;
    let flags = stream_flags(choice.convert);
    // The block is a wish. Shared mode is given that duration and a period of 0.
    let duration = match request.block_frames {
        Some(frames) => buffer_duration_hns(frames, choice.submit_rate).unwrap_or(0),
        None => 0,
    };
    let format_bytes = owned_format(&mix_bytes, &choice)?;
    let client = open_sized(device.as_ptr(), &format_bytes, flags, duration)?;
    client_set_event(client.as_ptr(), event)?;
    let buffer_frames = client_buffer_size(client.as_ptr())?;
    if sample_len(buffer_frames, choice.channels).is_none() {
        return Err(DeviceError::FormatRefused);
    }
    let service = client_service(client.as_ptr(), if capture { &IID_I_AUDIO_CAPTURE_CLIENT } else { &IID_I_AUDIO_RENDER_CLIENT })?;
    engine.device = Some(device);
    engine.client = Some(client);
    engine.service = Some(service);
    engine.buffer_frames = buffer_frames;
    engine.channels = choice.channels;
    let format = StreamFormat { sample_rate: choice.rate, channels: choice.channels, max_frames: buffer_frames };
    Ok(Prepared { engine, format })
}

fn silence_render(render: *mut c_void, frames: u32, channels: u16) -> Result<(), DeviceError> {
    let Some(samples) = sample_len(frames, channels) else {
        return Err(DeviceError::FormatRefused);
    };
    let mut data = null_mut();
    let code = render_get_buffer(render, frames, &mut data);
    if code < 0 {
        return Err(error_of("GetBuffer", code));
    }
    let aligned = !data.is_null() && (data as usize) % align_of::<f32>() == 0;
    if aligned {
        // SAFETY: `GetBuffer` returns `frames` of the float format passed to `Initialize`,
        // so the block is `samples` f32 values. The pointer is aligned for `f32`.
        unsafe { std::slice::from_raw_parts_mut(data.cast::<f32>(), samples).fill(0.0) };
    }
    let released = render_release(render, frames);
    if !aligned {
        return Err(DeviceError::Os { call: "GetBuffer", code: E_POINTER });
    }
    failed("ReleaseBuffer", released)
}

fn render_block(render: *mut c_void, frames: u32, channels: u16, side: &mut OutputSide) -> Result<(), i32> {
    let Some(samples) = sample_len(frames, channels) else {
        return Err(E_INVALIDARG);
    };
    let mut data = null_mut();
    let code = render_get_buffer(render, frames, &mut data);
    if code < 0 {
        return Err(code);
    }
    let aligned = !data.is_null() && (data as usize) % align_of::<f32>() == 0;
    if aligned {
        // SAFETY: same contract as the silence fill: `frames` of interleaved f32.
        let slice = unsafe { std::slice::from_raw_parts_mut(data.cast::<f32>(), samples) };
        side.render(slice);
    }
    let released = render_release(render, frames);
    if !aligned {
        return Err(E_POINTER);
    }
    if released < 0 { Err(released) } else { Ok(()) }
}

fn capture_block(capture: *mut c_void, channels: u16, max_frames: u32, silence: &mut [f32], side: &mut InputSide, status: &Status) -> Result<bool, i32> {
    let mut packet = 0u32;
    let code = capture_packet(capture, &mut packet);
    if code < 0 {
        return Err(code);
    }
    if packet == 0 {
        return Ok(false);
    }
    let mut data = null_mut();
    let mut frames = 0u32;
    let mut flags = 0u32;
    let code = capture_get_buffer(capture, &mut data, &mut frames, &mut flags);
    if code < 0 {
        return Err(code);
    }
    if code == AUDCLNT_S_BUFFER_EMPTY || frames == 0 {
        let released = capture_release(capture, frames);
        return if released < 0 { Err(released) } else { Ok(false) };
    }
    if capture_discontinuity(flags) {
        // `IAudioCaptureClient::GetBuffer`: the flag is a glitch in this packet
        // (Windows 7 and later), including the first packet after `Start`.
        status.glitch();
    }
    // A silent packet may have a null pointer. Those zeros come from `silence`.
    // A packet that does not fit, or whose samples are not aligned, is a glitch
    // and is still released so the same packet is not returned again.
    let silent = capture_silent(flags) || data.is_null();
    let aligned = silent || (data as usize) % align_of::<f32>() == 0;
    if packet_dropped(frames, max_frames, channels, aligned) {
        status.glitch();
    } else if let Some(samples) = sample_len(frames, channels) {
        if silent {
            if let Some(buffer) = silence.get_mut(..samples) {
                buffer.fill(0.0);
                side.deliver(buffer);
            } else {
                status.glitch();
            }
        } else {
            // SAFETY: `GetBuffer` returned `frames` of the float format, which is
            // `samples` f32 values, and the pointer is aligned. `frames` fits in
            // the engine buffer, which is what `silence` was sized to.
            let slice = unsafe { std::slice::from_raw_parts(data.cast::<f32>(), samples) };
            side.deliver(slice);
        }
    }
    let released = capture_release(capture, frames);
    if released < 0 { Err(released) } else { Ok(true) }
}

fn stop_on(status: &Status, code: i32) {
    // Any failure stops the stream, including a device that went away,
    // lost resources, or a service that is not running.
    if code < 0 {
        status.stop();
    }
}

fn pump(engine: &Engine, mut side: Side, status: &Status, handles: (*mut c_void, *mut c_void), submitted: u32, silence: &mut [f32]) {
    let mut blocks = submitted;
    let handles = [handles.0, handles.1];
    loop {
        if !status.is_running() {
            break;
        }
        // SAFETY: both handles belong to this stream and stay open until `pump` returns
        // and the owner joins this thread. The wait is two seconds, then the device is checked.
        let woke = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, EVENT_WAIT_MS) };
        if woke == WAIT_OBJECT_0 {
            break;
        }
        if woke == WAIT_TIMEOUT {
            let active = engine.device.as_ref().and_then(|device| device_state(device.as_ptr()).ok()).is_some_and(|state| state == DEVICE_STATE_ACTIVE);
            if !active {
                status.stop();
                break;
            }
            // "Recovering from an Invalid-Device Error": `GetCurrentPadding` on a
            // closed stream returns `AUDCLNT_E_DEVICE_INVALIDATED`. Stop. Do not reopen.
            let client = engine.client.as_ref().map(Release::as_ptr).unwrap_or(null_mut());
            if client_padding(client).is_err() {
                status.stop();
                break;
            }
            continue;
        }
        if woke != WAIT_OBJECT_0 + 1 {
            status.stop();
            break;
        }
        let client = engine.client.as_ref().map(Release::as_ptr).unwrap_or(null_mut());
        let service = engine.service.as_ref().map(Release::as_ptr).unwrap_or(null_mut());
        let padding = match client_padding(client) {
            Ok(padding) => padding,
            Err(code) => {
                stop_on(status, code);
                break;
            }
        };
        if engine.capture {
            if padding == 0 {
                continue;
            }
            let Side::Input(input) = &mut side else {
                status.stop();
                break;
            };
            loop {
                match capture_block(service, engine.channels, engine.buffer_frames, silence, input, status) {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(code) => {
                        stop_on(status, code);
                        return;
                    }
                }
                if !status.is_running() {
                    return;
                }
            }
        } else if let Side::Output(output) = &mut side {
            if output_underrun(padding, blocks) {
                status.glitch();
            }
            let Some(free) = frames_free(engine.buffer_frames, padding) else {
                status.stop();
                break;
            };
            if free > 0 {
                if let Err(code) = render_block(service, free, engine.channels, output) {
                    stop_on(status, code);
                    break;
                }
                blocks = blocks.saturating_add(1);
            }
        } else {
            status.stop();
            break;
        }
    }
}

fn run_thread(request: StreamRequest, status: Arc<Status>, handles: (Handle, Handle), boot_tx: Sender<Boot>, side_rx: Receiver<Side>, capture: bool) {
    let stop = handles.0.0;
    let event = handles.1.0;
    let prepared = match prepare(&request, event, capture) {
        Ok(prepared) => prepared,
        Err(error) => {
            let _ = boot_tx.send(Boot::Failed(error));
            return;
        }
    };
    let Prepared { mut engine, format } = prepared;
    if boot_tx.send(Boot::Ready(format)).is_err() {
        return;
    }
    let side = match side_rx.recv() {
        Ok(side) => side,
        Err(_) => return,
    };
    // Capture may be handed a silent packet with a null pointer. The zeros are
    // allocated before `Start`. Output writes into the engine buffer.
    let mut silence = if capture {
        match sample_len(engine.buffer_frames, engine.channels) {
            Some(samples) => vec![0.0f32; samples],
            None => {
                let _ = boot_tx.send(Boot::Started(Err(DeviceError::FormatRefused)));
                return;
            }
        }
    } else {
        Vec::new()
    };
    // The silence written before `Start` is the first submitted block.
    let mut submitted = 0u32;
    if !capture {
        let service = engine.service.as_ref().map(Release::as_ptr).unwrap_or(null_mut());
        let client = engine.client.as_ref().map(Release::as_ptr).unwrap_or(null_mut());
        match client_padding(client) {
            Ok(padding) => {
                if let Some(free) = frames_free(engine.buffer_frames, padding).filter(|free| *free > 0) {
                    if let Err(error) = silence_render(service, free, engine.channels) {
                        let _ = boot_tx.send(Boot::Started(Err(error)));
                        return;
                    }
                    submitted = 1;
                }
            }
            Err(code) => {
                let _ = boot_tx.send(Boot::Started(Err(error_of("GetCurrentPadding", code))));
                return;
            }
        }
    }
    let client = engine.client.as_ref().map(Release::as_ptr).unwrap_or(null_mut());
    let code = client_start(client);
    if code < 0 {
        let _ = boot_tx.send(Boot::Started(Err(error_of("Start", code))));
        return;
    }
    engine.started = true;
    if boot_tx.send(Boot::Started(Ok(()))).is_err() {
        return;
    }
    drop(boot_tx);
    drop(side_rx);
    pump(&engine, side, &status, (stop, event), submitted, &mut silence);
}

fn open_stream(request: &StreamRequest, status: Arc<Status>, build: impl FnOnce(StreamFormat) -> Side, capture: bool) -> Result<(Stream, StreamFormat), DeviceError> {
    let stop = create_event(true)?;
    let event = match create_event(false) {
        Ok(event) => event,
        Err(error) => {
            // SAFETY: `stop` was created just above and nothing waits on it yet.
            unsafe { CloseHandle(stop) };
            return Err(error);
        }
    };
    let (boot_tx, boot_rx) = mpsc::channel();
    let (side_tx, side_rx) = mpsc::channel();
    let owned = request.clone();
    let shared = Arc::clone(&status);
    // `Handle` is `Send`. The raw pointers are not, and the thread must not close them.
    let handles = (Handle(stop), Handle(event));
    let spawned = std::thread::Builder::new().name("wasapi".into()).spawn(move || run_thread(owned, shared, handles, boot_tx, side_rx, capture));
    let thread = match spawned {
        Ok(thread) => thread,
        Err(error) => {
            // SAFETY: both events were created and the thread never started.
            unsafe {
                CloseHandle(stop);
                CloseHandle(event);
            }
            // `spawn` returns `std::io::Error`. Its raw code is the Win32 error.
            return Err(DeviceError::Os { call: "thread", code: error.raw_os_error().unwrap_or(0) });
        }
    };
    let mut guard = OpenGuard { thread: Some(thread), stop, event, side_tx: Some(side_tx) };
    let format = match boot_rx.recv() {
        Ok(Boot::Ready(format)) => format,
        Ok(Boot::Failed(error)) => return Err(error),
        // A channel disconnect has no Win32 code.
        Ok(Boot::Started(_)) | Err(_) => return Err(DeviceError::Os { call: "audio thread", code: 0 }),
    };
    let side = build(format);
    let sent = guard.side_tx.take().is_some_and(|tx| tx.send(side).is_ok());
    if !sent {
        return Err(DeviceError::Os { call: "audio thread", code: 0 });
    }
    let started = match boot_rx.recv() {
        Ok(Boot::Started(result)) => result,
        Ok(Boot::Failed(error)) => Err(error),
        Ok(Boot::Ready(_)) | Err(_) => Err(DeviceError::Os { call: "audio thread", code: 0 }),
    };
    started?;
    let thread = guard.thread.take();
    guard.stop = null_mut();
    guard.event = null_mut();
    Ok((Stream { stop: Handle(stop), event: Handle(event), thread }, format))
}

pub(crate) fn open_output(request: &StreamRequest, status: Arc<Status>, build: BuildOutput<'_>) -> Result<(Stream, StreamFormat), DeviceError> {
    open_stream(request, status, |format| Side::Output(build(format)), false)
}

pub(crate) fn open_input(request: &StreamRequest, status: Arc<Status>, build: BuildInput<'_>) -> Result<(Stream, StreamFormat), DeviceError> {
    open_stream(request, status, |format| Side::Input(build(format)), true)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use super::*;

    fn mix(rate: u32, channels: u16, mask: u32, float32: bool) -> Mix {
        Mix { rate, channels, mask, float32 }
    }

    #[test]
    fn device_in_use_is_busy_and_a_missing_service_is_no_system() {
        // `AUDCLNT_E_DEVICE_IN_USE` is `AUDCLNT_ERR(0xa)` = 0x8889000A.
        assert_eq!(error_of("Initialize", 0x8889_000A_u32 as i32), DeviceError::Busy);
        // `E_ACCESSDENIED` is 0x80070005 (`winerror.h`).
        assert_eq!(error_of("Activate", 0x8007_0005_u32 as i32), DeviceError::NotAllowed);
        // `AUDCLNT_E_UNSUPPORTED_FORMAT` is `AUDCLNT_ERR(0x8)` = 0x88890008.
        assert_eq!(error_of("Initialize", 0x8889_0008_u32 as i32), DeviceError::FormatRefused);
        // `AUDCLNT_E_DEVICE_INVALIDATED` is `AUDCLNT_ERR(0x4)` = 0x88890004, as on macOS.
        assert_eq!(error_of("GetCurrentPadding", 0x8889_0004_u32 as i32), DeviceError::UnknownDevice);
        assert!(endpoint_left(&DeviceError::UnknownDevice));
        assert!(endpoint_left(&DeviceError::NoDevice));
        assert!(!endpoint_left(&DeviceError::FormatRefused));
        assert!(!endpoint_left(&DeviceError::Os { call: "Activate", code: 1 }));
        // `E_NOTFOUND` is 0x80070490, a missing endpoint.
        assert_eq!(error_of("GetDefaultAudioEndpoint", 0x8007_0490_u32 as i32), DeviceError::NoDevice);
        // `AUDCLNT_E_SERVICE_NOT_RUNNING` is `AUDCLNT_ERR(0x10)` = 0x88890010.
        assert_eq!(error_of("Initialize", 0x8889_0010_u32 as i32), DeviceError::NoSystem);
        // `REGDB_E_CLASSNOTREG` is 0x80040154.
        assert_eq!(error_of("CoCreateInstance", 0x8004_0154_u32 as i32), DeviceError::NoSystem);
        // `HRESULT_FROM_WIN32(ERROR_SERVICE_DISABLED)` is 0x80070422.
        assert_eq!(error_of("CoCreateInstance", 0x8007_0422_u32 as i32), DeviceError::NoSystem);
        assert_eq!(error_of("Start", 0x0000_0001), DeviceError::Os { call: "Start", code: 1 });
    }

    #[test]
    fn an_id_that_is_not_there_is_unknown_and_a_dead_stream_stops() {
        // `GetDevice` documents `E_NOTFOUND` for an id that is not a device.
        assert_eq!(unknown_device(0x8007_0490_u32 as i32), DeviceError::UnknownDevice);
        // `E_INVALIDARG` is 0x80070057, the other code a text that is not an id can return.
        assert_eq!(unknown_device(0x8007_0057_u32 as i32), DeviceError::UnknownDevice);
        assert_eq!(unknown_device(0x8889_0010_u32 as i32), DeviceError::NoSystem);
        // Any negative code stops the stream. A success code does not.
        let stopped = Status::new();
        stop_on(&stopped, 0x8889_0004_u32 as i32);
        assert!(!stopped.is_running());
        let running = Status::new();
        stop_on(&running, 0);
        assert!(running.is_running());
    }

    #[test]
    fn the_callback_format_keeps_the_mix_channels_and_converts_when_it_must() {
        let same = choose_format(mix(48_000, 2, 0x3, true), None).unwrap();
        assert_eq!((same.rate, same.channels, same.mask, same.convert, same.submit_rate), (48_000.0, 2, 0x3, false, 48_000));
        assert_eq!(stream_flags(same.convert), 0x0004_0000);

        let other = choose_format(mix(48_000, 2, 0x3, true), Some(44_100.0)).unwrap();
        assert_eq!((other.rate, other.channels, other.mask, other.convert, other.submit_rate), (44_100.0, 2, 0x3, true, 44_100));
        assert_eq!(stream_flags(other.convert), 0x0004_0000 | 0x8000_0000 | 0x0800_0000);

        let integer = choose_format(mix(44_100, 2, 0x3, false), Some(44_100.0)).unwrap();
        assert!(integer.convert);
        assert_eq!(integer.mask, 0x3);
        assert!(choose_format(mix(48_000, 2, 0, true), Some(44_100.5)).is_err());
        assert!(choose_format(mix(48_000, 0, 0, true), None).is_err());
    }

    #[test]
    fn buffer_duration_rounds_the_way_initialize_documents() {
        // (10000.0 * 1000 / 48000 * 480) + 0.5 truncates to 100000 (10 ms).
        assert_eq!(buffer_duration_hns(480, 48_000), Some(100_000));
        // 256 frames at 48 kHz is 53333.333…, and +0.5 truncates to 53333.
        assert_eq!(buffer_duration_hns(256, 48_000), Some(53_333));
        // 441 frames at 44.1 kHz is exactly 100000 before the +0.5, which still truncates to 100000.
        assert_eq!(buffer_duration_hns(441, 44_100), Some(100_000));
        assert_eq!(buffer_duration_hns(0, 48_000), None);
        // `AUDCLNT_E_BUFDURATION_PERIOD_NOT_EQUAL` is `AUDCLNT_ERR(0x13)` = 0x88890013.
        assert!(size_was_refused(0x8889_0013_u32 as i32));
        assert!(size_was_refused(0x8889_0006_u32 as i32));
        assert!(size_was_refused(0x8007_0057_u32 as i32));
        // A format or a busy device is not a size refusal, so it is not retried.
        assert!(!size_was_refused(0x8889_0008_u32 as i32));
        assert!(!size_was_refused(0x8889_000A_u32 as i32));
        assert!(!size_was_refused(0));
    }

    #[test]
    fn the_other_direction_does_not_match_and_a_short_packet_is_kept() {
        assert!(direction_matches(E_RENDER, E_RENDER));
        assert!(!direction_matches(E_CAPTURE, E_RENDER));
        assert!(!packet_dropped(256, 256, 2, true));
        assert!(packet_dropped(257, 256, 2, true));
        assert!(packet_dropped(256, 256, 2, false));
        assert!(packet_dropped(10, 256, 0, true));
    }

    #[test]
    fn padding_and_discontinuity_match_the_buffer_flags() {
        // Free frames are the buffer size minus the frames still queued.
        assert_eq!(frames_free(1_024, 256), Some(768));
        assert_eq!(frames_free(256, 256), Some(0));
        assert_eq!(frames_free(100, 480), None);
        // Padding 0 is a glitch only after the first block.
        assert!(!output_underrun(0, 0));
        assert!(output_underrun(0, 1));
        assert!(!output_underrun(32, 1));
        // `AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY` is 0x1. Silent is 0x2.
        assert!(capture_discontinuity(0x1));
        assert!(capture_discontinuity(0x3));
        assert!(!capture_discontinuity(0x2));
        assert!(capture_silent(0x2));
        assert!(!capture_silent(0x1));
        assert_eq!(sample_len(256, 2), Some(512));
        // `2^32` frames of stereo is `2^33` samples. That fits in a 64-bit `usize` and not in a 32-bit one.
        if usize::BITS > 32 {
            assert_eq!(sample_len(u32::MAX, 2), Some((u32::MAX as usize).checked_mul(2).unwrap()));
        } else {
            assert_eq!(sample_len(u32::MAX, 2), None);
        }
        assert_eq!(sample_len(10, 0), None);
    }

    #[test]
    fn a_float_mix_format_is_read_from_the_header_offsets() {
        let mut bytes = [0u8; 40];
        bytes[0..2].copy_from_slice(&WAVE_EXTENSIBLE.to_le_bytes());
        bytes[2..4].copy_from_slice(&2u16.to_le_bytes());
        bytes[4..8].copy_from_slice(&48_000u32.to_le_bytes());
        bytes[12..14].copy_from_slice(&8u16.to_le_bytes());
        bytes[14..16].copy_from_slice(&32u16.to_le_bytes());
        bytes[16..18].copy_from_slice(&22u16.to_le_bytes());
        bytes[20..24].copy_from_slice(&0x3u32.to_le_bytes());
        bytes[24..28].copy_from_slice(&0x0000_0003u32.to_le_bytes());
        bytes[28..30].copy_from_slice(&0x0000u16.to_le_bytes());
        bytes[30..32].copy_from_slice(&0x0010u16.to_le_bytes());
        bytes[32..40].copy_from_slice(&[0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]);
        let parsed = read_mix(&bytes).unwrap();
        assert_eq!((parsed.rate, parsed.channels, parsed.mask, parsed.float32), (48_000, 2, 0x3, true));

        bytes[24..28].copy_from_slice(&0x0000_0001u32.to_le_bytes());
        let pcm = read_mix(&bytes).unwrap();
        assert!(!pcm.float32);
        assert_eq!(pcm.mask, 0x3);

        let built = float_format(48_000, 2, 0x3).unwrap();
        // SAFETY: `built` is one packed `WAVEFORMATEXTENSIBLE`, 40 bytes. The slice only reads them.
        let raw = unsafe { std::slice::from_raw_parts((&raw const built).cast::<u8>(), 40) };
        assert_eq!(u16::from_le_bytes([raw[0], raw[1]]), 0xFFFE);
        assert_eq!(u16::from_le_bytes([raw[2], raw[3]]), 2);
        assert_eq!(u32::from_le_bytes(raw[4..8].try_into().unwrap()), 48_000);
        assert_eq!(u32::from_le_bytes(raw[8..12].try_into().unwrap()), 384_000);
        assert_eq!(u16::from_le_bytes([raw[16], raw[17]]), 22);
        assert_eq!(u32::from_le_bytes(raw[20..24].try_into().unwrap()), 0x3);
        assert_eq!(u32::from_le_bytes(raw[24..28].try_into().unwrap()), 3);
    }

    #[test]
    fn get_device_code_for_a_text_that_is_no_id() {
        let code = match probe_bad_id("no such device") {
            Ok(code) => code,
            Err(DeviceError::NoSystem) => return,
            Err(error) => panic!("{error}"),
        };
        println!("GetDevice(\"no such device\") = {code:#x}");
        assert!(code < 0, "GetDevice accepted a text that is not an id");
        assert_eq!(unknown_device(code), DeviceError::UnknownDevice);
    }

    fn probe_bad_id(id: &str) -> Result<i32, DeviceError> {
        let _com = com_init()?;
        let enumerator = create_enumerator()?;
        let wide_id = wide(id);
        let mut pointer = null_mut();
        // SAFETY: slot 5 is `GetDevice`. The string is not an endpoint id. A device
        // pointer, if one came back, is released. Nothing is activated or started.
        let code = unsafe {
            let method: unsafe extern "system" fn(*mut c_void, *const u16, *mut *mut c_void) -> i32 = com_method(enumerator.as_ptr(), SLOT_GET_DEVICE);
            method(enumerator.as_ptr(), wide_id.as_ptr(), &mut pointer)
        };
        drop(Release::new(pointer));
        Ok(code)
    }

    #[test]
    fn an_inactive_output_and_the_wrong_direction_are_unknown() {
        let _com = match com_init() {
            Ok(com) => com,
            Err(DeviceError::NoSystem) => return,
            Err(error) => panic!("{error}"),
        };
        let enumerator = match create_enumerator() {
            Ok(enumerator) => enumerator,
            Err(DeviceError::NoSystem) => return,
            Err(error) => panic!("{error}"),
        };
        let collection = match enum_endpoints(enumerator.as_ptr(), E_RENDER, DEVICE_STATE_ALL) {
            Ok(collection) => collection,
            Err(DeviceError::NoSystem) => return,
            Err(error) => panic!("{error}"),
        };
        let count = match collection_count(collection.as_ptr()) {
            Ok(count) => count,
            Err(DeviceError::NoSystem) => return,
            Err(error) => panic!("{error}"),
        };
        let mut inactive = 0u32;
        for index in 0..count {
            let Ok(device) = collection_item(collection.as_ptr(), index) else {
                continue;
            };
            let Ok(state) = device_state(device.as_ptr()) else {
                continue;
            };
            if state == DEVICE_STATE_ACTIVE {
                continue;
            }
            let Ok(id) = device_id(device.as_ptr()) else {
                continue;
            };
            inactive += 1;
            println!("inactive output state {state:#x} id {id}");
            let request = StreamRequest { device: Some(id), ..StreamRequest::default() };
            let status = Arc::new(Status::new());
            // `build` panics before `Start` if the device was actually opened.
            let opened = open_output(&request, status, Box::new(|_| unreachable!("an inactive output was opened")));
            assert_eq!(opened.err(), Some(DeviceError::UnknownDevice));
        }
        println!("inactive outputs: {inactive}");
        drop(collection);
        drop(enumerator);

        let speakers = match outputs() {
            Ok(devices) => devices,
            Err(DeviceError::NoSystem | DeviceError::NoDevice) => return,
            Err(error) => panic!("{error}"),
        };
        let Some(speaker) = speakers.first() else {
            println!("no active output to check the direction");
            return;
        };
        println!("open_input of output id {}", speaker.id);
        let request = StreamRequest { device: Some(speaker.id.clone()), ..StreamRequest::default() };
        let status = Arc::new(Status::new());
        let opened = open_input(&request, status, Box::new(|_| unreachable!("an output was opened for capture")));
        assert_eq!(opened.err(), Some(DeviceError::UnknownDevice));
    }

    // COM stand-ins for the pump. No device and no microphone.
    #[derive(Clone, Copy)]
    struct Packet {
        frames: u32,
        code: i32,
    }

    #[repr(C)]
    struct Fake {
        table: *const usize,
        vtable: Vec<usize>,
        state: u32,
        padding_code: i32,
        padding: u32,
        packets: VecDeque<Packet>,
        released: Vec<u32>,
        data: Vec<f32>,
    }

    extern "system" fn release_fake(_: *mut c_void) -> u32 {
        0
    }

    extern "system" fn get_state(object: *mut c_void, out: *mut u32) -> i32 {
        // SAFETY: `object` is a `Fake` this test allocated, and `out` is the caller's u32.
        let fake = unsafe { &mut *object.cast::<Fake>() };
        unsafe { *out = fake.state };
        0
    }

    extern "system" fn get_padding(object: *mut c_void, out: *mut u32) -> i32 {
        // SAFETY: as `get_state`. The code is the HRESULT the test stored.
        let fake = unsafe { &mut *object.cast::<Fake>() };
        unsafe { *out = fake.padding };
        fake.padding_code
    }

    extern "system" fn next_packet(object: *mut c_void, out: *mut u32) -> i32 {
        // SAFETY: as `get_state`. An empty queue reports no frames.
        let fake = unsafe { &mut *object.cast::<Fake>() };
        let frames = fake.packets.front().map(|packet| packet.frames).unwrap_or(0);
        unsafe { *out = frames };
        0
    }

    extern "system" fn get_capture(object: *mut c_void, data: *mut *mut u8, frames: *mut u32, flags: *mut u32, _: *mut u64, _: *mut u64) -> i32 {
        // SAFETY: as `get_state`. `data` points at the test's own `f32` buffer.
        let fake = unsafe { &mut *object.cast::<Fake>() };
        let packet = fake.packets.front().copied().expect("GetBuffer with no packet");
        if packet.code < 0 {
            return packet.code;
        }
        unsafe {
            *data = fake.data.as_mut_ptr().cast();
            *frames = packet.frames;
            *flags = 0;
        }
        0
    }

    extern "system" fn release_capture(object: *mut c_void, frames: u32) -> i32 {
        // SAFETY: as `get_state`. Releasing removes the packet the caller just held.
        let fake = unsafe { &mut *object.cast::<Fake>() };
        fake.released.push(frames);
        fake.packets.pop_front();
        0
    }

    fn com(slots: &[(usize, usize)]) -> *mut Fake {
        let mut vtable = vec![0usize; 24];
        vtable[SLOT_RELEASE] = release_fake as *const () as usize;
        for (slot, fun) in slots {
            vtable[*slot] = *fun;
        }
        let table = vtable.as_ptr();
        Box::into_raw(Box::new(Fake {
            table,
            vtable,
            state: DEVICE_STATE_ACTIVE,
            padding_code: 0,
            padding: 480,
            packets: VecDeque::new(),
            released: Vec::new(),
            data: vec![0.25; 4096],
        }))
    }

    fn device() -> *mut Fake {
        com(&[(SLOT_GET_STATE, get_state as *const () as usize)])
    }

    fn client() -> *mut Fake {
        com(&[(SLOT_GET_CURRENT_PADDING, get_padding as *const () as usize)])
    }

    fn capture() -> *mut Fake {
        com(&[
            (SLOT_CAPTURE_GET_BUFFER, get_capture as *const () as usize),
            (SLOT_CAPTURE_RELEASE, release_capture as *const () as usize),
            (SLOT_GET_NEXT_PACKET, next_packet as *const () as usize),
        ])
    }

    fn engine_of(device: *mut Fake, client: *mut Fake, service: *mut Fake) -> Engine {
        let mut engine = Engine::blank();
        engine.device = Release::new(device.cast());
        engine.client = Release::new(client.cast());
        engine.service = Release::new(service.cast());
        engine.buffer_frames = 1056;
        engine.channels = 2;
        engine.capture = true;
        engine
    }

    fn free_com(device: *mut Fake, client: *mut Fake, service: *mut Fake) {
        // SAFETY: each pointer is the `Box` `com` leaked, and `Engine` has already released it.
        unsafe {
            drop(Box::from_raw(device));
            drop(Box::from_raw(client));
            drop(Box::from_raw(service));
        }
    }

    struct Seen {
        calls: u64,
        samples: u64,
    }

    fn drive(device: *mut Fake, client: *mut Fake, service: *mut Fake, wake: bool, stop_after: Duration) -> (Duration, bool, u64, Seen) {
        let status = Arc::new(Status::new());
        let calls = Arc::new(AtomicU64::new(0));
        let samples = Arc::new(AtomicU64::new(0));
        let (calls_cb, samples_cb) = (Arc::clone(&calls), Arc::clone(&samples));
        let format = StreamFormat { sample_rate: 48_000.0, channels: 2, max_frames: 1056 };
        let side = Side::Input(InputSide::new(
            format,
            Arc::clone(&status),
            Box::new(move |input: &[f32]| {
                calls_cb.fetch_add(1, Ordering::SeqCst);
                samples_cb.fetch_add(input.len() as u64, Ordering::SeqCst);
            }),
        ));
        let stop = create_event(true).unwrap();
        let event = create_event(false).unwrap();
        if wake {
            // SAFETY: `event` is the auto-reset event just created.
            unsafe { SetEvent(event) };
        }
        let done = Arc::new(AtomicBool::new(false));
        let (flag, stop_bits) = (Arc::clone(&done), stop as usize);
        let watch = std::thread::spawn(move || {
            let start = Instant::now();
            while start.elapsed() < stop_after {
                if flag.load(Ordering::SeqCst) {
                    // SAFETY: `stop_bits` is the manual-reset stop event, still open.
                    unsafe { SetEvent(stop_bits as *mut c_void) };
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            // SAFETY: `stop_bits` is the manual-reset stop event, still open.
            unsafe { SetEvent(stop_bits as *mut c_void) };
        });
        let engine = engine_of(device, client, service);
        let mut silence = vec![0.0f32; 2112];
        let started = Instant::now();
        pump(&engine, side, &status, (stop, event), 1, &mut silence);
        let took = started.elapsed();
        done.store(true, Ordering::SeqCst);
        // SAFETY: `stop` is the manual-reset event, still open, and the pump has returned.
        unsafe { SetEvent(stop) };
        watch.join().unwrap();
        // SAFETY: both events were created here, and the pump and the watchdog have finished.
        unsafe {
            CloseHandle(stop);
            CloseHandle(event);
        }
        drop(engine);
        let seen = Seen { calls: calls.load(Ordering::SeqCst), samples: samples.load(Ordering::SeqCst) };
        (took, status.is_running(), status.glitch_count(), seen)
    }

    #[test]
    fn nothing_for_two_seconds_stops_when_padding_fails() {
        let device = device();
        let client = client();
        // SAFETY: `client` is the `Fake` just built, and the pump has not started.
        unsafe { (*client).padding_code = AUDCLNT_E_DEVICE_INVALIDATED };
        let service = capture();
        let (took, running, glitches, seen) = drive(device, client, service, false, Duration::from_secs(5));
        assert!(!running, "GetCurrentPadding failed and the stream stayed running");
        assert_eq!((glitches, seen.calls), (0, 0));
        assert!(took >= Duration::from_millis(1_500), "stopped after {took:?}, before the two-second check");
        assert!(took < Duration::from_secs(4), "the wait ran for {took:?}");
        free_com(device, client, service);
    }

    #[test]
    fn a_failed_get_buffer_stops_the_stream() {
        let device = device();
        let client = client();
        let service = capture();
        // SAFETY: `service` is the capture `Fake`, and the pump has not started.
        unsafe { (*service).packets.push_back(Packet { frames: 480, code: AUDCLNT_E_DEVICE_INVALIDATED }) };
        let (took, running, glitches, seen) = drive(device, client, service, true, Duration::from_secs(2));
        assert!(!running, "GetBuffer failed and the stream stayed running");
        assert_eq!((glitches, seen.calls), (0, 0));
        // SAFETY: `service` is the capture `Fake`. Its `Release` does not free it.
        let empty = unsafe { (*service).released.is_empty() };
        assert!(empty, "a failed GetBuffer was released");
        assert!(took < Duration::from_secs(1), "GetBuffer took {took:?}");
        free_com(device, client, service);
    }

    #[test]
    fn a_packet_that_is_too_large_is_released_and_the_next_arrives() {
        let device = device();
        let client = client();
        let service = capture();
        // SAFETY: `service` is the capture `Fake`, and the pump has not started.
        unsafe {
            (*service).packets.push_back(Packet { frames: 1057, code: 0 });
            (*service).packets.push_back(Packet { frames: 480, code: 0 });
        }
        let (took, running, glitches, seen) = drive(device, client, service, true, Duration::from_secs(1));
        assert!(running, "a large packet stopped the stream");
        assert_eq!(glitches, 1);
        assert_eq!((seen.calls, seen.samples), (1, 960));
        // SAFETY: `service` is the capture `Fake`. Its `Release` does not free it.
        let released = unsafe { (*service).released.clone() };
        assert_eq!(released, [1057, 480]);
        assert!(took < Duration::from_secs(2), "the packets took {took:?}");
        free_com(device, client, service);
    }
}
