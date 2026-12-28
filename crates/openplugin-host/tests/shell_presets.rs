//! Factory presets through the shell ABI 14 functions (`openplugin_host::shell`) and `HostSession`.

use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use openplugin_core::{Category, ParamInfo, Plugin, PluginInfo, Unit};
use openplugin_host::shell::{self, ShellInstance, STATE_OK};
use openplugin_host::HostSession;

static CHOICES: [&str; 4] = ["Zero", "One", "Two", "Three"];

static PARAMS: [ParamInfo; 3] = [
    ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db),
    ParamInfo::new("amount", "Amount", 0.0, 1.0, 0.5, Unit::None),
    ParamInfo::new("mode", "Mode", 0.0, 3.0, 1.0, Unit::Choice).with_choices(&CHOICES),
];

static INFO: PluginInfo = PluginInfo::new("test.shell.presets", "Shell Bank", "Tests", "1", Category::Utility, &PARAMS);

fn bank_values(index: usize) -> Option<&'static [f32]> {
    match index {
        0 => Some(&[-6.0, 0.25, 2.0]),
        1 => Some(&[6.0, 0.75, 0.0]),
        2 => None,                           // missing values: not listed, like HostSession
        3 => Some(&[999.0, f32::NAN, -5.0]), // clamped: NaN -> default, range/step bounds
        4 => Some(&[1.0, 0.2]),              // wrong length: listed by HostSession, apply refused
        _ => None,
    }
}

fn bank_name(index: usize) -> &'static str {
    match index {
        0 => "First",
        1 => "Ä Second ✓",
        2 => "Missing",
        3 => "Wild",
        4 => "Short",
        _ => "",
    }
}

struct ShellBank {
    vals: [f32; 3],
    saw_mixed: Option<Arc<AtomicBool>>,
}

impl Default for ShellBank {
    fn default() -> Self {
        Self { vals: [0.0, 0.5, 1.0], saw_mixed: None }
    }
}

impl ShellBank {
    fn with_defaults() -> Self {
        Self::default()
    }
}

impl Plugin for ShellBank {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        let Some(index) = PARAMS.iter().position(|p| p.id == id) else { return false };
        self.vals[index] = PARAMS[index].clamp(value);
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        let index = PARAMS.iter().position(|p| p.id == id)?;
        Some(self.vals[index])
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        if let Some(flag) = &self.saw_mixed {
            let v = [self.vals[0], self.vals[1], self.vals[2]];
            let defaults = [0.0, 0.5, 1.0];
            let allowed = [defaults, [-6.0, 0.25, 2.0], [6.0, 0.75, 0.0], [24.0, 0.5, 0.0]];
            if !allowed.iter().any(|row| row.iter().zip(&v).all(|(a, b)| (a - b).abs() < 1e-6)) {
                flag.store(true, Ordering::Release);
            }
        }
        let g = (10.0f32.powf(self.vals[0] / 20.0)) * (0.5 + self.vals[1]) * (self.vals[2] + 1.0);
        for ch in io.iter_mut() {
            for s in &mut ch[..frames] {
                *s *= g;
            }
        }
    }
    fn save_state(&mut self) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(12);
        for v in self.vals {
            out.extend_from_slice(&v.to_le_bytes());
        }
        Some(out)
    }
    fn load_state(&mut self, data: &[u8]) -> bool {
        if data.len() != 12 {
            return false;
        }
        for i in 0..3 {
            let mut b = [0u8; 4];
            b.copy_from_slice(&data[i * 4..i * 4 + 4]);
            self.set_param(PARAMS[i].id, f32::from_le_bytes(b));
        }
        true
    }
    fn preset_count(&self) -> usize {
        5
    }
    fn preset_name(&self, index: usize) -> &'static str {
        bank_name(index)
    }
    fn preset_values(&self, index: usize) -> Option<&'static [f32]> {
        bank_values(index)
    }
}

struct NoPresets {
    gain: f32,
}

impl Default for NoPresets {
    fn default() -> Self {
        Self { gain: 0.4 }
    }
}

static PLAIN_PARAMS: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", 0.0, 1.0, 0.4, Unit::None)];
static PLAIN_INFO: PluginInfo = PluginInfo::new("test.shell.plain", "Plain", "Tests", "1", Category::Utility, &PLAIN_PARAMS);

impl Plugin for NoPresets {
    fn info(&self) -> &'static PluginInfo {
        &PLAIN_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id != "gain" {
            return false;
        }
        self.gain = PLAIN_PARAMS[0].clamp(value);
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        (id == "gain").then_some(self.gain)
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        for ch in io.iter_mut() {
            for s in &mut ch[..frames] {
                *s *= self.gain;
            }
        }
    }
    fn save_state(&mut self) -> Option<Vec<u8>> {
        Some(self.gain.to_le_bytes().to_vec())
    }
    fn load_state(&mut self, data: &[u8]) -> bool {
        data.try_into().map(|b: [u8; 4]| self.gain = f32::from_le_bytes(b)).is_ok()
    }
}

#[test]
fn names_match_host_session_and_cut_on_utf8_boundaries() {
    assert_eq!(shell::ABI, 15);
    let hs = HostSession::new(Box::new(ShellBank::with_defaults()), 48_000.0, 64, 2).unwrap();
    assert_eq!(shell::preset_count::<ShellBank>() as usize, hs.preset_count());
    assert_eq!(hs.preset_count(), 4, "None values skipped, wrong-length listed like HostSession");
    for i in 0..hs.preset_count() {
        let mut buf = [0u8; 64];
        let len = unsafe { shell::preset_name::<ShellBank>(i as u32, buf.as_mut_ptr(), buf.len()) };
        assert_eq!(cstr_len(&buf), len);
        assert_eq!(cstr_string(&buf), hs.preset_name(i));
    }
    // Length query with NULL and 0, and a cut inside the 2-byte 'Ä'.
    assert_eq!(unsafe { shell::preset_name::<ShellBank>(1, ptr::null_mut(), 0) }, "Ä Second ✓".len());
    for cap in 1..=10usize {
        let mut buf = vec![0xAAu8; 32];
        let full = unsafe { shell::preset_name::<ShellBank>(1, buf.as_mut_ptr(), cap) };
        assert_eq!(full, "Ä Second ✓".len());
        let nul = buf[..cap].iter().position(|&b| b == 0).expect("NUL written inside cap");
        let written = std::str::from_utf8(&buf[..nul]).unwrap();
        assert!("Ä Second ✓".starts_with(written), "cut at cap {cap} is not a prefix: {written:?}");
        assert_eq!(buf[written.len()], 0);
        assert_eq!(buf[cap], 0xAA, "wrote past cap {cap}");
    }
    for bad in [4u32, 99, u32::MAX] {
        let mut buf = [7u8; 16];
        assert_eq!(unsafe { shell::preset_name::<ShellBank>(bad, buf.as_mut_ptr(), buf.len()) }, 0);
        assert_eq!(buf[0], 0);
    }
    let mut sink = [9u8; 4];
    assert_eq!(unsafe { shell::preset_name::<ShellBank>(99, sink.as_mut_ptr(), 0) }, 0);
    assert_eq!(sink, [9, 9, 9, 9]);
}

fn cstr_len(buf: &[u8]) -> usize {
    buf.iter().position(|&b| b == 0).unwrap()
}

fn cstr_string(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap();
    std::str::from_utf8(&buf[..end]).unwrap().to_owned()
}

unsafe fn all_plain(ptr: *mut ShellInstance) -> [f32; 3] {
    unsafe { [shell::get_plain(ptr, 0), shell::get_plain(ptr, 1), shell::get_plain(ptr, 2)] }
}

#[test]
fn apply_sets_all_values_clamps_bad_numbers_and_refuses_unknown_or_wrong_count() {
    let p = shell::create::<ShellBank>(48_000.0, 64, 2);
    assert!(!p.is_null());
    assert_eq!(unsafe { shell::preset_index(p) }, -1);

    assert_eq!(unsafe { shell::apply_preset(p, 0) }, 1);
    assert_eq!(unsafe { shell::preset_index(p) }, 0);
    for i in 0..3 {
        assert!((unsafe { shell::get_plain(p, i as u32) } - PARAMS[i as usize].clamp(bank_values(0).unwrap()[i as usize])).abs() < 1e-6);
    }

    // A single parameter store afterwards does not clear preset_index (documented).
    assert_eq!(unsafe { shell::set_plain(p, 0, -1.0) }, 1);
    assert_eq!(unsafe { shell::preset_index(p) }, 0);

    assert_eq!(unsafe { shell::apply_preset(p, 1) }, 1);
    assert_eq!(unsafe { all_plain(p) }, [6.0, 0.75, 0.0]);
    assert_eq!(unsafe { shell::preset_index(p) }, 1);

    assert_eq!(unsafe { shell::apply_preset(p, 2) }, 1, "Wild applies with clamped values");
    assert_eq!(unsafe { all_plain(p) }, [24.0, 0.5, 0.0], "999 -> max 24, NaN -> default 0.5, -5 -> min 0");
    assert_eq!(unsafe { shell::preset_index(p) }, 2);

    for bad in [3u32, 4, 5, 99, u32::MAX - 1, u32::MAX] {
        assert_eq!(unsafe { shell::apply_preset(p, bad) }, 0, "index {bad} refused");
        assert_eq!(unsafe { all_plain(p) }, [24.0, 0.5, 0.0], "nothing changed for {bad}");
        assert_eq!(unsafe { shell::preset_index(p) }, 2);
    }
    assert_eq!(unsafe { shell::apply_preset(ptr::null_mut(), 0) }, 0);
    assert_eq!(unsafe { shell::preset_index(ptr::null()) }, -1);

    // HostSession agrees on accept/refuse and values for every index.
    let hs = HostSession::new(Box::new(ShellBank::with_defaults()), 48_000.0, 64, 2).unwrap();
    for i in 0..7usize {
        let expected = hs.apply_preset(i);
        assert_eq!(expected, (0..=2).contains(&i), "HostSession index {i} result");
    }
    unsafe { shell::destroy(p) };
}

#[test]
fn preset_is_saved_as_parameter_values_with_no_extra_state_field() {
    unsafe fn save(p: *mut ShellInstance) -> Vec<u8> {
        let mut needed = 0u32;
        assert_eq!(unsafe { shell::save_state(p, ptr::null_mut(), 0, &mut needed) }, shell::STATE_TOO_SMALL);
        let mut buf = vec![0u8; needed as usize];
        assert_eq!(unsafe { shell::save_state(p, buf.as_mut_ptr(), needed, &mut needed) }, STATE_OK);
        buf.truncate(needed as usize);
        buf
    }
    let a = shell::create::<ShellBank>(48_000.0, 64, 2);
    let before = unsafe { save(a) };
    assert_eq!(unsafe { shell::apply_preset(a, 1) }, 1);
    let after = unsafe { save(a) };
    assert_eq!(before.len(), after.len(), "preset adds no field to saved state");

    let b = shell::create::<ShellBank>(48_000.0, 64, 2);
    assert_eq!(unsafe { shell::load_state(b, after.as_ptr(), after.len() as u32) }, 1);
    assert_eq!(unsafe { all_plain(b) }, [6.0, 0.75, 0.0]);
    unsafe {
        shell::destroy(a);
        shell::destroy(b);
    }
}

#[test]
fn a_plugin_with_no_presets_has_none_and_refuses() {
    assert_eq!(shell::preset_count::<NoPresets>(), 0);
    let mut buf = [1u8; 8];
    assert_eq!(unsafe { shell::preset_name::<NoPresets>(0, buf.as_mut_ptr(), buf.len()) }, 0);
    assert_eq!(buf[0], 0);
    let p = shell::create::<NoPresets>(48_000.0, 64, 2);
    assert!(!p.is_null());
    let g0 = unsafe { shell::get_plain(p, 0) };
    for i in [0u32, 1, u32::MAX] {
        assert_eq!(unsafe { shell::apply_preset(p, i) }, 0);
    }
    assert_eq!(unsafe { shell::get_plain(p, 0) }, g0);
    assert_eq!(unsafe { shell::preset_index(p) }, -1);
    unsafe { shell::destroy(p) };
}

#[test]
fn multi_writer_host_session_presets_never_apply_a_torn_mix() {
    let saw_mixed = Arc::new(AtomicBool::new(false));
    let mut plugin = ShellBank { vals: [0.0, 0.5, 1.0], saw_mixed: Some(saw_mixed.clone()) };
    plugin.set_param("gain", 0.0);
    let session = HostSession::new(Box::new(plugin), 48_000.0, 64, 2).unwrap();
    let ptr_usize = &session as *const HostSession as usize;
    std::thread::scope(|scope| {
        for t in 0..4 {
            scope.spawn(move || {
                let s = ptr_usize as *const HostSession;
                for k in 0..4000 {
                    let which = (t + k) % 3;
                    assert!(unsafe { (*s).apply_preset(which) });
                }
            });
        }
        let s = ptr_usize as *const HostSession;
        let mut l = vec![0.25f32; 64];
        let mut r = vec![0.25f32; 64];
        for _ in 0..2000 {
            assert!(unsafe { (*s).process_stereo(&mut l, &mut r) });
        }
    });
    assert!(!saw_mixed.load(Ordering::Acquire), "audio blocks only ever saw whole presets or the default row");
}
