//! Shell ABI 13, `op_shell_create_unprepared` and `op_shell_prepare`: the plugin is prepared once,
//! with the layout, the state, the values and the render mode it starts with. The test plugin
//! settles what it plays in `prepare` only, as a plugin does that must not rebuild a filter bank or
//! change its latency while audio runs. `op_shell_prepare_again` (ABI 15) does it once more, for a
//! host that hands the state over after the engine was made.

use openplugin_core::foreign_state::ForeignStateKind;
use openplugin_core::{Category, IoConfig, ParamFlags, ParamInfo, Plugin, PluginInfo, SpeakerLayout, Unit};
use openplugin_host::shell::{self, ShellInstance};
use openplugin_host::HostSession;
use std::cell::RefCell;

static PARAMS: [ParamInfo; 2] = [
    ParamInfo::new("delay", "Delay", 0.0, 32.0, 0.0, Unit::None),
    ParamInfo::new("panic", "Panic", 0.0, 1.0, 0.0, Unit::None).with_flags(ParamFlags::MOMENTARY),
];
static INFO: PluginInfo = PluginInfo::new("com.example.settles", "Settles", "Example", "1", Category::Utility, &PARAMS);
static LAYOUTS: [IoConfig; 2] = [IoConfig::STEREO, IoConfig { input: SpeakerLayout::Mono, output: SpeakerLayout::Mono, sidechain: None }];

thread_local! {
    static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}
fn log(line: String) {
    LOG.with(|l| l.borrow_mut().push(line));
}
fn take_log() -> Vec<String> {
    LOG.with(|l| std::mem::take(&mut *l.borrow_mut()))
}

/// A delay whose length, the latency, only `prepare` takes over; `chunk` is its own state.
#[derive(Default)]
struct Settles {
    wanted: f32,
    momentary: f32,
    offline: bool,
    chunk: u8,
    delay: usize,
    line: Vec<f32>,
}

impl Plugin for Settles {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, rate: f32, block: usize, channels: usize) {
        assert!(self.wanted != 13.0, "a prepare that panics");
        self.delay = self.wanted as usize;
        self.line = vec![0.0; self.delay];
        log(format!("prepare {rate} {block} {channels}: delay {} chunk {} offline {}", self.delay, self.chunk, self.offline));
    }
    fn reset(&mut self) {
        self.line.fill(0.0);
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        match id {
            "delay" => self.wanted = value,
            "panic" => self.momentary = value,
            _ => return false,
        }
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        match id {
            "delay" => Some(self.wanted),
            "panic" => Some(self.momentary),
            _ => None,
        }
    }
    fn set_offline(&mut self, offline: bool) {
        self.offline = offline;
        log(format!("offline {offline}"));
    }
    fn latency(&self) -> usize {
        self.delay
    }
    fn supported_layouts(&self) -> &'static [IoConfig] {
        &LAYOUTS
    }
    fn save_state(&mut self) -> Option<Vec<u8>> {
        Some(vec![self.chunk])
    }
    fn load_state(&mut self, data: &[u8]) -> bool {
        self.chunk = data.first().copied().unwrap_or(0);
        true
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        log(format!("block, momentary {}", self.momentary));
        self.line.extend_from_slice(&io[0][..frames]);
        io[0][..frames].copy_from_slice(&self.line[..frames]);
        self.line.drain(..frames);
    }
}

const FRAMES: usize = 64;

/// A click at the first sample through one block: what the block returned, and where the click is.
fn click(instance: *mut ShellInstance) -> (u32, Option<usize>) {
    let (mut left, mut right) = ([0.0f32; FRAMES], [0.0f32; FRAMES]);
    left[0] = 1.0;
    let (l, r) = (left.as_mut_ptr(), right.as_mut_ptr());
    let ok = unsafe { shell::process(instance, l, r, l, r, FRAMES as u32) };
    (ok, left.iter().position(|v| *v != 0.0))
}

/// A session state with this delay and chunk.
fn saved(delay: f32, chunk: u8) -> Vec<u8> {
    let plugin = Settles { wanted: delay, chunk, ..Settles::default() };
    let session = HostSession::new(Box::new(plugin), 48_000.0, FRAMES, 2).unwrap();
    take_log();
    session.save_bytes().unwrap()
}

#[test]
fn an_engine_is_prepared_once_with_all_it_starts_with() {
    let state = saved(4.0, 7);
    let instance = shell::create_unprepared::<Settles>(96_000.0, FRAMES as u32, 2);
    assert!(!instance.is_null());
    unsafe {
        assert_eq!(shell::set_layout(instance, 1), 1);
        assert_eq!(shell::load_state(instance, state.as_ptr(), state.len() as u32), 1);
        assert_eq!(shell::set_plain(instance, 0, 20.0), 1);
        shell::set_offline(instance, 1);
        assert_eq!(take_log(), [""; 0], "nothing reaches the plugin's prepare yet");
        assert_eq!(click(instance).0, 0, "no block before the prepare");

        assert_eq!(shell::prepare(instance), 1);
        assert_eq!(take_log(), ["offline true", "prepare 96000 64 1: delay 20 chunk 7 offline true"]);
        assert_eq!(shell::latency(instance), 20, "known before the first block");
        shell::reset(instance);
        assert_eq!(click(instance), (1, Some(20)), "the first block is right");

        take_log();
        assert_eq!(shell::prepare(instance), 1);
        assert_eq!(take_log(), [""; 0], "a prepared engine stays as it is");
        shell::destroy(instance);
    }
}

#[test]
fn create_prepares_at_once_as_before() {
    let instance = shell::create::<Settles>(48_000.0, FRAMES as u32, 2);
    unsafe {
        assert_eq!(shell::set_layout(instance, 0), 1);
        assert_eq!(shell::set_plain(instance, 0, 20.0), 1);
        shell::reset(instance);
        assert_eq!(shell::prepare(instance), 1);
        let prepares = ["prepare 48000 64 2: delay 0 chunk 0 offline false"; 2];
        assert_eq!(take_log(), prepares, "on the default values, and again for the layout");
        assert_eq!(click(instance), (1, Some(0)));
        shell::destroy(instance);
    }
}

#[test]
fn an_offline_render_told_before_the_prepare_still_releases_momentary_parameters() {
    let instance = shell::create_unprepared::<Settles>(48_000.0, FRAMES as u32, 2);
    unsafe {
        shell::set_plain(instance, 1, 1.0);
        shell::set_offline(instance, 1);
        assert_eq!(shell::prepare(instance), 1);
        // The VST3 shell hands every value over again before the first block.
        shell::set_plain(instance, 1, 1.0);
        take_log();
        assert_eq!(click(instance).0, 1);
        assert_eq!(take_log(), ["block, momentary 0"], "released, and the mode is not told twice");
        shell::destroy(instance);
    }
}

#[test]
fn a_prepare_that_cannot_be_done_answers_0() {
    assert!(shell::create_unprepared::<Settles>(1.0, FRAMES as u32, 2).is_null());
    assert!(shell::create_unprepared::<Settles>(48_000.0, 0, 2).is_null());
    let instance = shell::create_unprepared::<Settles>(48_000.0, FRAMES as u32, 2);
    unsafe {
        assert_eq!(shell::prepare(std::ptr::null_mut()), 0);
        shell::set_plain(instance, 0, 13.0);
        assert_eq!(shell::prepare(instance), 0, "the plugin panicked");
        assert_eq!(click(instance).0, 0);
        shell::destroy(instance);
    }
}

/// Works its latency out only in a load that finds it prepared, not in `prepare`: its own state plus
/// the value the state was saved with.
#[derive(Default)]
struct LoadTells {
    prepared: bool,
    chunk: u8,
    extra: f32,
    told: usize,
}

static LOAD_PARAMS: [ParamInfo; 1] = [ParamInfo::new("extra", "Extra", 0.0, 32.0, 0.0, Unit::None)];
static LOAD_INFO: PluginInfo = PluginInfo::new("com.example.loadtells", "Load Tells", "Example", "1", Category::Utility, &LOAD_PARAMS);

impl Plugin for LoadTells {
    fn info(&self) -> &'static PluginInfo {
        &LOAD_INFO
    }
    fn prepare(&mut self, _rate: f32, _block: usize, _channels: usize) {
        self.prepared = true;
        log("prepare".into());
    }
    fn reset(&mut self) {}
    fn set_param(&mut self, _id: &str, value: f32) -> bool {
        self.extra = value;
        true
    }
    fn param(&self, _id: &str) -> Option<f32> {
        Some(self.extra)
    }
    fn latency(&self) -> usize {
        self.told
    }
    fn save_state(&mut self) -> Option<Vec<u8>> {
        Some(vec![self.chunk, self.extra as u8])
    }
    fn load_state(&mut self, data: &[u8]) -> bool {
        self.chunk = data[0];
        if self.prepared {
            self.told = usize::from(self.chunk) + usize::from(data[1]);
        }
        log(format!("load {}", self.chunk));
        true
    }
    fn foreign_state_kinds(&self) -> &'static [ForeignStateKind] {
        &[ForeignStateKind::Vst3Component]
    }
    fn load_foreign_state(&mut self, _kind: ForeignStateKind, data: &[u8]) -> bool {
        self.chunk = data[0] + 1;
        true
    }
    fn process(&mut self, _io: &mut [&mut [f32]], _frames: usize) {}
}

/// Else a VST3 host would read 0, hear of the latency in the first block and restart the plugin,
/// whose new engine tells 0 again.
#[test]
fn the_latency_is_right_for_a_plugin_that_tells_it_in_a_load() {
    let session = HostSession::new(Box::new(LoadTells { chunk: 9, ..LoadTells::default() }), 48_000.0, FRAMES, 2).unwrap();
    let state = session.save_bytes().unwrap();
    take_log();
    unsafe {
        let instance = shell::create_unprepared::<LoadTells>(48_000.0, FRAMES as u32, 2);
        assert_eq!(shell::load_state(instance, state.as_ptr(), state.len() as u32), 1);
        assert_eq!(shell::prepare(instance), 1);
        assert_eq!(take_log(), ["load 9", "prepare", "load 9"]);
        assert_eq!(shell::latency(instance), 9);
        shell::destroy(instance);

        let instance = shell::create_unprepared::<LoadTells>(48_000.0, FRAMES as u32, 2);
        assert_eq!(shell::load_foreign_state(instance, ForeignStateKind::Vst3Component.to_abi(), [4u8].as_ptr(), 1), 1);
        assert_eq!(shell::prepare(instance), 1);
        assert_eq!(shell::latency(instance), 5, "a state of the plugin it replaces, too");
        shell::destroy(instance);

        take_log();
        let instance = shell::create_unprepared::<LoadTells>(48_000.0, FRAMES as u32, 2);
        assert_eq!(shell::prepare(instance), 1);
        assert_eq!(take_log(), ["prepare"], "no state, no load");
        shell::destroy(instance);
    }
}

#[test]
fn a_state_loaded_after_the_prepare_is_prepared_again_with_all_of_it() {
    let state = saved(4.0, 7);
    unsafe {
        let start = |late: bool| {
            let instance = shell::create_unprepared::<Settles>(96_000.0, FRAMES as u32, 2);
            assert_eq!(shell::set_layout(instance, 1), 1);
            if late {
                assert_eq!(shell::prepare(instance), 1);
            }
            assert_eq!(shell::load_state(instance, state.as_ptr(), state.len() as u32), 1);
            assert_eq!(shell::set_plain(instance, 0, 20.0), 1);
            shell::set_offline(instance, 1);
            take_log();
            assert_eq!(if late { shell::prepare_again(instance) } else { shell::prepare(instance) }, 1);
            assert_eq!(take_log(), ["offline true", "prepare 96000 64 1: delay 20 chunk 7 offline true"]);
            assert_eq!(shell::latency(instance), 20);
            shell::reset(instance);
            let first = click(instance);
            shell::destroy(instance);
            first
        };
        assert_eq!(start(true), start(false), "the first block of an engine that had it all from the start");
        assert_eq!(start(true), (1, Some(20)));
    }
}

#[test]
fn the_plugins_own_state_is_loaded_again_after_another_prepare() {
    let session = HostSession::new(Box::new(LoadTells { chunk: 9, ..LoadTells::default() }), 48_000.0, FRAMES, 2).unwrap();
    let state = session.save_bytes().unwrap();
    unsafe {
        let instance = shell::create::<LoadTells>(48_000.0, FRAMES as u32, 2);
        assert_eq!(shell::load_state(instance, state.as_ptr(), state.len() as u32), 1);
        take_log();
        assert_eq!(shell::prepare_again(instance), 1);
        assert_eq!(take_log(), ["prepare", "load 9"]);
        assert_eq!(shell::latency(instance), 9);
        assert_eq!(shell::set_plain(instance, 0, 4.0), 1);
        assert_eq!(shell::prepare_again(instance), 1);
        assert_eq!(shell::latency(instance), 13, "with the values set since");
        shell::destroy(instance);
    }
}

#[test]
fn another_prepare_that_cannot_be_done_answers_0() {
    unsafe {
        assert_eq!(shell::prepare_again(std::ptr::null_mut()), 0);
        let instance = shell::create_unprepared::<Settles>(48_000.0, FRAMES as u32, 2);
        take_log();
        assert_eq!(shell::prepare_again(instance), 0, "never prepared");
        assert_eq!(take_log(), [""; 0], "and the plugin hears nothing");
        assert_eq!(shell::prepare(instance), 1);
        shell::set_plain(instance, 0, 13.0);
        assert_eq!(shell::prepare_again(instance), 0, "the plugin panicked");
        take_log();
        assert_eq!(click(instance).0, 0, "no block after that");
        assert_eq!(shell::prepare_again(instance), 0);
        assert_eq!(take_log(), [""; 0]);
        shell::destroy(instance);
    }
}
