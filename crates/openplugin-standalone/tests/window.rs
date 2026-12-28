//! The standalone path without a device or a window: `engine` with a device
//! stand-in that hands the callback back, and `editor_for`.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use openplugin_core::{Category, Editor, EditorHost, Frame, MeterFrame, ParamInfo, Plugin, PluginInfo, Unit};
use openplugin_host::HostSession;
use openplugin_standalone::{editor_for, engine, Callback, Engine};
use openplugin_testing::alloc::{is_installed, measure};

openplugin_testing::install_allocator!();

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("level", "Level", 0.0, 1.0, 0.5, Unit::None)];
static INFO: PluginInfo = PluginInfo::new("com.example.standalone.tone", "Tone", "Test", "0.1.0", Category::Utility, &PARAMS);

/// A source that needs no input: a ramp that depends on the sample rate, times `level`.
struct Tone {
    level: f32,
    step: f32,
    phase: f32,
    prepared: Arc<AtomicU64>,
    dropped: Arc<AtomicBool>,
    refuse_rate: bool,
}

impl Tone {
    fn new() -> Self {
        Self { level: 0.5, step: 0.0, phase: 0.0, prepared: Arc::default(), dropped: Arc::default(), refuse_rate: false }
    }
}

impl Drop for Tone {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::Release);
    }
}

impl Plugin for Tone {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn accepts_sample_rate(&self, _: f32) -> bool {
        !self.refuse_rate
    }
    fn prepare(&mut self, sample_rate: f32, max_block: usize, _: usize) {
        self.step = 441.0 / sample_rate;
        self.prepared.store(((sample_rate as u64) << 32) | max_block as u64, Ordering::Release);
    }
    fn reset(&mut self) {
        self.phase = 0.0;
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id == "level" {
            self.level = value;
        }
        id == "level"
    }
    fn param(&self, id: &str) -> Option<f32> {
        (id == "level").then_some(self.level)
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        for frame in 0..frames {
            self.phase = (self.phase + self.step).fract();
            for channel in io.iter_mut() {
                channel[frame] = (self.phase - 0.5) * self.level;
            }
        }
    }
}

type Seen = (Vec<(usize, f32)>, usize, Option<EditorHost>);

thread_local! {
    /// What the probe editor was told: parameters, meter frames, and its host.
    static SEEN: RefCell<Seen> = const { RefCell::new((Vec::new(), 0, None)) };
}

struct Probe;

impl Editor for Probe {
    fn size(&self) -> (u32, u32) {
        (8, 8)
    }
    fn param_changed(&mut self, index: usize, plain: f32) {
        SEEN.with_borrow_mut(|seen| seen.0.push((index, plain)));
    }
    fn meters_changed(&mut self, _: &MeterFrame) {
        SEEN.with_borrow_mut(|seen| seen.1 += 1);
    }
    fn render(&mut self, _: f32) -> Frame<'_> {
        Frame::new(&[], 0, 0)
    }
}

fn make_probe(host: EditorHost) -> Option<Box<dyn Editor>> {
    SEEN.with_borrow_mut(|seen| *seen = (Vec::new(), 0, Some(host)));
    Some(Box::new(Probe))
}

fn gesture(index: usize, plain: f32) {
    let host = SEEN.with_borrow(|seen| seen.2.clone()).unwrap();
    host.perform(index, plain);
}

/// A device stand-in: asks for the callback like a device of this format, and hands it back.
fn stand_in(plugin: impl Plugin + 'static, rate: f64, channels: u16, max_frames: u32) -> Engine<Callback> {
    engine(Box::new(plugin), |build| Some(build(rate, channels, max_frames)))
}

/// `frames` frames in callbacks of sizes that vary by `seed`, from 1 to `max` frames.
fn play(callback: &mut Callback, channels: usize, frames: usize, max: usize, mut seed: u64) -> Vec<f32> {
    // Not silence: a callback that does not run leaves the ones.
    let mut output = vec![1.0f32; frames * channels];
    let mut done = 0;
    while done < frames {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        let n = (1 + (seed >> 33) as usize % max).min(frames - done);
        callback(&mut output[done * channels..(done + n) * channels]);
        done += n;
    }
    output
}

fn host_render(plugin: impl Plugin + 'static, rate: f64, max_block: usize, frames: usize, level: Option<f32>) -> Vec<f32> {
    let session = HostSession::new(Box::new(plugin), rate, max_block, 2).unwrap();
    if let Some(level) = level {
        assert!(session.store_param(0, level));
    }
    let mut out = vec![0.0f32; frames * 2];
    for chunk in out.chunks_mut(max_block * 2) {
        assert!(session.process_interleaved(chunk, 2));
    }
    out
}

#[test]
fn gain_runs_one_second_through_the_standalone_path_and_matches_host() {
    // The standalone opens no input, so the gain example gets silence, here and in the host.
    // The buffer arrives full of ones: zeros prove the callback wrote the whole second.
    let mut engine = stand_in(example_gain::GainPlugin::default(), 48_000.0, 2, 256);
    let got = play(engine.stream.as_mut().unwrap(), 2, 48_000, 256, 0xA5A5);
    assert_eq!(got, host_render(example_gain::GainPlugin::default(), 48_000.0, 256, 48_000, None));
}

#[test]
fn a_source_runs_one_second_and_matches_host_after_a_gesture() {
    let mut engine = stand_in(Tone::new(), 44_100.0, 2, 300);
    let (_editor, _poll) = editor_for(engine.session.as_ref(), make_probe).unwrap();
    gesture(0, 0.8);
    let got = play(engine.stream.as_mut().unwrap(), 2, 44_100, 300, 7);
    assert!(got.iter().any(|&sample| sample.abs() > 0.3), "the source is silent");
    assert_eq!(got, host_render(Tone::new(), 44_100.0, 300, 44_100, Some(0.8)));
}

#[test]
fn a_gesture_changes_the_next_block() {
    let mut engine = stand_in(Tone::new(), 48_000.0, 2, 64);
    let (_editor, _poll) = editor_for(engine.session.as_ref(), make_probe).unwrap();
    let callback = engine.stream.as_mut().unwrap();
    let mut before = [0.0f32; 128];
    callback(&mut before);
    gesture(0, 1.0);
    assert_eq!(engine.session.as_ref().unwrap().load_param(0), 1.0);
    let mut after = [0.0f32; 128];
    callback(&mut after);
    let peak = |block: &[f32]| block.iter().fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    assert!(peak(&after) > 1.5 * peak(&before), "{} then {}", peak(&before), peak(&after));
}

#[test]
fn the_editor_hears_of_engine_changes_and_meters() {
    let mut engine = stand_in(Tone::new(), 48_000.0, 2, 64);
    let session = engine.session.clone().unwrap();
    let (mut editor, mut poll) = editor_for(Some(&session), make_probe).unwrap();
    // The values at the start.
    assert_eq!(SEEN.with_borrow(|seen| seen.0.clone()), [(0, 0.5)]);
    poll(editor.as_mut());
    assert_eq!(SEEN.with_borrow(|seen| (seen.0.len(), seen.1)), (1, 0), "nothing changed, nothing ran");

    assert!(session.store_param(0, 0.25)); // as a preset or a loaded state does
    (engine.stream.as_mut().unwrap())(&mut [0.0f32; 128]);
    poll(editor.as_mut());
    assert_eq!(SEEN.with_borrow(|seen| (seen.0.clone(), seen.1)), (vec![(0, 0.5), (0, 0.25)], 1));
    poll(editor.as_mut());
    assert_eq!(SEEN.with_borrow(|seen| (seen.0.len(), seen.1)), (2, 1), "told once");
}

#[test]
fn no_device_leaves_an_editor_that_works() {
    let engine = engine(Box::new(Tone::new()), |_| None::<Callback>);
    assert!(engine.stream.is_none());
    let (mut editor, mut poll) = editor_for(engine.session.as_ref(), make_probe).expect("an editor with no device");
    gesture(0, 0.75);
    assert_eq!(engine.session.as_ref().unwrap().load_param(0), 0.75);
    poll(editor.as_mut());
    assert_eq!(SEEN.with_borrow(|seen| seen.0.clone()), [(0, 0.5), (0, 0.75)]);
}

#[test]
fn a_device_that_fails_after_it_asked_for_the_callback_leaves_an_editor_that_works() {
    let engine = engine(Box::new(Tone::new()), |build| {
        drop(build(48_000.0, 2, 64));
        None::<Callback>
    });
    assert!(engine.stream.is_none() && engine.session.is_some());
    assert!(editor_for(engine.session.as_ref(), make_probe).is_some());
}

#[test]
fn a_refused_rate_is_silence_and_an_editor() {
    let mut tone = Tone::new();
    tone.refuse_rate = true;
    let mut engine = stand_in(tone, 48_000.0, 2, 64);
    assert!(engine.session.is_none() && engine.midi.is_none());
    let mut block = [1.0f32; 128];
    (engine.stream.as_mut().unwrap())(&mut block);
    assert_eq!(block, [0.0; 128]);
    let (mut editor, mut poll) = editor_for(engine.session.as_ref(), make_probe).expect("an editor with no engine");
    gesture(0, 0.75);
    poll(editor.as_mut());
}

#[test]
fn rate_block_and_channels_come_from_the_device() {
    let tone = Tone::new();
    let prepared = Arc::clone(&tone.prepared);
    let mut engine = stand_in(tone, 96_000.0, 6, 300);
    assert_eq!(prepared.load(Ordering::Acquire), (96_000 << 32) | 300);

    // Larger than the device said, one frame, and none.
    let callback = engine.stream.as_mut().unwrap();
    for frames in [1_000usize, 1, 0] {
        let mut block = vec![9.0f32; frames * 6];
        callback(&mut block);
        for frame in block.chunks(6) {
            assert!(frame[0] != 0.0 && frame[0] == frame[1], "the plugin's two channels");
            assert_eq!(frame[2..], [0.0; 4], "further device channels are silent");
        }
    }

    // One device channel.
    let mut engine = stand_in(Tone::new(), 48_000.0, 1, 64);
    let mut block = [9.0f32; 64];
    (engine.stream.as_mut().unwrap())(&mut block);
    assert!(block.iter().all(|&sample| sample != 9.0 && sample.abs() <= 0.5));
}

#[test]
fn the_callback_does_not_allocate_while_gestures_and_midi_arrive() {
    assert!(is_installed(), "the counting allocator is not installed");
    let mut engine = stand_in(Tone::new(), 48_000.0, 2, 128);
    let session = engine.session.clone().unwrap();
    let mut midi = engine.midi.take().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let sender_stop = Arc::clone(&stop);
    let sender = std::thread::spawn(move || {
        let mut i = 0usize;
        while !sender_stop.load(Ordering::Relaxed) {
            let _ = midi.send([0x90, (i & 0x7f) as u8, 100]);
            session.store_param(0, (i % 100) as f32 / 100.0);
            i += 1;
        }
    });
    let callback = engine.stream.as_mut().unwrap();
    let mut block = [0.0f32; 600]; // 300 frames: more than the largest block
    for _ in 0..200 {
        let (_, counts) = measure(|| callback(&mut block));
        assert_eq!((counts.allocs, counts.frees), (0, 0), "the callback allocated");
    }
    stop.store(true, Ordering::Relaxed);
    sender.join().unwrap();
}

#[test]
fn the_plugin_outlives_everything_but_the_callback() {
    let tone = Tone::new();
    let dropped = Arc::clone(&tone.dropped);
    let Engine { session, midi, notes_off, stream } = stand_in(tone, 48_000.0, 2, 64);
    let editor = editor_for(session.as_ref(), make_probe);
    // The window and all it holds go first, as when a window closes before its stream stops.
    drop((editor, session, midi, notes_off));
    SEEN.with_borrow_mut(|seen| seen.2 = None);
    assert!(!dropped.load(Ordering::Acquire), "the plugin went while its callback could still run");
    let mut callback = stream.unwrap();
    let mut block = [0.0f32; 128];
    callback(&mut block);
    assert!(block.iter().any(|&sample| sample != 0.0));
    drop(callback);
    assert!(dropped.load(Ordering::Acquire));
}
