//! Who may use the plugin object: the audio thread or a state call.
//!
//! `Plugin::save_state`, `load_state`, `track_info_changed`, `set_ara` and `set_session_data` take
//! `&mut self` on a host thread while the audio thread may be inside `process`. One atomic word
//! arbitrates:
//!
//! - In real time a state call ([`PluginGate::enter_state`]) first waits, on its own thread, for a
//!   good moment: the first half of the usual gap after a block. The blocks of a stream come at a
//!   steady pace, so the call then has about half a gap (5 ms at 512 frames and 48 kHz) before the
//!   next one, where a call at any moment could be met by a block at once. It waits at most
//!   [`GAP_WAIT`], and not at all offline, when no block ran lately, or when blocks follow each
//!   other with no gap to speak of. The audio thread's part is the time of each block's start and
//!   end: two reads of the clock, no wait.
//! - The call then looks for a gap between blocks: it raises
//!   a soft bit (`WANT`) and takes the plugin as soon as no block is in flight. A block that starts
//!   while the bit is up spins at most [`AUDIO_SPIN`] for the call to take the plugin and give it
//!   back, then goes ahead. The soft bit alone costs a block only in one case: a block that keeps
//!   losing its compare-exchange to the bit going up and down (a caller retrying in a tight loop)
//!   until the cap below, and loses its final attempt too, is skipped with the plugin free. Only a
//!   call that finds no gap for [`GAP_WAIT`] announces itself as before (`STATE`).
//! - The audio thread takes the gate per block with [`PluginGate::enter_block`]. When it first sees
//!   a call holding the plugin (or announced), a block in real time spins at most [`AUDIO_SPIN`]
//!   from that sight and is then skipped (passed dry, counted in [`PluginGate::dry_blocks`]);
//!   offline ([`PluginGate::set_offline`]) it waits for the call instead, at most
//!   [`OFFLINE_WAIT`] from that sight, and goes before the next call: a call that finds an
//!   offline block waiting lets it in first, for at most half of the call's own wait. The budget starts once per block, at the first holder seen:
//!   a later holder does not start it again. The whole wait also has a cap from the block's entry,
//!   the soft bit's turn and the budget, which ends a wait that keeps losing its compare-exchange
//!   to calls without seeing a holder. At either end the block makes one last attempt at a free
//!   plugin and is then skipped: when the plugin is still held, or when that attempt's
//!   compare-exchange loses (to a soft bit going up or down) with the plugin free. A holder first
//!   seen within the soft bit's turn gets its whole budget; one first seen later can be cut short
//!   by the cap.
//!
//! So a call that holds the plugin for less than [`AUDIO_SPIN`] (track info, an ARA link: a few
//! microseconds) costs no block, even one it took late in the soft bit's spin, as long as its
//! thread keeps the processor, no other call follows it at once, and the block did not first see
//! it after the soft bit's turn (the cap; the limits below have every case); offline a block waits for
//! calls up to [`OFFLINE_WAIT`]. A long call (a chunk saved or loaded) still costs the blocks of
//! its own length in real time that do not fit the gap it starts in. A block's wait is bounded by the soft bit's spin and then the
//! budget: about twice [`AUDIO_SPIN`] in real time (more by the clock's polling and the thread's
//! own preemption), [`AUDIO_SPIN`] and [`OFFLINE_WAIT`] offline.
//!
//! Limits, by design (`docs/SHELL.md`, "Threading", has the whole list):
//! - A caller that retries in a tight loop keeps the soft bit up, so every block spins up to
//!   twice [`AUDIO_SPIN`] while it does (it is skipped only for a call that holds the plugin for
//!   longer than the spin).
//! - In real time a short call costs a block if its thread loses the processor while it holds
//!   the plugin. A call whose thread misses every gap (it does not get the processor at a block
//!   boundary, on a loaded machine) announces itself after [`GAP_WAIT`]; from then on it costs
//!   the blocks that start before its method has run and returned, as before the gap.
//! - A block that first sees a holder after the soft bit's turn (it lost its compare-exchange to
//!   calls that only raised the soft bit until then) has less than the whole budget for that hold:
//!   the cap from its entry ends the wait, and the block is skipped if the plugin is not free then.
//! - Offline, a block is skipped only [`OFFLINE_WAIT`] after its first sight of a holder, or at the
//!   cap ([`AUDIO_SPIN`] and [`OFFLINE_WAIT`] from its entry): one call that hangs or is that slow,
//!   an announced call, a holder whose thread loses the processor that long, or calls in a row
//!   if the block's thread does not get the processor while they let it go first.
//! - At either end the final attempt can lose its compare-exchange to a call's soft bit while the
//!   plugin is free: the block is skipped all the same. So "a holder" is not the only cause of a
//!   skip, in real time or offline.
//! - The mode ([`PluginGate::set_offline`]) comes from the host's signal; a host that never says
//!   "offline" renders as real time here. The entries that do not wait ([`PluginGate::enter_audio`])
//!   count as holders for a block that meets them.
//!
//! All bits live in one atomic, so for any block and any state call either the block sees the
//! call and waits or skips, or the call sees the block and waits for it. The format entries
//! serialise state calls against each other themselves.
//!
//! A plugin without a chunk ([`has_state_chunk`]) needs no gate for its state:
//! the parameter plane is the whole of it.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::Plugin;

/// A block is in flight.
const AUDIO: u32 = 1;
/// A state call holds the plugin, or has announced itself and waits for the block in flight.
const STATE: u32 = 2;
/// A state call looks for a gap between blocks (soft: no block is skipped for it).
const WANT: u32 = 4;

/// How long a block spins, in real time, for a state call: first for a call looking for a gap (from
/// the block's start), then for a call's hold (from the block's first sight of a holder) before it
/// is skipped. A call that takes the plugin between blocks holds it for the plugin's method alone:
/// 0 to 3 microseconds for track info measured in REAPER, about as long for an ARA link. 20 us
/// covers that with room. A block waits at most about twice this (40 us: 6 % of a block of 32
/// frames at 48 kHz, 667 us), only while a call is there.
pub const AUDIO_SPIN: Duration = Duration::from_micros(20);

/// How long a state call looks for a gap before it announces itself (then a block that starts
/// while the call holds the plugin waits when offline, or spins and is skipped in real time, as
/// before). A call normally gets in at the next block boundary, which comes within a period: 46 ms
/// at 2048 frames and 44.1 kHz. Shorter than the shortest wait of a caller (the CLAP and LV2
/// entries give up after 250 ms), so a call that finds no gap (its thread does not get the
/// processor at a boundary, on a loaded machine) still announces itself and gets in.
pub const GAP_WAIT: Duration = Duration::from_millis(50);

/// How long a block waits offline for state calls before it is skipped after all, from the block's
/// first sight of a holder. As long as a call may wait for a block (the format entries give up
/// after 2 s). A block reaches it for a call that hangs or is that slow, for an announced call, for
/// a holder whose thread loses the processor that long, or for calls in a row if its own thread
/// does not get the processor while they let it go first.
pub const OFFLINE_WAIT: Duration = Duration::from_secs(2);

/// A stream whose last block ended longer ago than this has stopped: a call need not wait for a
/// good moment. Longer than any block in use (8192 frames at 44.1 kHz are 186 ms).
const STREAM_IDLE: Duration = Duration::from_millis(200);

/// How long after a block's end a call takes the plugin at the earliest, so that a host's block that
/// arrives in several pieces, one right after the other, is over. A stream whose usual gap is
/// shorter than this has no good moment to wait for.
const SETTLE: Duration = Duration::from_micros(100);

/// The zero of the times in [`Rhythm`]. Made on a host thread ([`has_state_chunk`], which every
/// format entry calls for a new instance, or the first state call); the audio thread only reads it.
static EPOCH: OnceLock<Instant> = OnceLock::new();

/// When blocks run, written by the audio thread, read by a state call that looks for a good moment.
/// Only a hint: whatever it says, the gate's word decides who has the plugin.
#[derive(Debug, Default)]
struct Rhythm {
    /// The end of the last block, in nanoseconds from [`EPOCH`]; 0 before the first.
    ended: AtomicU64,
    /// The usual time from a block's end to the next one's start, in nanoseconds
    /// ([`Rhythm::usual_gap`]).
    gap: AtomicU64,
}

impl Rhythm {
    const fn new() -> Self {
        Self { ended: AtomicU64::new(0), gap: AtomicU64::new(0) }
    }

    fn now() -> Option<u64> {
        EPOCH.get().map(|epoch| epoch.elapsed().as_nanos() as u64)
    }

    /// The usual gap after one more `gap`. A shorter gap counts at once, a longer one by a quarter of
    /// the difference: after one late block, the half in which a call may start must still end before
    /// the next block. A gap under an eighth of the usual one is taken for a piece of the
    /// same host block and only wears the estimate down, so a stream of shorter blocks is learnt too.
    fn usual_gap(usual: u64, gap: u64) -> u64 {
        if usual == 0 {
            gap
        } else if gap >= usual {
            usual + (gap - usual) / 4
        } else if gap >= usual / 8 {
            gap
        } else {
            usual - usual / 8
        }
    }

    /// Audio thread: a block has the plugin.
    fn block_starts(&self) {
        let ended = self.ended.load(Ordering::Relaxed);
        let Some(now) = Self::now() else { return };
        let gap = now.saturating_sub(ended);
        if ended != 0 && gap < STREAM_IDLE.as_nanos() as u64 {
            self.gap.store(Self::usual_gap(self.gap.load(Ordering::Relaxed), gap), Ordering::Relaxed);
        }
    }

    /// Audio thread: the block is over.
    fn block_ends(&self) {
        if let Some(now) = Self::now() {
            self.ended.store(now.max(1), Ordering::Relaxed);
        }
    }

    /// Whether a call that takes the plugin now has time before the next block, as far as known.
    fn good_moment(&self) -> bool {
        let (ended, gap) = (self.ended.load(Ordering::Relaxed), self.gap.load(Ordering::Relaxed));
        let Some(now) = Self::now() else { return true };
        let since = now.saturating_sub(ended);
        let settle = SETTLE.as_nanos() as u64;
        if ended == 0 || since >= STREAM_IDLE.as_nanos() as u64 || gap < settle {
            return true;
        }
        since >= settle.min(gap / 4) && since <= gap / 2
    }
}

/// The gate of one plugin instance. See the module documentation.
#[derive(Debug, Default)]
pub struct PluginGate {
    word: AtomicU32,
    rhythm: Rhythm,
    offline: AtomicBool,
    /// An offline block waits for the plugin: the next call lets it go first.
    block_waits: AtomicBool,
    dry: AtomicU64,
    waited: AtomicU64,
}

/// The audio thread's hold, for the length of one block.
#[derive(Debug)]
pub struct AudioHold<'a> {
    word: &'a AtomicU32,
    /// For a block: where its end is noted.
    rhythm: Option<&'a Rhythm>,
}

impl Drop for AudioHold<'_> {
    fn drop(&mut self) {
        if let Some(rhythm) = self.rhythm {
            rhythm.block_ends();
        }
        self.word.fetch_and(!AUDIO, Ordering::Release);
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
        Self {
            word: AtomicU32::new(0),
            rhythm: Rhythm::new(),
            offline: AtomicBool::new(false),
            block_waits: AtomicBool::new(false),
            dry: AtomicU64::new(0),
            waited: AtomicU64::new(0),
        }
    }

    /// Whether the host renders offline (not in real time): then a block waits for a state call
    /// instead of being skipped. The format entries set it from the host's signal, from one thread
    /// at a time (the host's own order of its signals); a block in its wait sees a change at its
    /// next look (a decision it took on the mode it read before stands). A host that never signals
    /// offline renders as real time here. Any thread, one setter at a time.
    pub fn set_offline(&self, offline: bool) {
        self.offline.store(offline, Ordering::Release);
    }

    /// Blocks skipped since the gate was made: those whose final attempt failed when their budget
    /// ran out ([`AUDIO_SPIN`] in real time, [`OFFLINE_WAIT`] offline, from their first sight of a
    /// holder) or when their wait reached its cap from their entry (the soft bit's turn and the
    /// budget), because the plugin was still held or because the attempt's compare-exchange lost
    /// to a call's soft bit with the plugin free. Any thread.
    pub fn dry_blocks(&self) -> u64 {
        self.dry.load(Ordering::Relaxed)
    }

    /// Blocks since the gate was made whose first compare-exchange at entry failed, whether they
    /// then ran or were skipped: the word was not free, because a state call held the plugin, had
    /// announced itself, or only raised its soft bit (a request that may be gone again at the
    /// block's next look), or another holder held it. A test that runs blocks beside calls reads
    /// here that they met; a count above zero does not say a block waited for a holder. Any thread.
    pub fn waited_blocks(&self) -> u64 {
        self.waited.load(Ordering::Relaxed)
    }

    /// Audio side, for one block. `None` when the block must be skipped (passed dry, and counted):
    /// see the module documentation. Never allocates.
    pub fn enter_block(&self) -> Option<AudioHold<'_>> {
        if self.word.compare_exchange(0, AUDIO, Ordering::Acquire, Ordering::Relaxed).is_ok() {
            return Some(self.block_hold());
        }
        self.waited.fetch_add(1, Ordering::Relaxed);
        let hold = self.wait_to_enter();
        self.block_waits.store(false, Ordering::Release);
        hold
    }

    /// The rest of [`PluginGate::enter_block`] when the plugin was not free at once.
    fn wait_to_enter(&self) -> Option<AudioHold<'_>> {
        let start = Instant::now();
        // When this block first saw a holder (in the word it read, or in the word that beat its
        // compare-exchange): the hold's budget runs from there, once, so a call let in late in the
        // soft bit's turn still gets its whole budget, and a later holder does not start it again.
        let mut held_since: Option<Instant> = None;
        let mut spins = 0u32;
        loop {
            // The clock before the look: a holder seen now has held for at least this long.
            let now = Instant::now();
            // The mode where it is used: a switch during the wait counts from the next look.
            let offline = self.offline.load(Ordering::Acquire);
            let budget = if offline { OFFLINE_WAIT } else { AUDIO_SPIN };
            #[cfg(test)]
            tests::at_look(&self.word, start);
            let mut word = self.word.load(Ordering::Acquire);
            // Free, or only a call looking for a gap whose turn is over: take the plugin.
            if word & (AUDIO | STATE) == 0 && (word & WANT == 0 || now - start >= AUDIO_SPIN) {
                #[cfg(test)]
                tests::before_exchange(&self.word);
                match self.word.compare_exchange(word, word | AUDIO, Ordering::Acquire, Ordering::Acquire) {
                    Ok(_) => return Some(self.block_hold()),
                    // Lost to a call: a sight of a holder only if the word that beat it shows one.
                    Err(actual) => word = actual,
                }
            }
            if word & (AUDIO | STATE) != 0 {
                if offline {
                    self.block_waits.store(true, Ordering::Release);
                }
                // The clock after the look, so the holder gets the whole budget from its sight.
                held_since.get_or_insert_with(Instant::now);
            }
            // Two deadlines, checked on every pass whatever branch it took: the hold's budget from the
            // first sight of a holder, and the whole wait's cap from the block's entry (the soft
            // turn and the budget), which also ends a wait that keeps losing its exchange to calls
            // without seeing a holder. A holder first seen within the soft turn gets its whole budget.
            let held_too_long = held_since.is_some_and(|since| now.saturating_duration_since(since) >= budget);
            if held_too_long || now - start >= AUDIO_SPIN + budget {
                // One last attempt at a free plugin, then the block is skipped.
                let word = self.word.load(Ordering::Acquire);
                if word & (AUDIO | STATE) == 0 && self.word.compare_exchange(word, word | AUDIO, Ordering::Acquire, Ordering::Relaxed).is_ok() {
                    return Some(self.block_hold());
                }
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
        Some(AudioHold { word: &self.word, rhythm: None })
    }

    /// The hold of a block that has just taken the plugin.
    fn block_hold(&self) -> AudioHold<'_> {
        self.rhythm.block_starts();
        AudioHold { word: &self.word, rhythm: Some(&self.rhythm) }
    }

    /// State side, in real time: waits for a moment with time before the next block, at most
    /// [`GAP_WAIT`] and half of the caller's `wait`. Raises nothing, so no block notices.
    fn wait_for_good_moment(&self, start: Instant, wait: Duration) {
        EPOCH.get_or_init(Instant::now);
        let limit = GAP_WAIT.min(wait / 2);
        while !self.offline.load(Ordering::Acquire) && (self.word.load(Ordering::Acquire) & AUDIO != 0 || !self.rhythm.good_moment()) && start.elapsed() < limit {
            // Asleep, not spinning: a thread that has used the processor for milliseconds is the
            // first to lose it, and would then lose it while it holds the plugin. In a gap too
            // short to sleep in, it looks again as soon as it can.
            let nap = SETTLE.min(Duration::from_nanos(self.rhythm.gap.load(Ordering::Relaxed) / 8));
            if nap >= SETTLE / 2 {
                std::thread::sleep(nap);
            } else {
                std::thread::yield_now();
            }
        }
    }

    /// State side (a host thread, never the audio thread): takes the plugin in a gap between
    /// blocks, in real time early in one (see the module documentation), or after [`GAP_WAIT`]
    /// without a gap announces itself and waits for the block in flight. `None` after `wait`;
    /// nothing is left raised.
    pub fn enter_state(&self, wait: Duration) -> Option<StateHold<'_>> {
        let start = Instant::now();
        // A caller that saves in a loop would otherwise overtake a block whose thread rarely gets the
        // processor, thousands of times, until the block is skipped: a hole in the render.
        while self.block_waits.load(Ordering::Acquire) && start.elapsed() < wait / 2 {
            std::thread::yield_now();
        }
        self.wait_for_good_moment(start, wait);
        self.word.fetch_or(WANT, Ordering::AcqRel);
        let looking = Instant::now();
        let mut announced = false;
        let mut spins = 0u32;
        loop {
            let word = self.word.load(Ordering::Acquire);
            // A gap (or, once announced, the block in flight has ended): take the plugin. A lost
            // compare-exchange goes on to the deadlines below like a block in flight.
            if word & AUDIO == 0 && self.word.compare_exchange(word, (word & !WANT) | STATE, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
                return Some(StateHold(&self.word));
            }
            let waited = start.elapsed();
            if waited >= wait {
                self.word.fetch_and(!(STATE | WANT), Ordering::AcqRel);
                return None;
            }
            if !announced && looking.elapsed() >= GAP_WAIT {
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
    // Before the instance's first block, so the audio thread never makes it.
    EPOCH.get_or_init(Instant::now);
    !plugin.state_is_parameters_only() && plugin.save_state().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    type Hook = Cell<Option<fn(&AtomicU32)>>;
    type LookHook = Cell<Option<fn(&AtomicU32, Instant)>>;

    thread_local! {
        /// Runs on the block's thread between its look at a free word and its compare-exchange.
        static BEFORE_EXCHANGE: Hook = const { Cell::new(None) };
        /// Runs on the block's thread before each look, with the block's start.
        static AT_LOOK: LookHook = const { Cell::new(None) };
    }

    pub(super) fn at_look(word: &AtomicU32, start: Instant) {
        if let Some(hook) = AT_LOOK.with(Cell::get) {
            hook(word, start);
        }
    }

    #[test]
    fn a_lost_exchange_does_not_cut_a_later_holder_short() {
        // The reader's trace, played on the word by hooks on the block's thread: the holder that
        // made the block miss its entry is gone at its first look; its compare-exchange loses to a
        // call raising its soft bit; that call takes the plugin late in the soft bit's turn (at half
        // of AUDIO_SPIN) and gives it back at 1.25 AUDIO_SPIN, a hold of under AUDIO_SPIN. The
        // hold's budget runs from its sight, so the block is processed. Counting the budget from
        // the lost exchange, it was passed dry. The hooks act on the block's own clock and never
        // in the same pass as each other, so no scheduling makes a counted round dry: whenever a
        // deadline is reached, the release has run in that pass. A round in which the block came
        // back too late for the call to take the plugin in the turn counts for nothing.
        static PHASE: AtomicU32 = AtomicU32::new(0);
        let (mut counted, mut rounds) = (0u32, 0u32);
        let deadline = Instant::now() + Duration::from_secs(10);
        while counted < 50 && Instant::now() < deadline {
            rounds += 1;
            PHASE.store(0, Ordering::Relaxed);
            let gate = PluginGate::new();
            gate.word.store(STATE, Ordering::Release);
            let entered = std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        AT_LOOK.with(|hook| {
                            hook.set(Some(|word: &AtomicU32, start: Instant| {
                                let late = start.elapsed();
                                match PHASE.load(Ordering::Relaxed) {
                                    0 => {
                                        word.store(0, Ordering::Release);
                                        PHASE.store(1, Ordering::Relaxed);
                                    }
                                    2 if late >= AUDIO_SPIN / 2 => {
                                        // Too late for a take in the soft bit's turn: not this round.
                                        let take = if late < AUDIO_SPIN { STATE } else { 0 };
                                        word.store(take, Ordering::Release);
                                        PHASE.store(if take == STATE { 3 } else { 5 }, Ordering::Relaxed);
                                    }
                                    3 if late >= AUDIO_SPIN * 5 / 4 => {
                                        word.store(0, Ordering::Release);
                                        PHASE.store(4, Ordering::Relaxed);
                                    }
                                    _ => {}
                                }
                            }))
                        });
                        BEFORE_EXCHANGE.with(|hook| {
                            hook.set(Some(|word: &AtomicU32| {
                                if PHASE.load(Ordering::Relaxed) == 1 {
                                    word.fetch_or(WANT, Ordering::AcqRel);
                                    PHASE.store(2, Ordering::Relaxed);
                                }
                            }))
                        });
                        let entered = gate.enter_block().map(|_hold| ());
                        AT_LOOK.with(|hook| hook.set(None));
                        BEFORE_EXCHANGE.with(|hook| hook.set(None));
                        entered
                    })
                    .join()
                    .unwrap()
            });
            // Counted once the call took the plugin in the turn, whether the block then ran or not.
            if matches!(PHASE.load(Ordering::Relaxed), 3 | 4) {
                counted += 1;
                assert!(entered.is_some(), "round {rounds}: a short hold after a lost exchange cost the block");
            }
        }
        assert!(counted > 0, "no round played the trace ({rounds} rounds)");
    }

    pub(super) fn before_exchange(word: &AtomicU32) {
        if let Some(hook) = BEFORE_EXCHANGE.with(Cell::get) {
            hook(word);
        }
    }

    #[test]
    fn a_block_that_loses_every_compare_exchange_still_meets_its_deadline() {
        // Between every look and its compare-exchange a call raises its soft bit, or takes the
        // plugin and gives it back (the bit goes again): the block never sees a holder and never
        // wins. Its wait still ends, by its cap from entry (the soft bit's turn and the budget):
        // one last attempt takes the free plugin.
        static FLIPS: AtomicU32 = AtomicU32::new(0);
        // Without the cap the block would lose forever: the hook stops after CAP flips, so such a
        // block ends late instead of hanging the test, and the count tells (no clock).
        const CAP: u32 = 1_000_000;
        let gate = PluginGate::new();
        // A call looking for a gap: the block misses its first entry and spins the soft bit's turn.
        gate.word.store(WANT, Ordering::Release);
        let (entered, waited) = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    BEFORE_EXCHANGE.with(|hook| {
                        hook.set(Some(|word: &AtomicU32| {
                            if FLIPS.fetch_add(1, Ordering::Relaxed) < CAP {
                                word.fetch_xor(WANT, Ordering::AcqRel);
                            }
                        }))
                    });
                    let start = Instant::now();
                    let entered = gate.enter_block().map(|_hold| ());
                    BEFORE_EXCHANGE.with(|hook| hook.set(None));
                    (entered, start.elapsed())
                })
                .join()
                .unwrap()
        });
        assert!(FLIPS.load(Ordering::Relaxed) < CAP, "the block ended by its cap, not when the calls stopped");
        assert!(entered.is_some(), "the last attempt found the plugin free");
        assert!(waited >= AUDIO_SPIN, "after the deadline: {waited:?}");
        assert_eq!(gate.dry_blocks(), 0);
        assert_eq!(gate.waited_blocks(), 1, "a block that met a call is counted once");
    }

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
            // Look as soon as the call has raised its soft bit (it first waited for a good moment).
            // Only a look that provably came within GAP_WAIT of that, counted from the last look
            // without the bit, can say it has not announced itself (a loaded machine may come back
            // later than that, and then the call has announced, as it should).
            let mut without = start;
            let word = loop {
                let before = Instant::now();
                let word = gate.word.load(Ordering::Acquire);
                if word & WANT != 0 || start.elapsed() > Duration::from_secs(5) {
                    break word;
                }
                without = before;
                std::hint::spin_loop();
            };
            let looked_by = without.elapsed();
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

    /// A gate whose stream has just ended a block, with a usual gap of `gap`.
    fn after_a_block(gap: Duration) -> PluginGate {
        EPOCH.get_or_init(Instant::now);
        let gate = PluginGate::new();
        drop(gate.enter_block().expect("idle gate"));
        gate.rhythm.gap.store(gap.as_nanos() as u64, Ordering::Relaxed);
        gate
    }

    #[test]
    fn in_real_time_a_call_late_in_the_gap_waits_for_the_next_block_to_end() {
        // The next block is due: a call that took the plugin now would be in its way.
        let gate = after_a_block(Duration::from_millis(20));
        std::thread::sleep(Duration::from_millis(12));
        let taken = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let start = Instant::now();
            let call = scope.spawn(|| {
                let hold = gate.enter_state(Duration::from_secs(5));
                taken.store(true, Ordering::Release);
                hold.is_some()
            });
            // A look within the call's wait (GAP_WAIT) shows nothing raised, not even the soft bit.
            std::thread::sleep(Duration::from_millis(5));
            let (word, early) = (gate.word.load(Ordering::Acquire), taken.load(Ordering::Acquire));
            if start.elapsed() < GAP_WAIT {
                assert!(word == 0 && !early, "the call took the plugin late in the gap");
                assert!(gate.enter_block().is_some(), "the block that was due meets no call");
                assert_eq!(gate.waited_blocks(), 0);
            }
            assert!(call.join().unwrap(), "and the call gets in after it");
        });
        assert_eq!(gate.word.load(Ordering::Acquire), 0);
    }

    #[test]
    fn a_call_waits_for_a_good_moment_at_most_gap_wait_and_half_its_own_wait() {
        // The stream stopped just now, late in its gap: no block comes any more.
        let gate = after_a_block(Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(1));
        let start = Instant::now();
        assert!(gate.enter_state(Duration::from_secs(60)).is_some());
        let waited = start.elapsed();
        assert!(waited < Duration::from_secs(20), "{waited:?}");
        // A caller that does not wait gets its answer at once.
        assert!(gate.enter_state(Duration::ZERO).is_some());
        assert_eq!(gate.word.load(Ordering::Acquire), 0);
    }

    #[test]
    fn the_good_moment_is_the_first_half_of_the_usual_gap() {
        EPOCH.get_or_init(Instant::now);
        let ms = |ms: u64| Duration::from_millis(ms).as_nanos() as u64;
        let ago = |ago: u64, gap: u64| {
            let rhythm = Rhythm::new();
            // The epoch may be younger than `ago`: wait until it is not.
            while Rhythm::now().unwrap() <= ago {
                std::thread::yield_now();
            }
            rhythm.ended.store(Rhythm::now().unwrap() - ago, Ordering::Relaxed);
            rhythm.gap.store(gap, Ordering::Relaxed);
            rhythm.good_moment()
        };
        assert!(Rhythm::new().good_moment(), "no block yet");
        assert!(!ago(0, ms(10_000)), "a piece of the same host block may follow at once");
        assert!(ago(ms(1), ms(10_000)));
        assert!(!ago(ms(6), ms(10)), "the next block is near");
        assert!(ago(ms(200), ms(10)), "the stream has stopped");
        assert!(ago(0, 1_000), "blocks back to back: no gap to wait for");
        // The pieces of a host block, one right after the other, are no gaps.
        let rhythm = Rhythm::new();
        rhythm.gap.store(ms(10), Ordering::Relaxed);
        for _ in 0..4 {
            rhythm.block_ends();
            rhythm.block_starts();
        }
        assert!(rhythm.gap.load(Ordering::Relaxed) > ms(5));
    }

    #[test]
    fn a_late_block_does_not_stretch_the_usual_gap_past_the_next_block() {
        let ms = |ms: f64| (ms * 1e6) as u64;
        let after = |usual: u64, gaps: &[f64]| gaps.iter().fold(usual, |usual, gap| Rhythm::usual_gap(usual, ms(*gap)));
        // Blocks every 10 ms. A call may start in the first half of the usual gap: that half must
        // end before the next block also when a block came late.
        assert_eq!(after(0, &[10.0, 10.0]), ms(10.0));
        for late in [12.0, 20.0, 40.0] {
            assert!(after(ms(10.0), &[late]) / 2 < ms(10.0), "after a gap of {late} ms");
            assert_eq!(after(ms(10.0), &[late, 10.0]), ms(10.0), "and forgotten with the next block");
        }
        // Host blocks in two and in four pieces keep a usual gap that a call can start in.
        for pieces in [1, 3] {
            let mut usual = ms(10.0);
            for _ in 0..50 {
                usual = after(after(usual, &vec![0.01; pieces]), &[10.0]);
                assert!(usual >= ms(4.0) && usual <= ms(10.0), "{usual} ns with {pieces} short gaps between");
            }
        }
        // A stream that changes to much shorter or longer blocks is learnt.
        assert_eq!(after(ms(180.0), &[1.0; 30]), ms(1.0));
        assert!(after(ms(1.0), &[180.0; 20]) > ms(170.0));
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
    fn a_call_let_in_late_in_the_spin_gets_the_whole_spin_for_its_hold() {
        // A call raised its soft bit; a block meets it and spins; the call takes the plugin late in
        // that spin (about 15 of 20 us) and holds it about 10 us, less than the spin. The hold's
        // budget runs from the block's first sight of the holder, so the block is processed. With
        // one budget from the block's start it was skipped. A round counts only when the call was
        // provably let in within the block's soft-bit turn, on the block's own clock (its start,
        // from the look hook), and held the plugin for less than AUDIO_SPIN (measured around it on
        // its own thread): the hold then ends before the block's cap from entry and within the
        // budget from any sight of it, so no scheduling makes a counted round dry. A loaded machine
        // that stretches a hold, or keeps the block's thread off the processor until the call gets
        // in after the turn (the cap may then cut the hold short: a documented limit), makes the
        // round count for nothing.
        thread_local! {
            static BLOCK_START: Cell<Option<Instant>> = const { Cell::new(None) };
        }
        let (mut counted, mut rounds) = (0u32, 0u32);
        let deadline = Instant::now() + Duration::from_secs(10);
        while counted < 50 && Instant::now() < deadline {
            rounds += 1;
            let gate = PluginGate::new();
            gate.word.fetch_or(WANT, Ordering::AcqRel);
            let entering = AtomicBool::new(false);
            let ((processed, start), call) = std::thread::scope(|scope| {
                let block = scope.spawn(|| {
                    AT_LOOK.with(|hook| hook.set(Some(|_: &AtomicU32, start: Instant| BLOCK_START.with(|cell| cell.set(Some(start))))));
                    entering.store(true, Ordering::Release);
                    (gate.enter_block().is_some(), BLOCK_START.with(Cell::get))
                });
                while !entering.load(Ordering::Acquire) {
                    std::hint::spin_loop();
                }
                let seen = Instant::now();
                while seen.elapsed() < Duration::from_micros(15) {
                    std::hint::spin_loop();
                }
                let took = Instant::now();
                let call = gate.enter_state(Duration::ZERO).map(|hold| {
                    let got = Instant::now();
                    while took.elapsed() < Duration::from_micros(10) {
                        std::hint::spin_loop();
                    }
                    drop(hold);
                    (got, took.elapsed())
                });
                (block.join().unwrap(), call)
            });
            // In by `got`, before the block's turn ended; out by `took + held`, before its cap.
            let in_turn = call.zip(start).filter(|&((got, held), start)| got < start + AUDIO_SPIN && held < AUDIO_SPIN);
            if let Some(((got, held), start)) = in_turn {
                counted += 1;
                let late = got - start;
                assert!(processed, "round {rounds}: a hold of {held:?} let in {late:?} into the turn cost the block");
            }
            assert_eq!(gate.dry_blocks(), u64::from(!processed));
        }
        assert!(counted > 0, "no round had a call let in within the turn for a hold under the spin ({rounds} rounds)");
    }

    #[test]
    fn in_real_time_a_block_is_skipped_only_after_the_spin() {
        let gate = PluginGate::new();
        let held = gate.enter_state(Duration::ZERO).expect("idle gate");
        let start = Instant::now();
        assert!(gate.enter_block().is_none(), "a call holds the plugin for longer than the spin");
        let waited = start.elapsed();
        // At least the spin, and far less than a wait (a loaded machine may add a time slice).
        assert!(waited >= AUDIO_SPIN && waited < OFFLINE_WAIT, "{waited:?}");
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
        let entering = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let block = scope.spawn(|| {
                let start = Instant::now();
                entering.store(true, Ordering::Release);
                let entered = gate.enter_block().map(|_hold| ());
                (entered, start.elapsed())
            });
            // Released 30 ms after the block's clock started: it either waited or took the
            // plugin while held (a fault), whenever its thread ran.
            while !entering.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            std::thread::sleep(Duration::from_millis(30));
            drop(held);
            let (entered, waited) = block.join().unwrap();
            assert!(entered.is_some(), "the block was processed after the call");
            assert!(waited >= Duration::from_millis(25), "{waited:?}");
        });
        assert_eq!(gate.dry_blocks(), 0, "offline, no block is skipped for a call");
    }

    #[test]
    fn offline_a_waiting_block_goes_before_the_next_call() {
        // The next call comes at once after the one the block waits for, as from a host that saves in
        // a loop. Whichever thread runs first, the block has had the plugin when that call gets it.
        for round in 0..200 {
            let gate = PluginGate::new();
            gate.set_offline(true);
            let held = gate.enter_state(Duration::ZERO).expect("idle gate");
            let processed = AtomicBool::new(false);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    let _hold = gate.enter_block();
                    processed.store(true, Ordering::Release);
                });
                while !gate.block_waits.load(Ordering::Acquire) {
                    std::thread::yield_now();
                }
                drop(held);
                let next = gate.enter_state(Duration::from_secs(20));
                assert!(next.is_some());
                assert!(processed.load(Ordering::Acquire), "round {round}: the next call overtook the waiting block");
            });
            assert_eq!(gate.dry_blocks(), 0);
            assert!(!gate.block_waits.load(Ordering::Acquire), "nothing is left raised");
        }
    }

    #[test]
    fn a_call_lets_a_waiting_block_go_first_for_half_its_wait_at_most() {
        // A block whose thread never comes back must not keep the calls out.
        let gate = PluginGate::new();
        gate.set_offline(true);
        gate.block_waits.store(true, Ordering::Release);
        let start = Instant::now();
        assert!(gate.enter_state(Duration::from_millis(40)).is_some(), "the call still gets in");
        assert!(start.elapsed() >= Duration::from_millis(20), "{:?}", start.elapsed());
    }

    #[test]
    fn a_switch_to_real_time_during_an_offline_wait_ends_the_wait() {
        let gate = PluginGate::new();
        gate.set_offline(true);
        let held = gate.enter_state(Duration::ZERO).expect("idle gate");
        let (entered, waited) = std::thread::scope(|scope| {
            let block = scope.spawn(|| {
                let start = Instant::now();
                (gate.enter_block().map(|_hold| ()), start.elapsed())
            });
            std::thread::sleep(Duration::from_millis(10));
            gate.set_offline(false);
            block.join().unwrap()
        });
        drop(held);
        // Read once, the mode kept the block waiting for OFFLINE_WAIT (2 s).
        assert!(entered.is_none(), "the call still holds the plugin: in real time the block is skipped");
        assert!(waited < OFFLINE_WAIT, "it saw the switch: {waited:?}");
        assert_eq!(gate.dry_blocks(), 1);
    }

    #[test]
    fn holders_one_after_another_cost_the_block_once_from_its_first_sight() {
        // Two calls in a row: B takes the plugin as A gives it back, before the block looks again.
        // The block cannot tell that from one holder, and its budget runs from the sight of A:
        // it is skipped AUDIO_SPIN after that, once. The word is held here, so no order changes it.
        let gate = PluginGate::new();
        gate.word.store(STATE, Ordering::Release);
        let looked = AtomicBool::new(false);
        let (entered, waited) = std::thread::scope(|scope| {
            let block = scope.spawn(|| {
                let start = Instant::now();
                looked.store(true, Ordering::Release);
                (gate.enter_block().map(|_hold| ()), start.elapsed())
            });
            while !looked.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            // B: the word never frees, as when B wins the gap; the block meets one holder after another.
            block.join().unwrap()
        });
        assert!(entered.is_none());
        assert!(waited >= AUDIO_SPIN && waited < OFFLINE_WAIT, "{waited:?}");
        assert_eq!(gate.dry_blocks(), 1);
        gate.word.store(0, Ordering::Release);
    }

    #[test]
    fn a_call_that_keeps_losing_its_compare_exchange_still_meets_its_deadline() {
        // A block in flight the whole time: the call never takes the plugin and gives up at its
        // wait, after announcing itself; the same with a block that comes and goes beside it.
        let gate = PluginGate::new();
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !stop.load(Ordering::Acquire) {
                    if let Some(hold) = gate.enter_audio() {
                        // Freed for a moment only, so the call's look often sees a gap that is gone.
                        drop(hold);
                    }
                }
            });
            let start = Instant::now();
            for _ in 0..200 {
                let _ = gate.enter_state(Duration::from_millis(1));
            }
            stop.store(true, Ordering::Release);
            assert!(start.elapsed() < Duration::from_secs(30), "every call returned by its wait");
        });
        assert_eq!(gate.word.load(Ordering::Acquire), 0, "nothing is left raised");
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
