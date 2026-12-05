//! Test plugin for the session data proofs of the native shells (native/vst3, native/au,
//! native/aax): a parameters-only level whose output is its input times the level (0.5 unless
//! changed), so a block passed through unprocessed shows. It keeps the SDK's session data
//! ([`openplugin::core::session_data`]) and reports through `op_stub_session_*`:
//!
//! - `op_stub_session_set` / `op_stub_session_get`: set and read the newest engine's session data,
//!   as its editor or a worker would;
//! - `op_stub_session_generation`: that data's generation;
//! - `op_stub_session_first_block`: the generation the newest engine held at its first block
//!   (`u64::MAX`: none), and `op_stub_session_engines`: how many engines have run a block.
//!
//! Not a plugin to ship; its exports are for the proofs only.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;

use openplugin::core::SessionData;
use openplugin::prelude::*;

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("level", "Level", 0.0, 1.0, 0.5, Unit::None)];

pub static INFO: PluginInfo = PluginInfo::new(
    "com.opengrid.test.session-data",
    "Session Data",
    "OpenGrid",
    "1.0.0",
    Category::Utility,
    &PARAMS,
)
.with_url("https://github.com/MistaMin/OpenPluginSDK");

/// The newest engine's session data, for the exports.
static NEWEST: Mutex<Option<SessionData>> = Mutex::new(None);
/// The generation the newest engine held at its first block.
static FIRST_BLOCK: AtomicU64 = AtomicU64::new(u64::MAX);
/// Engines that have run a block.
static ENGINES: AtomicU32 = AtomicU32::new(0);

pub struct SessionProbe {
    level: f32,
    data: Option<SessionData>,
    started: bool,
}

impl Default for SessionProbe {
    fn default() -> Self {
        Self { level: 0.5, data: None, started: false }
    }
}

impl Plugin for SessionProbe {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id != "level" {
            return false;
        }
        self.level = PARAMS[0].clamp(value);
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        (id == "level").then_some(self.level)
    }
    fn state_is_parameters_only(&self) -> bool {
        true
    }
    fn set_session_data(&mut self, data: SessionData) {
        *NEWEST.lock().unwrap_or_else(|e| e.into_inner()) = Some(data.clone());
        self.data = Some(data);
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        if !self.started {
            self.started = true;
            FIRST_BLOCK.store(self.data.as_ref().map_or(u64::MAX, SessionData::generation), Ordering::Release);
            ENGINES.fetch_add(1, Ordering::AcqRel);
        }
        for channel in io.iter_mut() {
            for x in &mut channel[..frames] {
                *x *= self.level;
            }
        }
    }
}

fn newest() -> Option<SessionData> {
    NEWEST.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Sets the newest engine's session data; 1 when it took it.
///
/// # Safety
/// `data` is readable for `length` bytes (or null with length 0).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn op_stub_session_set(data: *const u8, length: usize) -> u32 {
    let bytes = if data.is_null() { &[][..] } else { unsafe { std::slice::from_raw_parts(data, length) } };
    u32::from(newest().is_some_and(|session| session.set(bytes)))
}

/// Copies the newest engine's session data into `out` (at most `capacity` bytes); its length.
///
/// # Safety
/// `out` is writable for `capacity` bytes (or null with capacity 0).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn op_stub_session_get(out: *mut u8, capacity: usize) -> usize {
    let Some(session) = newest() else { return 0 };
    let bytes = session.get();
    if !out.is_null() {
        let n = bytes.len().min(capacity);
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, n) };
    }
    bytes.len()
}

/// The newest engine's session data generation (`u64::MAX`: no engine has data).
#[unsafe(no_mangle)]
pub extern "C" fn op_stub_session_generation() -> u64 {
    newest().map_or(u64::MAX, |session| session.generation())
}

/// The generation the newest engine held at its first block (`u64::MAX`: none).
#[unsafe(no_mangle)]
pub extern "C" fn op_stub_session_first_block() -> u64 {
    FIRST_BLOCK.load(Ordering::Acquire)
}

/// How many engines have run a block.
#[unsafe(no_mangle)]
pub extern "C" fn op_stub_session_engines() -> u32 {
    ENGINES.load(Ordering::Acquire)
}

openplugin::targets::export_shell!(SessionProbe);
