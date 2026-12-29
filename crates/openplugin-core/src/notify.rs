//! Telling the host that something it read from the plugin has changed.
//!
//! A host reads a plugin's latency and its parameter descriptions once and
//! keeps them. When either changes at run time the plugin says so through a
//! [`HostNotifier`], and the format entry tells the host the way its format
//! asks:
//!
//! | format | latency | parameter info | saved state |
//! |---|---|---|---|
//! | CLAP | `request_restart`, then `latency.changed` in the next `activate` | `params.rescan(INFO \| TEXT \| VALUES)` on the main thread | `state.mark_dirty` on the main thread |
//! | VST3 | `restartComponent(kLatencyChanged)` | `restartComponent(kParamTitlesChanged \| kParamValuesChanged)` | `IComponentHandler2::setDirty(true)` |
//! | Audio Unit | `kAudioUnitProperty_Latency` changed | `kAudioUnitProperty_ParameterList` and `ParameterInfo` changed | `kAudioUnitProperty_ClassInfo` changed |
//! | AAX | `SetSignalLatency` | `AAX_eNotificationEvent_ParameterNameChanged` per parameter | a higher `GetNumberOfChanges`, which the host polls |
//! | LV2 | the latency output port | (none in LV2) | (not sent) |
//!
//! The format entry hands the plugin its notifier once, through
//! [`crate::Plugin::set_host_notifier`], on the main thread, before any audio.
//! The plugin keeps it (it is a cloneable handle) and calls
//! [`HostNotifier::latency_changed`], [`HostNotifier::param_info_changed`] or
//! [`HostNotifier::state_changed`] from any thread, `process` included: each
//! call is one atomic `fetch_or`, with no allocation and no lock (in CLAP
//! `state_changed` also makes the host's thread-safe `request_callback`, so the
//! host hears of it while no block runs). The entry picks the flags
//! up on its own schedule (after a block, on the host's main-thread callback,
//! on a shell's main-thread timer) and tells the host once per change.
//!
//! The entries also compare [`crate::Plugin::latency`] after every block, so
//! a latency that changes inside `process` reaches the host without a call.
//! [`HostNotifier::latency_changed`] is for a change made elsewhere (a state
//! load, a main-thread call, an editor): CLAP then asks its host for a restart
//! at once, even if no block runs (after an offline render, if one is running);
//! the shells report a latency once a block, a reset or a state load has read
//! the new value, and never one the host has already read.
//!
//! The plugin plays with the new latency from the moment it reports it. No
//! format promises a `prepare` after the change: LV2 has none, and the CLAP
//! entry leaves it out of the restart it asked for, so that the sound goes on.
//!
//! Parameter info means names, units and value text. They come from
//! [`crate::Plugin::info`]: a plugin that changes them returns another
//! `&'static PluginInfo` whose parameters are the same ones, in the same
//! order, with the same ids, ranges and flags, and then calls
//! [`HostNotifier::param_info_changed`]. Adding, removing or re-ranging
//! parameters at run time is not supported.
//!
//! Saved state means what [`crate::Plugin::save_state`] writes beside the
//! parameters: an editor setting, a loaded file, a drawn curve. When the user
//! changes only that, the host does not know the project has unsaved changes,
//! so the plugin calls [`HostNotifier::state_changed`]. A parameter needs no
//! call, and neither does [`crate::SessionData`]. A call the plugin makes while
//! the host loads a state into it, creates it or prepares it is dropped: none
//! of these is a change of the project. Work that a load only starts (a worker
//! that reads the file) must not call it when it ends.

use std::panic::{RefUnwindSafe, UnwindSafe};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

/// The plugin's handle for telling its host about changes. Cheap to clone;
/// every method is safe on any thread, the audio thread included.
///
/// ```
/// use openplugin_core::HostNotifier;
/// let entry_side = HostNotifier::new(); // the format entry makes it
/// let plugin_side = entry_side.clone(); // and hands a clone to the plugin
/// plugin_side.latency_changed(); // after a state load changed the latency
/// assert_eq!(entry_side.take(), HostNotifier::LATENCY);
/// assert_eq!(entry_side.take(), 0); // told once
/// ```
#[derive(Clone, Default)]
pub struct HostNotifier {
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    flags: AtomicU32,
    wake: OnceLock<Box<dyn Fn() + Send + Sync + UnwindSafe + RefUnwindSafe>>,
}

impl std::fmt::Debug for HostNotifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostNotifier").field("flags", &self.shared.flags).finish()
    }
}

impl HostNotifier {
    /// The latency ([`crate::Plugin::latency`]) changed.
    pub const LATENCY: u32 = 1;
    /// Parameter names, units or value text ([`crate::Plugin::info`]) changed.
    pub const PARAM_INFO: u32 = 2;
    /// Saved state that is not a parameter ([`crate::Plugin::save_state`]) changed.
    pub const STATE: u32 = 4;
    /// Every flag this version defines.
    pub const ALL: u32 = Self::LATENCY | Self::PARAM_INFO | Self::STATE;

    /// A notifier with nothing pending. A format entry makes one per instance
    /// and keeps a clone; a notifier nobody reads (in a test, or a format
    /// that cannot tell its host) costs only the flag word.
    pub fn new() -> Self {
        Self::default()
    }

    /// Say that [`crate::Plugin::latency`] now returns a new value. Any
    /// thread; no allocation, no lock.
    pub fn latency_changed(&self) {
        self.raise(Self::LATENCY);
    }

    /// Say that the parameter names, units or value text changed. Any
    /// thread; no allocation, no lock.
    pub fn param_info_changed(&self) {
        self.raise(Self::PARAM_INFO);
    }

    /// Say that something [`crate::Plugin::save_state`] writes, other than a
    /// parameter, changed, so the host knows the project has unsaved changes.
    /// Any thread; no allocation, no lock. Several calls before the host is told
    /// are one message.
    ///
    /// ```
    /// use openplugin_core::HostNotifier;
    /// let entry_side = HostNotifier::new();
    /// let plugin_side = entry_side.clone();
    /// plugin_side.state_changed(); // the user picked another colour scheme,
    /// plugin_side.state_changed(); // then another one
    /// assert_eq!(entry_side.take(), HostNotifier::STATE);
    /// assert_eq!(entry_side.take(), 0);
    /// ```
    pub fn state_changed(&self) {
        self.raise(Self::STATE);
    }

    /// Raise `flags` (bits outside [`Self::ALL`] are ignored). Returns the
    /// flags that were already pending. Any thread; one atomic operation.
    pub fn raise(&self, flags: u32) -> u32 {
        let before = self.shared.flags.fetch_or(flags & Self::ALL, Ordering::AcqRel);
        if flags & !before & Self::STATE != 0 {
            if let Some(wake) = self.shared.wake.get() {
                wake();
            }
        }
        before
    }

    /// The flags raised and not yet taken. For format entries.
    pub fn pending(&self) -> u32 {
        self.shared.flags.load(Ordering::Acquire)
    }

    /// Take every pending flag and clear them, so each change is told once.
    /// For format entries.
    pub fn take(&self) -> u32 {
        self.shared.flags.swap(0, Ordering::AcqRel)
    }

    /// Take only `flags`, leaving the others pending. For format entries.
    pub fn take_some(&self, flags: u32) -> u32 {
        self.shared.flags.fetch_and(!flags, Ordering::AcqRel) & flags
    }

    /// Whether `other` is a clone of this notifier (they share one flag word).
    pub fn same_as(&self, other: &HostNotifier) -> bool {
        Arc::ptr_eq(&self.shared, &other.shared)
    }

    /// Format entries: `wake` runs on the raising thread, which may be the audio
    /// thread, each time [`Self::STATE`] becomes pending, for an entry that does
    /// not poll while no block runs. The first one set stays.
    #[doc(hidden)]
    pub fn set_wake(&self, wake: impl Fn() + Send + Sync + UnwindSafe + RefUnwindSafe + 'static) {
        let _ = self.shared.wake.set(Box::new(wake));
    }

    /// Format entries: runs a call that hands the plugin a state or prepares it.
    /// [`Self::STATE`] raised meanwhile is dropped; one that was pending stays.
    #[doc(hidden)]
    pub fn quiet<R>(&self, call: impl FnOnce() -> R) -> R {
        let changed_before = self.pending() & Self::STATE != 0;
        let result = call();
        if !changed_before {
            self.take_some(Self::STATE);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_is_taken_once() {
        let host = HostNotifier::new();
        let plugin = host.clone();
        assert!(plugin.same_as(&host));
        assert_eq!(host.take(), 0);
        plugin.latency_changed();
        plugin.latency_changed();
        assert_eq!(host.pending(), HostNotifier::LATENCY);
        assert_eq!(host.take(), HostNotifier::LATENCY);
        assert_eq!(host.take(), 0);
        plugin.param_info_changed();
        plugin.latency_changed();
        assert_eq!(host.take_some(HostNotifier::PARAM_INFO), HostNotifier::PARAM_INFO);
        assert_eq!(host.take(), HostNotifier::LATENCY);
    }

    #[test]
    fn a_state_change_wakes_the_entry_once_until_it_is_taken() {
        let host = HostNotifier::new();
        let plugin = host.clone();
        plugin.state_changed(); // no wake set: only the flag
        assert_eq!(host.take(), HostNotifier::STATE);
        let woken = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&woken);
        host.set_wake(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        plugin.latency_changed();
        plugin.param_info_changed();
        assert_eq!(woken.load(Ordering::SeqCst), 0, "the entries poll for these");
        plugin.state_changed();
        plugin.state_changed();
        assert_eq!(woken.load(Ordering::SeqCst), 1);
        assert_eq!(host.take(), HostNotifier::ALL);
        plugin.state_changed();
        assert_eq!(woken.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_load_is_no_change_and_hides_none() {
        let host = HostNotifier::new();
        let plugin = host.clone();
        host.quiet(|| {
            plugin.state_changed();
            plugin.latency_changed();
        });
        assert_eq!(host.take(), HostNotifier::LATENCY);
        plugin.state_changed();
        host.quiet(|| plugin.state_changed());
        assert_eq!(host.take(), HostNotifier::STATE, "a change from before the load is still told");
    }

    #[test]
    fn unknown_bits_are_ignored() {
        let host = HostNotifier::new();
        assert_eq!(host.raise(0xF0), 0);
        assert_eq!(host.pending(), 0);
        assert!(!host.same_as(&HostNotifier::new()));
    }

    #[test]
    fn many_threads_raise_without_loss() {
        let host = HostNotifier::new();
        let threads: Vec<_> = (0..4)
            .map(|i| {
                let notifier = host.clone();
                std::thread::spawn(move || {
                    for _ in 0..1000 {
                        match i {
                            0 => notifier.latency_changed(),
                            1 => notifier.param_info_changed(),
                            _ => notifier.state_changed(),
                        }
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(host.take(), HostNotifier::ALL);
    }
}
