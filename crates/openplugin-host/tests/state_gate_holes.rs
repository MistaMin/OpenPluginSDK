//! No block is passed dry for a state call that the plugin answers quickly, and offline none at
//! all. REAPER's renders lost runs of blocks this way: the track info call announced itself, and
//! every block that started while it waited for the one in flight was passed dry. Counted with
//! `HostSession::dry_blocks` and seen in the audio, not assumed.

#[path = "common/state_plugin.rs"]
mod state_plugin;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use openplugin_core::TrackInfo;
use openplugin_host::HostSession;
use state_plugin::{Chunky, HOLD_SAVE, IN_SAVE};

static SERIAL: Mutex<()> = Mutex::new(());
const BLOCK: usize = 256;
/// 6 dB: a processed block differs from one passed dry.
const GAIN_DB: f32 = 6.0;

fn engine(offline: bool) -> HostSession {
    let e = HostSession::new(Box::new(Chunky::default()), 48_000.0, BLOCK, 2).unwrap();
    assert!(e.store_param(0, GAIN_DB));
    e.set_offline(offline);
    e
}

/// One block of a known signal; true when it came out processed, false when it passed dry.
fn block(e: &HostSession, n: u64) -> bool {
    let factor = 10f32.powf(GAIN_DB / 20.0);
    let input = |i: usize| 0.25 + 0.001 * ((n as usize * BLOCK + i) % 97) as f32;
    let mut left: Vec<f32> = (0..BLOCK).map(input).collect();
    let mut right = left.clone();
    assert!(e.process_stereo(&mut left, &mut right));
    left.iter().enumerate().all(|(i, v)| (v - input(i) * factor).abs() < 1e-5)
}

/// Blocks on one thread, back to back (an offline render) or paced like a host's periods (real
/// time), while this thread runs `calls` as a host's main thread does. How many blocks ran, and
/// how many came out unprocessed.
fn beside(e: &HostSession, paced: bool, calls: impl FnOnce()) -> (u64, u64) {
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            let (mut n, mut unprocessed) = (0u64, 0u64);
            while !stop.load(Ordering::Acquire) {
                if !block(e, n) {
                    unprocessed += 1;
                }
                n += 1;
                if paced {
                    std::thread::sleep(Duration::from_micros(500));
                }
            }
            (n, unprocessed)
        });
        std::thread::sleep(Duration::from_millis(10));
        calls();
        stop.store(true, Ordering::Release);
        audio.join().unwrap()
    })
}

fn track(round: u32) -> TrackInfo {
    // `TrackInfo` grows: built from its default, as a host's entry does.
    let mut info = TrackInfo::default();
    info.name = Some(format!("Track {round}"));
    info.colour = Some(round);
    info
}

/// Holds the plugin's next save for `hold` once it has started, from another thread.
fn hold_next_save(hold: Duration) -> std::thread::JoinHandle<()> {
    IN_SAVE.store(false, Ordering::SeqCst);
    HOLD_SAVE.store(true, Ordering::SeqCst);
    std::thread::spawn(move || {
        let start = Instant::now();
        while !IN_SAVE.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(5) {
            std::hint::spin_loop();
        }
        std::thread::sleep(hold);
        HOLD_SAVE.store(false, Ordering::SeqCst);
    })
}

#[test]
fn offline_no_block_is_passed_dry_for_track_info_saves_or_loads() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let e = engine(true);
    let (blocks, unprocessed) = beside(&e, false, || {
        for round in 0..200 {
            assert!(e.set_track_info(&track(round)));
            let saved = e.save_bytes().expect("save");
            assert!(e.load_bytes(&saved));
        }
    });
    assert!(blocks > 200, "the blocks ran beside the calls: {blocks}");
    assert_eq!(e.dry_blocks(), 0, "{} of {blocks} blocks passed dry", e.dry_blocks());
    assert_eq!(unprocessed, 0, "every block came out processed");
}

#[test]
fn offline_a_block_waits_for_a_long_save() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let e = engine(true);
    let (blocks, unprocessed) = beside(&e, false, || {
        let releaser = hold_next_save(Duration::from_millis(30));
        assert!(e.save_bytes().is_some());
        releaser.join().unwrap();
    });
    assert!(blocks > 1);
    assert_eq!((e.dry_blocks(), unprocessed), (0, 0), "the block in its way waited {blocks}");
}

#[test]
fn in_real_time_short_calls_cost_no_block() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let e = engine(false);
    let (blocks, unprocessed) = beside(&e, true, || {
        for round in 0..300 {
            assert!(e.set_track_info(&track(round)));
            if round % 6 == 0 {
                let saved = e.save_bytes().expect("save");
                assert!(e.load_bytes(&saved));
            }
        }
    });
    assert!(blocks > 10, "{blocks}");
    assert_eq!(e.dry_blocks(), 0, "{} of {blocks} blocks passed dry", e.dry_blocks());
    assert_eq!(unprocessed, 0);
}

#[test]
fn in_real_time_a_long_save_still_costs_its_blocks_and_they_are_counted() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let e = engine(false);
    let (blocks, unprocessed) = beside(&e, true, || {
        let releaser = hold_next_save(Duration::from_millis(30));
        assert!(e.save_bytes().is_some());
        releaser.join().unwrap();
        // A few more blocks after the save, so the count is settled.
        std::thread::sleep(Duration::from_millis(5));
    });
    assert!(e.dry_blocks() > 0, "a save held for 30 ms in real time costs blocks ({blocks} ran)");
    assert_eq!(e.dry_blocks(), unprocessed, "the counter is the blocks that came out unprocessed");
}
