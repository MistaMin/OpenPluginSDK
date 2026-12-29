//! A test plugin with saved state that is not a parameter (one byte, as an
//! editor setting would be), for the tests of `HostNotifier::state_changed`
//! (CLAP and the shell ABI). Not a product. The host tests include this file
//! with `#[path]`.
//!
//! Its one setter reports every change, also when the SDK creates it, prepares
//! it or loads a state into it: none of these may reach the host.
#![allow(dead_code)]

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};

use openplugin_core::foreign_state::ForeignStateKind;
use openplugin_core::{Category, HostNotifier, ParamInfo, Plugin, PluginInfo, SessionData, Unit};

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("level", "Level", 0.0, 1.0, 0.5, Unit::None)];
static INFO: PluginInfo = PluginInfo::new("com.opengrid.test.settings", "Settings", "Test", "0.1.0", Category::Utility, &PARAMS)
    .with_url("https://example.com")
    .with_email("a@b.c");

/// What the plugin's editor holds: the setting and the way to report it.
#[derive(Default)]
pub struct Shared {
    pub setting: AtomicU8,
    pub notifier: OnceLock<HostNotifier>,
    /// The next block changes the setting, on the audio thread.
    pub change_in_process: AtomicBool,
}

impl Shared {
    /// The user changes the setting. Any thread.
    pub fn set(&self, value: u8) {
        self.setting.store(value, Ordering::SeqCst);
        self.notifier.get().expect("the plugin got its notifier").state_changed();
    }
}

#[derive(Default)]
pub struct Settings(pub Arc<Shared>);

impl Plugin for Settings {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {
        self.0.set(self.0.setting.load(Ordering::SeqCst));
    }
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, _: f32) -> bool {
        id == "level"
    }
    fn param(&self, id: &str) -> Option<f32> {
        (id == "level").then_some(0.5)
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {
        if self.0.change_in_process.swap(false, Ordering::SeqCst) {
            self.0.set(9);
            self.0.set(10);
        }
    }
    fn save_state(&mut self) -> Option<Vec<u8>> {
        Some(vec![self.0.setting.load(Ordering::SeqCst)])
    }
    fn load_state(&mut self, data: &[u8]) -> bool {
        let [value] = data else { return false };
        self.0.set(*value);
        true
    }
    fn foreign_state_kinds(&self) -> &'static [ForeignStateKind] {
        &[ForeignStateKind::AaxChunk]
    }
    fn load_foreign_state(&mut self, _: ForeignStateKind, data: &[u8]) -> bool {
        self.load_state(data)
    }
    fn set_session_data(&mut self, _: SessionData) {
        self.0.set(self.0.setting.load(Ordering::SeqCst));
    }
    fn set_host_notifier(&mut self, notifier: HostNotifier) {
        let _ = self.0.notifier.set(notifier);
        self.0.set(0);
    }
}
