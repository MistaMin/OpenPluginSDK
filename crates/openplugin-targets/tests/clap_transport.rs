//! The transport a CLAP host sends reaches `Plugin::set_transport` with the song
//! position in samples, as the other formats give it: from the host's seconds
//! timeline when it has one, else from its steady sample counter.

use std::sync::{Arc, Mutex};

use openplugin_core::{Category, ParamInfo, Plugin, PluginInfo, Transport, Unit};
use openplugin_targets::clap_abi::*;
use openplugin_targets::ClapAdapter;

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("level", "Level", 0.0, 1.0, 1.0, Unit::None)];
static INFO: PluginInfo = PluginInfo::new("com.opengrid.test.transport", "Transport Probe", "OpenGrid", "0.0.1", Category::Utility, &PARAMS);

struct Probe {
    seen: Arc<Mutex<Vec<(bool, i64, f64)>>>,
    whole: Arc<Mutex<Vec<Transport>>>,
}

impl Plugin for Probe {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, _: f32) -> bool {
        id == "level"
    }
    fn param(&self, id: &str) -> Option<f32> {
        (id == "level").then_some(1.0)
    }
    fn set_transport(&mut self, transport: &Transport) {
        if let Ok(mut seen) = self.seen.try_lock() {
            seen.push((transport.playing, transport.sample_pos, transport.seconds));
        }
        if let Ok(mut whole) = self.whole.try_lock() {
            whole.push(*transport);
        }
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
}

fn block(plugin: *const clap_plugin, transport: Option<&clap_event_transport>, steady_time: i64) {
    let mut left = [0.0f32; 64];
    let mut right = [0.0f32; 64];
    let mut pointers = [left.as_mut_ptr(), right.as_mut_ptr()];
    let input = clap_audio_buffer { data32: pointers.as_mut_ptr(), data64: std::ptr::null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
    let mut output = clap_audio_buffer { data32: pointers.as_mut_ptr(), data64: std::ptr::null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
    let process = clap_process {
        steady_time,
        frames_count: 64,
        transport: transport.map_or(std::ptr::null(), |t| t as *const _),
        audio_inputs: &input,
        audio_outputs: &mut output,
        audio_inputs_count: 1,
        audio_outputs_count: 1,
        in_events: std::ptr::null(),
        out_events: std::ptr::null(),
    };
    assert_eq!(unsafe { (*plugin).process.unwrap()(plugin, &process) }, PROCESS_CONTINUE);
}

fn transport(flags: u32, seconds: f64) -> clap_event_transport {
    let mut t: clap_event_transport = unsafe { std::mem::zeroed() };
    t.header.size = std::mem::size_of::<clap_event_transport>() as u32;
    t.flags = flags;
    t.song_pos_seconds = (seconds * (1i64 << 31) as f64).round() as i64;
    t
}

#[test]
fn the_sample_position_is_the_song_position() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut adapter = ClapAdapter::new(Probe { seen: seen.clone(), whole: Arc::default() });
    let plugin = adapter.as_plugin();
    assert!(adapter.activate(48_000.0, 1, 64));
    // A host with a seconds timeline: 2.5 s into the song, whatever its steady counter says.
    block(plugin, Some(&transport(TRANSPORT_IS_PLAYING | TRANSPORT_HAS_SECONDS, 2.5)), 7);
    // A loop back to 0.5 s: the position follows the song, the steady counter only grows.
    block(plugin, Some(&transport(TRANSPORT_IS_PLAYING | TRANSPORT_HAS_SECONDS, 0.5)), 71);
    // No seconds timeline: the steady counter is all there is.
    block(plugin, Some(&transport(TRANSPORT_IS_PLAYING, 0.0)), 135);
    block(plugin, Some(&transport(0, 0.0)), -1);
    // No transport at all (a free-running host): not playing, at the steady counter. Before, the
    // plugin kept the last block's transport.
    block(plugin, None, 199);
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen, [(true, 120_000, 2.5), (true, 24_000, 0.5), (true, 135, 0.0), (false, 0, 0.0), (false, 199, 0.0)]);
}

#[test]
fn the_loop_reaches_the_plugin_only_while_the_host_loops_in_beats() {
    let whole = Arc::new(Mutex::new(Vec::new()));
    let mut adapter = ClapAdapter::new(Probe { seen: Arc::default(), whole: whole.clone() });
    let plugin = adapter.as_plugin();
    assert!(adapter.activate(48_000.0, 1, 64));
    let beats = |b: f64| (b * (1i64 << 31) as f64) as i64;
    let looped = |flags: u32, start: f64, end: f64| {
        let mut t = transport(flags, 0.0);
        (t.loop_start_beats, t.loop_end_beats) = (beats(start), beats(end));
        // A loop in seconds is not one in beats.
        (t.loop_start_seconds, t.loop_end_seconds) = (beats(100.0), beats(200.0));
        t
    };
    let on = TRANSPORT_IS_PLAYING | TRANSPORT_HAS_BEATS | TRANSPORT_IS_LOOP_ACTIVE;
    block(plugin, Some(&looped(on, 8.0, 16.0)), 0);
    // The next block has no loop: empty again.
    block(plugin, Some(&looped(TRANSPORT_IS_PLAYING | TRANSPORT_HAS_BEATS, 8.0, 16.0)), 64);
    // Loop points without the beats timeline, a loop of no length, one that runs backwards, a negative start.
    block(plugin, Some(&looped(TRANSPORT_IS_PLAYING | TRANSPORT_HAS_SECONDS | TRANSPORT_IS_LOOP_ACTIVE, 8.0, 16.0)), 128);
    block(plugin, Some(&looped(on, 8.0, 8.0)), 192);
    block(plugin, Some(&looped(on, 8.0, 4.0)), 256);
    block(plugin, Some(&looped(on, -4.0, 4.0)), 320);
    block(plugin, Some(&looped(on, 8.0, 16.0)), 384);
    // No transport at all clears it.
    block(plugin, None, 448);
    let whole = whole.lock().unwrap().clone();
    let loops: Vec<_> = whole.iter().map(|t| t.loop_range).collect();
    assert_eq!(loops, [Some((8.0, 16.0)), None, None, None, None, Some((-4.0, 4.0)), Some((8.0, 16.0)), None]);
    // CLAP has no timecode rate, host clock or edit origin (`steady_time` counts samples, it is no clock).
    assert!(whole.iter().all(|t| t.timecode.is_none() && t.host_time_ns.is_none() && t.edit_origin.is_none()));
}
