//! The standalone player: host equivalence, callback shapes, channel mapping,
//! MIDI input, and hostile plugins.

use openplugin_core::{Category, DenormalGuard, IoConfig, NotePorts, ParamInfo, Plugin, PluginInfo, SpeakerLayout};
use openplugin_host::HostSession;
use openplugin_standalone::{MidiHandle, Player, StandIn};

fn noise(samples: usize, seed: u64) -> Vec<f32> {
    let mut state = seed;
    (0..samples)
        .map(|_| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            let unit = ((state >> 11) as f64 / (1u64 << 53) as f64) * 2.0 - 1.0;
            (unit * 0.25) as f32
        })
        .collect()
}

fn host_render(plugin: impl Plugin, rate: f64, max_block: usize, channels: usize, input: &[f32]) -> Vec<f32> {
    let session = HostSession::new(Box::new(plugin), rate, max_block, channels).unwrap();
    let mut out = input.to_vec();
    for chunk in out.chunks_mut(max_block * channels) {
        assert!(session.process_interleaved(chunk, channels));
    }
    out
}

#[test]
fn stand_in_matches_host_for_gain_at_48k_with_varying_callbacks() {
    let rate = 48_000.0;
    let frames = 48_000;
    let channels = 2;
    let max_block = 256;
    let input = noise(frames * channels, 0x1234_5678);

    let mut player = Player::new(Box::new(example_gain::GainPlugin::default()), rate, max_block).unwrap();
    let mut stand_in = StandIn::new(0xA5A5_5A5A, max_block);
    let got = stand_in.run(&mut player, Some((&input, channels)), channels, frames, |_| {});

    let want = host_render(example_gain::GainPlugin::default(), rate, max_block, channels, &input);
    assert_eq!(got, want);
}

#[test]
fn fixed_512_callbacks_at_44k_match_host() {
    let rate = 44_100.0;
    let frames = 44_100;
    let channels = 2;
    let max_block = 512;
    let input = noise(frames * channels, 0xCAFE_BABE);

    let mut player = Player::new(Box::new(example_gain::GainPlugin::default()), rate, max_block).unwrap();
    let mut got = vec![0.0f32; frames * channels];
    for start in (0..frames).step_by(512) {
        let n = (frames - start).min(512);
        let input_start = start * channels;
        let input_end = (start + n) * channels;
        let output_start = start * channels;
        let output_end = (start + n) * channels;
        player.process(&mut got[output_start..output_end], channels, Some((&input[input_start..input_end], channels)));
    }

    let want = host_render(example_gain::GainPlugin::default(), rate, max_block, channels, &input);
    assert_eq!(got, want);
}

fn render_blocks(player: &mut Player, input: &[f32], channels: usize, frames: usize, block: usize, zero_between: bool) -> Vec<f32> {
    let mut out = vec![0.0f32; frames * channels];
    let mut done = 0usize;
    while done < frames {
        if zero_between {
            player.process(&mut [], channels, None);
        }
        let n = (frames - done).min(block);
        let input_start = done * channels;
        let input_end = (done + n) * channels;
        let output_start = done * channels;
        let output_end = (done + n) * channels;
        player.process(&mut out[output_start..output_end], channels, Some((&input[input_start..input_end], channels)));
        done += n;
    }
    if zero_between {
        player.process(&mut [], channels, None);
    }
    out
}

#[test]
fn large_zero_and_one_frame_callbacks_match_one_long_run() {
    let rate = 48_000.0;
    let frames = 1_000;
    let channels = 2;
    let max_block = 128;
    let input = noise(frames * channels, 0x0BAD_F00D);

    let mut baseline_player = Player::new(Box::new(example_gain::GainPlugin::default()), rate, max_block).unwrap();
    let baseline = render_blocks(&mut baseline_player, &input, channels, frames, max_block, false);

    // One callback larger than the prepared largest block.
    let mut large_player = Player::new(Box::new(example_gain::GainPlugin::default()), rate, max_block).unwrap();
    let mut large = vec![0.0f32; frames * channels];
    large_player.process(&mut large, channels, Some((&input, channels)));

    // A 0-frame callback between every block.
    let mut zero_player = Player::new(Box::new(example_gain::GainPlugin::default()), rate, max_block).unwrap();
    let with_zero = render_blocks(&mut zero_player, &input, channels, frames, max_block, true);

    // A 1-frame callback at a time.
    let mut one_player = Player::new(Box::new(example_gain::GainPlugin::default()), rate, max_block).unwrap();
    let one = render_blocks(&mut one_player, &input, channels, frames, 1, false);

    assert_eq!(large, baseline);
    assert_eq!(with_zero, baseline);
    assert_eq!(one, baseline);
}

static NO_PARAMS: [ParamInfo; 0] = [];

static PASS_INFO: PluginInfo = PluginInfo::new("com.example.standalone.pass", "Pass", "Test", "0.1.0", Category::Utility, &NO_PARAMS);

struct Pass;

impl Plugin for Pass {
    fn info(&self) -> &'static PluginInfo {
        &PASS_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
}

static MONO_LAYOUTS: [IoConfig; 1] = [IoConfig { input: SpeakerLayout::Mono, output: SpeakerLayout::Mono, sidechain: None }];

struct MonoPass;

impl Plugin for MonoPass {
    fn info(&self) -> &'static PluginInfo {
        &PASS_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn supported_layouts(&self) -> &'static [IoConfig] {
        &MONO_LAYOUTS
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
}

fn ramp_input(frames: usize, channels: usize) -> Vec<f32> {
    (0..frames * channels)
        .map(|i| {
            let frame = i / channels;
            let channel = i % channels;
            (frame * 10 + channel + 1) as f32
        })
        .collect()
}

fn run_pass(mono: bool, device_out: usize, device_in: Option<usize>, frames: usize) -> (Vec<f32>, Vec<f32>) {
    let input = device_in.map_or_else(Vec::new, |channels| ramp_input(frames, channels));
    let plugin: Box<dyn Plugin> = if mono { Box::new(MonoPass) } else { Box::new(Pass) };
    let mut player = Player::new(plugin, 48_000.0, 64).unwrap();
    let mut out = vec![0.0f32; frames * device_out];
    player.process(&mut out, device_out, device_in.map(|channels| (&input[..], channels)));
    (input, out)
}

#[test]
fn mono_plugin_plays_on_first_two_device_channels_and_further_are_silent() {
    let frames = 4;
    // Stereo device.
    let (input, out) = run_pass(true, 2, Some(2), frames);
    for frame in 0..frames {
        assert_eq!(out[frame * 2], input[frame * 2], "frame {frame} channel 0");
        assert_eq!(out[frame * 2 + 1], input[frame * 2], "frame {frame} channel 1");
    }
    // Six-channel device: first two carry the mono output, the rest are silent.
    let (input, out) = run_pass(true, 6, Some(2), frames);
    for frame in 0..frames {
        assert_eq!(out[frame * 6], input[frame * 2], "frame {frame} channel 0");
        assert_eq!(out[frame * 6 + 1], input[frame * 2], "frame {frame} channel 1");
        for channel in 2..6 {
            assert_eq!(out[frame * 6 + channel], 0.0, "frame {frame} channel {channel}");
        }
    }
    // Missing input is silence.
    let (_, out) = run_pass(true, 2, None, frames);
    assert!(out.iter().all(|&s| s == 0.0));
}

#[test]
fn stereo_plugin_maps_device_channels_and_missing_input_is_silence() {
    let frames = 4;
    // One device channel: plugin channel 0 only.
    let (input, out) = run_pass(false, 1, Some(2), frames);
    for frame in 0..frames {
        assert_eq!(out[frame], input[frame * 2], "frame {frame}");
    }
    let (input, out) = run_pass(false, 1, Some(1), frames);
    for frame in 0..frames {
        assert_eq!(out[frame], input[frame], "frame {frame}");
    }
    // Six device channels, two input channels: first two pass through, rest silent.
    let (input, out) = run_pass(false, 6, Some(2), frames);
    for frame in 0..frames {
        assert_eq!(out[frame * 6], input[frame * 2], "frame {frame} channel 0");
        assert_eq!(out[frame * 6 + 1], input[frame * 2 + 1], "frame {frame} channel 1");
        for channel in 2..6 {
            assert_eq!(out[frame * 6 + channel], 0.0, "frame {frame} channel {channel}");
        }
    }
    // Six device channels, one input channel: the missing plugin input channel is silence.
    let (input, out) = run_pass(false, 6, Some(1), frames);
    for frame in 0..frames {
        assert_eq!(out[frame * 6], input[frame], "frame {frame} channel 0");
        for channel in 1..6 {
            assert_eq!(out[frame * 6 + channel], 0.0, "frame {frame} channel {channel}");
        }
    }
    // No input at all.
    let (_, out) = run_pass(false, 6, None, frames);
    assert!(out.iter().all(|&s| s == 0.0));
}

static NOTE_INFO: PluginInfo = PluginInfo::new("com.example.standalone.note", "Note", "Test", "0.1.0", Category::Utility, &NO_PARAMS);

struct NoteEcho {
    value: f32,
}

impl Default for NoteEcho {
    fn default() -> Self {
        Self { value: 0.0 }
    }
}

impl Plugin for NoteEcho {
    fn info(&self) -> &'static PluginInfo {
        &NOTE_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn note_ports(&self) -> NotePorts {
        NotePorts { input: true, output: false }
    }
    fn note_on_channel(&mut self, offset: usize, channel: u8, note: u8, velocity: u8) {
        self.value = channel as f32 * 1_000_000.0 + note as f32 * 1_000.0 + velocity as f32 + offset as f32;
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        for channel in io {
            channel[..frames].fill(self.value);
        }
    }
}

#[test]
fn midi_handle_note_reaches_the_plugin() {
    let mut player = Player::new(Box::new(NoteEcho::default()), 48_000.0, 64).unwrap();
    let mut midi = player.midi_handle().unwrap();
    assert!(midi.send([0x90, 60, 100]));
    let mut out = [0.0f32; 128];
    player.process(&mut out, 2, None);
    let expected = 60.0 * 1_000.0 + 100.0;
    assert!(out.iter().all(|&s| s == expected), "got {:?}", &out[..4]);
}

#[test]
fn full_midi_queue_refuses_and_counts() {
    let mut player = Player::new(Box::new(NoteEcho::default()), 48_000.0, 64).unwrap();
    let mut midi = player.midi_handle().unwrap();
    let mut accepted = 0u64;
    while midi.send([0x90, 60, 100]) {
        accepted += 1;
        assert!(accepted < 10_000, "the queue never filled");
    }
    assert!(accepted > 0);
    assert_eq!(midi.dropped(), 1);
    assert!(!midi.send([0x90, 61, 101]));
    assert_eq!(midi.dropped(), 2);

    // The callback drains the queue, so the next message fits again.
    let mut out = [0.0f32; 128];
    player.process(&mut out, 2, None);
    assert!(midi.send([0x90, 62, 102]));
    assert_eq!(midi.dropped(), 2);
}

static BOMB_INFO: PluginInfo = PluginInfo::new("com.example.standalone.bomb", "Bomb", "Test", "0.1.0", Category::Utility, &NO_PARAMS);

struct Bomb;

impl Plugin for Bomb {
    fn info(&self) -> &'static PluginInfo {
        &BOMB_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {
        panic!("plugin panic");
    }
}

static NAN_INFO: PluginInfo = PluginInfo::new("com.example.standalone.nan", "Nan", "Test", "0.1.0", Category::Utility, &NO_PARAMS);

struct NotFinite;

impl Plugin for NotFinite {
    fn info(&self) -> &'static PluginInfo {
        &NAN_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        for (index, channel) in io.iter_mut().enumerate() {
            let value = if index == 0 { f32::NAN } else { f32::INFINITY };
            channel[..frames].fill(value);
        }
    }
}

#[test]
fn a_panicking_plugin_gives_silence() {
    let mut player = Player::new(Box::new(Bomb), 48_000.0, 64).unwrap();
    let mut out = [9.0f32; 256];
    player.process(&mut out, 2, None);
    assert!(out.iter().all(|&s| s == 0.0));
    // Still alive for the next callback.
    out.fill(9.0);
    player.process(&mut out, 2, None);
    assert!(out.iter().all(|&s| s == 0.0));
}

#[test]
fn non_finite_plugin_output_gives_silence() {
    let mut player = Player::new(Box::new(NotFinite), 48_000.0, 64).unwrap();
    let mut out = [9.0f32; 256];
    player.process(&mut out, 2, None);
    assert!(out.iter().all(|&s| s == 0.0));
}

static FLUSH_INFO: PluginInfo = PluginInfo::new("com.example.standalone.flush", "Flush", "Test", "0.1.0", Category::Utility, &NO_PARAMS);

struct FlushProbe;

impl Plugin for FlushProbe {
    fn info(&self) -> &'static PluginInfo {
        &FLUSH_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn flush_denormals(&self) -> bool {
        false
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        let value = if DenormalGuard::flushing() { 1.0 } else { 0.0 };
        for channel in io {
            channel[..frames].fill(value);
        }
    }
}

#[test]
fn callback_runs_with_denormals_flushed() {
    if !DenormalGuard::SUPPORTED {
        return;
    }
    let mut player = Player::new(Box::new(FlushProbe), 48_000.0, 64).unwrap();
    let mut out = [0.0f32; 128];
    player.process(&mut out, 2, None);
    assert!(out.iter().all(|&s| s == 1.0));
}

#[test]
fn unsupported_rate_is_refused() {
    assert!(Player::new(Box::new(Pass), 1.0, 64).is_err());
}

fn assert_send<T: Send>() {}

#[test]
fn player_and_midi_handle_are_send() {
    assert_send::<Player>();
    assert_send::<MidiHandle>();
}

static CC_INFO: PluginInfo = PluginInfo::new("com.example.standalone.cc", "Cc", "Test", "0.1.0", Category::Utility, &NO_PARAMS);

/// Plays how many All Notes Off messages it has had, and how many times the pedal went up.
#[derive(Default)]
struct NotesOffCount {
    count: f32,
    channels: f32,
}

impl Plugin for NotesOffCount {
    fn info(&self) -> &'static PluginInfo {
        &CC_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn note_ports(&self) -> NotePorts {
        NotePorts { input: true, output: false }
    }
    fn midi(&mut self, _: usize, message: [u8; 3]) {
        if message[0] & 0xF0 == 0xB0 && message[1] == 123 {
            self.count += 1.0;
        }
        if message[0] & 0xF0 == 0xB0 && message[1] == 64 && message[2] == 0 {
            self.channels += 1.0;
        }
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        io[0][..frames].fill(self.count);
        io[1][..frames].fill(self.channels);
    }
}

#[test]
fn notes_off_and_pedal_up_reach_all_16_channels_once_even_with_a_full_queue() {
    let mut player = Player::new(Box::new(NotesOffCount::default()), 48_000.0, 64).unwrap();
    let mut midi = player.midi_handle().unwrap();
    let mut out = [1.0f32; 2];
    player.process(&mut out, 2, None);
    assert_eq!(out, [0.0, 0.0]);

    while midi.send([0x90, 60, 100]) {}
    player.notes_off().store(true, std::sync::atomic::Ordering::Release);
    player.process(&mut out, 2, None);
    assert_eq!(out, [16.0, 16.0], "notes off and pedal up on 16 channels");
    player.process(&mut out, 2, None);
    assert_eq!(out, [16.0, 16.0], "sent once");
}

static HOLD_INFO: PluginInfo = PluginInfo::new("com.example.standalone.hold", "Hold", "Test", "0.1.0", Category::Utility, &NO_PARAMS);

/// Plays 1.0 while a note is held.
#[derive(Default)]
struct Hold {
    held: bool,
}

impl Plugin for Hold {
    fn info(&self) -> &'static PluginInfo {
        &HOLD_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {
        self.held = false;
    }
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn note_ports(&self) -> NotePorts {
        NotePorts { input: true, output: false }
    }
    fn note_on_channel(&mut self, _: usize, _: u8, _: u8, _: u8) {
        self.held = true;
    }
    fn note_off(&mut self, _: usize, _: u8) {
        self.held = false;
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        for channel in io {
            channel[..frames].fill(if self.held { 1.0 } else { 0.0 });
        }
    }
}

#[test]
fn a_note_held_over_a_reopening_ends() {
    let mut player = Player::new(Box::new(Hold::default()), 48_000.0, 64).unwrap();
    let mut midi = player.midi_handle().unwrap();
    assert!(midi.send([0x90, 60, 100]));
    let mut out = [0.0f32; 8];
    player.process(&mut out, 2, None);
    assert_eq!(out, [1.0; 8], "the note sounds");

    // The device goes and comes back; the key was let go while no MIDI input was open.
    let session = player.session();
    drop((player, midi));
    let mut player = Player::with_session(session, 44_100.0, 128).unwrap();
    player.process(&mut out, 2, None);
    assert_eq!(out, [0.0; 8], "the note went on after the reopening");
}
