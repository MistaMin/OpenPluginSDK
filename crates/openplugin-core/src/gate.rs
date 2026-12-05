//! Who may use the plugin object: the audio thread or a state call.
//!
//! `Plugin::save_state`, `load_state`, `track_info_changed`, `set_ara` and `set_session_data` take
//! `&mut self` on a host thread while the audio thread may be inside `process`. One atomic word
//! arbitrates:
//!
//! - A state call ([`PluginGate::enter_state`]) first looks for a gap between blocks: it raises
//!   a soft bit (`WANT`) and takes the plugin as soon as no block is in flight. A block that starts
//!   while the bit is up spins at most [`AUDIO_SPIN`] for the call to take the plugin and give it
//!   back, then goes ahead either way: the soft bit never costs a block. Only a call that finds
//!   no gap for [`GAP_WAIT`] announces itself as before (`STATE`).
//! - The audio thread takes the gate per block with [`PluginGate::enter_block`]. While a call holds
//!   the plugin (or has announced itself), a block in real time spins at most [`AUDIO_SPIN`] and
//!   is then skipped (passed dry, counted in [`PluginGate::dry_blocks`]); offline
//!   ([`PluginGate::set_offline`]) it waits for the call instead, at most [`OFFLINE_WAIT`].
//!
//! So a call that holds the plugin for less than [`AUDIO_SPIN`] (track info, an ARA link: a few
//! microseconds) never costs a block, and offline no call does. A long call (a chunk saved or
//! loaded) still costs the blocks of its own length in real time.
//!
//! All bits live in one atomic, so for any block and any state call either the block sees the
//! call and waits or skips, or the call sees the block and waits for it. The format entries
//! serialise state calls against each other themselves.
//!
//! A plugin without a chunk ([`has_state_chunk`]) needs no gate for its state:
//! the parameter plane is the whole of it.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::Plugin;

/// A block is in flight.
const AUDIO: u32 = 1;
/// A state call holds the plugin, or has announced itself and waits for the block in flight.
const STATE: u32 = 2;
/// A state call looks for a gap between blocks (soft: no block is skipped for it).
const WANT: u32 = 4;

/// How long a block spins, in real time, for a state call before it is skipped. A call that takes
/// the plugin between blocks holds it for the plugin's method alone: 0 to 3 microseconds for track
/// info measured in REAPER, about as long for an ARA link. 20 us covers that with room, and costs a
/// block of 32 frames at 48 kHz (667 us) at most 3 % of its time, only while a call is there.
pub const AUDIO_SPIN: Duration = Duration::from_micros(20);

/// How long a state call looks for a gap before it announces itself (then a block that starts
/// while the call holds the plugin waits when offline, or spins and is skipped in real time, as
/// before). A call normally gets in at the next block boundary, which comes within a period: 46 ms
/// at 2048 frames and 44.1 kHz. Shorter than the shortest wait of a caller (the CLAP and LV2
/// entries give up after 250 ms), so a call that finds no gap (its thread does not get the
/// processor at a boundary, on a loaded machine) still announces itself and gets in.
pub const GAP_WAIT: Duration = Duration::from_millis(50);

/// How long a block waits offline for a state call before it is skipped after all. As long as a
/// call may wait for a block (the format entries give up after 2 s), so only a call that hangs
/// costs a block.
pub const OFFLINE_WAIT: Duration = Duration::from_secs(2);

/// The gate of one plugin instance. See the module documentation.
#[derive(Debug, Default)]
pub struct PluginGate {
    word: AtomicU32,
    offline: AtomicBool,
    dry: AtomicU64,
}

/// The audio thread's hold, for the length of one block.
#[derive(Debug)]
pub struct AudioHold<'a>(&'a AtomicU32);

impl Drop for AudioHold<'_> {
    fn drop(&mut self) {
        self.0.fetch_and(!AUDIO, Ordering::Release);
    }
}

/// A state call's hold on the plugin object. Released on drop, panic included.
#[derive(Debug)]
pub struct StateHold<'a>(&'a AtomicU32);

impl Drop for StateHold<'_> {
    fn drop(&mut self) {
        self.0.fetch_and(!(STATE | WANT), Ordering::Release);
    }
}

impl PluginGate {
    pub const fn new() -> Self {
        Self { word: AtomicU32::new(0), offline: AtomicBool::new(false), dry: AtomicU64::new(0) }
    }

    /// Whether the host renders offline (not in real time): then a block waits for a state call
    /// instead of being skipped. The format entries set it from the host's signal. Any thread.
    pub fn set_offline(&self, offline: bool) {
        self.offline.store(offline, Ordering::Release);
    }

    /// Blocks skipped since the gate was made: in real time, the blocks that met a state call
    /// holding the plugin for longer than [`AUDIO_SPIN`]; offline, only those that waited
    /// [`OFFLINE_WAIT`] in vain. Any thread.
    pub fn dry_blocks(&self) -> u64 {
        self.dry.load(Ordering::Relaxed)
    }

    /// Audio side, for one block. `None` when the block must be skipped (passed dry, and counted):
    /// see the module documentation. Never allocates.
    pub fn enter_block(&self) -> Option<AudioHold<'_>> {
        if self.word.compare_exchange(0, AUDIO, Ordering::Acquire, Ordering::Relaxed).is_ok() {
            return Some(AudioHold(&self.word));
        }
        let offline = self.offline.load(Ordering::Acquire);
        let start = Instant::now();
        let mut spins = 0u32;
        loop {
            let word = self.word.load(Ordering::Acquire);
            let waited = start.elapsed();
            if word & (AUDIO | STATE) == 0 {
                // Free, or only a call looking for a gap: let it in first, for a little while.
                if word & WANT == 0 || waited >= AUDIO_SPIN {
                    if self.word.compare_exchange(word, word | AUDIO, Ordering::Acquire, Ordering::Relaxed).is_ok() {
                        return Some(AudioHold(&self.word));
                    }
                    continue;
                }
            } else if waited >= if offline { OFFLINE_WAIT } else { AUDIO_SPIN } {
                self.dry.fetch_add(1, Ordering::Relaxed);
                return None;
            }
            spins += 1;
            if offline && spins > 64 {
                // Offline nothing waits for this thread in real time: let the call's thread run.
                std::thread::yield_now();
            } else {
                std::hint::spin_loop();
            }
        }
    }

    /// Audio side without waiting (a read on the message thread, MIDI taken after a block): `None`
    /// when a block is in flight or a state call holds or has announced itself. Not counted.
    pub fn enter_audio(&self) -> Option<AudioHold<'_>> {
        let word = self.word.load(Ordering::Acquire);
        if word & (AUDIO | STATE) != 0 {
            return None;
        }
        self.word.compare_exchange(word, word | AUDIO, Ordering::Acquire, Ordering::Relaxed).ok()?;
        Some(AudioHold(&self.word))
    }

    /// State side (a host thread, never the audio thread): takes the plugin in a gap between
    /// blocks, or after [`GAP_WAIT`] announces itself and waits for the block in flight. `None`
    /// after `wait`; nothing is left raised.
    pub fn enter_state(&self, wait: Duration) -> Option<StateHold<'_>> {
        let start = Instant::now();
        self.word.fetch_or(WANT, Ordering::AcqRel);
        let mut announced = false;
        let mut spins = 0u32;
        loop {
            let word = self.word.load(Ordering::Acquire);
            if word & AUDIO == 0 {
                // A gap (or, once announced, the block in flight has ended): take the plugin.
                if self.word.compare_exchange(word, (word & !WANT) | STATE, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
                    return Some(StateHold(&self.word));
                }
                continue;
            }
            let waited = start.elapsed();
            if waited >= wait {
                self.word.fetch_and(!(STATE | WANT), Ordering::AcqRel);
                return None;
            }
            if !announced && waited >= GAP_WAIT {
                announced = true;
                self.word.fetch_or(STATE, Ordering::AcqRel);
            }
            spins += 1;
            if spins < 64 {
                std::hint::spin_loop();
            } else {
                std::thread::yield_now();
            }
        }
    }
}

/// Whether the plugin has state beyond its parameters, asked once when a
/// format entry builds its instance: false when the plugin says so
/// ([`Plugin::state_is_parameters_only`]) or when the fresh plugin's
/// [`Plugin::save_state`] returns `None`. Without a chunk, saves and loads use
/// the parameter plane alone and never take the gate, so no block is skipped.
pub fn has_state_chunk(plugin: &mut dyn Plugin) -> bool {
    !plugin.state_is_parameters_only() && plugin.save_state().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_skips_while_a_state_call_holds_and_a_state_call_gives_up_on_a_block() {
        let gate = PluginGate::new();
        let state = gate.enter_state(Duration::ZERO).expect("idle gate");
        assert!(gate.enter_audio().is_none(), "a block during a state call skips");
        drop(state);
        let audio = gate.enter_audio().expect("free again");
        assert!(gate.enter_audio().is_none());
        assert!(gate.enter_state(Duration::from_millis(5)).is_none(), "bounded wait");
        assert!(gate.enter_audio().is_none(), "the block still holds");
        drop(audio);
        assert!(gate.enter_audio().is_some(), "the timed-out request was withdrawn");
    }

    #[test]
    fn a_call_takes_the_plugin_in_a_gap_without_announcing() {
        let gate = PluginGate::new();
        let block = gate.enter_block().expect("idle gate");
        std::thread::scope(|scope| {
            let start = Instant::now();
            let call = scope.spawn(|| gate.enter_state(Duration::from_secs(5)).map(|_hold| ()));
            // Look as soon as the call has raised its soft bit. Only a look that provably came
            // before GAP_WAIT can say it has not announced itself (a loaded machine may come back
            // later than that, and then the call has announced, as it should).
            let word = loop {
                let word = gate.word.load(Ordering::Acquire);
                if word & WANT != 0 || start.elapsed() > Duration::from_secs(5) {
                    break word;
                }
                std::hint::spin_loop();
            };
            let looked_by = start.elapsed();
            assert!(word & WANT != 0, "the call looks for a gap: {word:b}");
            if looked_by < GAP_WAIT {
                assert!(word & STATE == 0, "and has not announced itself: {word:b} after {looked_by:?}");
            }
            drop(block);
            assert!(call.join().unwrap().is_some(), "it took the plugin once the block ended");
        });
        assert_eq!(gate.word.load(Ordering::Acquire), 0, "nothing is left raised");
        assert_eq!(gate.dry_blocks(), 0);
    }

    #[test]
    fn a_call_looking_for_a_gap_never_costs_a_block() {
        let gate = PluginGate::new();
        // A call that raised its soft bit but does not take the plugin (its thread did not run).
        gate.word.fetch_or(WANT, Ordering::AcqRel);
        let start = Instant::now();
        let block = gate.enter_block().expect("the block goes ahead");
        assert!(start.elapsed() >= AUDIO_SPIN, "after letting the call in first for the spin");
        drop(block);
        assert_eq!(gate.dry_blocks(), 0);
        assert_eq!(gate.word.load(Ordering::Acquire), WANT, "the call's bit stays for the next boundary");
    }

    #[test]
    fn in_real_time_a_block_is_skipped_only_after_the_spin() {
        let gate = PluginGate::new();
        let held = gate.enter_state(Duration::ZERO).expect("idle gate");
        let start = Instant::now();
        assert!(gate.enter_block().is_none(), "a call holds the plugin for longer than the spin");
        let waited = start.elapsed();
        // At least the spin, and far less than a wait (a loaded machine may add a time slice).
        assert!(waited >= AUDIO_SPIN && waited < Duration::from_secs(1), "{waited:?}");
        assert_eq!(gate.dry_blocks(), 1, "the skipped block is counted");
        assert!(gate.enter_audio().is_none(), "the non-waiting entry does not skip a block: not counted");
        assert_eq!(gate.dry_blocks(), 1);
        drop(held);
        assert!(gate.enter_block().is_some());
    }

    #[test]
    fn offline_a_block_waits_for_the_call() {
        let gate = PluginGate::new();
        gate.set_offline(true);
        let held = gate.enter_state(Duration::ZERO).expect("idle gate");
        std::thread::scope(|scope| {
            let block = scope.spawn(|| {
                let start = Instant::now();
                let entered = gate.enter_block().map(|_hold| ());
                (entered, start.elapsed())
            });
            std::thread::sleep(Duration::from_millis(30));
            drop(held);
            let (entered, waited) = block.join().unwrap();
            assert!(entered.is_some(), "the block was processed after the call");
            assert!(waited >= Duration::from_millis(25), "{waited:?}");
        });
        assert_eq!(gate.dry_blocks(), 0, "offline, no block is skipped for a call");
    }

    #[test]
    fn a_call_that_finds_no_gap_announces_itself_after_gap_wait() {
        let gate = PluginGate::new();
        let block = gate.enter_block().expect("idle gate");
        std::thread::scope(|scope| {
            let start = Instant::now();
            let call = scope.spawn(|| gate.enter_state(Duration::from_secs(5)).map(|_hold| ()));
            while gate.word.load(Ordering::Acquire) & STATE == 0 && start.elapsed() < Duration::from_secs(4) {
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(gate.word.load(Ordering::Acquire) & STATE != 0, "announced once no gap came");
            assert!(start.elapsed() >= GAP_WAIT, "and not before GAP_WAIT");
            drop(block);
            assert!(call.join().unwrap().is_some());
        });
        assert_eq!(gate.word.load(Ordering::Acquire), 0);
    }
}
