//! A sidechain is there from the start, wherever the plugin lists it, and still there after the host
//! chose a layout: REAPER activates the one an instance starts with, then selects the first in the
//! `audio-ports-config` list whose main buses fit the track.

use openplugin_core::{Category, IoConfig, Plugin, PluginInfo, SpeakerLayout};
use openplugin_targets::clap_abi::*;
use openplugin_targets::ClapAdapter;

const FRAMES: usize = 16;
static INFO: PluginInfo = PluginInfo::new("com.opengrid.test.clap-side", "Keyed", "Test", "1.0.0", Category::Dynamics, &[]);

const fn keyed(main: SpeakerLayout, key: SpeakerLayout) -> IoConfig {
    IoConfig { input: main, output: main, sidechain: Some(key) }
}
const KEYED: IoConfig = keyed(SpeakerLayout::Stereo, SpeakerLayout::Stereo);

/// The output is the key, or silence without one.
struct Keyed {
    layouts: &'static [IoConfig],
    refuses: Option<IoConfig>,
    /// The layout of the last `set_layout`.
    set: Option<IoConfig>,
}

impl Plugin for Keyed {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn prepare_layout(&mut self, _: f32, _: usize, layout: IoConfig) {
        // A plugin that sizes itself in `set_layout` must have heard of every layout but the first.
        assert!(layout == self.layouts[0] || self.set == Some(layout), "prepared for {layout:?}, set to {:?}", self.set);
    }
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        io.iter_mut().for_each(|channel| channel[..frames].fill(0.0));
    }
    fn process_buses(&mut self, io: &mut [&mut [f32]], sidechain: Option<&[&[f32]]>, frames: usize) {
        let Some(key) = sidechain else { return self.process(io, frames) };
        for (out, key) in io.iter_mut().zip(key) {
            out[..frames].copy_from_slice(&key[..frames]);
        }
    }
    fn supported_layouts(&self) -> &'static [IoConfig] {
        self.layouts
    }
    fn set_layout(&mut self, layout: IoConfig) -> bool {
        if self.refuses == Some(layout) || !self.layouts.contains(&layout) {
            return false;
        }
        self.set = Some(layout);
        true
    }
}

fn start(layouts: &'static [IoConfig], refuses: Option<IoConfig>) -> ClapAdapter<Keyed> {
    ClapAdapter::new(Keyed { layouts, refuses, set: None })
}

unsafe fn extension<T>(plugin: *const clap_plugin, id: &[u8]) -> &'static T {
    unsafe { ((*plugin).get_extension.unwrap()(plugin, id.as_ptr().cast()) as *const T).as_ref() }.expect("extension")
}

/// The channels of each input port now.
fn inputs(adapter: &ClapAdapter<Keyed>) -> Vec<u32> {
    let plugin = adapter.as_plugin();
    unsafe {
        let ports: &clap_plugin_audio_ports = extension(plugin, EXT_AUDIO_PORTS);
        (0..ports.count.unwrap()(plugin, true))
            .map(|index| {
                let mut info: clap_audio_port_info = std::mem::zeroed();
                assert!(ports.get.unwrap()(plugin, index, true, &mut info));
                info.channel_count
            })
            .collect()
    }
}

#[test]
fn a_sidechain_further_down_the_list_is_there_from_the_start_and_is_heard() {
    static LAYOUTS: [IoConfig; 2] = [IoConfig::STEREO, KEYED];
    let mut adapter = start(&LAYOUTS, None);
    assert_eq!(inputs(&adapter), [2, 2], "main in and sidechain");
    assert!(adapter.activate(48_000.0, 1, FRAMES as u32));

    let mut channels = [[0.5f32; FRAMES], [0.5; FRAMES], [0.25; FRAMES], [0.125; FRAMES], [9.0; FRAMES], [9.0; FRAMES]];
    let mut pointers = channels.each_mut().map(|c| c.as_mut_ptr());
    let bus = |at: *mut *mut f32| clap_audio_buffer { data32: at, data64: std::ptr::null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
    let at = pointers.as_mut_ptr();
    let (given, mut output) = unsafe { ([bus(at), bus(at.add(2))], bus(at.add(4))) };
    let process = clap_process {
        steady_time: 0,
        frames_count: FRAMES as u32,
        transport: std::ptr::null(),
        audio_inputs: given.as_ptr(),
        audio_outputs: &mut output,
        audio_inputs_count: 2,
        audio_outputs_count: 1,
        in_events: std::ptr::null(),
        out_events: std::ptr::null(),
    };
    let plugin = adapter.as_plugin();
    assert_eq!(unsafe { (*plugin).process.unwrap()(plugin, &process) }, PROCESS_CONTINUE);
    assert_eq!((channels[4], channels[5]), ([0.25; FRAMES], [0.125; FRAMES]), "the key");
}

#[test]
fn a_host_that_selects_a_layout_still_gets_each_under_its_own_id() {
    static LAYOUTS: [IoConfig; 2] = [IoConfig::STEREO, KEYED];
    let adapter = start(&LAYOUTS, None);
    let plugin = adapter.as_plugin();
    let (configs, info): (&clap_plugin_audio_ports_config, &clap_plugin_audio_ports_config_info) =
        unsafe { (extension(plugin, EXT_AUDIO_PORTS_CONFIG), extension(plugin, EXT_AUDIO_PORTS_CONFIG_INFO)) };
    let current = || unsafe { info.current_config.unwrap()(plugin) };
    assert_eq!(current(), 1);
    for (id, ports) in [(0, vec![2]), (1, vec![2, 2])] {
        assert!(unsafe { configs.select.unwrap()(plugin, id) });
        assert_eq!((current(), inputs(&adapter)), (id, ports));
    }
}

/// The id and the main channels of each listed layout.
fn listed(adapter: &ClapAdapter<Keyed>) -> Vec<(u32, u32)> {
    let plugin = adapter.as_plugin();
    unsafe {
        let configs: &clap_plugin_audio_ports_config = extension(plugin, EXT_AUDIO_PORTS_CONFIG);
        (0..configs.count.unwrap()(plugin))
            .map(|index| {
                let mut config: clap_audio_ports_config = std::mem::zeroed();
                assert!(configs.get.unwrap()(plugin, index, &mut config));
                (config.id, config.main_input_channel_count)
            })
            .collect()
    }
}

#[test]
fn the_first_layout_that_fits_the_track_has_the_sidechain() {
    use SpeakerLayout::{Mono, Stereo, Surround51};
    const MONO: IoConfig = IoConfig { input: Mono, output: Mono, sidechain: None };
    static STEREO_FIRST: [IoConfig; 3] = [IoConfig::STEREO, KEYED, keyed(Stereo, Mono)];
    static MONO_FIRST: [IoConfig; 4] = [MONO, IoConfig::STEREO, KEYED, keyed(Mono, Mono)];
    static MONO_HAS_NONE: [IoConfig; 3] = [MONO, IoConfig::STEREO, KEYED];
    static IN_ORDER: [IoConfig; 3] = [KEYED, IoConfig::STEREO, keyed(Surround51, Stereo)];
    for (layouts, order, track, want) in [
        (&STEREO_FIRST[..], vec![1, 2, 0], 2, vec![2, 2]),
        (&MONO_FIRST, vec![3, 0, 2, 1], 2, vec![2, 2]),
        (&MONO_FIRST, vec![3, 0, 2, 1], 1, vec![1, 1]),
        (&MONO_HAS_NONE, vec![0, 2, 1], 2, vec![2, 2]),
        (&MONO_HAS_NONE, vec![0, 2, 1], 1, vec![1]),
        (&IN_ORDER, vec![0, 1, 2], 2, vec![2, 2]),
    ] {
        let mut adapter = start(layouts, None);
        assert!(adapter.activate(48_000.0, 1, FRAMES as u32));
        let plugin = adapter.as_plugin();
        unsafe { (*plugin).deactivate.unwrap()(plugin) };
        let list = listed(&adapter);
        assert_eq!(list.iter().map(|(id, _)| *id).collect::<Vec<_>>(), order, "{layouts:?}");
        let (id, _) = list.into_iter().find(|(_, main)| *main == track).expect("a layout that fits");
        let configs: &clap_plugin_audio_ports_config = unsafe { extension(plugin, EXT_AUDIO_PORTS_CONFIG) };
        assert!(unsafe { configs.select.unwrap()(plugin, id) });
        assert_eq!(inputs(&adapter), want, "{layouts:?} on a track of {track}");
        assert!(adapter.activate(48_000.0, 1, FRAMES as u32));
    }
}

#[test]
fn nothing_else_changes_the_layout_an_instance_starts_with() {
    use SpeakerLayout::{Mono, Stereo, Surround51};
    static NONE: [IoConfig; 1] = [IoConfig::STEREO];
    static OTHER_MAIN: [IoConfig; 2] = [IoConfig::STEREO, keyed(Mono, Mono)];
    static FIRST_HAS_ONE: [IoConfig; 2] = [keyed(Stereo, Mono), KEYED];
    static SKIPS_OTHER_MAIN: [IoConfig; 3] = [IoConfig::STEREO, keyed(Surround51, Stereo), keyed(Stereo, Mono)];
    static REFUSED: [IoConfig; 2] = [IoConfig::STEREO, KEYED];
    for (layouts, refuses, want, why) in [
        (&NONE[..], None, vec![2], "no sidechain anywhere"),
        (&OTHER_MAIN, None, vec![2], "a sidechain only with other main buses"),
        (&FIRST_HAS_ONE, None, vec![2, 1], "the first layout has its own"),
        (&SKIPS_OTHER_MAIN, None, vec![2, 1], "the first with the same main buses"),
        (&REFUSED, Some(KEYED), vec![2], "the plugin refuses it"),
    ] {
        let mut adapter = start(layouts, refuses);
        assert_eq!(inputs(&adapter), want, "{why}");
        assert!(adapter.activate(48_000.0, 1, FRAMES as u32), "{why}");
    }
}
