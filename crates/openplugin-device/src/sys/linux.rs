//! Linux: ALSA through `libasound.so.2`. Only Linux work edits this file.
//!
//! The library is loaded on the first call and kept for the life of the
//! process. A machine without it, or a library missing a function this file
//! needs, is [`NoSystem`](crate::DeviceError::NoSystem).

use std::ffi::{CStr, CString, c_char, c_void};
use std::mem::{size_of, transmute_copy};
use std::ptr::null_mut;
use std::sync::Arc;
use std::thread::JoinHandle;

use crate::stream::{BuildInput, BuildOutput, InputSide, OutputSide, Status};
use crate::{DeviceError, DeviceInfo, StreamFormat, StreamRequest};

// Linux `long` and ALSA `snd_pcm_uframes_t` (`unsigned long`, pcm.h) are the
// machine's word. `usize` is that width: 8 on LP64, 4 on ILP32.
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<usize>() == 8);
#[cfg(target_pointer_width = "32")]
const _: () = assert!(size_of::<usize>() == 4);

/// `struct pollfd` in `include/uapi/asm-generic/poll.h`: `int`, `short`, `short`.
#[repr(C)]
#[derive(Clone, Copy)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}
const _: () = assert!(size_of::<PollFd>() == 8);

/// POSIX `struct sched_param`: one `int` (glibc `posix/bits/sched.h`).
#[repr(C)]
struct SchedParam {
    priority: i32,
}
const _: () = assert!(size_of::<SchedParam>() == 4);

// `include/uapi/asm-generic/poll.h`
const POLLIN: i16 = 0x0001;
const POLLOUT: i16 = 0x0004;
const POLLERR: i16 = 0x0008;
const POLLHUP: i16 = 0x0010;

// `include/uapi/asm-generic/fcntl.h`, used by `EFD_CLOEXEC` and `EFD_NONBLOCK`.
const EFD_CLOEXEC: i32 = 0o2000000;
const EFD_NONBLOCK: i32 = 0o4000;

// `include/uapi/linux/sched.h`. `SCHED_RESET_ON_FORK` keeps a thread or program
// that the callback starts from inheriting a realtime policy.
const SCHED_FIFO: i32 = 1;
const SCHED_RESET_ON_FORK: i32 = 0x4000_0000;

// `dlfcn.h`. `RTLD_LOCAL` is 0 on Linux; 4 is `RTLD_NOLOAD`.
const RTLD_NOW: i32 = 2;
const RTLD_LOCAL: i32 = 0;

// `include/uapi/asm-generic/errno-base.h` and `errno.h`.
const EPERM: i32 = 1;
const ENOENT: i32 = 2;
const EINTR: i32 = 4;
const ENXIO: i32 = 6;
const EAGAIN: i32 = 11;
const ENOMEM: i32 = 12;
const EACCES: i32 = 13;
const EBUSY: i32 = 16;
const ENODEV: i32 = 19;
const EINVAL: i32 = 22;
const EPIPE: i32 = 32;
const ENOSYS: i32 = 38;
const ESTRPIPE: i32 = 86;

// `snd_pcm_stream_t`, `snd_pcm_access_t`, `snd_pcm_format_t` and
// `snd_pcm_state_t` in alsa-lib `include/pcm.h`. Format numbers count from
// `SND_PCM_FORMAT_S8 = 0`.
const STREAM_PLAYBACK: i32 = 0;
const STREAM_CAPTURE: i32 = 1;
const ACCESS_RW_INTERLEAVED: i32 = 3;
const FORMAT_S16_LE: i32 = 2;
const FORMAT_S16_BE: i32 = 3;
const FORMAT_S32_LE: i32 = 10;
const FORMAT_S32_BE: i32 = 11;
const FORMAT_FLOAT_LE: i32 = 14;
const FORMAT_FLOAT_BE: i32 = 15;
const STATE_PREPARED: i32 = 2;
const STATE_RUNNING: i32 = 3;
const STATE_XRUN: i32 = 4;
const STATE_SUSPENDED: i32 = 7;
const STATE_DISCONNECTED: i32 = 8;
const NONBLOCK: i32 = 1;

/// Stop after this many failed waits in a row so a stuck device cannot spin.
const FAILURE_LIMIT: u32 = 8;

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn free(ptr: *mut c_void);
    fn poll(fds: *mut PollFd, nfds: usize, timeout: i32) -> i32;
    fn eventfd(init: u32, flags: i32) -> i32;
    fn write(fd: i32, buf: *const c_void, count: usize) -> isize;
    fn close(fd: i32) -> i32;
    /// glibc and musl: `errno` is `*__errno_location()`.
    fn __errno_location() -> *mut i32;
    fn sched_setscheduler(pid: i32, policy: i32, param: *const SchedParam) -> i32;
    fn sched_get_priority_min(policy: i32) -> i32;
}

/// `snd_local_error_handler_t` (error.h). The last argument is `va_list`,
/// passed as a pointer. Rust 1.85 has no stable name for `va_list`, and this
/// handler does not read it.
type LocalHandler = unsafe extern "C" fn(*const c_char, i32, *const c_char, i32, *const c_char, *mut c_void);
/// `snd_lib_error_set_local` returns the handler that was installed, or null.
type SetLocalFn = unsafe extern "C" fn(Option<LocalHandler>) -> Option<LocalHandler>;
type CardNextFn = unsafe extern "C" fn(*mut i32) -> i32;
type CtlOpenFn = unsafe extern "C" fn(*mut *mut c_void, *const c_char, i32) -> i32;
type CtlDevFn = unsafe extern "C" fn(*mut c_void, *mut i32) -> i32;
type InfoSetU32Fn = unsafe extern "C" fn(*mut c_void, u32);
type InfoSetStreamFn = unsafe extern "C" fn(*mut c_void, i32);
type CardStrFn = unsafe extern "C" fn(*const c_void) -> *const c_char;
type HintFn = unsafe extern "C" fn(i32, *const c_char, *mut *mut *mut c_void) -> i32;
type FreeHintFn = unsafe extern "C" fn(*mut *mut c_void) -> i32;
type GetHintFn = unsafe extern "C" fn(*const c_void, *const c_char) -> *mut c_char;
type OpenFn = unsafe extern "C" fn(*mut *mut c_void, *const c_char, i32, i32) -> i32;
type PcmFn = unsafe extern "C" fn(*mut c_void) -> i32;
type MallocFn = unsafe extern "C" fn(*mut *mut c_void) -> i32;
type FreeFn = unsafe extern "C" fn(*mut c_void);
type ParamsFn = unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32;
type SetI32Fn = unsafe extern "C" fn(*mut c_void, *mut c_void, i32) -> i32;
type SetU32Fn = unsafe extern "C" fn(*mut c_void, *mut c_void, u32) -> i32;
type SetRateFn = unsafe extern "C" fn(*mut c_void, *mut c_void, u32, i32) -> i32;
type GetU32Fn = unsafe extern "C" fn(*const c_void, *mut u32) -> i32;
type GetU32DirFn = unsafe extern "C" fn(*const c_void, *mut u32, *mut i32) -> i32;
type SetFramesNearFn = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut usize, *mut i32) -> i32;
type SetU32NearFn = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut u32, *mut i32) -> i32;
type GetFramesFn = unsafe extern "C" fn(*const c_void, *mut usize) -> i32;
type GetFramesDirFn = unsafe extern "C" fn(*const c_void, *mut usize, *mut i32) -> i32;
type SetFramesFn = unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> i32;
type WriteFn = unsafe extern "C" fn(*mut c_void, *const c_void, usize) -> isize;
type ReadFn = unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> isize;
type RecoverFn = unsafe extern "C" fn(*mut c_void, i32, i32) -> i32;
type StateFn = unsafe extern "C" fn(*mut c_void) -> i32;
type PollFillFn = unsafe extern "C" fn(*mut c_void, *mut PollFd, u32) -> i32;
type PollReventsFn = unsafe extern "C" fn(*mut c_void, *mut PollFd, u32, *mut u16) -> i32;

#[derive(Clone, Copy)]
struct Alsa {
    set_local: SetLocalFn,
    card_next: CardNextFn,
    ctl_open: CtlOpenFn,
    ctl_close: PcmFn,
    card_info_malloc: MallocFn,
    card_info_free: FreeFn,
    card_info: ParamsFn,
    card_id: CardStrFn,
    card_name: CardStrFn,
    pcm_next: CtlDevFn,
    pcm_info_malloc: MallocFn,
    pcm_info_free: FreeFn,
    info_set_device: InfoSetU32Fn,
    info_set_subdevice: InfoSetU32Fn,
    info_set_stream: InfoSetStreamFn,
    ctl_pcm_info: ParamsFn,
    pcm_info_name: CardStrFn,
    hint: HintFn,
    free_hint: FreeHintFn,
    get_hint: GetHintFn,
    open: OpenFn,
    close: PcmFn,
    drop: PcmFn,
    hw_malloc: MallocFn,
    hw_free: FreeFn,
    hw_any: ParamsFn,
    hw_install: ParamsFn,
    set_access: SetI32Fn,
    test_format: SetI32Fn,
    set_format: SetI32Fn,
    set_channels: SetU32Fn,
    set_rate: SetRateFn,
    set_resample: SetU32Fn,
    channels_min: GetU32Fn,
    channels_max: GetU32Fn,
    rate_min: GetU32DirFn,
    rate_max: GetU32DirFn,
    set_period_near: SetFramesNearFn,
    set_periods_near: SetU32NearFn,
    get_period: GetFramesDirFn,
    get_buffer: GetFramesFn,
    sw_malloc: MallocFn,
    sw_free: FreeFn,
    sw_current: ParamsFn,
    sw_install: ParamsFn,
    set_avail_min: SetFramesFn,
    set_start_threshold: SetFramesFn,
    prepare: PcmFn,
    start: PcmFn,
    writei: WriteFn,
    readi: ReadFn,
    recover: RecoverFn,
    resume: PcmFn,
    state: StateFn,
    poll_count: PcmFn,
    poll_fill: PollFillFn,
    poll_revents: PollReventsFn,
}

fn library() -> Result<Alsa, DeviceError> {
    match ALSA.get_or_init(load_alsa) {
        Some(alsa) => Ok(*alsa),
        None => Err(DeviceError::NoSystem),
    }
}

/// Installs the quiet handler and puts the previous one back when dropped.
/// namehint.c saves and restores around one call the same way. The audio
/// thread does not use this: that thread is ours and keeps the handler.
pub(crate) struct Quiet {
    alsa: Alsa,
    previous: Option<LocalHandler>,
}

impl Quiet {
    fn install(alsa: Alsa) -> Self {
        // SAFETY: `quiet_alsa` matches `snd_local_error_handler_t`: file, line,
        // function, err, format, and `va_list`. The list is not read.
        let previous = unsafe { (alsa.set_local)(Some(quiet_alsa)) };
        Self { alsa, previous }
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        // SAFETY: `previous` is the handler `snd_lib_error_set_local` returned
        // on this thread, or null when there was none.
        unsafe { (self.alsa.set_local)(self.previous) };
    }
}

/// For a call the MIDI part makes: keep ALSA's messages off the terminal
/// until the result is dropped.
pub(crate) fn quiet() -> Option<Quiet> {
    library().ok().map(Quiet::install)
}

/// The audio thread is ours, so its handler stays until the thread ends.
fn hush(alsa: Alsa) {
    // SAFETY: same handler as `Quiet::install`, kept on this thread only.
    unsafe { (alsa.set_local)(Some(quiet_alsa)) };
}

static ALSA: std::sync::OnceLock<Option<Alsa>> = std::sync::OnceLock::new();

fn load_alsa() -> Option<Alsa> {
    // SAFETY: the path is a literal C string. A null handle means the library
    // is not installed; it is never closed.
    let lib = unsafe { dlopen(c"libasound.so.2".as_ptr(), RTLD_NOW | RTLD_LOCAL) };
    if lib.is_null() {
        return None;
    }
    Some(Alsa {
        set_local: sym(lib, c"snd_lib_error_set_local")?,
        card_next: sym(lib, c"snd_card_next")?,
        ctl_open: sym(lib, c"snd_ctl_open")?,
        ctl_close: sym(lib, c"snd_ctl_close")?,
        card_info_malloc: sym(lib, c"snd_ctl_card_info_malloc")?,
        card_info_free: sym(lib, c"snd_ctl_card_info_free")?,
        card_info: sym(lib, c"snd_ctl_card_info")?,
        card_id: sym(lib, c"snd_ctl_card_info_get_id")?,
        card_name: sym(lib, c"snd_ctl_card_info_get_name")?,
        pcm_next: sym(lib, c"snd_ctl_pcm_next_device")?,
        pcm_info_malloc: sym(lib, c"snd_pcm_info_malloc")?,
        pcm_info_free: sym(lib, c"snd_pcm_info_free")?,
        info_set_device: sym(lib, c"snd_pcm_info_set_device")?,
        info_set_subdevice: sym(lib, c"snd_pcm_info_set_subdevice")?,
        info_set_stream: sym(lib, c"snd_pcm_info_set_stream")?,
        ctl_pcm_info: sym(lib, c"snd_ctl_pcm_info")?,
        pcm_info_name: sym(lib, c"snd_pcm_info_get_name")?,
        hint: sym(lib, c"snd_device_name_hint")?,
        free_hint: sym(lib, c"snd_device_name_free_hint")?,
        get_hint: sym(lib, c"snd_device_name_get_hint")?,
        open: sym(lib, c"snd_pcm_open")?,
        close: sym(lib, c"snd_pcm_close")?,
        drop: sym(lib, c"snd_pcm_drop")?,
        hw_malloc: sym(lib, c"snd_pcm_hw_params_malloc")?,
        hw_free: sym(lib, c"snd_pcm_hw_params_free")?,
        hw_any: sym(lib, c"snd_pcm_hw_params_any")?,
        hw_install: sym(lib, c"snd_pcm_hw_params")?,
        set_access: sym(lib, c"snd_pcm_hw_params_set_access")?,
        test_format: sym(lib, c"snd_pcm_hw_params_test_format")?,
        set_format: sym(lib, c"snd_pcm_hw_params_set_format")?,
        set_channels: sym(lib, c"snd_pcm_hw_params_set_channels")?,
        set_rate: sym(lib, c"snd_pcm_hw_params_set_rate")?,
        set_resample: sym(lib, c"snd_pcm_hw_params_set_rate_resample")?,
        channels_min: sym(lib, c"snd_pcm_hw_params_get_channels_min")?,
        channels_max: sym(lib, c"snd_pcm_hw_params_get_channels_max")?,
        rate_min: sym(lib, c"snd_pcm_hw_params_get_rate_min")?,
        rate_max: sym(lib, c"snd_pcm_hw_params_get_rate_max")?,
        set_period_near: sym(lib, c"snd_pcm_hw_params_set_period_size_near")?,
        set_periods_near: sym(lib, c"snd_pcm_hw_params_set_periods_near")?,
        get_period: sym(lib, c"snd_pcm_hw_params_get_period_size")?,
        get_buffer: sym(lib, c"snd_pcm_hw_params_get_buffer_size")?,
        sw_malloc: sym(lib, c"snd_pcm_sw_params_malloc")?,
        sw_free: sym(lib, c"snd_pcm_sw_params_free")?,
        sw_current: sym(lib, c"snd_pcm_sw_params_current")?,
        sw_install: sym(lib, c"snd_pcm_sw_params")?,
        set_avail_min: sym(lib, c"snd_pcm_sw_params_set_avail_min")?,
        set_start_threshold: sym(lib, c"snd_pcm_sw_params_set_start_threshold")?,
        prepare: sym(lib, c"snd_pcm_prepare")?,
        start: sym(lib, c"snd_pcm_start")?,
        writei: sym(lib, c"snd_pcm_writei")?,
        readi: sym(lib, c"snd_pcm_readi")?,
        recover: sym(lib, c"snd_pcm_recover")?,
        resume: sym(lib, c"snd_pcm_resume")?,
        state: sym(lib, c"snd_pcm_state")?,
        poll_count: sym(lib, c"snd_pcm_poll_descriptors_count")?,
        poll_fill: sym(lib, c"snd_pcm_poll_descriptors")?,
        poll_revents: sym(lib, c"snd_pcm_poll_descriptors_revents")?,
    })
}

fn sym<T: Copy>(lib: *mut c_void, name: &CStr) -> Option<T> {
    if size_of::<T>() != size_of::<*mut c_void>() {
        return None;
    }
    // SAFETY: `name` is a C string. A null result means libasound does not
    // export it; the caller turns that into `NoSystem`.
    let ptr = unsafe { dlsym(lib, name.as_ptr()) };
    if ptr.is_null() {
        return None;
    }
    // SAFETY: T is a function pointer the same size as `ptr`, and `ptr` is the
    // address of the named symbol in libasound.so.2.
    Some(unsafe { transmute_copy(&ptr) })
}

/// `snd_local_error_handler_t` (error.h). The last argument is `va_list`.
extern "C" fn quiet_alsa(_file: *const c_char, _line: i32, _function: *const c_char, _err: i32, _fmt: *const c_char, _args: *mut c_void) {}

fn last_errno() -> i32 {
    // SAFETY: `__errno_location` returns this thread's errno cell.
    unsafe { *__errno_location() }
}

/// ALSA returns a negative errno. `default_device` is the unnamed device.
fn error_from(call: &'static str, code: i32, default_device: bool) -> DeviceError {
    match -code {
        EBUSY => DeviceError::Busy,
        EACCES | EPERM => DeviceError::NotAllowed,
        ENOENT | ENODEV | ENXIO => {
            if default_device {
                DeviceError::NoDevice
            } else {
                DeviceError::UnknownDevice
            }
        }
        _ => DeviceError::Os { call, code },
    }
}

fn check(rc: i32, call: &'static str, default_device: bool) -> Result<(), DeviceError> {
    if rc < 0 { Err(error_from(call, rc, default_device)) } else { Ok(()) }
}

/// One hardware PCM, as `plughw`, plus `default`, PulseAudio, PipeWire and
/// JACK. `hw` is the same device without the plug, and `sysdefault` is one
/// name per card, so the card's other devices would disappear. `front`,
/// `surround`, `dmix`, `dsnoop`, `iec958` and the rest repeat one of those.
fn listed_pcm(name: &str) -> bool {
    if name == "default" || name.starts_with("plughw:") {
        return true;
    }
    matches!(name.split(':').next().unwrap_or(name), "pulse" | "pipewire" | "jack")
}

/// Hints are not where `default` or `plughw` come from. Arch leaves extended
/// name hints off, so those names are missing there, and without a sound
/// server the default is named `default:CARD=…` instead of `default`.
fn hint_server(name: &str) -> bool {
    listed_pcm(name) && name != "default" && !name.starts_with("plughw:")
}

/// `IOID` is `"Input"` or `"Output"`. Absent means the device does both
/// (snd_device_name_get_hint).
fn serves(ioid: Option<&str>, playback: bool) -> bool {
    match ioid.map(str::trim) {
        None | Some("") => true,
        Some("Output") => playback,
        Some("Input") => !playback,
        Some(_) => false,
    }
}

/// "card name, device name". The device name is `snd_pcm_info_get_name`.
fn card_and_device(card: &str, device: &str) -> String {
    if device.is_empty() { card.to_string() } else { format!("{card}, {device}") }
}

/// The first line of a hint `DESC`. That line carries the card's name.
fn device_label(desc: &str, id: &str) -> String {
    let line = desc.lines().next().unwrap_or("").trim();
    if line.is_empty() { id.to_string() } else { line.to_string() }
}

/// A single hardware rate is the device's own. A span has none; 48000 Hz is
/// used when it lies in the span, otherwise the nearer end.
fn own_rate(min: u32, max: u32) -> u32 {
    if min == 0 || max == 0 || min > max {
        return 48_000;
    }
    if min == max {
        min
    } else if (min..=max).contains(&48_000) {
        48_000
    } else if max < 48_000 {
        max
    } else {
        min
    }
}

/// Two channels when the opened PCM accepts them. A plug accepts 1 to 10000,
/// so this is 2 for `plughw`; only [`own_rate`] is the device's own number.
/// Otherwise the smallest count the PCM takes.
fn own_channels(min: u32, max: u32) -> u16 {
    if min == 0 || max == 0 || min > max {
        return 2;
    }
    let chosen = if min == max {
        min
    } else if (min..=max).contains(&2) {
        2
    } else if min > 2 {
        min
    } else {
        max
    };
    u16::try_from(chosen).unwrap_or(2)
}

/// Whole periods that fit in the buffer. The threshold used to be the whole
/// buffer, so a buffer of 1640 frames and a period of 480 never started again
/// after an underrun: the loop stops writing once less than one period is free.
fn start_threshold(buffer: usize, period: usize) -> usize {
    buffer / period * period
}

/// A capture device left in `PREPARED` does not collect samples, and `poll`
/// then waits for ever. Playback starts itself once a write crosses the threshold.
fn capture_needs_start(playback: bool) -> bool {
    !playback
}

/// `-EAGAIN` from `snd_pcm_resume` (errno 11) means the hardware is still
/// suspended. The wait already listens for the stop descriptor.
fn resume_again_counts(code: i32) -> bool {
    code != -EAGAIN
}

/// An empty set of events is "poll again" (pcm.c on `snd_pcm_poll_descriptors_revents`).
fn poll_wake(revents: u16, playback: bool) -> Wake {
    if revents == 0 {
        return Wake::Idle;
    }
    let want = if playback { POLLOUT as u16 } else { POLLIN as u16 };
    if revents & want != 0 { Wake::Audio } else { Wake::Retry }
}

/// The period to ask for. A request is that many frames; otherwise about 10 ms.
fn period_frames(requested: Option<u32>, rate: u32) -> u32 {
    match requested {
        Some(frames) => frames,
        None => u32::try_from(u64::from(rate) * 10 / 1_000).unwrap_or(1).max(1),
    }
}

fn rate_hz(rate: f64) -> Option<u32> {
    if !rate.is_finite() {
        return None;
    }
    let rounded = rate.round();
    if (1.0..4_294_967_296.0).contains(&rounded) { Some(rounded as u32) } else { None }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SampleFormat {
    Float,
    S32,
    S16,
}

/// Float first, then S32, then S16. `None` when the device has none of them.
fn choose_format(float_ok: bool, s32_ok: bool, s16_ok: bool) -> Option<SampleFormat> {
    if float_ok {
        Some(SampleFormat::Float)
    } else if s32_ok {
        Some(SampleFormat::S32)
    } else if s16_ok {
        Some(SampleFormat::S16)
    } else {
        None
    }
}

fn alsa_format(format: SampleFormat) -> i32 {
    let little = cfg!(target_endian = "little");
    match format {
        SampleFormat::Float => {
            if little {
                FORMAT_FLOAT_LE
            } else {
                FORMAT_FLOAT_BE
            }
        }
        SampleFormat::S32 => {
            if little {
                FORMAT_S32_LE
            } else {
                FORMAT_S32_BE
            }
        }
        SampleFormat::S16 => {
            if little {
                FORMAT_S16_LE
            } else {
                FORMAT_S16_BE
            }
        }
    }
}

fn bytes_per_sample(format: SampleFormat) -> usize {
    match format {
        SampleFormat::Float | SampleFormat::S32 => 4,
        SampleFormat::S16 => 2,
    }
}

/// `SND_PCM_FORMAT_FLOAT` is the range -1.0 to 1.0 (pcm.h), so full scale is
/// the largest magnitude of the signed integer.
fn f32_to_i16(sample: f32) -> i16 {
    scaled_int(sample, 32_767.0, 32_767) as i16
}

fn f32_to_i32(sample: f32) -> i32 {
    scaled_int(sample, f64::from(i32::MAX), i64::from(i32::MAX)) as i32
}

fn scaled_int(sample: f32, scale: f64, limit: i64) -> i64 {
    if !sample.is_finite() {
        return 0;
    }
    let scaled = (f64::from(sample.clamp(-1.0, 1.0)) * scale).round();
    if scaled >= limit as f64 {
        limit
    } else if scaled <= -(limit as f64) {
        -limit
    } else {
        scaled as i64
    }
}

fn i16_to_f32(sample: i16) -> f32 {
    f32::from(sample) / 32_768.0
}

fn i32_to_f32(sample: i32) -> f32 {
    (f64::from(sample) / 2_147_483_648.0) as f32
}

fn convert_f32_to_i16(input: &[f32], output: &mut [i16]) {
    for (dst, src) in output.iter_mut().zip(input.iter()) {
        *dst = f32_to_i16(*src);
    }
}

fn convert_f32_to_i32(input: &[f32], output: &mut [i32]) {
    for (dst, src) in output.iter_mut().zip(input.iter()) {
        *dst = f32_to_i32(*src);
    }
}

fn convert_i16_to_f32(input: &[i16], output: &mut [f32]) {
    for (dst, src) in output.iter_mut().zip(input.iter()) {
        *dst = i16_to_f32(*src);
    }
}

fn convert_i32_to_f32(input: &[i32], output: &mut [f32]) {
    for (dst, src) in output.iter_mut().zip(input.iter()) {
        *dst = i32_to_f32(*src);
    }
}

pub(crate) struct Stream {
    thread: Option<JoinHandle<()>>,
    stop_fd: i32,
}

impl Drop for Stream {
    fn drop(&mut self) {
        if self.stop_fd >= 0 {
            let one = 1u64;
            // SAFETY: `stop_fd` is the eventfd this stream created. One store
            // wakes `poll`. The audio thread closes the PCM itself before it
            // returns, including when this `Drop` never runs.
            unsafe {
                let _ = write(self.stop_fd, (&one as *const u64).cast(), size_of::<u64>());
            }
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        if self.stop_fd >= 0 {
            // SAFETY: the thread has joined and no longer polls this fd.
            unsafe {
                let _ = close(self.stop_fd);
            }
            self.stop_fd = -1;
        }
    }
}

/// Closes the PCM when the audio thread leaves. The address is a `usize` so
/// the spawned closure stays `Send`. Drop of [`Stream`] does not close it.
struct PcmRelease {
    alsa: Alsa,
    pcm: usize,
}

impl Drop for PcmRelease {
    fn drop(&mut self) {
        if self.pcm != 0 {
            let pcm = self.pcm as *mut c_void;
            // SAFETY: this thread is the only user of the handle, and the
            // callback has already been dropped. Nothing else closes it.
            unsafe {
                (self.alsa.drop)(pcm);
                (self.alsa.close)(pcm);
            }
            self.pcm = 0;
        }
    }
}

pub(crate) fn outputs() -> Result<Vec<DeviceInfo>, DeviceError> {
    list_devices(true)
}

pub(crate) fn inputs() -> Result<Vec<DeviceInfo>, DeviceError> {
    list_devices(false)
}

fn list_devices(playback: bool) -> Result<Vec<DeviceInfo>, DeviceError> {
    let alsa = library()?;
    let _quiet = Quiet::install(alsa);
    let mut devices = Vec::new();
    // Cards come from the control interface. Hints on Arch do not list
    // `plughw`, and without a sound server they do not list `default` either.
    let saw_card = add_cards(alsa, playback, &mut devices);
    add_sound_servers(alsa, playback, &mut devices);
    if saw_card || default_playback_exists(alsa) {
        push_device(alsa, "default".to_string(), "default", playback, true, &mut devices);
    }
    Ok(devices)
}

/// `SND_MAX_CARDS` in the kernel. Past this, `snd_card_next` is not a card.
const MAX_CARDS: i32 = 32;

fn add_cards(alsa: Alsa, playback: bool, devices: &mut Vec<DeviceInfo>) -> bool {
    let mut saw = false;
    let mut card = -1i32;
    for _ in 0..MAX_CARDS {
        // SAFETY: `card` starts at -1 and is only advanced by `snd_card_next`.
        let rc = unsafe { (alsa.card_next)(&mut card) };
        if rc < 0 || card < 0 {
            break;
        }
        saw = true;
        add_one_card(alsa, card, playback, devices);
    }
    saw
}

fn add_one_card(alsa: Alsa, card: i32, playback: bool, devices: &mut Vec<DeviceInfo>) {
    let Ok(c_name) = CString::new(format!("hw:{card}")) else {
        return;
    };
    let mut ctl = null_mut();
    // SAFETY: `c_name` lives for the call. The guard closes the control handle.
    // This is not a PCM, so it does not switch a microphone on.
    let rc = unsafe { (alsa.ctl_open)(&mut ctl, c_name.as_ptr(), NONBLOCK) };
    if rc < 0 || ctl.is_null() {
        return;
    }
    let _ctl = CtlGuard { close: alsa.ctl_close, ctl };
    let (id, label) = card_id_and_name(alsa, ctl);
    let id = if id.is_empty() { card.to_string() } else { id };
    let mut info = null_mut();
    // SAFETY: the result is freed by the guard on every path.
    let malloc_rc = unsafe { (alsa.pcm_info_malloc)(&mut info) };
    if malloc_rc < 0 || info.is_null() {
        return;
    }
    let _info = ParamsGuard { free: alsa.pcm_info_free, ptr: info };
    let mut device = -1i32;
    for _ in 0..MAX_CARDS {
        // SAFETY: `device` starts at -1. A negative result or device ends the walk.
        let rc = unsafe { (alsa.pcm_next)(ctl, &mut device) };
        if rc < 0 || device < 0 {
            break;
        }
        let stream = if playback { STREAM_PLAYBACK } else { STREAM_CAPTURE };
        // SAFETY: `info` is the object just allocated. A failed query means
        // this direction does not exist. The PCM itself is not opened.
        let has = unsafe {
            (alsa.info_set_device)(info, device as u32);
            (alsa.info_set_subdevice)(info, 0);
            (alsa.info_set_stream)(info, stream);
            (alsa.ctl_pcm_info)(ctl, info) >= 0
        };
        if has {
            // SAFETY: `info` was just filled by `snd_ctl_pcm_info`. The name
            // points into that object, which the guard still owns.
            let pcm_name = copy_c(unsafe { (alsa.pcm_info_name)(info) });
            let title = card_and_device(&label, &pcm_name);
            push_device(alsa, format!("plughw:CARD={id},DEV={device}"), &title, playback, false, devices);
        }
    }
}

fn card_id_and_name(alsa: Alsa, ctl: *mut c_void) -> (String, String) {
    let mut info = null_mut();
    // SAFETY: the result is freed by the guard. `get_id` points into it.
    let rc = unsafe { (alsa.card_info_malloc)(&mut info) };
    if rc < 0 || info.is_null() {
        return (String::new(), String::new());
    }
    let _guard = ParamsGuard { free: alsa.card_info_free, ptr: info };
    // SAFETY: `info` is the object just allocated, and `ctl` is open.
    if unsafe { (alsa.card_info)(ctl, info) } < 0 {
        return (String::new(), String::new());
    }
    // SAFETY: both pointers are into `info`, which the guard still owns.
    let id = copy_c(unsafe { (alsa.card_id)(info) });
    let name = copy_c(unsafe { (alsa.card_name)(info) });
    (id, name)
}

fn copy_c(ptr: *const c_char) -> String {
    if ptr.is_null() {
        String::new()
    } else {
        // SAFETY: `ptr` is a C string returned by ALSA for an object we still hold.
        unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned()
    }
}

struct CtlGuard {
    close: PcmFn,
    ctl: *mut c_void,
}

impl Drop for CtlGuard {
    fn drop(&mut self) {
        if !self.ctl.is_null() {
            // SAFETY: `ctl` came from `snd_ctl_open` and has not been closed.
            unsafe { (self.close)(self.ctl) };
            self.ctl = null_mut();
        }
    }
}

/// One card that disappears makes `snd_device_name_hint` fail. That must not
/// empty the list: the control walk above already has the cards.
fn add_sound_servers(alsa: Alsa, playback: bool, devices: &mut Vec<DeviceInfo>) {
    let mut hints: *mut *mut c_void = null_mut();
    // SAFETY: on success the guard frees the array. On failure it is not ours.
    let rc = unsafe { (alsa.hint)(-1, c"pcm".as_ptr(), &mut hints) };
    if rc < 0 {
        return;
    }
    let _guard = HintGuard { alsa, hints };
    if hints.is_null() {
        return;
    }
    let mut index = 0usize;
    while index < 4_096 {
        // SAFETY: the array is NULL-terminated and `index` stops at the
        // terminator or at 4096. `free_hint` still releases the rest.
        let hint = unsafe { *hints.add(index) };
        if hint.is_null() {
            break;
        }
        index += 1;
        let name = take_hint(alsa, hint, c"NAME");
        let desc = take_hint(alsa, hint, c"DESC");
        let ioid = take_hint(alsa, hint, c"IOID");
        let Some(id) = name.filter(|id| hint_server(id)) else {
            continue;
        };
        if !serves(ioid.as_deref(), playback) {
            continue;
        }
        push_device(alsa, id, desc.as_deref().unwrap_or(""), playback, false, devices);
    }
}

/// Playback only, closed without starting. Capture is never opened here:
/// that can switch a microphone on. A card is enough when this open fails.
fn default_playback_exists(alsa: Alsa) -> bool {
    let mut pcm = null_mut();
    // SAFETY: the name is a literal. The guard closes the handle. Nothing is installed or started.
    let rc = unsafe { (alsa.open)(&mut pcm, c"default".as_ptr(), STREAM_PLAYBACK, NONBLOCK) };
    if rc >= 0 && !pcm.is_null() {
        let _guard = PcmGuard { alsa, pcm };
        return true;
    }
    !matches!(-rc, ENOENT | ENODEV | ENXIO)
}

fn push_device(alsa: Alsa, id: String, label: &str, playback: bool, is_default: bool, devices: &mut Vec<DeviceInfo>) {
    if devices.iter().any(|device| device.id == id) {
        return;
    }
    // Opening a capture device can switch a microphone on, and the control
    // interface carries no channel count and no rate. An input is listed as
    // 2 channels at 48000. An output is opened non-blocking only to read the
    // interval, then closed without starting it.
    let (channels, sample_rate) = if playback { probe_layout(alsa, &id).unwrap_or((2, 48_000.0)) } else { (2, 48_000.0) };
    devices.push(DeviceInfo { name: device_label(label, &id), is_default, id, channels, sample_rate });
}

struct HintGuard {
    alsa: Alsa,
    hints: *mut *mut c_void,
}

impl Drop for HintGuard {
    fn drop(&mut self) {
        if !self.hints.is_null() {
            // SAFETY: `hints` came from `snd_device_name_hint` and has not been freed.
            unsafe { (self.alsa.free_hint)(self.hints) };
            self.hints = null_mut();
        }
    }
}

fn take_hint(alsa: Alsa, hint: *const c_void, id: &CStr) -> Option<String> {
    // SAFETY: `hint` is one entry from the current hint list. The result is
    // a malloc'd C string, or null when the id is absent (IOID).
    let ptr = unsafe { (alsa.get_hint)(hint, id.as_ptr()) };
    if ptr.is_null() {
        return None;
    }
    // SAFETY: `ptr` is the non-null C string just returned by `get_hint`.
    let text = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned();
    // SAFETY: `ptr` is the malloc'd string just copied. `free` is libc free.
    unsafe { free(ptr.cast()) };
    Some(text)
}

fn probe_layout(alsa: Alsa, name: &str) -> Option<(u16, f64)> {
    let c_name = CString::new(name).ok()?;
    let mut pcm = null_mut();
    // SAFETY: `c_name` lives until this function returns. The guard closes
    // the handle. Hardware parameters are read and not installed.
    let rc = unsafe { (alsa.open)(&mut pcm, c_name.as_ptr(), STREAM_PLAYBACK, NONBLOCK) };
    if rc < 0 || pcm.is_null() {
        return None;
    }
    let _guard = PcmGuard { alsa, pcm };
    let mut params = null_mut();
    // SAFETY: the result is freed by the guard. Nothing is installed or started.
    let rc = unsafe { (alsa.hw_malloc)(&mut params) };
    if rc < 0 || params.is_null() {
        return None;
    }
    let _params = ParamsGuard { free: alsa.hw_free, ptr: params };
    let mut ch_min = 0u32;
    let mut ch_max = 0u32;
    let mut rate_min = 0u32;
    let mut rate_max = 0u32;
    let mut dir = 0i32;
    // SAFETY: `pcm` is open and `params` is a fresh object. Resampling stays
    // off, so the rate is the device's own. The channel count is whatever this
    // PCM accepts (a plug accepts 1 to 10000, so that is 2). Nothing is
    // installed or started, and the handle is closed after.
    let ok = unsafe {
        (alsa.hw_any)(pcm, params) >= 0 && {
            let _ = (alsa.set_resample)(pcm, params, 0);
            (alsa.channels_min)(params, &mut ch_min) >= 0
                && (alsa.channels_max)(params, &mut ch_max) >= 0
                && (alsa.rate_min)(params, &mut rate_min, &mut dir) >= 0
                && (alsa.rate_max)(params, &mut rate_max, &mut dir) >= 0
        }
    };
    if !ok {
        return None;
    }
    Some((own_channels(ch_min, ch_max), f64::from(own_rate(rate_min, rate_max))))
}

struct PcmGuard {
    alsa: Alsa,
    pcm: *mut c_void,
}

impl Drop for PcmGuard {
    fn drop(&mut self) {
        if !self.pcm.is_null() {
            // SAFETY: this handle was opened by `probe_layout` and not started.
            unsafe { (self.alsa.close)(self.pcm) };
            self.pcm = null_mut();
        }
    }
}

struct ParamsGuard {
    free: FreeFn,
    ptr: *mut c_void,
}

impl Drop for ParamsGuard {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            // SAFETY: `ptr` was allocated by the matching ALSA malloc.
            unsafe { (self.free)(self.ptr) };
            self.ptr = null_mut();
        }
    }
}

struct Limits {
    ch_min: u32,
    ch_max: u32,
    rate_min: u32,
    rate_max: u32,
}

struct Chosen {
    sample_format: SampleFormat,
    channels: u16,
    rate: u32,
    period: usize,
    buffer: usize,
}

struct Pending {
    alsa: Alsa,
    pcm: *mut c_void,
    stop_fd: i32,
    playback: bool,
    /// Restores the caller's error handler when the opening ends.
    _quiet: Quiet,
    format: StreamFormat,
    sample_format: SampleFormat,
    period: usize,
    channels: usize,
    buffer_frames: usize,
    slots: Vec<PollFd>,
    float_buf: Vec<f32>,
    i32_buf: Vec<i32>,
    i16_buf: Vec<i16>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        release(self.alsa, self.pcm, self.stop_fd);
        self.pcm = null_mut();
        self.stop_fd = -1;
    }
}

impl Pending {
    fn open(request: &StreamRequest, playback: bool) -> Result<Self, DeviceError> {
        let alsa = library()?;
        let quiet = Quiet::install(alsa);
        let default_device = request.device.is_none();
        let name = request.device.clone().unwrap_or_else(|| "default".to_string());
        let c_name = CString::new(name).map_err(|_| DeviceError::UnknownDevice)?;
        let stream = if playback { STREAM_PLAYBACK } else { STREAM_CAPTURE };
        let mut pcm = null_mut();
        // SAFETY: `c_name` stays alive for the call. On success the handle is
        // owned by the guard until this function moves it into `Pending`.
        let rc = unsafe { (alsa.open)(&mut pcm, c_name.as_ptr(), stream, NONBLOCK) };
        if rc < 0 || pcm.is_null() {
            return Err(error_from("snd_pcm_open", if rc < 0 { rc } else { -ENODEV }, default_device));
        }
        let mut guard = PcmGuard { alsa, pcm };
        let chosen = install_hw(alsa, pcm, request, default_device)?;
        install_sw(alsa, pcm, chosen.period, chosen.buffer, playback, default_device)?;
        // SAFETY: `pcm` is open. The count is checked before any descriptor is stored.
        let poll_count = unsafe { (alsa.poll_count)(pcm) };
        if !(1..=32).contains(&poll_count) {
            return Err(DeviceError::Os { call: "snd_pcm_poll_descriptors_count", code: poll_count });
        }
        let samples = chosen
            .period
            .checked_mul(usize::from(chosen.channels))
            .filter(|n| (1..=1_048_576).contains(n))
            .ok_or(DeviceError::Os { call: "snd_pcm_hw_params_get_period_size", code: -EINVAL })?;
        // SAFETY: eventfd(2). `Pending`'s drop closes it if this function fails later.
        let stop_fd = unsafe { eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK) };
        if stop_fd < 0 {
            return Err(DeviceError::Os { call: "eventfd", code: last_errno() });
        }
        let pcm = guard.pcm;
        guard.pcm = null_mut();
        let mut slots = vec![PollFd { fd: -1, events: 0, revents: 0 }; poll_count as usize + 1];
        slots[poll_count as usize] = PollFd { fd: stop_fd, events: POLLIN, revents: 0 };
        Ok(Self {
            alsa,
            pcm,
            stop_fd,
            playback,
            _quiet: quiet,
            format: StreamFormat { sample_rate: f64::from(chosen.rate), channels: chosen.channels, max_frames: u32::try_from(chosen.period).unwrap_or(1) },
            sample_format: chosen.sample_format,
            period: chosen.period,
            channels: usize::from(chosen.channels),
            buffer_frames: chosen.buffer,
            slots,
            float_buf: vec![0.0; samples],
            i32_buf: if chosen.sample_format == SampleFormat::S32 { vec![0; samples] } else { Vec::new() },
            i16_buf: if chosen.sample_format == SampleFormat::S16 { vec![0; samples] } else { Vec::new() },
        })
    }

    fn prefill(&self, default_device: bool) -> Result<(), DeviceError> {
        let ptr = match self.sample_format {
            SampleFormat::Float => self.float_buf.as_ptr().cast(),
            SampleFormat::S32 => self.i32_buf.as_ptr().cast(),
            SampleFormat::S16 => self.i16_buf.as_ptr().cast(),
        };
        let mut filled = 0usize;
        while filled < self.buffer_frames {
            let chunk = (self.buffer_frames - filled).min(self.period);
            // SAFETY: `ptr` addresses `chunk` frames of the zeroed buffer,
            // which is at least one period long.
            let wrote = unsafe { (self.alsa.writei)(self.pcm, ptr, chunk) };
            if wrote < 0 {
                if wrote == -(EAGAIN as isize) {
                    break;
                }
                return Err(error_from("snd_pcm_writei", wrote as i32, default_device));
            }
            if wrote == 0 {
                break;
            }
            filled += wrote as usize;
        }
        Ok(())
    }

    fn start(&self, default_device: bool) -> Result<(), DeviceError> {
        if self.running_or_started(default_device)? {
            return Ok(());
        }
        // An underrun between the prefill (which starts the device once the
        // threshold is crossed) and this call. `prepare` clears the buffer,
        // so the silence has to be written again: playback `start` on an
        // empty buffer answers -EPIPE.
        // SAFETY: `pcm` is the handle we own. No audio thread is using it yet.
        let prepared = unsafe {
            (self.alsa.recover)(self.pcm, -EPIPE, 1) >= 0 && {
                let state = (self.alsa.state)(self.pcm);
                state == STATE_PREPARED || state == STATE_RUNNING || (self.alsa.prepare)(self.pcm) == 0
            }
        };
        if !prepared {
            return Err(error_from("snd_pcm_start", -EPIPE, default_device));
        }
        // SAFETY: same handle. Already running means recover left it playing.
        if unsafe { (self.alsa.state)(self.pcm) } == STATE_RUNNING {
            return Ok(());
        }
        // Silence fills a playback buffer. An input has nothing to write.
        if self.playback {
            self.prefill(default_device)?;
        }
        if self.running_or_started(default_device)? {
            Ok(())
        } else {
            Err(error_from("snd_pcm_start", -EPIPE, default_device))
        }
    }

    /// `Ok(true)` when the device is running. `Ok(false)` when it underran
    /// and the caller should prepare and try once more.
    fn running_or_started(&self, default_device: bool) -> Result<bool, DeviceError> {
        // SAFETY: `pcm` is configured. Already running means the prefill
        // crossed the start threshold, so `start` itself may refuse.
        let rc = unsafe { (self.alsa.start)(self.pcm) };
        // SAFETY: `pcm` is the handle just started, or still the one we own.
        let state = unsafe { (self.alsa.state)(self.pcm) };
        if rc == 0 || state == STATE_RUNNING {
            Ok(true)
        } else if rc == -EPIPE || state == STATE_XRUN {
            Ok(false)
        } else {
            Err(error_from("snd_pcm_start", rc, default_device))
        }
    }

    fn into_stream(mut self, playback: bool, output: Option<OutputSide>, input: Option<InputSide>, status: Arc<Status>) -> Result<(Stream, StreamFormat), DeviceError> {
        let format = self.format;
        let alsa = self.alsa;
        let pcm = self.pcm;
        let stop_fd = self.stop_fd;
        self.pcm = null_mut();
        self.stop_fd = -1;
        let io = Io {
            playback,
            channels: self.channels,
            period: self.period,
            sample_format: self.sample_format,
            float_buf: std::mem::take(&mut self.float_buf),
            i32_buf: std::mem::take(&mut self.i32_buf),
            i16_buf: std::mem::take(&mut self.i16_buf),
            pending_left: 0,
            lost_suspend: false,
            output,
            input,
        };
        let slots = std::mem::take(&mut self.slots);
        // A raw pointer is not `Send`. The audio thread is the only user of
        // this address. It closes the PCM when it leaves; `Stream` does not.
        let pcm_bits = pcm as usize;
        let spawned = std::thread::Builder::new().name("alsa-pcm".into()).spawn(move || {
            let pcm = pcm_bits as *mut c_void;
            // Declared first so it drops after `run`: the callback is freed,
            // then the PCM is closed. That still happens when the callback
            // drops the stream, because that path never runs `Stream::drop`.
            let close_pcm = PcmRelease { alsa, pcm: pcm_bits };
            let mut run = Running { alsa, pcm, stop_fd, slots, io, status };
            pump(&mut run);
            drop(run);
            drop(close_pcm);
        });
        match spawned {
            Ok(thread) => Ok((Stream { thread: Some(thread), stop_fd }, format)),
            Err(error) => {
                release(alsa, pcm, stop_fd);
                Err(DeviceError::Os { call: "pthread_create", code: error.raw_os_error().unwrap_or(ENOMEM) })
            }
        }
    }
}

fn release(alsa: Alsa, pcm: *mut c_void, stop_fd: i32) {
    if !pcm.is_null() {
        // SAFETY: the caller owns this handle and no audio thread is using it.
        unsafe {
            (alsa.drop)(pcm);
            (alsa.close)(pcm);
        }
    }
    if stop_fd >= 0 {
        // SAFETY: the caller owns this eventfd and nothing is polling it.
        unsafe {
            let _ = close(stop_fd);
        }
    }
}

fn install_hw(alsa: Alsa, pcm: *mut c_void, request: &StreamRequest, default_device: bool) -> Result<Chosen, DeviceError> {
    let mut params = null_mut();
    // SAFETY: malloc's result is freed by the guard on every path.
    let rc = unsafe { (alsa.hw_malloc)(&mut params) };
    if rc < 0 || params.is_null() {
        return Err(error_from("snd_pcm_hw_params_malloc", if rc < 0 { rc } else { -ENOMEM }, default_device));
    }
    let _guard = ParamsGuard { free: alsa.hw_free, ptr: params };
    // SAFETY: `pcm` is open and `params` is a fresh hardware-parameter object.
    // `hw_any` is called twice: once to read the device's own rate with
    // resampling off, then again so the installed request can turn it on.
    unsafe { check((alsa.hw_any)(pcm, params), "snd_pcm_hw_params_any", default_device)? };
    // SAFETY: same objects. Resampling stays off while the device's own rate is read.
    unsafe {
        let _ = (alsa.set_resample)(pcm, params, 0);
    }
    let limits = read_limits(alsa, params, default_device)?;
    // SAFETY: `hw_any` clears the space so the installed request can turn resampling on.
    unsafe { check((alsa.hw_any)(pcm, params), "snd_pcm_hw_params_any", default_device)? };
    // SAFETY: `params` is the space about to be installed. `1` turns resampling on.
    unsafe { check((alsa.set_resample)(pcm, params, 1), "snd_pcm_hw_params_set_rate_resample", default_device)? };
    // SAFETY: interleaved access matches the buffers this file writes and reads.
    unsafe { check((alsa.set_access)(pcm, params, ACCESS_RW_INTERLEAVED), "snd_pcm_hw_params_set_access", default_device)? };
    let sample_format = set_sample_format(alsa, pcm, params, default_device)?;
    let channels = own_channels(limits.ch_min, limits.ch_max);
    // SAFETY: `channels` is inside the interval read above, or the fallback of 2.
    unsafe { check((alsa.set_channels)(pcm, params, u32::from(channels)), "snd_pcm_hw_params_set_channels", default_device)? };
    let rate = match request.sample_rate {
        Some(rate) => {
            let hz = rate_hz(rate).ok_or(DeviceError::FormatRefused)?;
            // SAFETY: dir 0 asks for this exact rate. A refusal is `FormatRefused`.
            let rc = unsafe { (alsa.set_rate)(pcm, params, hz, 0) };
            if rc < 0 {
                return Err(DeviceError::FormatRefused);
            }
            hz
        }
        None => {
            let hz = own_rate(limits.rate_min, limits.rate_max);
            // SAFETY: `hz` is the device's own rate from the interval read above.
            unsafe { check((alsa.set_rate)(pcm, params, hz, 0), "snd_pcm_hw_params_set_rate", default_device)? };
            hz
        }
    };
    let mut period = period_frames(request.block_frames, rate) as usize;
    let mut dir = 0i32;
    // SAFETY: the block size is a wish. A device that refuses it keeps its own period.
    unsafe {
        let _ = (alsa.set_period_near)(pcm, params, &mut period, &mut dir);
    }
    let mut periods = 3u32;
    dir = 0;
    // SAFETY: three periods is a wish. A refusal leaves the device's own buffer.
    unsafe {
        let _ = (alsa.set_periods_near)(pcm, params, &mut periods, &mut dir);
    }
    // SAFETY: `params` is complete. This installs it on `pcm`.
    unsafe { check((alsa.hw_install)(pcm, params), "snd_pcm_hw_params", default_device)? };
    let mut got_period = 0usize;
    dir = 0;
    // SAFETY: `params` is the installed configuration. The sizes are checked before use.
    unsafe { check((alsa.get_period)(params, &mut got_period, &mut dir), "snd_pcm_hw_params_get_period_size", default_device)? };
    let mut buffer = 0usize;
    // SAFETY: same installed configuration.
    unsafe { check((alsa.get_buffer)(params, &mut buffer), "snd_pcm_hw_params_get_buffer_size", default_device)? };
    if !(1..=131_072).contains(&got_period) || buffer < got_period || buffer > 1_048_576 {
        return Err(DeviceError::Os { call: "snd_pcm_hw_params_get_period_size", code: -EINVAL });
    }
    Ok(Chosen { sample_format, channels, rate, period: got_period, buffer })
}

fn read_limits(alsa: Alsa, params: *mut c_void, default_device: bool) -> Result<Limits, DeviceError> {
    let mut ch_min = 0u32;
    let mut ch_max = 0u32;
    let mut rate_min = 0u32;
    let mut rate_max = 0u32;
    let mut dir = 0i32;
    // SAFETY: `params` holds a configuration space filled by `hw_params_any`.
    unsafe {
        check((alsa.channels_min)(params, &mut ch_min), "snd_pcm_hw_params_get_channels_min", default_device)?;
        check((alsa.channels_max)(params, &mut ch_max), "snd_pcm_hw_params_get_channels_max", default_device)?;
        check((alsa.rate_min)(params, &mut rate_min, &mut dir), "snd_pcm_hw_params_get_rate_min", default_device)?;
        check((alsa.rate_max)(params, &mut rate_max, &mut dir), "snd_pcm_hw_params_get_rate_max", default_device)?;
    }
    Ok(Limits { ch_min, ch_max, rate_min, rate_max })
}

fn set_sample_format(alsa: Alsa, pcm: *mut c_void, params: *mut c_void, default_device: bool) -> Result<SampleFormat, DeviceError> {
    // SAFETY: `test_format` does not change the configuration space.
    let (float_ok, s32_ok, s16_ok) = unsafe {
        (
            (alsa.test_format)(pcm, params, alsa_format(SampleFormat::Float)) == 0,
            (alsa.test_format)(pcm, params, alsa_format(SampleFormat::S32)) == 0,
            (alsa.test_format)(pcm, params, alsa_format(SampleFormat::S16)) == 0,
        )
    };
    let format = choose_format(float_ok, s32_ok, s16_ok).ok_or(DeviceError::Os { call: "snd_pcm_hw_params_set_format", code: -EINVAL })?;
    // SAFETY: `test_format` just accepted this format.
    check(unsafe { (alsa.set_format)(pcm, params, alsa_format(format)) }, "snd_pcm_hw_params_set_format", default_device)?;
    Ok(format)
}

fn install_sw(alsa: Alsa, pcm: *mut c_void, period: usize, buffer: usize, playback: bool, default_device: bool) -> Result<(), DeviceError> {
    let mut params = null_mut();
    // SAFETY: the result is freed by the guard on every path.
    let rc = unsafe { (alsa.sw_malloc)(&mut params) };
    if rc < 0 || params.is_null() {
        return Err(error_from("snd_pcm_sw_params_malloc", if rc < 0 { rc } else { -ENOMEM }, default_device));
    }
    let _guard = ParamsGuard { free: alsa.sw_free, ptr: params };
    // SAFETY: hardware parameters are already installed on `pcm`.
    unsafe {
        check((alsa.sw_current)(pcm, params), "snd_pcm_sw_params_current", default_device)?;
        check((alsa.set_avail_min)(pcm, params, period.min(buffer)), "snd_pcm_sw_params_set_avail_min", default_device)?;
        let start_at = if playback { start_threshold(buffer, period) } else { 1 };
        check((alsa.set_start_threshold)(pcm, params, start_at), "snd_pcm_sw_params_set_start_threshold", default_device)?;
        check((alsa.sw_install)(pcm, params), "snd_pcm_sw_params", default_device)?;
    }
    Ok(())
}

pub(crate) fn open_output(request: &StreamRequest, status: Arc<Status>, build: BuildOutput<'_>) -> Result<(Stream, StreamFormat), DeviceError> {
    let pending = Pending::open(request, true)?;
    let side = build(pending.format);
    let default_device = request.device.is_none();
    pending.prefill(default_device)?;
    pending.start(default_device)?;
    pending.into_stream(true, Some(side), None, status)
}

pub(crate) fn open_input(request: &StreamRequest, status: Arc<Status>, build: BuildInput<'_>) -> Result<(Stream, StreamFormat), DeviceError> {
    let pending = Pending::open(request, false)?;
    let side = build(pending.format);
    pending.start(request.device.is_none())?;
    pending.into_stream(false, None, Some(side), status)
}

struct Io {
    playback: bool,
    channels: usize,
    period: usize,
    sample_format: SampleFormat,
    float_buf: Vec<f32>,
    i32_buf: Vec<i32>,
    i16_buf: Vec<i16>,
    /// Frames at the end of the rendered block the device has not accepted.
    pending_left: usize,
    /// One suspend is one glitch, however many times resume is retried.
    lost_suspend: bool,
    output: Option<OutputSide>,
    input: Option<InputSide>,
}

struct Running {
    alsa: Alsa,
    pcm: *mut c_void,
    stop_fd: i32,
    slots: Vec<PollFd>,
    io: Io,
    status: Arc<Status>,
}

enum Wake {
    Stop,
    Audio,
    Xrun,
    Suspended,
    Gone,
    Idle,
    Retry,
}

fn pump(run: &mut Running) {
    // This thread's handler. `library` set it on the thread that opened the device.
    hush(run.alsa);
    try_fifo();
    let mut failures = 0u32;
    loop {
        // A callback that drops its stream stops the status and does not run
        // `Stream::drop`, so the stop event is never written. Leave anyway,
        // then the thread frees the callback and closes the PCM.
        if !run.status.is_running() {
            break;
        }
        match wait(run) {
            Wake::Stop => break,
            Wake::Idle => continue,
            Wake::Gone => {
                run.status.stop();
                break;
            }
            Wake::Retry => {
                if give_up(&mut failures, &run.status) {
                    break;
                }
            }
            Wake::Xrun => {
                if !note_glitch(run, &mut failures) {
                    break;
                }
            }
            Wake::Suspended => {
                if !note_suspend(run, &mut failures) {
                    break;
                }
            }
            Wake::Audio => match transfer(run) {
                Wake::Audio => {
                    failures = 0;
                    run.io.lost_suspend = false;
                }
                Wake::Stop => break,
                // A short write kept its tail. That is not one of the eight.
                Wake::Idle => {}
                Wake::Gone => {
                    run.status.stop();
                    break;
                }
                Wake::Xrun => {
                    if !note_glitch(run, &mut failures) {
                        break;
                    }
                }
                Wake::Suspended => {
                    if !note_suspend(run, &mut failures) {
                        break;
                    }
                }
                Wake::Retry => {
                    if give_up(&mut failures, &run.status) {
                        break;
                    }
                }
            },
        }
    }
}

fn note_glitch(run: &mut Running, failures: &mut u32) -> bool {
    run.status.glitch();
    drop_unwritten(run);
    if !recover(run, -EPIPE) {
        run.status.stop();
        return false;
    }
    !give_up(failures, &run.status)
}

fn note_suspend(run: &mut Running, failures: &mut u32) -> bool {
    if !run.io.lost_suspend {
        run.status.glitch();
        run.io.lost_suspend = true;
    }
    drop_unwritten(run);
    match resume(run) {
        Wake::Stop => false,
        Wake::Gone => {
            run.status.stop();
            false
        }
        // `-EAGAIN` is the hardware still waking. It is not one of the eight.
        // Any other resume that never reaches a transfer still counts, so a
        // suspend that comes straight back cannot spin.
        Wake::Idle => true,
        _ => !give_up(failures, &run.status),
    }
}

/// The rest never reached ALSA's buffer. An underrun already left a gap, so
/// it is dropped and not played late.
fn drop_unwritten(run: &mut Running) {
    run.io.pending_left = 0;
}

fn give_up(failures: &mut u32, status: &Status) -> bool {
    *failures += 1;
    if *failures >= FAILURE_LIMIT {
        status.stop();
        true
    } else {
        false
    }
}

fn wait(run: &mut Running) -> Wake {
    let room = run.slots.len().saturating_sub(1);
    if room == 0 || room > 32 {
        return Wake::Retry;
    }
    // SAFETY: `slots` has `room` entries for the PCM plus one for the stop fd.
    // `poll_fill` writes at most `room` entries.
    let filled = unsafe { (run.alsa.poll_fill)(run.pcm, run.slots.as_mut_ptr(), u32::try_from(room).unwrap_or(0)) };
    if filled < 0 {
        return Wake::Retry;
    }
    let Ok(filled) = usize::try_from(filled) else {
        return Wake::Retry;
    };
    if filled > room {
        return Wake::Retry;
    }
    let Some(stop) = run.slots.get_mut(filled) else {
        return Wake::Retry;
    };
    *stop = PollFd { fd: run.stop_fd, events: POLLIN, revents: 0 };
    // SAFETY: `filled + 1` entries are initialised. Timeout -1 waits until the
    // PCM or the stop fd is ready, so a drop does not wait out a period.
    let ready = unsafe { poll(run.slots.as_mut_ptr(), filled + 1, -1) };
    if ready < 0 {
        return if last_errno() == EINTR { Wake::Idle } else { Wake::Retry };
    }
    let stop_ready = run.slots.get(filled).is_some_and(|slot| slot.revents & POLLIN != 0);
    if stop_ready {
        return Wake::Stop;
    }
    let mut revents = 0u16;
    // SAFETY: the first `filled` entries are the descriptors just written for this PCM.
    let rc = unsafe { (run.alsa.poll_revents)(run.pcm, run.slots.as_mut_ptr(), u32::try_from(filled).unwrap_or(0), &mut revents) };
    if rc < 0 {
        return Wake::Retry;
    }
    if revents & ((POLLERR as u16) | (POLLHUP as u16)) != 0 {
        // SAFETY: `pcm` belongs to this thread until the stop event.
        let state = unsafe { (run.alsa.state)(run.pcm) };
        if state == STATE_DISCONNECTED {
            return Wake::Gone;
        }
        if state == STATE_XRUN {
            return Wake::Xrun;
        }
        if state == STATE_SUSPENDED {
            return Wake::Suspended;
        }
    }
    poll_wake(revents, run.io.playback)
}

fn transfer(run: &mut Running) -> Wake {
    if run.io.playback { play(run) } else { capture(run) }
}

fn play(run: &mut Running) -> Wake {
    // The tail of the last block goes out before a new one is rendered.
    if run.io.pending_left > 0 {
        match write_pending(run) {
            Sent::Done => {}
            Sent::Later => return wait_for_space(run),
            Sent::Err(code) => return classify(code),
        }
    }
    if !render_block(run) {
        return Wake::Retry;
    }
    run.io.pending_left = run.io.period;
    match write_pending(run) {
        Sent::Done => Wake::Audio,
        Sent::Later => wait_for_space(run),
        Sent::Err(code) => classify(code),
    }
}

fn render_block(run: &mut Running) -> bool {
    let samples = run.io.period.saturating_mul(run.io.channels);
    let format = run.io.sample_format;
    let Io { output, float_buf, i32_buf, i16_buf, .. } = &mut run.io;
    let Some(floats) = float_buf.get_mut(..samples) else {
        return false;
    };
    if let Some(side) = output.as_mut() {
        side.render(floats);
    }
    match format {
        SampleFormat::Float => true,
        SampleFormat::S32 => {
            let Some(dst) = i32_buf.get_mut(..samples) else {
                return false;
            };
            convert_f32_to_i32(floats, dst);
            true
        }
        SampleFormat::S16 => {
            let Some(dst) = i16_buf.get_mut(..samples) else {
                return false;
            };
            convert_f32_to_i16(floats, dst);
            true
        }
    }
}

fn capture(run: &mut Running) -> Wake {
    let samples = run.io.period.saturating_mul(run.io.channels);
    let period = run.io.period;
    let channels = run.io.channels;
    let bytes = frame_bytes(&run.io);
    let format = run.io.sample_format;
    let ptr: *mut u8 = match format {
        SampleFormat::Float => {
            if run.io.float_buf.len() < samples {
                return Wake::Retry;
            }
            run.io.float_buf.as_mut_ptr().cast()
        }
        SampleFormat::S32 => {
            if run.io.i32_buf.len() < samples {
                return Wake::Retry;
            }
            run.io.i32_buf.as_mut_ptr().cast()
        }
        SampleFormat::S16 => {
            if run.io.i16_buf.len() < samples {
                return Wake::Retry;
            }
            run.io.i16_buf.as_mut_ptr().cast()
        }
    };
    let read = read_frames(run, ptr, period, bytes);
    if read > 0 {
        let got = usize::try_from(read).unwrap_or(0).saturating_mul(channels).min(samples);
        if format != SampleFormat::Float {
            let Io { float_buf, i32_buf, i16_buf, .. } = &mut run.io;
            if let Some(dst) = float_buf.get_mut(..got) {
                match format {
                    SampleFormat::S32 => {
                        let n = got.min(i32_buf.len());
                        convert_i32_to_f32(&i32_buf[..n], &mut dst[..n]);
                    }
                    SampleFormat::S16 => {
                        let n = got.min(i16_buf.len());
                        convert_i16_to_f32(&i16_buf[..n], &mut dst[..n]);
                    }
                    SampleFormat::Float => {}
                }
            }
        }
        if let Some(input) = run.io.input.as_mut() {
            if let Some(buf) = run.io.float_buf.get(..got) {
                input.deliver(buf);
            }
        }
    }
    classify(read)
}

fn frame_bytes(io: &Io) -> usize {
    io.channels.saturating_mul(bytes_per_sample(io.sample_format))
}

enum Sent {
    Done,
    /// `snd_pcm_writei` returned 0 or `-EAGAIN`. The tail stays for the next wake.
    Later,
    Err(isize),
}

fn write_pending(run: &mut Running) -> Sent {
    let bytes = frame_bytes(&run.io);
    let ptr: *const u8 = match run.io.sample_format {
        SampleFormat::Float => run.io.float_buf.as_ptr().cast(),
        SampleFormat::S32 => run.io.i32_buf.as_ptr().cast(),
        SampleFormat::S16 => run.io.i16_buf.as_ptr().cast(),
    };
    while run.io.pending_left > 0 {
        let done = run.io.period - run.io.pending_left;
        let step = done.saturating_mul(bytes);
        // SAFETY: the rendered block is `period` frames. `done` is how many of
        // them the device already accepted, so the rest starts inside the block.
        let wrote = unsafe { (run.alsa.writei)(run.pcm, ptr.add(step).cast(), run.io.pending_left) };
        if wrote == 0 || wrote == -(EAGAIN as isize) {
            return Sent::Later;
        }
        if wrote < 0 {
            return Sent::Err(wrote);
        }
        let n = wrote as usize;
        if n > run.io.pending_left {
            return Sent::Later;
        }
        run.io.pending_left -= n;
    }
    Sent::Done
}

/// One millisecond on the stop descriptor. The PCM poll is already ready, so
/// waiting on it would spin. 0 and `-EAGAIN` are not a glitch and not a failure.
fn wait_for_space(run: &Running) -> Wake {
    let mut slot = PollFd { fd: run.stop_fd, events: POLLIN, revents: 0 };
    // SAFETY: one pollfd, the stop eventfd this thread owns. Timeout is 1 ms.
    let _ = unsafe { poll(&mut slot, 1, 1) };
    if slot.revents & POLLIN != 0 { Wake::Stop } else { Wake::Idle }
}

fn read_frames(run: &Running, data: *mut u8, frames: usize, frame_bytes: usize) -> isize {
    let mut done = 0usize;
    while done < frames {
        let step = done.saturating_mul(frame_bytes);
        // SAFETY: `data` covers `frames` frames of `frame_bytes` bytes, and
        // `done` stays below `frames`. `pcm` belongs to this thread.
        let read = unsafe { (run.alsa.readi)(run.pcm, data.add(step).cast(), frames - done) };
        if read < 0 {
            return if done == 0 { read } else { isize::try_from(done).unwrap_or(0) };
        }
        let Ok(read) = usize::try_from(read) else {
            return if done == 0 { -(EAGAIN as isize) } else { isize::try_from(done).unwrap_or(0) };
        };
        if read == 0 || read > frames - done {
            return if done == 0 { -(EAGAIN as isize) } else { isize::try_from(done).unwrap_or(0) };
        }
        done += read;
        if done > 0 {
            return isize::try_from(done).unwrap_or(0);
        }
    }
    isize::try_from(done).unwrap_or(0)
}

fn classify(code: isize) -> Wake {
    if code > 0 {
        Wake::Audio
    } else if code == -(EPIPE as isize) {
        Wake::Xrun
    } else if code == -(ESTRPIPE as isize) {
        Wake::Suspended
    } else if code == -(ENODEV as isize) {
        Wake::Gone
    } else {
        Wake::Retry
    }
}

fn recover(run: &Running, err: i32) -> bool {
    // SAFETY: `pcm` belongs to this thread. `snd_pcm_recover` already prepares
    // an underrun, so a second prepare runs only when the state is neither
    // running nor prepared. A capture device then has to be started: in
    // `PREPARED` it collects nothing, and `poll` waits for samples that never come.
    unsafe {
        if (run.alsa.recover)(run.pcm, err, 1) < 0 {
            return false;
        }
        let state = (run.alsa.state)(run.pcm);
        if state == STATE_RUNNING {
            return true;
        }
        if state != STATE_PREPARED && (run.alsa.prepare)(run.pcm) != 0 {
            return false;
        }
    }
    after_prepare(run)
}

/// `prepare` has left the device in `PREPARED`, or just did. Start a capture.
fn after_prepare(run: &Running) -> bool {
    if !capture_needs_start(run.io.playback) {
        return true;
    }
    // SAFETY: `pcm` belongs to this thread and is prepared.
    unsafe {
        let rc = (run.alsa.start)(run.pcm);
        rc == 0 || (run.alsa.state)(run.pcm) == STATE_RUNNING
    }
}

fn prepare_for_transfer(run: &Running) -> bool {
    // SAFETY: `pcm` belongs to this thread.
    let prepared = unsafe { (run.alsa.prepare)(run.pcm) } == 0;
    prepared && after_prepare(run)
}

fn resume(run: &Running) -> Wake {
    // SAFETY: `pcm` belongs to this thread. A suspended device is resumed here.
    let rc = unsafe { (run.alsa.resume)(run.pcm) };
    if rc == -EAGAIN {
        let mut slot = PollFd { fd: run.stop_fd, events: POLLIN, revents: 0 };
        // SAFETY: one pollfd, our eventfd. A short wait lets a drop interrupt
        // a suspend without spinning. `-EAGAIN` is not counted.
        let _ = unsafe { poll(&mut slot, 1, 100) };
        if slot.revents & POLLIN != 0 {
            return Wake::Stop;
        }
        return if resume_again_counts(rc) { Wake::Retry } else { Wake::Idle };
    }
    if rc == -ENODEV {
        return Wake::Gone;
    }
    if rc == 0 {
        // SAFETY: a running device answers -EBUSY to prepare. A plugin may
        // return 0 from resume and stay unprepared, and that one does need it.
        let state = unsafe { (run.alsa.state)(run.pcm) };
        if state == STATE_RUNNING {
            return Wake::Audio;
        }
        if state == STATE_PREPARED {
            return if after_prepare(run) { Wake::Audio } else { Wake::Retry };
        }
    }
    // `-ENOSYS` means this driver cannot resume. A plugin may also return 0
    // and stay unprepared. `prepare` covers both. `snd_pcm_recover` of
    // `-ESTRPIPE` waits a second at a time and does not listen for the stop event.
    if rc == -ENOSYS || rc == 0 || rc < 0 {
        if prepare_for_transfer(run) { Wake::Audio } else { Wake::Retry }
    } else {
        Wake::Retry
    }
}

fn try_fifo() {
    // SAFETY: pid 0 is this thread (sched_setscheduler(2)). A failure leaves
    // the normal scheduler in place.
    let min = unsafe { sched_get_priority_min(SCHED_FIFO) };
    if min < 0 {
        return;
    }
    let param = SchedParam { priority: min };
    // SAFETY: pid 0 is this thread, and `param` is the lowest FIFO priority.
    // `SCHED_RESET_ON_FORK` stops a thread or program the callback starts from
    // inheriting that policy. A failure leaves the normal scheduler in place.
    unsafe {
        let _ = sched_setscheduler(0, SCHED_FIFO | SCHED_RESET_ON_FORK, &param);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alsa_error_codes_follow_errno_h() {
        // asm-generic/errno-base.h: EBUSY 16, EACCES 13, EPERM 1, ENOENT 2,
        // ENODEV 19, ENXIO 6, EINVAL 22. ALSA returns the negative value.
        assert_eq!(error_from("snd_pcm_open", -16, true), DeviceError::Busy);
        assert_eq!(error_from("snd_pcm_open", -16, false), DeviceError::Busy);
        assert_eq!(error_from("snd_pcm_open", -13, false), DeviceError::NotAllowed);
        assert_eq!(error_from("snd_pcm_open", -1, true), DeviceError::NotAllowed);
        assert_eq!(error_from("snd_pcm_open", -2, false), DeviceError::UnknownDevice);
        assert_eq!(error_from("snd_pcm_open", -19, false), DeviceError::UnknownDevice);
        assert_eq!(error_from("snd_pcm_open", -6, false), DeviceError::UnknownDevice);
        assert_eq!(error_from("snd_pcm_open", -2, true), DeviceError::NoDevice);
        assert_eq!(error_from("snd_pcm_open", -19, true), DeviceError::NoDevice);
        assert_eq!(error_from("snd_pcm_open", -6, true), DeviceError::NoDevice);
        assert_eq!(error_from("snd_pcm_open", -22, true), DeviceError::Os { call: "snd_pcm_open", code: -22 });
    }

    #[test]
    fn the_list_keeps_default_plughw_and_sound_servers() {
        assert!(listed_pcm("default"));
        assert!(listed_pcm("plughw:CARD=PCH,DEV=0"));
        assert!(listed_pcm("pulse"));
        assert!(listed_pcm("pipewire"));
        assert!(listed_pcm("jack"));
        assert!(!listed_pcm("null"));
        assert!(!listed_pcm("surround51:CARD=PCH,DEV=0"));
        assert!(!listed_pcm("front:CARD=PCH,DEV=0"));
        assert!(!listed_pcm("rear:CARD=PCH,DEV=0"));
        assert!(!listed_pcm("dmix:CARD=PCH,DEV=0"));
        assert!(!listed_pcm("dsnoop:CARD=PCH,DEV=0"));
        assert!(!listed_pcm("iec958:CARD=PCH,DEV=0"));
        assert!(!listed_pcm("hw:CARD=PCH,DEV=0"));
        assert!(!listed_pcm("sysdefault:CARD=PCH"));
    }

    #[test]
    fn a_missing_ioid_serves_both_directions() {
        assert!(serves(None, true) && serves(None, false));
        assert!(serves(Some("Output"), true) && !serves(Some("Output"), false));
        assert!(serves(Some("Input"), false) && !serves(Some("Input"), true));
    }

    #[test]
    fn hints_contribute_only_sound_servers() {
        assert!(hint_server("pipewire"));
        assert!(hint_server("pulse"));
        assert!(hint_server("jack"));
        assert!(!hint_server("default"));
        assert!(!hint_server("default:CARD=PCH"));
        assert!(!hint_server("plughw:CARD=PCH,DEV=0"));
        assert!(!hint_server("front:CARD=PCH,DEV=0"));
        assert!(!hint_server("null"));
    }

    #[test]
    fn a_card_device_is_named_card_then_device() {
        assert_eq!(card_and_device("HDA Intel PCH", "HDMI 0"), "HDA Intel PCH, HDMI 0");
        assert_eq!(card_and_device("HDA Intel PCH", ""), "HDA Intel PCH");
    }

    #[test]
    fn the_label_is_the_first_line_of_the_description() {
        let desc = "HDA Intel PCH, ALC892 Analog\nHardware device with all software conversions";
        assert_eq!(device_label(desc, "plughw:CARD=PCH,DEV=0"), "HDA Intel PCH, ALC892 Analog");
        assert_eq!(device_label("", "default"), "default");
    }

    #[test]
    fn the_devices_own_rate_is_its_single_value_or_48000() {
        assert_eq!(own_rate(48_000, 48_000), 48_000);
        assert_eq!(own_rate(44_100, 44_100), 44_100);
        assert_eq!(own_rate(44_100, 96_000), 48_000);
        assert_eq!(own_rate(8_000, 16_000), 16_000);
        assert_eq!(own_rate(88_200, 192_000), 88_200);
    }

    #[test]
    fn channels_are_two_when_the_device_allows_two() {
        assert_eq!(own_channels(2, 2), 2);
        assert_eq!(own_channels(1, 8), 2);
        assert_eq!(own_channels(6, 8), 6);
        assert_eq!(own_channels(1, 1), 1);
    }

    #[test]
    fn ten_milliseconds_is_the_period_when_none_was_asked() {
        assert_eq!(period_frames(None, 48_000), 480);
        assert_eq!(period_frames(None, 44_100), 441);
        assert_eq!(period_frames(Some(256), 48_000), 256);
    }

    #[test]
    fn native_float_is_preferred_to_s32_and_s16() {
        assert_eq!(choose_format(true, true, true), Some(SampleFormat::Float));
        assert_eq!(choose_format(false, true, true), Some(SampleFormat::S32));
        assert_eq!(choose_format(false, false, true), Some(SampleFormat::S16));
        assert_eq!(choose_format(false, false, false), None);
        // pcm.h: S8 = 0, so S16_LE is 2, S32_LE is 10 and FLOAT_LE is 14.
        assert_eq!(FORMAT_S16_LE, 2);
        assert_eq!(FORMAT_S32_LE, 10);
        assert_eq!(FORMAT_FLOAT_LE, 14);
        let float = if cfg!(target_endian = "little") { 14 } else { 15 };
        assert_eq!(alsa_format(SampleFormat::Float), float);
    }

    #[test]
    fn full_scale_float_is_the_largest_integer() {
        assert_eq!(f32_to_i16(0.0), 0);
        assert_eq!(f32_to_i16(1.0), 32_767);
        assert_eq!(f32_to_i16(-1.0), -32_767);
        assert_eq!(f32_to_i16(2.0), 32_767);
        assert_eq!(f32_to_i16(f32::NAN), 0);
        assert_eq!(f32_to_i16(0.5), 16_384);
        assert_eq!(f32_to_i32(0.0), 0);
        assert_eq!(f32_to_i32(1.0), 2_147_483_647);
        assert_eq!(f32_to_i32(-1.0), -2_147_483_647);
        assert_eq!(i16_to_f32(0), 0.0);
        assert_eq!(i16_to_f32(-32_768), -1.0);
        assert_eq!(i16_to_f32(32_767), 32_767.0 / 32_768.0);
        let mut i16s = [9i16; 4];
        convert_f32_to_i16(&[1.0, 0.0], &mut i16s);
        assert_eq!(i16s, [32_767, 0, 9, 9]);
        let mut floats = [9.0f32; 2];
        convert_i16_to_f32(&[0, -32_768], &mut floats);
        assert_eq!(floats, [0.0, -1.0]);
    }

    /// One device the function pointers in [`Alsa`] drive. `pump` runs on this thread.
    struct Dev {
        state: i32,
        threshold: usize,
        filled: usize,
        samples: Vec<f32>,
        writes: u32,
        starts: u32,
        short: bool,
        rest_pending: bool,
        rest_is_again: bool,
        empty_left: u32,
        suspended: bool,
        resume_left: i32,
        // `snd_pcm_resume` returns `-ENOSYS` and does not start the device.
        resume_enosys: bool,
        // `snd_pcm_resume` returns 0 and leaves the state `PREPARED`.
        resume_prepared: bool,
        xrun_left: u32,
        fail_start_once: bool,
        free_on_close: bool,
        playback: bool,
        polls: u32,
        stop_fd: i32,
        ready_fd: i32,
    }

    impl Dev {
        fn new(state: i32) -> Self {
            Self {
                state,
                threshold: 0,
                filled: 0,
                samples: Vec::new(),
                writes: 0,
                starts: 0,
                short: false,
                rest_pending: false,
                rest_is_again: false,
                empty_left: 0,
                suspended: false,
                resume_left: 0,
                resume_enosys: false,
                resume_prepared: false,
                xrun_left: 0,
                fail_start_once: false,
                free_on_close: false,
                playback: false,
                polls: 0,
                stop_fd: -1,
                ready_fd: -1,
            }
        }
    }

    fn dead<T: Copy>() -> T {
        unsafe extern "C" fn unused() {}
        let unused: unsafe extern "C" fn() = unused;
        assert_eq!(std::mem::size_of::<T>(), std::mem::size_of::<usize>());
        // SAFETY: every `Alsa` field is a function pointer. The test never calls these.
        unsafe { std::mem::transmute_copy(&unused) }
    }

    fn dev(pcm: *mut std::ffi::c_void) -> &'static mut Dev {
        // SAFETY: `pcm` is the `Box<Dev>` this test leaked for the call.
        unsafe { &mut *(pcm as *mut Dev) }
    }

    unsafe extern "C" fn fake_set_local(_: Option<LocalHandler>) -> Option<LocalHandler> {
        None
    }

    unsafe extern "C" fn fake_malloc(out: *mut *mut std::ffi::c_void) -> i32 {
        // SAFETY: `out` is ALSA's malloc result slot, used here as a non-null token.
        unsafe { *out = std::ptr::dangling_mut::<std::ffi::c_void>() };
        0
    }

    unsafe extern "C" fn fake_free(_: *mut std::ffi::c_void) {}

    unsafe extern "C" fn fake_ok2(_: *mut std::ffi::c_void, _: *mut std::ffi::c_void) -> i32 {
        0
    }

    unsafe extern "C" fn fake_set_avail(_: *mut std::ffi::c_void, _: *mut std::ffi::c_void, _: usize) -> i32 {
        0
    }

    unsafe extern "C" fn fake_set_start(pcm: *mut std::ffi::c_void, _: *mut std::ffi::c_void, frames: usize) -> i32 {
        dev(pcm).threshold = frames;
        0
    }

    unsafe extern "C" fn fake_prepare(pcm: *mut std::ffi::c_void) -> i32 {
        dev(pcm).state = STATE_PREPARED;
        0
    }

    unsafe extern "C" fn fake_recover(pcm: *mut std::ffi::c_void, _: i32, _: i32) -> i32 {
        dev(pcm).state = STATE_PREPARED;
        0
    }

    unsafe extern "C" fn fake_start(pcm: *mut std::ffi::c_void) -> i32 {
        let device = dev(pcm);
        device.starts += 1;
        if device.fail_start_once {
            device.fail_start_once = false;
            device.state = STATE_XRUN;
            return -EPIPE;
        }
        device.state = STATE_RUNNING;
        0
    }

    unsafe extern "C" fn fake_state(pcm: *mut std::ffi::c_void) -> i32 {
        dev(pcm).state
    }

    unsafe extern "C" fn fake_resume(pcm: *mut std::ffi::c_void) -> i32 {
        let device = dev(pcm);
        if device.resume_left > 0 {
            device.resume_left -= 1;
            return -EAGAIN;
        }
        device.suspended = false;
        if device.resume_enosys {
            return -ENOSYS;
        }
        if device.resume_prepared {
            device.state = STATE_PREPARED;
            return 0;
        }
        device.state = STATE_RUNNING;
        0
    }

    unsafe extern "C" fn fake_drop(_: *mut std::ffi::c_void) -> i32 {
        0
    }

    unsafe extern "C" fn fake_close(pcm: *mut std::ffi::c_void) -> i32 {
        if !pcm.is_null() && dev(pcm).free_on_close {
            // SAFETY: `pcm` is the box `silence_only_on_playback` leaked, freed once.
            unsafe { drop(Box::from_raw(pcm as *mut Dev)) };
        }
        0
    }

    fn take(device: &mut Dev, data: *const std::ffi::c_void, frames: usize) {
        device.writes += 1;
        device.filled += frames;
        // SAFETY: `data` is `frames` of f32, one channel, from this test's buffer.
        unsafe {
            for i in 0..frames {
                device.samples.push(*data.cast::<f32>().add(i));
            }
        }
        if device.threshold > 0 && device.filled >= device.threshold {
            device.state = STATE_RUNNING;
        }
    }

    unsafe extern "C" fn fake_writei(pcm: *mut std::ffi::c_void, data: *const std::ffi::c_void, frames: usize) -> isize {
        let device = dev(pcm);
        if device.rest_pending {
            device.rest_pending = false;
            let again = device.rest_is_again;
            device.rest_is_again = !device.rest_is_again;
            return if again { -(EAGAIN as isize) } else { 0 };
        }
        if device.short && frames > 1 {
            let n = frames - 1;
            take(device, data, n);
            device.rest_pending = true;
            return n as isize;
        }
        take(device, data, frames);
        frames as isize
    }

    unsafe extern "C" fn fake_readi(pcm: *mut std::ffi::c_void, data: *mut std::ffi::c_void, frames: usize) -> isize {
        let device = dev(pcm);
        if device.state != STATE_RUNNING {
            return -(EPIPE as isize);
        }
        // SAFETY: the capture buffer is `frames` of f32, one channel.
        unsafe { std::ptr::write_bytes(data, 0, frames.saturating_mul(4)) };
        device.filled += frames;
        frames as isize
    }

    fn poke(fd: i32) {
        let one = 1u64;
        // SAFETY: `fd` is the eventfd this test created.
        unsafe {
            let _ = write(fd, (&one as *const u64).cast(), std::mem::size_of::<u64>());
        }
    }

    unsafe extern "C" fn fake_poll_fill(pcm: *mut std::ffi::c_void, fds: *mut PollFd, _: u32) -> i32 {
        let ready = dev(pcm).ready_fd;
        // SAFETY: `fds` has room for the one descriptor this test reports.
        unsafe { *fds = PollFd { fd: ready, events: POLLIN, revents: 0 } };
        1
    }

    unsafe extern "C" fn fake_poll_revents(pcm: *mut std::ffi::c_void, _: *mut PollFd, _: u32, revents: *mut u16) -> i32 {
        let device = dev(pcm);
        device.polls += 1;
        let events = if device.polls > 4_000 {
            poke(device.stop_fd);
            0
        } else if device.empty_left > 0 {
            device.empty_left -= 1;
            0
        } else if device.suspended {
            device.state = STATE_SUSPENDED;
            (POLLERR as u16) | (POLLHUP as u16)
        } else if device.xrun_left > 0 {
            device.xrun_left -= 1;
            device.state = STATE_XRUN;
            POLLERR as u16
        } else if device.playback {
            POLLOUT as u16
        } else if device.state == STATE_PREPARED {
            // Capture in `PREPARED` collects nothing. `POLLIN` would make
            // `readi` return `-EPIPE`, and the xrun path would start it.
            0
        } else {
            POLLIN as u16
        };
        // SAFETY: `revents` is the slot `wait` just passed in.
        unsafe { *revents = events };
        0
    }

    fn test_alsa() -> Alsa {
        Alsa {
            set_local: fake_set_local,
            card_next: dead(),
            ctl_open: dead(),
            ctl_close: dead(),
            card_info_malloc: dead(),
            card_info_free: dead(),
            card_info: dead(),
            card_id: dead(),
            card_name: dead(),
            pcm_next: dead(),
            pcm_info_malloc: dead(),
            pcm_info_free: dead(),
            info_set_device: dead(),
            info_set_subdevice: dead(),
            info_set_stream: dead(),
            ctl_pcm_info: dead(),
            pcm_info_name: dead(),
            hint: dead(),
            free_hint: dead(),
            get_hint: dead(),
            open: dead(),
            close: fake_close,
            drop: fake_drop,
            hw_malloc: dead(),
            hw_free: dead(),
            hw_any: dead(),
            hw_install: dead(),
            set_access: dead(),
            test_format: dead(),
            set_format: dead(),
            set_channels: dead(),
            set_rate: dead(),
            set_resample: dead(),
            channels_min: dead(),
            channels_max: dead(),
            rate_min: dead(),
            rate_max: dead(),
            set_period_near: dead(),
            set_periods_near: dead(),
            get_period: dead(),
            get_buffer: dead(),
            sw_malloc: fake_malloc,
            sw_free: fake_free,
            sw_current: fake_ok2,
            sw_install: fake_ok2,
            set_avail_min: fake_set_avail,
            set_start_threshold: fake_set_start,
            prepare: fake_prepare,
            start: fake_start,
            writei: fake_writei,
            readi: fake_readi,
            recover: fake_recover,
            resume: fake_resume,
            state: fake_state,
            poll_count: dead(),
            poll_fill: fake_poll_fill,
            poll_revents: fake_poll_revents,
        }
    }

    struct Out {
        dev: Box<Dev>,
        calls: usize,
        glitches: u64,
        running: bool,
    }

    fn drive(mut device: Dev, playback: bool, period: usize, stop_after: usize) -> Out {
        let stop_fd = unsafe { eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK) };
        let ready_fd = unsafe { eventfd(1, EFD_CLOEXEC | EFD_NONBLOCK) };
        assert!(stop_fd >= 0 && ready_fd >= 0);
        device.stop_fd = stop_fd;
        device.ready_fd = ready_fd;
        device.playback = playback;
        let pcm = Box::into_raw(Box::new(device));
        let status = std::sync::Arc::new(Status::new());
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seq = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let format = StreamFormat { sample_rate: 48_000.0, channels: 1, max_frames: u32::try_from(period).unwrap_or(1) };
        let watched = crate::Stream::new(Stream { thread: None, stop_fd: -1 }, format, std::sync::Arc::clone(&status));
        let (output, input) = if playback {
            let status_cb = std::sync::Arc::clone(&status);
            let calls_cb = std::sync::Arc::clone(&calls);
            let seq_cb = std::sync::Arc::clone(&seq);
            (
                Some(OutputSide::new(
                    format,
                    std::sync::Arc::clone(&status),
                    Box::new(move |out: &mut [f32]| {
                        let n = calls_cb.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        for sample in out {
                            *sample = seq_cb.fetch_add(1, std::sync::atomic::Ordering::Relaxed) as f32;
                        }
                        if n + 1 >= stop_after {
                            status_cb.stop();
                        }
                    }),
                )),
                None,
            )
        } else {
            let status_cb = std::sync::Arc::clone(&status);
            let calls_cb = std::sync::Arc::clone(&calls);
            (
                None,
                Some(InputSide::new(
                    format,
                    std::sync::Arc::clone(&status),
                    Box::new(move |_| {
                        let n = calls_cb.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if n + 1 >= stop_after {
                            status_cb.stop();
                        }
                    }),
                )),
            )
        };
        let mut run = Running {
            alsa: test_alsa(),
            pcm: pcm as *mut std::ffi::c_void,
            stop_fd,
            slots: vec![PollFd { fd: -1, events: 0, revents: 0 }, PollFd { fd: stop_fd, events: POLLIN, revents: 0 }],
            io: Io {
                playback,
                channels: 1,
                period,
                sample_format: SampleFormat::Float,
                float_buf: vec![0.0; period],
                i32_buf: Vec::new(),
                i16_buf: Vec::new(),
                pending_left: 0,
                lost_suspend: false,
                output,
                input,
            },
            status: std::sync::Arc::clone(&status),
        };
        pump(&mut run);
        drop(run);
        let out = Out {
            dev: unsafe { Box::from_raw(pcm) },
            calls: calls.load(std::sync::atomic::Ordering::Relaxed),
            glitches: watched.glitches(),
            running: watched.is_running(),
        };
        unsafe {
            let _ = close(stop_fd);
            let _ = close(ready_fd);
        }
        out
    }

    fn silence_writes(playback: bool) -> u32 {
        let mut device = Dev::new(STATE_PREPARED);
        device.fail_start_once = true;
        device.free_on_close = true;
        let pcm = Box::into_raw(Box::new(device));
        let alsa = test_alsa();
        let pending = Pending {
            alsa,
            pcm: pcm as *mut std::ffi::c_void,
            stop_fd: -1,
            playback,
            _quiet: Quiet { alsa, previous: None },
            format: StreamFormat { sample_rate: 48_000.0, channels: 1, max_frames: 32 },
            sample_format: SampleFormat::Float,
            period: 32,
            channels: 1,
            buffer_frames: 32,
            slots: Vec::new(),
            float_buf: vec![0.0; 32],
            i32_buf: Vec::new(),
            i16_buf: Vec::new(),
        };
        pending.start(false).unwrap();
        let writes = dev(pcm as *mut std::ffi::c_void).writes;
        drop(pending);
        writes
    }

    #[test]
    fn the_pump_keeps_the_reviewed_rules() {
        let playback_threshold = {
            let pcm = Box::into_raw(Box::new(Dev::new(STATE_PREPARED)));
            install_sw(test_alsa(), pcm as *mut std::ffi::c_void, 480, 1640, true, false).unwrap();
            let threshold = dev(pcm as *mut std::ffi::c_void).threshold;
            unsafe { drop(Box::from_raw(pcm)) };
            threshold
        };
        let capture_threshold = {
            let pcm = Box::into_raw(Box::new(Dev::new(STATE_PREPARED)));
            install_sw(test_alsa(), pcm as *mut std::ffi::c_void, 480, 1640, false, false).unwrap();
            let threshold = dev(pcm as *mut std::ffi::c_void).threshold;
            unsafe { drop(Box::from_raw(pcm)) };
            threshold
        };
        // 1640 is not a multiple of 480. Three blocks is 1440. Capture starts at one frame.
        assert_eq!(playback_threshold, 1440);
        assert_eq!(capture_threshold, 1);

        let mut started = Dev::new(STATE_PREPARED);
        started.threshold = playback_threshold;
        let started = drive(started, true, 480, 3);
        assert_eq!(started.dev.state, STATE_RUNNING);
        assert_eq!(started.calls, 3);

        let mut short = Dev::new(STATE_RUNNING);
        short.short = true;
        let short = drive(short, true, 128, 11);
        assert_eq!(short.calls, 11);
        assert!(short.dev.samples.len() >= 1_280);
        assert!(short.dev.samples.iter().take(1_280).enumerate().all(|(i, sample)| *sample == i as f32));
        assert_eq!(short.glitches, 0);

        for playback in [true, false] {
            let mut empty = Dev::new(STATE_RUNNING);
            empty.empty_left = 9;
            let empty = drive(empty, playback, 32, 1);
            assert_eq!(empty.calls, 1, "playback={playback}");
            assert_eq!(empty.glitches, 0, "playback={playback}");

            let mut suspended = Dev::new(STATE_SUSPENDED);
            suspended.suspended = true;
            suspended.resume_left = 9;
            let suspended = drive(suspended, playback, 32, 1);
            assert_eq!(suspended.calls, 1, "playback={playback}");
            assert_eq!(suspended.glitches, 1, "playback={playback}");
            assert!(!suspended.running, "playback={playback}");
        }

        let mut xrun = Dev::new(STATE_RUNNING);
        xrun.xrun_left = 1;
        let xrun = drive(xrun, false, 32, 1);
        assert_eq!(xrun.calls, 1);
        assert!(xrun.dev.starts >= 1);

        // `-ENOSYS` goes through `prepare_for_transfer`, which starts the input.
        let mut nosys = Dev::new(STATE_SUSPENDED);
        nosys.suspended = true;
        nosys.resume_enosys = true;
        let nosys = drive(nosys, false, 32, 1);
        assert_eq!(nosys.calls, 1);
        assert_eq!(nosys.dev.starts, 1);

        // A resume that stays `PREPARED` starts at that arm, not via `prepare`.
        let mut prepared = Dev::new(STATE_SUSPENDED);
        prepared.suspended = true;
        prepared.resume_prepared = true;
        let prepared = drive(prepared, false, 32, 1);
        assert_eq!(prepared.calls, 1);
        assert_eq!(prepared.dev.starts, 1);

        assert_eq!(silence_writes(true), 1);
        assert_eq!(silence_writes(false), 0);
    }
}
