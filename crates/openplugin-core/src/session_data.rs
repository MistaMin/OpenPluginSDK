//! Session data: a few bytes a plugin keeps with the host's session, beside its parameters,
//! without a state chunk.
//!
//! A plugin with a state chunk pays for it on the audio thread: a block that starts while the host
//! saves or loads is passed through unprocessed ([`crate::Plugin::state_is_parameters_only`]). Session
//! data is a second kind of saved data that never costs that. The SDK holds it ([`SessionData`]);
//! the plugin sets and reads it from the main thread or a worker; the format entries save it from
//! the SDK's copy and load it into that copy, without calling the plugin object, without a lock the
//! audio thread takes, and without skipping a block.
//!
//! What it is for: a reference the plugin needs to find its own things again, such as a folder and
//! an identifier, as text. Not for audio, not for anything large ([`MAX_SESSION_DATA`]), and not for
//! what belongs to the audio of an ARA document: an instance bound to ARA keeps that in the host's
//! ARA archive ([`crate::ara::Link::set_document_data`], [`crate::ara::Link::set_source_data`]),
//! because under ARA the document is what the host saves and renderers are transient. Session data
//! is for instances without ARA: a master bus, an ordinary insert, hosts and formats without ARA.
//!
//! This first version serves parameters-only plugins: the data rides in the field of the SDK's
//! saved state that such a plugin leaves empty and that every older build of it skips, so a session
//! saved with data still loads in an older build (data ignored, parameters right). A plugin with a
//! state chunk gets the handle too, but the format entries do not save its data yet.
//!
//! A host saves the whole state for presets and duplicated tracks as for sessions, so a preset the
//! host saves carries the data of its moment, and loading one hands the plugin that data
//! ([`SessionData::on_load`]). Treat the data as a reference to check (a folder may be gone, a key
//! may not match), never as the truth.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// The most bytes session data may hold. [`SessionData::set`] refuses more; a saved record that
/// claims more is dropped on load.
pub const MAX_SESSION_DATA: usize = 64 * 1024;

/// The first four bytes of a session data record ([`encode_record`]).
pub const RECORD_MAGIC: &[u8; 4] = b"OPSD";
/// The record layout version [`encode_record`] writes and [`decode_record`] reads.
pub const RECORD_VERSION: u16 = 1;
const RECORD_HEAD: usize = 4 + 2 + 4;

/// A record holding `data`: magic `OPSD`, u16 version, u32 length, the bytes (little-endian).
/// Empty for empty data: the format entries then write what they wrote before session data
/// existed. Main thread; allocates.
pub fn encode_record(data: &[u8]) -> Vec<u8> {
    if data.is_empty() {
        return Vec::new();
    }
    let mut bytes = Vec::with_capacity(RECORD_HEAD + data.len());
    bytes.extend_from_slice(RECORD_MAGIC);
    bytes.extend_from_slice(&RECORD_VERSION.to_le_bytes());
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(data);
    bytes
}

/// The data of a record [`encode_record`] wrote, or `None` for anything else: another magic or
/// version, a length that is not exactly what follows, more than [`MAX_SESSION_DATA`]. Never
/// allocates.
pub fn decode_record(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() < RECORD_HEAD || &bytes[0..4] != RECORD_MAGIC {
        return None;
    }
    if u16::from_le_bytes([bytes[4], bytes[5]]) != RECORD_VERSION {
        return None;
    }
    let len = u32::from_le_bytes([bytes[6], bytes[7], bytes[8], bytes[9]]) as usize;
    let data = &bytes[RECORD_HEAD..];
    (len == data.len() && len <= MAX_SESSION_DATA && len > 0).then_some(data)
}

type Listener = Arc<dyn Fn(&[u8]) + Send + Sync>;
type Hook = Arc<dyn Fn() + Send + Sync>;

const KIND_UNKNOWN: u8 = 0;
const KIND_PARAMS_ONLY: u8 = 1;
const KIND_CHUNK: u8 = 2;

struct Shared {
    bytes: Mutex<Arc<[u8]>>,
    generation: AtomicU64,
    changed: AtomicBool,
    /// Each with the number its [`OnLoad`] removes it by.
    listeners: Mutex<Vec<(u64, Listener)>>,
    next_listener: AtomicU64,
    hook: Mutex<Option<Hook>>,
    kind: AtomicU8,
}

/// A listener of [`SessionData::on_load`], registered while this lives: dropping it removes the
/// listener, so no new call starts; a load already running on another thread may still finish a
/// call it began before. Keep it in the plugin object that registered the listener.
#[must_use = "the listener is removed when this is dropped: keep it in the plugin object"]
pub struct OnLoad {
    shared: std::sync::Weak<Shared>,
    id: u64,
}

impl Drop for OnLoad {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.upgrade() {
            lock(&shared.listeners).retain(|(id, _)| *id != self.id);
        }
    }
}

impl std::fmt::Debug for OnLoad {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OnLoad").field("id", &self.id).finish()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The SDK's copy of one instance's session data ([`crate::Plugin::set_session_data`]). Clones
/// share it: hand one to the editor and to workers.
///
/// ```
/// use openplugin_core::session_data::SessionData;
/// let data = SessionData::new();
/// assert!(data.get().is_empty());
/// assert!(data.set(b"folder=/music/stems"));
/// assert_eq!(&*data.get(), b"folder=/music/stems");
/// assert!(!data.set(&vec![0; openplugin_core::session_data::MAX_SESSION_DATA + 1]));
/// ```
#[derive(Clone)]
pub struct SessionData {
    shared: Arc<Shared>,
}

impl Default for SessionData {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for SessionData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionData").field("len", &self.get().len()).field("generation", &self.generation()).finish()
    }
}

impl SessionData {
    /// Empty data. A format entry makes one per instance; a plugin gets clones of it.
    pub fn new() -> Self {
        Self {
            shared: Arc::new(Shared {
                bytes: Mutex::new(Arc::from(&[][..])),
                generation: AtomicU64::new(0),
                changed: AtomicBool::new(false),
                listeners: Mutex::new(Vec::new()),
                next_listener: AtomicU64::new(0),
                hook: Mutex::new(None),
                kind: AtomicU8::new(KIND_UNKNOWN),
            }),
        }
    }

    /// The newest data; empty when there is none. Any thread but the audio thread (it takes a
    /// lock the audio thread must not take).
    pub fn get(&self) -> Arc<[u8]> {
        Arc::clone(&lock(&self.shared.bytes))
    }

    /// Keeps `data` as the session data, and tells the host the session changed, in the way the
    /// format offers. False, with nothing changed, above [`MAX_SESSION_DATA`]. Data equal to what
    /// is held changes nothing. The main thread or a worker, never the audio thread; allocates.
    pub fn set(&self, data: &[u8]) -> bool {
        if data.len() > MAX_SESSION_DATA {
            return false;
        }
        {
            let mut bytes = lock(&self.shared.bytes);
            if **bytes == *data {
                return true;
            }
            *bytes = Arc::from(data);
            self.shared.generation.fetch_add(1, Ordering::Release);
        }
        // The data of a plugin with its own chunk is kept in memory only (this first version): its
        // session did not change, and telling the host would only ask for a save that takes the gate.
        if self.parameters_only() == Some(false) {
            return true;
        }
        self.shared.changed.store(true, Ordering::Release);
        let hook = lock(&self.shared.hook).clone();
        if let Some(hook) = hook {
            hook();
        }
        true
    }

    /// Calls `listener` with the new data whenever the host loads a session or a preset whose data
    /// differs from what is held, on the thread the host loads on (the main thread in VST3, the Audio
    /// Unit and CLAP; AAX's chunk call and an LV2 restore may come on another). Not for the plugin's
    /// own [`Self::set`]. The bytes may be anything a host hands over (another build's data, damaged
    /// text), so check them; a listener that panics is stopped there, and the load goes on. The
    /// argument is the data as that load stored it: a [`Self::set`] on another thread may land just
    /// after, so a listener that keeps the data reads [`Self::get`] rather than apply the argument
    /// blindly.
    ///
    /// The listener stays while the returned [`OnLoad`] lives: keep it in the plugin object that
    /// registered it. Formats build a new plugin object for every activation and hand each the same
    /// data, so a listener that outlived its object would run for a plugin that is gone.
    pub fn on_load(&self, listener: impl Fn(&[u8]) + Send + Sync + 'static) -> OnLoad {
        let id = self.shared.next_listener.fetch_add(1, Ordering::Relaxed);
        lock(&self.shared.listeners).push((id, Arc::new(listener)));
        OnLoad { shared: Arc::downgrade(&self.shared), id }
    }

    /// Rises with every change, set or loaded. One atomic load: the one call for the audio thread.
    pub fn generation(&self) -> u64 {
        self.shared.generation.load(Ordering::Acquire)
    }

    /// Format entries: data the host loaded (empty for a session without any; more than
    /// [`MAX_SESSION_DATA`] counts as none). Stores it and, when it differs, calls the
    /// [`Self::on_load`] listeners on this thread. Does not tell the host. A listener that panics
    /// ends its own call only: the data stays loaded and the other listeners run. Returns whether
    /// every listener returned (the conformance kit fails a plugin whose listener panics).
    #[doc(hidden)]
    pub fn load(&self, data: &[u8]) -> bool {
        let data = if data.len() > MAX_SESSION_DATA { &[][..] } else { data };
        let now: Arc<[u8]> = {
            let mut bytes = lock(&self.shared.bytes);
            if **bytes == *data {
                return true;
            }
            *bytes = Arc::from(data);
            self.shared.generation.fetch_add(1, Ordering::Release);
            Arc::clone(&bytes)
        };
        let listeners: Vec<Listener> = lock(&self.shared.listeners).iter().map(|(_, listener)| Arc::clone(listener)).collect();
        let mut returned = true;
        for listener in listeners {
            // The plugin's code, inside the host's state call: a panic must not unwind into the host.
            returned &= std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener(&now))).is_ok();
        }
        returned
    }

    /// Format entries: the record to save in the chunk field of a parameters-only plugin's state
    /// (empty when there is no data).
    #[doc(hidden)]
    pub fn record(&self) -> Vec<u8> {
        encode_record(&self.get())
    }

    /// Format entries: whether [`Self::set`] changed the data since the last call (to tell the
    /// host the session changed, from a main-thread timer).
    #[doc(hidden)]
    pub fn take_changed(&self) -> bool {
        self.shared.changed.swap(false, Ordering::AcqRel)
    }

    /// Format entries: called after every [`Self::set`] that changed the data, on the thread that
    /// set it, to tell the host (for one that can be told from any thread, or that hands it on to
    /// its main thread).
    #[doc(hidden)]
    pub fn set_change_hook(&self, hook: impl Fn() + Send + Sync + 'static) {
        *lock(&self.shared.hook) = Some(Arc::new(hook));
    }

    /// Format entries: what the instance's plugin is, once an entry knows: true for a
    /// parameters-only plugin, whose saved state carries the data.
    #[doc(hidden)]
    pub fn set_parameters_only(&self, parameters_only: bool) {
        self.shared.kind.store(if parameters_only { KIND_PARAMS_ONLY } else { KIND_CHUNK }, Ordering::Release);
    }

    /// Format entries: `Some(true)` when the data is saved with the state (a parameters-only
    /// plugin), `Some(false)` for a plugin with a chunk, `None` before an entry knew.
    #[doc(hidden)]
    pub fn parameters_only(&self) -> Option<bool> {
        match self.shared.kind.load(Ordering::Acquire) {
            KIND_PARAMS_ONLY => Some(true),
            KIND_CHUNK => Some(false),
            _ => None,
        }
    }

    /// Whether two handles are the same instance's data.
    pub fn same_as(&self, other: &SessionData) -> bool {
        Arc::ptr_eq(&self.shared, &other.shared)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn records_round_trip_and_refuse_what_they_did_not_write() {
        assert!(encode_record(b"").is_empty());
        let record = encode_record(b"folder=/x;key=42");
        assert_eq!(decode_record(&record), Some(&b"folder=/x;key=42"[..]));
        // Every truncation, an extra byte, another magic or version, a zero length: refused.
        for cut in 0..record.len() {
            assert_eq!(decode_record(&record[..cut]), None, "cut at {cut}");
        }
        let mut longer = record.clone();
        longer.push(0);
        assert_eq!(decode_record(&longer), None);
        let mut magic = record.clone();
        magic[0] = b'X';
        assert_eq!(decode_record(&magic), None);
        let mut version = record.clone();
        version[4] = 2;
        assert_eq!(decode_record(&version), None);
        assert_eq!(decode_record(b"OPSD\x01\x00\x00\x00\x00\x00"), None);
        // A length above the cap is refused even when the bytes are there.
        let big = vec![7u8; MAX_SESSION_DATA + 1];
        let mut over = Vec::new();
        over.extend_from_slice(RECORD_MAGIC);
        over.extend_from_slice(&RECORD_VERSION.to_le_bytes());
        over.extend_from_slice(&(big.len() as u32).to_le_bytes());
        over.extend_from_slice(&big);
        assert_eq!(decode_record(&over), None);
        // A length that claims more than is there: refused without reading past the end.
        let mut lying = record[..RECORD_HEAD].to_vec();
        lying[6..10].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(decode_record(&lying), None);
    }

    #[test]
    fn set_get_load_and_the_hooks() {
        let data = SessionData::new();
        let other = data.clone();
        assert!(data.same_as(&other));
        let told = Arc::new(AtomicUsize::new(0));
        let heard = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
        {
            let told = Arc::clone(&told);
            data.set_change_hook(move || {
                told.fetch_add(1, Ordering::Relaxed);
            });
        }
        let _listening = {
            let heard = Arc::clone(&heard);
            other.on_load(move |bytes| lock(&heard).push(bytes.to_vec()))
        };
        assert_eq!(data.generation(), 0);
        assert!(data.set(b"a"));
        assert!(data.set(b"a"), "the same data is accepted and changes nothing");
        assert_eq!((data.generation(), told.load(Ordering::Relaxed), other.take_changed(), other.take_changed()), (1, 1, true, false));
        assert!(!data.set(&vec![0; MAX_SESSION_DATA + 1]));
        assert_eq!(&*other.get(), b"a");
        // A host load: listeners hear it, the host is not told, the generation rises.
        other.load(b"b");
        other.load(b"b");
        other.load(b"");
        assert_eq!(*lock(&heard), vec![b"b".to_vec(), Vec::new()]);
        assert_eq!((data.generation(), told.load(Ordering::Relaxed), data.take_changed()), (3, 1, false));
        assert_eq!(data.record(), Vec::<u8>::new());
        assert_eq!(data.parameters_only(), None);
        data.set_parameters_only(true);
        assert_eq!(other.parameters_only(), Some(true));
    }

    #[test]
    fn the_data_of_a_plugin_with_a_chunk_is_not_reported_changed() {
        let data = SessionData::new();
        let told = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&told);
        data.set_change_hook(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        data.set_parameters_only(false);
        assert!(data.set(b"kept in memory"));
        assert_eq!(&*data.get(), b"kept in memory", "kept all the same");
        assert!(!data.take_changed() && told.load(Ordering::SeqCst) == 0, "nothing told: nothing is saved");
        data.set_parameters_only(true);
        assert!(data.set(b"saved"));
        assert!(data.take_changed() && told.load(Ordering::SeqCst) == 1, "a parameters-only plugin's change is told");
    }

    #[test]
    fn a_listener_goes_with_the_object_that_registered_it() {
        let data = SessionData::new();
        let heard = Arc::new(AtomicUsize::new(0));
        // A host that makes a new plugin object at every activation: each registers, then goes.
        for _ in 0..100 {
            let counter = Arc::clone(&heard);
            let object = data.on_load(move |_| {
                counter.fetch_add(1, Ordering::SeqCst);
            });
            drop(object);
        }
        let counter = Arc::clone(&heard);
        let live = data.on_load(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(lock(&data.shared.listeners).len(), 1);
        assert!(data.load(b"loaded"));
        assert_eq!(heard.load(Ordering::SeqCst), 1, "only the live object's listener ran");
        // A listener that outlives the data removes nothing and does not panic.
        drop(data);
        drop(live);
    }

    #[test]
    fn a_listener_that_panics_stops_there_and_the_load_goes_on() {
        let data = SessionData::new();
        let after = Arc::new(AtomicUsize::new(0));
        let _first = data.on_load(|bytes| {
            // A plugin's bug: it trusts that the data is the text it wrote.
            let _ = std::str::from_utf8(bytes).unwrap();
        });
        let counter = Arc::clone(&after);
        let _second = data.on_load(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        assert!(!data.load(&[0xFF, 0xFE]), "the panic is reported");
        assert_eq!(&*data.get(), &[0xFF, 0xFE], "the data stays loaded");
        assert_eq!(after.load(Ordering::SeqCst), 1, "the next listener still ran");
        assert!(data.load(b"text"), "a load every listener returns from");
        assert!(data.load(b"text"), "the same data again calls nobody");
        assert_eq!(after.load(Ordering::SeqCst), 2);
    }
}
