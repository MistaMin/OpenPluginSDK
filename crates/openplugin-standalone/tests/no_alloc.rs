//! The audio callback allocates nothing and frees nothing.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use openplugin_core::{Category, ParamInfo, Plugin, PluginInfo, Unit};
use openplugin_standalone::{Player, StandIn};
use openplugin_testing::alloc::{is_installed, measure};

openplugin_testing::install_allocator!();

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db)];
static INFO: PluginInfo = PluginInfo::new("com.example.standalone.no-alloc", "No Alloc", "Test", "0.1.0", Category::Utility, &PARAMS);

struct Gain {
    linear: f32,
}

impl Default for Gain {
    fn default() -> Self {
        Self { linear: 1.0 }
    }
}

impl Plugin for Gain {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {
        self.linear = 0.5;
    }
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id != "gain" {
            return false;
        }
        self.linear = 10f32.powf(PARAMS[0].clamp(value) / 20.0);
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        (id == "gain").then_some(0.0)
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        for channel in io {
            for sample in &mut channel[..frames] {
                *sample *= self.linear;
            }
        }
    }
}

#[test]
fn player_callback_does_not_allocate() {
    assert!(is_installed(), "the counting allocator is not installed");

    let frames = 2_048;
    let input: Vec<f32> = (0..frames * 2).map(|i| ((i % 97) as f32 - 48.0) / 100.0).collect();
    let mut player = Player::new(Box::new(Gain::default()), 48_000.0, 128).unwrap();
    let mut midi = player.midi_handle().unwrap();
    for k in 0..8 {
        assert!(midi.send([0xB0, 1, k]));
    }

    // One callback larger than the largest block, with MIDI queued.
    let mut output = vec![0.0f32; frames * 6];
    let (_, counts) = measure(|| player.process(&mut output, 6, Some((&input, 2))));
    assert_eq!((counts.allocs, counts.frees), (0, 0), "large callback allocated");

    // 0 frames.
    let (_, counts) = measure(|| player.process(&mut [], 6, None));
    assert_eq!((counts.allocs, counts.frees), (0, 0), "0-frame callback allocated");

    // 1 frame.
    let mut one = [0.0f32; 6];
    let input_one = [0.5f32; 2];
    let (_, counts) = measure(|| player.process(&mut one, 6, Some((&input_one, 2))));
    assert_eq!((counts.allocs, counts.frees), (0, 0), "1-frame callback allocated");

    // The stand-in's hook runs before and after every callback; the whole run
    // allocates only the collected output buffer.
    let mut stand_in = StandIn::new(0x5EED, 300);
    let mut before = 0usize;
    let mut after = 0usize;
    let (out, counts) = measure(|| {
        stand_in.run(&mut player, Some((&input, 2)), 6, 1_024, |inside| {
            if inside {
                before += 1;
            } else {
                after += 1;
            }
        })
    });
    assert_eq!(before, after);
    assert!(before > 1, "the stand-in ran only one callback");
    assert_eq!(out.len(), 1_024 * 6);
    assert_eq!(counts.allocs, 1, "a callback allocated beyond the collected output");
    assert_eq!(counts.frees, 0, "a callback freed memory");
}

#[test]
fn callback_does_not_allocate_while_midi_arrives() {
    let mut player = Player::new(Box::new(Gain::default()), 48_000.0, 128).unwrap();
    let mut midi = player.midi_handle().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let sender_stop = Arc::clone(&stop);
    let sender = thread::spawn(move || {
        for i in 0..100_000usize {
            if sender_stop.load(Ordering::Relaxed) {
                break;
            }
            let _ = midi.send([0xB0, 1, (i & 0x7f) as u8]);
        }
    });

    let mut output = [0.0f32; 256];
    for _ in 0..64 {
        let (_, counts) = measure(|| player.process(&mut output, 2, None));
        assert_eq!((counts.allocs, counts.frees), (0, 0), "callback allocated while MIDI arrived");
    }
    stop.store(true, Ordering::Relaxed);
    sender.join().unwrap();
}
