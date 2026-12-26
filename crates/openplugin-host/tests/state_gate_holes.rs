//! No block is passed dry for a state call that the plugin answers quickly, and offline none at
//! all. REAPER's renders lost runs of blocks this way: the track info call announced itself, and
//! every block that started while it waited for the one in flight was passed dry. Counted with
//! `HostSession::dry_blocks` and seen in the audio, not assumed. Every test proves that blocks ran
//! beside its calls: the calls go on until enough blocks have, with no wall clock between them.
//! Offline they also prove that blocks met calls; in real time a call keeps out of a block's way.

#[path = "common/state_plugin.rs"]
mod state_plugin;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use openplugin_core::gate::AUDIO_SPIN;
use openplugin_core::{Plugin, PluginInfo, TrackInfo};
use openplugin_host::HostSession;
use state_plugin::{Chunky, HOLD_SAVE, IN_SAVE};

static SERIAL: Mutex<()> = Mutex::new(());
/// Blocks the audio thread has started (counted before each one) and finished.
static STARTED: AtomicU64 = AtomicU64::new(0);
static FINISHED: AtomicU64 = AtomicU64::new(0);
const BLOCK: usize = 256;
/// A host's period for `BLOCK` in these tests (shorter than real, so more blocks meet calls).
const PERIOD: Duration = Duration::from_micros(500);
/// 6 dB: a processed block differs from one passed dry.
const GAIN_DB: f32 = 6.0;
/// The bound on a run, so a stalled machine fails a count instead of hanging.
const RUN_LIMIT: Duration = Duration::from_secs(60);

fn engine(offline: bool) -> HostSession {
    engine_of(Box::new(Chunky::default()), 48_000.0, BLOCK, offline)
}

fn engine_of(plugin: Box<dyn Plugin>, rate: f64, frames: usize, offline: bool) -> HostSession {
    let e = HostSession::new(plugin, rate, frames, 2).unwrap();
    assert!(e.store_param(0, GAIN_DB));
    e.set_offline(offline);
    e
}

/// One block of a known signal; true when it came out processed, false when it passed dry.
fn block(e: &HostSession, n: u64, frames: usize) -> bool {
    let factor = 10f32.powf(GAIN_DB / 20.0);
    let input = |i: usize| 0.25 + 0.001 * ((n as usize * frames + i) % 97) as f32;
    let mut left: Vec<f32> = (0..frames).map(input).collect();
    let mut right = left.clone();
    assert!(e.process_stereo(&mut left, &mut right));
    left.iter().enumerate().all(|(i, v)| (v - input(i) * factor).abs() < 1e-5)
}

/// Stops the audio thread when dropped, so a failing round does not leave it running.
struct Stop<'a>(&'a AtomicBool);

impl Drop for Stop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

struct Run {
    /// Blocks started from the first round's start to the last round's end.
    beside: u64,
    rounds: u32,
    /// Start and end of each block that came out unprocessed.
    unprocessed: Vec<(Instant, Instant)>,
    /// The start of every block, in real time.
    starts: Vec<Instant>,
}

/// Blocks of `frames` on one thread, back to back (an offline render, `period` `None`) or one
/// per period (real time), while this thread runs `round` as a host's main thread does: after the audio thread's
/// head start, again and again until at least `min_rounds` rounds have run and `min_blocks` blocks
/// have started beside them (or `RUN_LIMIT` has passed: the count then fails the test).
fn beside(e: &HostSession, frames: usize, period: Option<Duration>, min_rounds: u32, min_blocks: u64, mut round: impl FnMut(u32)) -> Run {
    let stop = AtomicBool::new(false);
    let deadline = Instant::now() + RUN_LIMIT;
    let run = std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            let (mut unprocessed, mut starts) = (Vec::new(), Vec::new());
            let mut n = 0u64;
            while !stop.load(Ordering::Acquire) {
                STARTED.fetch_add(1, Ordering::AcqRel);
                let start = Instant::now();
                if !block(e, n, frames) {
                    unprocessed.push((start, Instant::now()));
                }
                FINISHED.fetch_add(1, Ordering::AcqRel);
                n += 1;
                if let Some(period) = period {
                    starts.push(start);
                    std::thread::sleep(period);
                }
            }
            (unprocessed, starts)
        });
        let stopping = Stop(&stop);
        // The head start: the audio thread runs before the first call.
        let head = STARTED.load(Ordering::Acquire);
        while STARTED.load(Ordering::Acquire) < head + 4 && Instant::now() < deadline {
            std::thread::yield_now();
        }
        let first = STARTED.load(Ordering::Acquire);
        let mut rounds = 0;
        let unmet = || period.is_none() && e.waited_blocks() == 0;
        while rounds < min_rounds
            || ((STARTED.load(Ordering::Acquire) - first < min_blocks || unmet()) && Instant::now() < deadline)
        {
            round(rounds);
            rounds += 1;
        }
        let beside = STARTED.load(Ordering::Acquire) - first;
        drop(stopping);
        let (unprocessed, starts) = audio.join().unwrap();
        Run { beside, rounds, unprocessed, starts }
    });
    assert!(run.beside >= min_blocks, "only {} blocks ran beside {} rounds of calls", run.beside, run.rounds);
    assert!(period.is_some() || e.waited_blocks() > 0, "no block met a call at the gate in {} blocks", run.beside);
    run
}

fn track(round: u32) -> TrackInfo {
    // `TrackInfo` grows: built from its default, as a host's entry does.
    let mut info = TrackInfo::default();
    info.name = Some(format!("Track {round}"));
    info.colour = Some(round);
    info
}

/// Waits until `done`, at most 50 s: a hang guard, not a measure (the test plugin ends a held save
/// itself after 60 s). A loaded runner that starves the audio thread for seconds only makes it longer.
fn wait_for(mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() && start.elapsed() < Duration::from_secs(50) {
        std::thread::yield_now();
    }
}

/// A save that the plugin holds, from the moment it is in the plugin, until `release` returns on
/// another thread.
fn held_save(e: &HostSession, release: impl FnOnce() + Send) {
    IN_SAVE.store(false, Ordering::SeqCst);
    HOLD_SAVE.store(true, Ordering::SeqCst);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            wait_for(|| IN_SAVE.load(Ordering::SeqCst));
            let released = std::panic::catch_unwind(std::panic::AssertUnwindSafe(release));
            HOLD_SAVE.store(false, Ordering::SeqCst);
            if let Err(panic) = released {
                std::panic::resume_unwind(panic);
            }
        });
        assert!(e.save_bytes().is_some());
    });
}

#[test]
fn offline_no_block_is_passed_dry_for_track_info_saves_or_loads() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let e = engine(true);
    let run = beside(&e, BLOCK, None, 200, 1000, |round| {
        assert!(e.set_track_info(&track(round)));
        let saved = e.save_bytes().expect("save");
        assert!(e.load_bytes(&saved));
    });
    assert_eq!(e.dry_blocks(), 0, "{} of {} blocks passed dry", e.dry_blocks(), run.beside);
    assert!(run.unprocessed.is_empty(), "every block came out processed");
}

#[test]
fn offline_a_block_waits_for_a_long_save() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let e = engine(true);
    let run = beside(&e, BLOCK, None, 1, 4, |round| {
        if round == 0 {
            // Held until one block has been in flight for 20 ms: offline it waits for the save
            // (its prelude lasts microseconds). Without the wait no block ever stays.
            held_save(&e, || {
                let mut in_flight: Option<(u64, Instant)> = None;
                let stayed = |in_flight: &Option<(u64, Instant)>| in_flight.is_some_and(|(_, since)| since.elapsed() >= Duration::from_millis(20));
                wait_for(|| {
                    let (started, finished) = (STARTED.load(Ordering::Acquire), FINISHED.load(Ordering::Acquire));
                    if started == finished {
                        in_flight = None;
                    } else if in_flight.is_none_or(|(block, _)| block != started) {
                        in_flight = Some((started, Instant::now()));
                    }
                    stayed(&in_flight)
                });
                assert!(stayed(&in_flight), "no block stayed in flight during the save");
            });
        }
    });
    assert_eq!((e.dry_blocks(), run.unprocessed.len()), (0, 0), "the block in its way waited ({} blocks)", run.beside);
}

/// Track info (and with a chunk, a save and a load every sixth round) beside real-time blocks of
/// `frames`, one per `period`: no block may be skipped for them, whatever the scheduler does.
fn short_calls_in_real_time(e: &HostSession, frames: usize, period: Duration, chunk: bool) {
    // Each call's start and end, on the calling thread.
    let mut calls: Vec<(Instant, Instant)> = Vec::new();
    let mut timed = |call: &mut dyn FnMut()| {
        let start = Instant::now();
        call();
        calls.push((start, Instant::now()));
    };
    let run = beside(e, frames, Some(period), 300, 1000, |round| {
        timed(&mut || assert!(e.set_track_info(&track(round))));
        if chunk && round % 6 == 0 {
            let mut saved = Vec::new();
            timed(&mut || saved = e.save_bytes().expect("save"));
            timed(&mut || assert!(e.load_bytes(&saved)));
        }
        // A host's calls come apart; the pause (longer than a skipped block, shorter than a
        // period) keeps one skipped block from meeting two calls.
        let pause = Instant::now();
        while pause.elapsed() < Duration::from_micros(30) {
            std::hint::spin_loop();
        }
    });
    assert_eq!(e.dry_blocks(), run.unprocessed.len() as u64, "the counter is the blocks that came out unprocessed");
    // A block is skipped only when it still sees a holder AUDIO_SPIN after its first sight of
    // one (the clock read before the look). The same call at both looks lasted at least
    // AUDIO_SPIN, measured around it on its own thread (its thread lost the processor while it
    // held the plugin); otherwise two calls met the block (the audio thread lost the processor
    // between them). Either may happen on a loaded machine whatever the gate does, so such a
    // block is excused; any other skipped block fails, and no scheduler can make one.
    let unexcused: Vec<_> = run
        .unprocessed
        .iter()
        .filter(|(start, end)| {
            let met: Vec<_> = calls.iter().filter(|(cs, ce)| cs < end && ce > start).collect();
            met.len() < 2 && met.iter().all(|(cs, ce)| *ce - *cs < AUDIO_SPIN)
        })
        .collect();
    assert!(
        unexcused.is_empty(),
        "{} of {} blocks passed dry beside short calls ({} skipped in all, {} calls, the longest {:?})",
        unexcused.len(),
        run.beside,
        run.unprocessed.len(),
        calls.len(),
        calls.iter().map(|(s, e)| *e - *s).max()
    );
}

#[test]
fn in_real_time_short_calls_cost_no_block() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    short_calls_in_real_time(&engine(false), BLOCK, PERIOD, true);
}

#[test]
fn in_real_time_short_calls_cost_no_block_of_32_frames_at_192_khz() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // 167 us a block: the spin is 12 % of it.
    let e = engine_of(Box::new(Chunky::default()), 192_000.0, 32, false);
    short_calls_in_real_time(&e, 32, Duration::from_micros(167), true);
}

#[test]
fn in_real_time_track_info_costs_no_block_of_a_parameters_only_plugin() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // Its saves never take the gate; track info does (`track_info_changed` takes `&mut self`).
    let e = engine_of(Box::new(ParamsOnly(Chunky::default())), 48_000.0, BLOCK, false);
    short_calls_in_real_time(&e, BLOCK, PERIOD, false);
}

/// The test plugin with no state beyond its parameters.
struct ParamsOnly(Chunky);

impl Plugin for ParamsOnly {
    fn info(&self) -> &'static PluginInfo {
        self.0.info()
    }
    fn prepare(&mut self, rate: f32, frames: usize, channels: usize) {
        self.0.prepare(rate, frames, channels);
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        self.0.set_param(id, value)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.0.param(id)
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        self.0.process(io, frames);
    }
    fn state_is_parameters_only(&self) -> bool {
        true
    }
}

/// A save that holds the plugin for longer than a block waits, as real plugins' saves do (up to
/// 1.8 ms measured in REAPER), during playback: it starts early in the gap after a block and is over
/// before the next one (one block every 10 ms, as at 512 frames and 48 kHz).
#[test]
fn in_real_time_a_save_that_fits_the_gap_costs_no_block() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (save, period) = (AUDIO_SPIN * 25, Duration::from_millis(10));
    let e = engine_of(Box::new(SlowSave(Chunky::default(), save)), 48_000.0, 512, false);
    HELD.lock().unwrap_or_else(|e| e.into_inner()).clear();
    let run = beside(&e, 512, Some(period), 400, 100, |round| {
        assert!(e.save_bytes().is_some());
        // Not in step with the blocks.
        std::thread::sleep(Duration::from_micros(u64::from(round * 37 % 100) * 100));
    });
    assert_eq!(e.dry_blocks(), run.unprocessed.len() as u64);
    // The gate's promise is for a stream whose blocks come on time: a block counts when it and the
    // one before came within two periods. A virtual machine may wake threads tens of milliseconds
    // late (macOS runners: a block every 48 ms), and then no gap is the usual one. A save whose
    // thread lost the processor no longer fits the gap and is no measure either.
    let held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    let on_time = |start: &Instant| {
        let at = run.starts.partition_point(|s| s < start);
        at >= 2 && run.starts[at - 2..=at].windows(2).all(|two| two[1] - two[0] <= period * 2)
    };
    let stretched = |start: &Instant, end: &Instant| held.iter().any(|(from, to)| from < end && to > start && *to - *from > save * 2);
    let steady = run.starts.iter().filter(|start| on_time(start)).count();
    let dry = run.unprocessed.iter().filter(|(start, end)| on_time(start) && !stretched(start, end)).count();
    // Without the wait for a good moment one save in 20 met a block (0.5 ms of every 10). The
    // machine may still wake the caller late, so a few are allowed.
    assert!(
        dry <= run.rounds as usize / 50,
        "{dry} of {steady} blocks on time passed dry beside {} saves of {save:?} ({} of {} dry in all, the longest save {:?})",
        run.rounds,
        run.unprocessed.len(),
        run.starts.len(),
        held.iter().map(|(from, to)| *to - *from).max()
    );
}

/// When each save of [`SlowSave`] had the plugin.
static HELD: Mutex<Vec<(Instant, Instant)>> = Mutex::new(Vec::new());

/// The test plugin with a save that takes a while.
struct SlowSave(Chunky, Duration);

impl Plugin for SlowSave {
    fn info(&self) -> &'static PluginInfo {
        self.0.info()
    }
    fn prepare(&mut self, rate: f32, frames: usize, channels: usize) {
        self.0.prepare(rate, frames, channels);
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        self.0.set_param(id, value)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.0.param(id)
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        self.0.process(io, frames);
    }
    fn save_state(&mut self) -> Option<Vec<u8>> {
        let start = Instant::now();
        while start.elapsed() < self.1 {
            std::hint::spin_loop();
        }
        let saved = self.0.save_state();
        HELD.lock().unwrap_or_else(|e| e.into_inner()).push((start, Instant::now()));
        saved
    }
    fn load_state(&mut self, data: &[u8]) -> bool {
        self.0.load_state(data)
    }
}

#[test]
fn in_real_time_a_long_save_still_costs_its_blocks_and_they_are_counted() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let e = engine(false);
    let run = beside(&e, BLOCK, Some(PERIOD), 1, 4, |round| {
        if round == 0 {
            // Held until it has cost blocks: in real time a block does not wait for it.
            held_save(&e, || wait_for(|| e.dry_blocks() >= 3));
        }
    });
    assert!(e.dry_blocks() >= 3, "a save held in real time costs blocks ({} ran)", run.beside);
    assert_eq!(e.dry_blocks(), run.unprocessed.len() as u64, "the counter is the blocks that came out unprocessed");
}
