//! ARA 2 (Audio Random Access): what an ARA host tells a plugin about its
//! audio, and the plugin's own data in the host's ARA archive.
//!
//! An ARA host keeps a *document* per project. Its *audio sources* are the
//! clips' audio (a file, a recording), each with a persistent ID that stays the
//! same across sessions. Its *playback regions* place a stretch of a source on
//! the song timeline; regions sit on *region sequences* (the host's track
//! lanes). The host binds each plugin instance to the document in one or more
//! *roles* ([`Role`]): a playback renderer plays the regions assigned to it, an
//! editor renderer plays regions while the user edits them, an editor view
//! shows what the user selected.
//!
//! The format entries built with ARA (`native/ara`, see `docs/ARA.md`) keep that
//! model here, one per document, and give each instance a [`Link`] through
//! [`crate::Plugin::set_ara`]. A plugin built without ARA, or loaded by a host
//! without it, never gets one.
//!
//! # Threads
//!
//! The host edits the document on one thread, its *ARA model thread*, which in
//! every host is its main thread. The model changes there, listeners
//! ([`Link::set_listener`]) are called there, and [`Link::read_audio`] works only
//! there. The other calls of [`Link`] lock a mutex and may allocate, so they are
//! for the main thread or a worker, never for the audio thread.
//! [`Link::generation`] is the one call for the audio thread: one atomic load.
//! Hand the audio thread what it needs (a table of regions, analysed data)
//! through [`crate::worker::loader`], as the example in `docs/ARA.md` does.
//!
//! # Reading the model
//!
//! The model is level-triggered: [`Link::document`] is a snapshot of the whole
//! document, and [`Link::regions`] the regions of one role, as they are now. The
//! [`Event`]s a listener hears say what changed, but a plugin may miss some (the
//! host can fill the document before it makes the instance), so the robust way
//! is to compare the snapshot with what the plugin has already done: analyse a
//! source when its [`Source::content`] moved, rebuild a region table when
//! [`Link::generation`] moved.
//!
//! # The archive
//!
//! A plugin keeps its own bytes in the host's ARA archive, for the document
//! ([`Link::set_document_data`]) and for each audio source
//! ([`Link::set_source_data`], stored under the source's persistent ID). The
//! format entry writes them when the host stores the document and reads them
//! back when it restores one, honouring the host's filters: a partial archive
//! holds only the sources the host asked for, and a source is restored onto the
//! source the host maps it to. The bytes are the plugin's format: version them,
//! and read them as carefully as [`crate::Plugin::load_state`] reads a chunk. The
//! container around them is the SDK's: an archive that is damaged, truncated or
//! from a newer SDK is refused whole, and nothing is restored from it.
//!
//! ```
//! use openplugin_core::ara::{Event, Link, Role};
//!
//! // In `Plugin::set_ara`: keep the link, and listen on the main thread.
//! fn bound(link: &Link) {
//!     link.set_listener(|link, event| {
//!         if matches!(event, Event::EditEnded | Event::Assigned(Role::PlaybackRenderer)) {
//!             for region in link.regions(Role::PlaybackRenderer) {
//!                 let _song = region.song_samples(48_000.0);
//!             }
//!         }
//!     });
//! }
//! # let _ = bound;
//! ```

use std::ops::Range;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

/// A document, as the format entry numbers it: unique in the process while it
/// runs, not stored anywhere.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DocumentKey(pub u64);

/// An audio source, as the format entry numbers it: unique in the process while
/// it runs, not stored anywhere. [`Source::persistent_id`] is the name that
/// lasts across sessions.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SourceKey(pub u64);

/// A playback region, as the format entry numbers it: unique in the process
/// while it runs, not stored anywhere.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RegionKey(pub u64);

/// A region sequence (a track lane of the host), as the format entry numbers
/// it. `SequenceKey(0)` is no sequence.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SequenceKey(pub u64);

/// The sample position of `seconds` at `rate`, rounded as ARA rounds it: to the
/// nearest sample, a half sample up (`floor(seconds * rate + 0.5)`). So a
/// plugin's sample positions agree with those of the format entry, which plays
/// the regions with the same rule. A non-finite product is 0.
pub fn sample_at(seconds: f64, rate: f64) -> i64 {
    let x = seconds * rate;
    if x.is_finite() { (x + 0.5).floor() as i64 } else { 0 }
}

/// One audio source of the document. Main-thread data: read it from a
/// [`Document`] snapshot.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Source {
    /// This run's key for the source.
    pub key: SourceKey,
    /// The host's persistent ID: the same in every session of the project
    /// (unique within one document, not across documents). The name to keep
    /// analysis results and archive data under.
    pub persistent_id: String,
    /// The host's name for it, if it gave one.
    pub name: Option<String>,
    /// Samples per second of the source's audio.
    pub sample_rate: f64,
    /// Length in samples (per channel).
    pub sample_count: u64,
    /// Channel count.
    pub channels: u32,
    /// The host lets the plugin read the samples now: [`Link::read_audio`]
    /// works. Off until the host enables it, and while it is disabled.
    pub samples_readable: bool,
    /// The host keeps the source only for its undo history: it plays nowhere.
    pub deactivated: bool,
    /// Rises each time the samples become readable or the host changes them,
    /// never otherwise. A plugin that analysed a source at one value need not
    /// analyse it again until this moves.
    pub content: u64,
}

impl Source {
    /// Length in seconds: `sample_count / sample_rate` (0 for a rate that is not positive).
    pub fn duration(&self) -> f64 {
        if self.sample_rate > 0.0 { self.sample_count as f64 / self.sample_rate } else { 0.0 }
    }
}

/// One playback region: a stretch of a source placed on the song timeline.
/// Times are seconds, as ARA gives them; [`Region::song_samples`] and
/// [`Region::source_samples`] turn them into samples with ARA's rounding.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Region {
    /// This run's key for the region.
    pub key: RegionKey,
    /// The source it plays.
    pub source: SourceKey,
    /// The region sequence (track lane) it sits on; `SequenceKey(0)` if none.
    pub sequence: SequenceKey,
    /// Where it starts on the song timeline, in seconds (ARA playback time).
    pub start_in_song: f64,
    /// How long it lasts on the song timeline, in seconds.
    pub duration_in_song: f64,
    /// Where its audio starts in the source, in seconds (ARA modification time,
    /// which is the source's own timeline).
    pub start_in_source: f64,
    /// How long a stretch of the source it plays, in seconds. Equal to
    /// [`Self::duration_in_song`] unless [`Self::time_stretch`] is set.
    pub duration_in_source: f64,
    /// The host asks the plugin to stretch the source's stretch to the song
    /// duration (`kARAPlaybackTransformationTimestretch`).
    pub time_stretch: bool,
    /// The stretch follows the song's tempo (`...TimestretchReflectingTempo`).
    pub stretch_follows_tempo: bool,
    /// The plugin may fade the head by content (`...ContentBasedFadeAtHead`).
    pub fade_at_head: bool,
    /// The plugin may fade the tail by content (`...ContentBasedFadeAtTail`).
    pub fade_at_tail: bool,
    /// The host's name for it, if it gave one.
    pub name: Option<String>,
}

impl Region {
    /// Where it ends on the song timeline, in seconds.
    pub fn end_in_song(&self) -> f64 {
        self.start_in_song + self.duration_in_song
    }

    /// Where its audio ends in the source, in seconds.
    pub fn end_in_source(&self) -> f64 {
        self.start_in_source + self.duration_in_source
    }

    /// The song samples it covers at the playback `rate`: first sample to one
    /// past the last, with [`sample_at`] on both ends (as the format entry plays it).
    pub fn song_samples(&self, rate: f64) -> Range<i64> {
        sample_at(self.start_in_song, rate)..sample_at(self.end_in_song(), rate)
    }

    /// The source samples it plays, at the source's own `source_rate`
    /// ([`Source::sample_rate`]): first sample to one past the last. May reach
    /// before 0 or past the source's end; those samples are silence.
    pub fn source_samples(&self, source_rate: f64) -> Range<i64> {
        sample_at(self.start_in_source, source_rate)..sample_at(self.end_in_source(), source_rate)
    }

    /// Whether song sample `position` at `rate` is inside the region.
    pub fn plays_at(&self, position: i64, rate: f64) -> bool {
        self.song_samples(rate).contains(&position)
    }
}

/// A role the host binds an instance to.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Role {
    /// Plays the regions assigned to it into the song (`kARAPlaybackRendererRole`).
    PlaybackRenderer,
    /// Plays regions while the user edits them (`kARAEditorRendererRole`): the
    /// regions assigned to it, and every region on the sequences assigned to it.
    EditorRenderer,
    /// Shows the document to the user (`kARAEditorViewRole`). Its regions are
    /// the host's current selection.
    EditorView,
}

impl Role {
    /// Every role, in the order above.
    pub const ALL: [Role; 3] = [Role::PlaybackRenderer, Role::EditorRenderer, Role::EditorView];

    /// ARA's flag for the role (`ARAPlugInInstanceRoleFlags`).
    pub const fn flag(self) -> u32 {
        match self {
            Role::PlaybackRenderer => 1,
            Role::EditorRenderer => 2,
            Role::EditorView => 4,
        }
    }

    fn index(self) -> usize {
        match self {
            Role::PlaybackRenderer => 0,
            Role::EditorRenderer => 1,
            Role::EditorView => 2,
        }
    }
}

/// The roles an instance holds. ARA's rule: a role the host does not know of
/// is held; a role it knows is held only when assigned.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Roles {
    /// Bound to a document at all.
    pub bound: bool,
    /// [`Role::PlaybackRenderer`].
    pub playback_renderer: bool,
    /// [`Role::EditorRenderer`].
    pub editor_renderer: bool,
    /// [`Role::EditorView`].
    pub editor_view: bool,
}

impl Roles {
    /// The roles of a binding with ARA's `known` and `assigned` role flags.
    pub fn from_flags(known: u32, assigned: u32) -> Self {
        let held = |role: Role| known & role.flag() == 0 || assigned & role.flag() != 0;
        Self {
            bound: true,
            playback_renderer: held(Role::PlaybackRenderer),
            editor_renderer: held(Role::EditorRenderer),
            editor_view: held(Role::EditorView),
        }
    }

    /// Whether `role` is held.
    pub fn has(&self, role: Role) -> bool {
        match role {
            Role::PlaybackRenderer => self.playback_renderer,
            Role::EditorRenderer => self.editor_renderer,
            Role::EditorView => self.editor_view,
        }
    }
}

/// What changed. A listener ([`Link::set_listener`]) hears it on the ARA model
/// thread. Document events reach every instance bound to the document; `Bound`
/// and `Assigned` reach the one instance they are about.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Event {
    /// The host starts a batch of edits. More events follow; the document is
    /// consistent again at [`Event::EditEnded`], the place to act on them.
    EditBegan,
    /// The batch of edits is over.
    EditEnded,
    /// A source was added.
    SourceAdded(SourceKey),
    /// A source's properties changed (name, persistent ID, length, rate,
    /// channels, undo state).
    SourceChanged(SourceKey),
    /// A source's samples became readable or unreadable, or the host changed
    /// them: see [`Source::samples_readable`] and [`Source::content`].
    SourceSamples(SourceKey),
    /// A source was removed, with what it was. Its regions were removed before.
    SourceRemoved(Source),
    /// A region was added.
    RegionAdded(RegionKey),
    /// A region was moved, trimmed, put on another sequence or renamed.
    RegionChanged(RegionKey),
    /// A region was removed, with what it was.
    RegionRemoved(Region),
    /// The plugin's archive data changed: restored from the host's archive, or
    /// set through a [`Link`] (by this instance or another).
    DataChanged,
    /// The host destroyed the document. [`Link::document`] is `None` from now on.
    Closed,
    /// This instance was bound to a document: [`Link::roles`] holds its roles.
    Bound,
    /// The regions of this role changed for this instance: assigned or
    /// unassigned, or (for [`Role::EditorView`]) the host's selection.
    Assigned(Role),
}

/// A snapshot of one document: its sources, regions and the plugin's archive
/// data, as they were when [`Link::document`] took it. Cheap to clone; it does
/// not change when the document does.
#[derive(Clone, Debug)]
pub struct Document {
    state: Arc<DocState>,
}

#[derive(Clone, Debug, Default)]
struct DocState {
    key: DocumentKey,
    editing: bool,
    sources: Vec<Source>,
    regions: Vec<Region>,
    data: Option<Arc<[u8]>>,
    source_data: Vec<(SourceKey, Arc<[u8]>)>,
}

impl Document {
    /// The document's key.
    pub fn key(&self) -> DocumentKey {
        self.state.key
    }

    /// Whether the host was inside a batch of edits ([`Event::EditBegan`]).
    pub fn is_editing(&self) -> bool {
        self.state.editing
    }

    /// Every source, in the order the host added them.
    pub fn sources(&self) -> &[Source] {
        &self.state.sources
    }

    /// The source with `key`.
    pub fn source(&self, key: SourceKey) -> Option<&Source> {
        self.state.sources.iter().find(|s| s.key == key)
    }

    /// The source with persistent ID `id`.
    pub fn source_by_id(&self, id: &str) -> Option<&Source> {
        self.state.sources.iter().find(|s| s.persistent_id == id)
    }

    /// Every region, in the order the host added them.
    pub fn regions(&self) -> &[Region] {
        &self.state.regions
    }

    /// The region with `key`.
    pub fn region(&self, key: RegionKey) -> Option<&Region> {
        self.state.regions.iter().find(|r| r.key == key)
    }

    /// The regions that play `source`.
    pub fn regions_of(&self, source: SourceKey) -> impl Iterator<Item = &Region> + '_ {
        self.state.regions.iter().filter(move |r| r.source == source)
    }

    /// The plugin's own document data ([`Link::set_document_data`]), if any.
    pub fn data(&self) -> Option<&[u8]> {
        self.state.data.as_deref()
    }

    /// The plugin's own data for `source` ([`Link::set_source_data`]), if any.
    pub fn source_data(&self, source: SourceKey) -> Option<&[u8]> {
        self.state.source_data.iter().find(|(k, _)| *k == source).map(|(_, d)| &**d)
    }
}

/// The largest archive the format entry writes or reads, in bytes. Large data
/// belongs in the plugin's own files, named by the source's persistent ID; the
/// archive should hold what finds them again.
pub const MAX_ARCHIVE: usize = 1 << 30;

/// The largest data one [`Link::set_document_data`] or
/// [`Link::set_source_data`] call takes, in bytes.
pub const MAX_DATA: usize = 256 << 20;

type Listener = Box<dyn FnMut(&Link, &Event) + Send>;

struct LinkShared {
    id: u64,
    generation: AtomicU64,
    listener: Mutex<Option<Listener>>,
}

/// One instance's view of ARA: the document it is bound to, its roles, the
/// regions of each role, and a listener for changes. The format entry makes one
/// per instance and hands a clone to every engine it makes for the instance
/// ([`crate::Plugin::set_ara`]). Clones share everything. Drop it on the main
/// thread (as the plugin is dropped).
#[derive(Clone)]
pub struct Link {
    shared: Arc<LinkShared>,
}

impl std::fmt::Debug for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Link").field("id", &self.shared.id).field("generation", &self.generation()).finish()
    }
}

impl Link {
    /// A number that rises whenever something this link shows changed: the
    /// document it is bound to (sources, regions, data, editing) or its own
    /// binding. Any thread, the audio thread included: one atomic load, no
    /// lock, no allocation.
    pub fn generation(&self) -> u64 {
        self.shared.generation.load(Ordering::Acquire)
    }

    /// Whether `other` is a clone of this link.
    pub fn same_as(&self, other: &Link) -> bool {
        Arc::ptr_eq(&self.shared, &other.shared)
    }

    /// The roles of this instance; all `false` before it is bound. Main thread.
    pub fn roles(&self) -> Roles {
        let reg = registry();
        reg.link(self.shared.id).map_or_else(Roles::default, |l| l.roles)
    }

    /// The document this instance is bound to, as it is now; `None` before the
    /// instance is bound and after the host destroyed the document. Main thread.
    pub fn document(&self) -> Option<Document> {
        let reg = registry();
        let doc = reg.link(self.shared.id)?.doc?;
        reg.doc(doc).map(|d| Document { state: d.state.clone() })
    }

    /// The regions of `role` for this instance, in document order. For
    /// [`Role::EditorRenderer`] that is every region assigned to it and every
    /// region on a sequence assigned to it; for [`Role::EditorView`] the host's
    /// selection. Empty when the instance does not hold the role. Main thread.
    pub fn regions(&self, role: Role) -> Vec<Region> {
        let reg = registry();
        let Some(link) = reg.link(self.shared.id) else { return Vec::new() };
        let Some(doc) = link.doc.and_then(|d| reg.doc(d)) else { return Vec::new() };
        let assigned = &link.assigned[role.index()];
        doc.state
            .regions
            .iter()
            .filter(|r| assigned.regions.contains(&r.key) || (r.sequence.0 != 0 && assigned.sequences.contains(&r.sequence)))
            .cloned()
            .collect()
    }

    /// Calls `listener` with this link and each [`Event`] of this instance's
    /// document and binding, on the ARA model thread, replacing an earlier
    /// listener. It hears only what happens from now on: read
    /// [`Self::document`] and [`Self::regions`] after setting it. It may call any
    /// method of the link it is given, set a new listener included; it should
    /// not keep a clone of the link itself (use the one it is given), and the
    /// format entry drops it when the instance goes. It must not block for long:
    /// the host waits. A listener that panics is dropped. Main thread.
    pub fn set_listener(&self, listener: impl FnMut(&Link, &Event) + Send + 'static) {
        let old = lock(&self.shared.listener).replace(Box::new(listener));
        drop(old);
    }

    /// Copies samples of `source` from sample `start` into `out`: one slice per
    /// channel, from channel 0, all the same length. Returns `false` and leaves
    /// `out` as it was when the source is not in this instance's document, its
    /// samples are not readable ([`Source::samples_readable`]), the range runs
    /// past its end, `out` has more channels than it or slices of different
    /// lengths, or the call is not on the ARA model thread. The format entry
    /// keeps the source's samples in memory while they are readable, so this is
    /// a copy, not a disk read. ARA model thread only.
    pub fn read_audio(&self, source: SourceKey, start: u64, out: &mut [&mut [f32]]) -> bool {
        let Some(frames) = out.first().map(|c| c.len()) else { return false };
        if out.iter().any(|c| c.len() != frames) {
            return false;
        }
        let host = {
            let reg = registry();
            let Some(doc) = reg.link(self.shared.id).and_then(|l| l.doc).and_then(|d| reg.doc(d)) else { return false };
            let Some(s) = doc.state.sources.iter().find(|s| s.key == source) else { return false };
            let in_range = start.checked_add(frames as u64).is_some_and(|end| end <= s.sample_count);
            if !s.samples_readable || !in_range || out.len() > s.channels as usize || std::thread::current().id() != doc.model {
                return false;
            }
            doc.host.clone()
        };
        host.is_some_and(|host| host.read(source, start, out))
    }

    /// Stores `data` as the plugin's document data in the host's ARA archive,
    /// replacing what was there; empty `data` removes it. Tells the host the
    /// document changed, so it saves it. Returns `false` when the instance is
    /// not bound to a live document, `data` is over [`MAX_DATA`], or the call is
    /// not on the ARA model thread (the thread the host made the document on;
    /// elsewhere nothing changes and the host is not called). Every instance of
    /// the document hears [`Event::DataChanged`] (called from a listener: once
    /// the event being delivered has reached every listener).
    pub fn set_document_data(&self, data: Vec<u8>) -> bool {
        self.set_data(None, data)
    }

    /// Stores `data` for `source` in the host's ARA archive, under the source's
    /// persistent ID, replacing what was there; empty `data` removes it. Returns
    /// `false` when the instance is not bound to a live document, the document
    /// has no such source, `data` is over [`MAX_DATA`], or the call is not on the
    /// ARA model thread. Otherwise as [`Self::set_document_data`].
    pub fn set_source_data(&self, source: SourceKey, data: Vec<u8>) -> bool {
        self.set_data(Some(source), data)
    }

    fn set_data(&self, source: Option<SourceKey>, data: Vec<u8>) -> bool {
        if data.len() > MAX_DATA {
            return false;
        }
        let (doc, host) = {
            let mut reg = registry();
            let Some(doc) = reg.link(self.shared.id).and_then(|l| l.doc) else { return false };
            let Some(entry) = reg.doc_mut(doc) else { return false };
            if std::thread::current().id() != entry.model || source.is_some_and(|s| !entry.state.sources.iter().any(|x| x.key == s)) {
                return false;
            }
            let state = Arc::make_mut(&mut entry.state);
            let value = (!data.is_empty()).then(|| Arc::<[u8]>::from(data));
            match source {
                None => state.data = value,
                Some(key) => {
                    state.source_data.retain(|(k, _)| *k != key);
                    if let Some(value) = value {
                        state.source_data.push((key, value));
                    }
                }
            }
            (doc, entry.host.clone())
        };
        if let Some(host) = host {
            host.data_changed();
        }
        dispatch_document(doc, &Event::DataChanged);
        true
    }
}

// ---- the registry: every document and link of the process -------------------

struct DocEntry {
    state: Arc<DocState>,
    host: Option<Arc<dyn entry::Host>>,
    /// The host's ARA model thread: the one it made the document on. Calls that reach the host
    /// (reads, the data setters) are taken on it only.
    model: std::thread::ThreadId,
}

#[derive(Default)]
struct Assigned {
    regions: Vec<RegionKey>,
    sequences: Vec<SequenceKey>,
}

struct LinkEntry {
    id: u64,
    shared: Weak<LinkShared>,
    /// The format entry's own reference ([`entry::link_new`] / [`entry::link_free`]).
    held: Option<Link>,
    doc: Option<DocumentKey>,
    roles: Roles,
    assigned: [Assigned; 3],
}

struct Registry {
    docs: Vec<DocEntry>,
    links: Vec<LinkEntry>,
    next_link: u64,
}

impl Registry {
    const fn new() -> Self {
        Self { docs: Vec::new(), links: Vec::new(), next_link: 1 }
    }
    fn doc(&self, key: DocumentKey) -> Option<&DocEntry> {
        self.docs.iter().find(|d| d.state.key == key)
    }
    fn doc_mut(&mut self, key: DocumentKey) -> Option<&mut DocEntry> {
        self.docs.iter_mut().find(|d| d.state.key == key)
    }
    fn link(&self, id: u64) -> Option<&LinkEntry> {
        self.links.iter().find(|l| l.id == id)
    }
    fn link_mut(&mut self, id: u64) -> Option<&mut LinkEntry> {
        self.links.iter_mut().find(|l| l.id == id)
    }
    /// The live links bound to `doc`; forgets links nobody holds any more.
    fn links_of(&mut self, doc: DocumentKey) -> Vec<Arc<LinkShared>> {
        // `held` is a strong reference too, so this keeps every link the entry or a plugin holds.
        self.links.retain(|l| l.shared.strong_count() > 0);
        self.links.iter().filter(|l| l.doc == Some(doc)).filter_map(|l| l.shared.upgrade()).collect()
    }
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry::new());

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn registry() -> MutexGuard<'static, Registry> {
    lock(&REGISTRY)
}

/// Events waiting on one thread: to whom, and what.
type Pending = std::collections::VecDeque<(Vec<Arc<LinkShared>>, Event)>;

// Events raised on this thread while it delivers another one (a listener that sets data):
// delivered after it, in the order they were raised.
thread_local! {
    static PENDING: std::cell::RefCell<Option<Pending>> = const { std::cell::RefCell::new(None) };
}

/// Every listener of `links` hears `event`. An event raised from inside a listener waits until the
/// one being delivered has reached every listener, and is then delivered to every listener, the
/// one that raised it included: all of them hear all events, in one order. The generation rises
/// at once.
fn deliver(links: &[Arc<LinkShared>], event: &Event) {
    for shared in links {
        shared.generation.fetch_add(1, Ordering::AcqRel);
    }
    let outermost = PENDING.with(|pending| {
        let mut pending = pending.borrow_mut();
        match pending.as_mut() {
            Some(queue) => {
                queue.push_back((links.to_vec(), event.clone()));
                false
            }
            None => {
                *pending = Some(Pending::new());
                true
            }
        }
    });
    if !outermost {
        return;
    }
    call_listeners(links, event);
    while let Some((links, event)) = PENDING.with(|pending| pending.borrow_mut().as_mut().and_then(std::collections::VecDeque::pop_front)) {
        call_listeners(&links, &event);
    }
    PENDING.with(|pending| *pending.borrow_mut() = None);
}

/// Calls each link's listener, outside the registry lock.
fn call_listeners(links: &[Arc<LinkShared>], event: &Event) {
    for shared in links {
        let taken = lock(&shared.listener).take();
        if let Some(mut listener) = taken {
            let link = Link { shared: shared.clone() };
            let ok = catch_unwind(AssertUnwindSafe(|| listener(&link, event))).is_ok();
            let mut slot = lock(&shared.listener);
            // A listener set from inside the call wins; a panicking one is dropped.
            if ok && slot.is_none() {
                *slot = Some(listener);
            } else {
                drop(slot);
                drop(listener);
            }
        }
    }
}

fn dispatch_document(doc: DocumentKey, event: &Event) {
    let links = registry().links_of(doc);
    deliver(&links, event);
}

fn dispatch_link(id: u64, event: &Event) {
    let link = registry().link(id).and_then(|l| l.shared.upgrade());
    if let Some(link) = link {
        deliver(std::slice::from_ref(&link), event);
    }
}

/// How the format entries feed the model. Not for plugins: the entries call it
/// from the host's ARA calls (shell ABI 11, `docs/SHELL.md`).
#[doc(hidden)]
pub mod entry {
    use super::*;

    /// What the format entry does for one document.
    pub trait Host: Send + Sync {
        /// Copies samples of `source` from `start` into `out` (one slice per
        /// channel, equal lengths, already checked against the source). ARA
        /// model thread only: returns `false` on any other.
        fn read(&self, source: SourceKey, start: u64, out: &mut [&mut [f32]]) -> bool;
        /// The plugin's archive data changed: tell the host to save it.
        fn data_changed(&self);
    }

    /// A source as the format entry describes it.
    #[derive(Clone, Debug, Default)]
    pub struct SourceFields {
        /// Key.
        pub key: u64,
        /// Persistent ID.
        pub persistent_id: String,
        /// Name.
        pub name: Option<String>,
        /// Sample rate.
        pub sample_rate: f64,
        /// Length in samples.
        pub sample_count: u64,
        /// Channels.
        pub channels: u32,
        /// Sample access is enabled.
        pub samples_readable: bool,
        /// Deactivated for the undo history.
        pub deactivated: bool,
    }

    /// A region as the format entry describes it.
    #[derive(Clone, Debug, Default)]
    pub struct RegionFields {
        /// Key.
        pub key: u64,
        /// Its source's key.
        pub source: u64,
        /// Its sequence's key, 0 for none.
        pub sequence: u64,
        /// Start in the song, seconds.
        pub start_in_song: f64,
        /// Duration in the song, seconds.
        pub duration_in_song: f64,
        /// Start in the source, seconds.
        pub start_in_source: f64,
        /// Duration in the source, seconds.
        pub duration_in_source: f64,
        /// Time stretch.
        pub time_stretch: bool,
        /// Stretch follows tempo.
        pub stretch_follows_tempo: bool,
        /// Content-based fade at the head.
        pub fade_at_head: bool,
        /// Content-based fade at the tail.
        pub fade_at_tail: bool,
        /// Name.
        pub name: Option<String>,
    }

    /// The host made a document. A document of the same key is replaced.
    pub fn open(doc: DocumentKey, host: Option<Arc<dyn Host>>) {
        let mut reg = registry();
        reg.docs.retain(|d| d.state.key != doc);
        reg.docs.push(DocEntry { state: Arc::new(DocState { key: doc, ..DocState::default() }), host, model: std::thread::current().id() });
    }

    /// The host destroyed a document: its links hear [`Event::Closed`].
    pub fn close(doc: DocumentKey) {
        let links = {
            let mut reg = registry();
            let links = reg.links_of(doc);
            reg.docs.retain(|d| d.state.key != doc);
            links
        };
        deliver(&links, &Event::Closed);
    }

    /// The host began (`true`) or ended (`false`) a batch of edits.
    pub fn editing(doc: DocumentKey, began: bool) {
        {
            let mut reg = registry();
            let Some(entry) = reg.doc_mut(doc) else { return };
            Arc::make_mut(&mut entry.state).editing = began;
        }
        dispatch_document(doc, if began { &Event::EditBegan } else { &Event::EditEnded });
    }

    /// A source was added, or its properties changed (the same key again).
    pub fn source_set(doc: DocumentKey, fields: SourceFields) {
        let event = {
            let mut reg = registry();
            let Some(entry) = reg.doc_mut(doc) else { return };
            let state = Arc::make_mut(&mut entry.state);
            let key = SourceKey(fields.key);
            let old = state.sources.iter().position(|s| s.key == key);
            let content = old.map_or(0, |i| state.sources[i].content);
            let source = Source {
                key,
                persistent_id: fields.persistent_id,
                name: fields.name,
                sample_rate: fields.sample_rate,
                sample_count: fields.sample_count,
                channels: fields.channels,
                samples_readable: fields.samples_readable,
                deactivated: fields.deactivated,
                content,
            };
            match old {
                Some(i) => {
                    state.sources[i] = source;
                    Event::SourceChanged(key)
                }
                None => {
                    state.sources.push(source);
                    Event::SourceAdded(key)
                }
            }
        };
        dispatch_document(doc, &event);
    }

    /// A source's samples became readable (`true`: they may differ from
    /// before) or unreadable.
    pub fn source_samples(doc: DocumentKey, source: u64, readable: bool) {
        {
            let mut reg = registry();
            let Some(entry) = reg.doc_mut(doc) else { return };
            let state = Arc::make_mut(&mut entry.state);
            let Some(s) = state.sources.iter_mut().find(|s| s.key.0 == source) else { return };
            s.samples_readable = readable;
            if readable {
                s.content += 1;
            }
        }
        dispatch_document(doc, &Event::SourceSamples(SourceKey(source)));
    }

    /// A source was removed (with its data).
    pub fn source_remove(doc: DocumentKey, source: u64) {
        let removed = {
            let mut reg = registry();
            let Some(entry) = reg.doc_mut(doc) else { return };
            let state = Arc::make_mut(&mut entry.state);
            let Some(i) = state.sources.iter().position(|s| s.key.0 == source) else { return };
            state.source_data.retain(|(k, _)| k.0 != source);
            state.sources.remove(i)
        };
        dispatch_document(doc, &Event::SourceRemoved(removed));
    }

    /// A region was added, or its properties changed (the same key again).
    pub fn region_set(doc: DocumentKey, fields: RegionFields) {
        let event = {
            let mut reg = registry();
            let Some(entry) = reg.doc_mut(doc) else { return };
            let state = Arc::make_mut(&mut entry.state);
            let key = RegionKey(fields.key);
            let region = Region {
                key,
                source: SourceKey(fields.source),
                sequence: SequenceKey(fields.sequence),
                start_in_song: fields.start_in_song,
                duration_in_song: fields.duration_in_song,
                start_in_source: fields.start_in_source,
                duration_in_source: fields.duration_in_source,
                time_stretch: fields.time_stretch,
                stretch_follows_tempo: fields.stretch_follows_tempo,
                fade_at_head: fields.fade_at_head,
                fade_at_tail: fields.fade_at_tail,
                name: fields.name,
            };
            match state.regions.iter().position(|r| r.key == key) {
                Some(i) => {
                    state.regions[i] = region;
                    Event::RegionChanged(key)
                }
                None => {
                    state.regions.push(region);
                    Event::RegionAdded(key)
                }
            }
        };
        dispatch_document(doc, &event);
    }

    /// A region was removed.
    pub fn region_remove(doc: DocumentKey, region: u64) {
        let removed = {
            let mut reg = registry();
            let Some(entry) = reg.doc_mut(doc) else { return };
            let state = Arc::make_mut(&mut entry.state);
            let Some(i) = state.regions.iter().position(|r| r.key.0 == region) else { return };
            state.regions.remove(i)
        };
        dispatch_document(doc, &Event::RegionRemoved(removed));
    }

    /// A new link for one instance; the entry holds it until [`link_free`].
    /// Returns its id (never 0).
    pub fn link_new() -> u64 {
        let mut reg = registry();
        let id = reg.next_link;
        reg.next_link += 1;
        let link = Link { shared: Arc::new(LinkShared { id, generation: AtomicU64::new(0), listener: Mutex::new(None) }) };
        reg.links.push(LinkEntry {
            id,
            shared: Arc::downgrade(&link.shared),
            held: Some(link),
            doc: None,
            roles: Roles::default(),
            assigned: Default::default(),
        });
        id
    }

    /// The entry lets go of link `id` (its instance is gone): its listener is
    /// dropped, so whatever the listener holds goes too; the plugin's clones
    /// keep working.
    pub fn link_free(id: u64) {
        let held = registry().link_mut(id).and_then(|l| l.held.take());
        if let Some(link) = held {
            let listener = lock(&link.shared.listener).take();
            drop(listener);
        }
    }

    /// A clone of link `id`, for [`crate::Plugin::set_ara`]; `None` for an id
    /// that is not live.
    pub fn link(id: u64) -> Option<Link> {
        let reg = registry();
        reg.link(id).and_then(|l| l.shared.upgrade()).map(|shared| Link { shared })
    }

    /// Link `id` was bound to `doc` with ARA's `known` and `assigned` role flags.
    pub fn link_bind(id: u64, doc: DocumentKey, known: u32, assigned: u32) {
        {
            let mut reg = registry();
            let Some(link) = reg.link_mut(id) else { return };
            link.doc = Some(doc);
            link.roles = Roles::from_flags(known, assigned);
            link.assigned = Default::default();
        }
        dispatch_link(id, &Event::Bound);
    }

    /// The regions and sequences of `role` for link `id` are now these.
    /// Sequences count for [`Role::EditorRenderer`] only (the other roles take
    /// regions alone: the entry passes a selection's effective regions). Heard
    /// as [`Event::Assigned`] only when they differ from before.
    pub fn link_assign(id: u64, role: Role, regions: &[u64], sequences: &[u64]) {
        {
            let mut reg = registry();
            let Some(link) = reg.link_mut(id) else { return };
            let slot = &mut link.assigned[role.index()];
            let regions: Vec<RegionKey> = regions.iter().map(|&k| RegionKey(k)).collect();
            let lanes = if role == Role::EditorRenderer { sequences } else { &[] };
            let sequences: Vec<SequenceKey> = lanes.iter().filter(|&&k| k != 0).map(|&k| SequenceKey(k)).collect();
            if slot.regions == regions && slot.sequences == sequences {
                return;
            }
            slot.regions = regions;
            slot.sequences = sequences;
        }
        dispatch_link(id, &Event::Assigned(role));
    }

    /// The archive for the host's `storeObjectsToArchive`: with `document`,
    /// the document's section (empty when the plugin keeps no document data,
    /// so a restore can tell "no document data" from "not stored"), and the
    /// data of each of `sources` that has some. `Some` empty when there is
    /// nothing to store (an archive of no bytes, as a plugin without data always
    /// wrote); `None` for an unknown document or an archive over
    /// [`MAX_ARCHIVE`].
    pub fn store(doc: DocumentKey, document: bool, sources: &[SourceKey]) -> Option<Vec<u8>> {
        let reg = registry();
        let state = &reg.doc(doc)?.state;
        let mut sections = Vec::new();
        if document {
            sections.push(archive::Section { source: None, data: state.data.as_deref().unwrap_or(&[]) });
        }
        // A source whose persistent ID an archive cannot hold (empty, over 4 KiB, a NUL) is left
        // out, so the writer never writes what the reader refuses (`archive::valid`).
        let mut seen = std::collections::HashSet::new();
        for key in sources {
            let Some(source) = state.sources.iter().find(|s| s.key == *key) else { continue };
            let Some((_, data)) = state.source_data.iter().find(|(k, _)| k == key) else { continue };
            let id = source.persistent_id.as_str();
            if !archive::valid(Some(id.as_bytes()), data.len()) || !seen.insert(id) {
                continue;
            }
            sections.push(archive::Section { source: Some(id), data: &data[..] });
        }
        if sections.is_empty() {
            return Some(Vec::new());
        }
        archive::encode(&sections)
    }

    /// Restores the host's archive for `restoreObjectsFromArchive`: with
    /// `document`, the document data becomes the archive's document section
    /// (none when that section is empty; an archive stored without the document
    /// data has no such section and leaves it as it is), and each archived
    /// source goes onto the source `map` gives for its persistent ID (sources
    /// the map does not know are skipped). All or nothing: `false`, and nothing
    /// restored, for an unknown document or an archive that is damaged,
    /// truncated or of a newer version. An empty archive holds no data.
    pub fn restore(doc: DocumentKey, document: bool, bytes: &[u8], map: &mut dyn FnMut(&str) -> Option<SourceKey>) -> bool {
        let Ok(sections) = archive::decode(bytes) else { return false };
        // The map is the format entry's: ask it outside the registry lock.
        let mut mapped = Vec::new();
        for section in &sections {
            if let Some(id) = section.source {
                if let Some(key) = map(id) {
                    mapped.push((key, section.data));
                }
            }
        }
        {
            let mut reg = registry();
            let Some(entry) = reg.doc_mut(doc) else { return false };
            let state = Arc::make_mut(&mut entry.state);
            if let Some(section) = sections.iter().find(|s| s.source.is_none()).filter(|_| document) {
                state.data = (!section.data.is_empty()).then(|| Arc::from(section.data));
            }
            for (key, data) in mapped {
                if !state.sources.iter().any(|s| s.key == key) {
                    continue;
                }
                state.source_data.retain(|(k, _)| *k != key);
                state.source_data.push((key, Arc::from(data)));
            }
        }
        dispatch_document(doc, &Event::DataChanged);
        true
    }
}

/// The SDK's container for the plugin's data in an ARA archive (version 1),
/// little-endian:
///
/// ```text
/// "OPAR"  u32 version (1)  u32 section count
/// per section: u8 kind (1 document, 2 source)  u8[3] zero  u32 id length  u32 data length  id (UTF-8)  data
/// u32 CRC-32 (IEEE) of every byte before it
/// ```
///
/// A document section has an empty id and 0 to [`MAX_DATA`] bytes of data; a
/// source section the source's persistent ID (1 to 4096 bytes of UTF-8 without
/// a NUL) and 1 to [`MAX_DATA`] bytes. At most one document section, one section
/// per id, and 1,048,576 sections. The writer writes nothing else (a source
/// whose ID cannot be held is left out of a store) and the reader refuses
/// anything else, whole.
mod archive {
    use super::{MAX_ARCHIVE, MAX_DATA};
    use std::collections::HashSet;

    pub const MAGIC: &[u8; 4] = b"OPAR";
    pub const VERSION: u32 = 1;
    const KIND_DOCUMENT: u8 = 1;
    const KIND_SOURCE: u8 = 2;
    /// The longest persistent ID kept, in bytes.
    pub const MAX_ID: usize = 4096;
    /// The most sections an archive holds (a document's sources and the document).
    pub const MAX_SECTIONS: usize = 1 << 20;

    /// What a section may be: the one rule of the writer and the reader. The document section
    /// (no id) holds 0 to [`MAX_DATA`] bytes; a source section's id is 1 to [`MAX_ID`] bytes of
    /// UTF-8 with no NUL (it reaches C as a string), and its data 1 to [`MAX_DATA`] bytes (a source
    /// without data has no section, as an empty setter call removes it).
    pub fn valid(source: Option<&[u8]>, data_len: usize) -> bool {
        data_len <= MAX_DATA
            && match source {
                None => true,
                Some(id) => (1..=MAX_ID).contains(&id.len()) && !id.contains(&0) && std::str::from_utf8(id).is_ok() && data_len > 0,
            }
    }
    const HEAD: usize = 12;
    const SECTION_HEAD: usize = 12;

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Section<'a> {
        pub source: Option<&'a str>,
        pub data: &'a [u8],
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Error {
        Truncated,
        Magic,
        Version(u32),
        Checksum,
        Section,
        Duplicate,
        Trailing,
    }

    const fn crc_table() -> [u32; 256] {
        let mut table = [0u32; 256];
        let mut n = 0;
        while n < 256 {
            let mut c = n as u32;
            let mut k = 0;
            while k < 8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
                k += 1;
            }
            table[n] = c;
            n += 1;
        }
        table
    }
    static CRC: [u32; 256] = crc_table();

    pub fn crc32(bytes: &[u8]) -> u32 {
        !bytes.iter().fold(!0u32, |c, &b| CRC[((c ^ u32::from(b)) & 0xFF) as usize] ^ (c >> 8))
    }

    /// `None` when a section breaks [`valid`], two have the same id (or both are the document's),
    /// there are more than [`MAX_SECTIONS`], or the archive would be over [`MAX_ARCHIVE`]: the
    /// writer writes nothing [`decode`] would refuse.
    pub fn encode(sections: &[Section<'_>]) -> Option<Vec<u8>> {
        if sections.len() > MAX_SECTIONS {
            return None;
        }
        let mut size = HEAD + 4;
        let mut seen = HashSet::with_capacity(sections.len());
        for s in sections {
            let id = s.source.unwrap_or("");
            if !valid(s.source.map(str::as_bytes), s.data.len()) || !seen.insert(s.source) {
                return None;
            }
            size = size.checked_add(SECTION_HEAD + id.len())?.checked_add(s.data.len())?;
        }
        if size > MAX_ARCHIVE {
            return None;
        }
        let mut out = Vec::with_capacity(size);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&(sections.len() as u32).to_le_bytes());
        for s in sections {
            let id = s.source.unwrap_or("");
            out.push(if s.source.is_some() { KIND_SOURCE } else { KIND_DOCUMENT });
            out.extend_from_slice(&[0, 0, 0]);
            out.extend_from_slice(&(id.len() as u32).to_le_bytes());
            out.extend_from_slice(&(s.data.len() as u32).to_le_bytes());
            out.extend_from_slice(id.as_bytes());
            out.extend_from_slice(s.data);
        }
        let crc = crc32(&out);
        out.extend_from_slice(&crc.to_le_bytes());
        Some(out)
    }

    fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
        bytes.get(at..at.checked_add(4)?).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Every section, or why the bytes are not an archive this version reads.
    /// No bytes is an archive with no sections.
    pub fn decode(bytes: &[u8]) -> Result<Vec<Section<'_>>, Error> {
        if bytes.is_empty() {
            return Ok(Vec::new());
        }
        if bytes.len() > MAX_ARCHIVE {
            return Err(Error::Section);
        }
        if bytes.len() < HEAD + 4 {
            return Err(if bytes.len() >= 4 && &bytes[..4] != MAGIC { Error::Magic } else { Error::Truncated });
        }
        if &bytes[..4] != MAGIC {
            return Err(Error::Magic);
        }
        let version = u32_at(bytes, 4).ok_or(Error::Truncated)?;
        if version != VERSION {
            return Err(Error::Version(version));
        }
        let body = bytes.len() - 4;
        if u32_at(bytes, body) != Some(crc32(&bytes[..body])) {
            return Err(Error::Checksum);
        }
        let count = u32_at(bytes, 8).ok_or(Error::Truncated)? as usize;
        if count > (body - HEAD) / SECTION_HEAD {
            return Err(Error::Truncated);
        }
        if count > MAX_SECTIONS {
            return Err(Error::Section);
        }
        let mut sections: Vec<Section<'_>> = Vec::with_capacity(count.min(1024));
        let mut seen = HashSet::with_capacity(count.min(1024));
        let mut at = HEAD;
        for _ in 0..count {
            let head = bytes.get(at..at + SECTION_HEAD).filter(|_| at + SECTION_HEAD <= body).ok_or(Error::Truncated)?;
            let kind = head[0];
            if head[1..4] != [0, 0, 0] {
                return Err(Error::Section);
            }
            let id_len = u32_at(head, 4).ok_or(Error::Truncated)? as usize;
            let data_len = u32_at(head, 8).ok_or(Error::Truncated)? as usize;
            at += SECTION_HEAD;
            let end = at.checked_add(id_len).and_then(|x| x.checked_add(data_len)).ok_or(Error::Truncated)?;
            if end > body {
                return Err(Error::Truncated);
            }
            let id = &bytes[at..at + id_len];
            let data = &bytes[at + id_len..end];
            let source = match kind {
                KIND_DOCUMENT if id_len == 0 => None,
                KIND_SOURCE if valid(Some(id), data.len()) => Some(std::str::from_utf8(id).map_err(|_| Error::Section)?),
                _ => return Err(Error::Section),
            };
            if !valid(source.map(str::as_bytes), data.len()) {
                return Err(Error::Section);
            }
            if !seen.insert(source) {
                return Err(Error::Duplicate);
            }
            sections.push(Section { source, data });
            at = end;
        }
        if at != body {
            return Err(Error::Trailing);
        }
        Ok(sections)
    }
}

#[cfg(test)]
mod tests {
    use super::archive::{decode, encode, Error, Section};
    use super::entry::{self, Host, RegionFields, SourceFields};
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// The registry is process-wide; each test uses its own document keys, so
    /// they run in parallel without seeing each other.
    fn doc(n: u64) -> DocumentKey {
        DocumentKey(0xA7A0_0000 + n)
    }

    #[derive(Default)]
    struct FakeHost {
        changed: AtomicUsize,
        /// Sample value = source key + position / 1e6.
        reads: AtomicUsize,
        /// The thread of every call.
        threads: Mutex<Vec<std::thread::ThreadId>>,
    }
    impl Host for FakeHost {
        fn read(&self, source: SourceKey, start: u64, out: &mut [&mut [f32]]) -> bool {
            self.reads.fetch_add(1, Ordering::Relaxed);
            self.threads.lock().unwrap().push(std::thread::current().id());
            for (c, channel) in out.iter_mut().enumerate() {
                for (i, x) in channel.iter_mut().enumerate() {
                    *x = source.0 as f32 * 1000.0 + c as f32 * 100.0 + (start as usize + i) as f32;
                }
            }
            true
        }
        fn data_changed(&self) {
            self.changed.fetch_add(1, Ordering::Relaxed);
            self.threads.lock().unwrap().push(std::thread::current().id());
        }
    }

    fn source(key: u64, id: &str, readable: bool) -> SourceFields {
        SourceFields {
            key,
            persistent_id: id.to_string(),
            name: Some(format!("clip {key}")),
            sample_rate: 48_000.0,
            sample_count: 96_000,
            channels: 2,
            samples_readable: readable,
            deactivated: false,
        }
    }

    fn region(key: u64, source: u64, sequence: u64, song: f64, from: f64, length: f64) -> RegionFields {
        RegionFields {
            key,
            source,
            sequence,
            start_in_song: song,
            duration_in_song: length,
            start_in_source: from,
            duration_in_source: length,
            ..RegionFields::default()
        }
    }

    fn keys(regions: &[Region]) -> Vec<u64> {
        regions.iter().map(|r| r.key.0).collect()
    }

    /// A listener that records every event.
    fn record(link: &Link) -> Arc<Mutex<Vec<Event>>> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        link.set_listener(move |_, e| sink.lock().unwrap().push(e.clone()));
        seen
    }

    #[test]
    fn samples_round_as_ara_does() {
        assert_eq!(sample_at(0.5, 48_000.0), 24_000);
        assert_eq!(sample_at(1.25, 2.0), 3, "a half sample rounds up");
        assert_eq!(sample_at(-1.25, 2.0), -2, "towards +inf below zero too");
        assert_eq!(sample_at(f64::NAN, 48_000.0), 0);
        assert_eq!(sample_at(f64::INFINITY, 48_000.0), 0);
        let mut f = RegionFields { start_in_song: 1.0, duration_in_song: 0.5, start_in_source: 0.25, duration_in_source: 0.5, ..RegionFields::default() };
        f.key = 1;
        let d = doc(1);
        entry::open(d, None);
        entry::region_set(d, f);
        let id = entry::link_new();
        entry::link_bind(id, d, 7, 7);
        let link = entry::link(id).unwrap();
        let r = link.document().unwrap().region(RegionKey(1)).unwrap().clone();
        assert_eq!(r.song_samples(44_100.0), 44_100..66_150);
        assert_eq!(r.source_samples(48_000.0), 12_000..36_000);
        assert!(r.plays_at(44_100, 44_100.0) && !r.plays_at(66_150, 44_100.0));
        assert_eq!(r.end_in_song(), 1.5);
        entry::link_free(id);
        entry::close(d);
    }

    #[test]
    fn roles_follow_known_and_assigned() {
        let all = Roles::from_flags(7, 7);
        assert!(all.bound && all.playback_renderer && all.editor_renderer && all.editor_view);
        let renderer = Roles::from_flags(7, 1);
        assert!(renderer.playback_renderer && !renderer.editor_renderer && !renderer.editor_view);
        // A role the host does not know of is held (ARA 1 hosts know none).
        let ara1 = Roles::from_flags(0, 0);
        assert!(ara1.playback_renderer && ara1.editor_renderer && ara1.editor_view);
        assert_eq!(Roles::default(), Roles { bound: false, playback_renderer: false, editor_renderer: false, editor_view: false });
        assert!(renderer.has(Role::PlaybackRenderer) && !renderer.has(Role::EditorView));
        assert_eq!(Role::ALL.map(Role::flag), [1, 2, 4]);
    }

    /// The model follows the host's edits: sources and regions added, moved and
    /// removed, each heard once, in order, with what was removed.
    #[test]
    fn the_model_follows_the_host() {
        let d = doc(2);
        let host = Arc::new(FakeHost::default());
        entry::open(d, Some(host.clone()));
        let id = entry::link_new();
        let link = entry::link(id).unwrap();
        assert!(link.document().is_none() && !link.roles().bound);
        let seen = record(&link);
        entry::link_bind(id, d, 7, 1);
        assert!(link.roles().playback_renderer && !link.roles().editor_view);
        let g0 = link.generation();

        entry::editing(d, true);
        assert!(link.document().unwrap().is_editing());
        entry::source_set(d, source(10, "src-a", false));
        entry::source_set(d, source(11, "src-b", false));
        entry::region_set(d, region(20, 10, 1, 0.5, 0.25, 1.0));
        entry::region_set(d, region(21, 11, 2, 2.0, 0.0, 0.5));
        entry::editing(d, false);
        assert!(link.generation() > g0);

        let snapshot = link.document().unwrap();
        assert!(!snapshot.is_editing());
        assert_eq!(snapshot.sources().len(), 2);
        assert_eq!(snapshot.source_by_id("src-b").unwrap().key, SourceKey(11));
        assert_eq!(keys(snapshot.regions()), [20, 21]);
        assert_eq!(snapshot.regions_of(SourceKey(10)).count(), 1);
        assert_eq!(snapshot.source(SourceKey(10)).unwrap().duration(), 2.0);

        // A move is a change of the same key; the old snapshot does not change.
        entry::editing(d, true);
        entry::region_set(d, region(20, 10, 1, 0.75, 0.25, 1.0));
        entry::region_remove(d, 21);
        entry::source_remove(d, 11);
        entry::editing(d, false);
        assert_eq!(snapshot.region(RegionKey(20)).unwrap().start_in_song, 0.5);
        let now = link.document().unwrap();
        assert_eq!(now.region(RegionKey(20)).unwrap().start_in_song, 0.75);
        assert!(now.region(RegionKey(21)).is_none() && now.source(SourceKey(11)).is_none());

        let events = seen.lock().unwrap().clone();
        let b = snapshot.source(SourceKey(11)).unwrap().clone();
        let r21 = snapshot.region(RegionKey(21)).unwrap().clone();
        assert_eq!(
            events,
            [
                Event::Bound,
                Event::EditBegan,
                Event::SourceAdded(SourceKey(10)),
                Event::SourceAdded(SourceKey(11)),
                Event::RegionAdded(RegionKey(20)),
                Event::RegionAdded(RegionKey(21)),
                Event::EditEnded,
                Event::EditBegan,
                Event::RegionChanged(RegionKey(20)),
                Event::RegionRemoved(r21),
                Event::SourceRemoved(b),
                Event::EditEnded,
            ]
        );

        // Unknown keys and documents are ignored, never a panic.
        entry::region_remove(d, 999);
        entry::source_remove(d, 999);
        entry::source_samples(d, 999, true);
        entry::region_set(doc(999), region(1, 1, 0, 0.0, 0.0, 1.0));
        assert_eq!(seen.lock().unwrap().len(), events.len());

        entry::close(d);
        assert!(link.document().is_none());
        assert_eq!(seen.lock().unwrap().last(), Some(&Event::Closed));
        entry::link_free(id);
    }

    /// The samples: readable only while the host allows it, the content version
    /// rises with each new read, and reads are checked before the host is asked.
    #[test]
    fn samples_are_read_only_while_readable() {
        let d = doc(3);
        let host = Arc::new(FakeHost::default());
        entry::open(d, Some(host.clone()));
        entry::source_set(d, source(30, "src", false));
        let id = entry::link_new();
        entry::link_bind(id, d, 7, 7);
        let link = entry::link(id).unwrap();
        let mut a = [0.0f32; 4];
        let mut b = [0.0f32; 4];
        assert!(!link.read_audio(SourceKey(30), 0, &mut [&mut a, &mut b]), "not readable yet");
        assert_eq!(link.document().unwrap().source(SourceKey(30)).unwrap().content, 0);

        entry::source_samples(d, 30, true);
        let s = link.document().unwrap().source(SourceKey(30)).unwrap().clone();
        assert!(s.samples_readable && s.content == 1);
        assert!(link.read_audio(SourceKey(30), 10, &mut [&mut a, &mut b]));
        assert_eq!(a, [30_010.0, 30_011.0, 30_012.0, 30_013.0]);
        assert_eq!(b[0], 30_110.0);
        let reads = host.reads.load(Ordering::Relaxed);
        // Past the end, too many channels, uneven slices, no slices, unknown source: refused before the host is asked.
        assert!(!link.read_audio(SourceKey(30), 95_998, &mut [&mut a]));
        assert!(!link.read_audio(SourceKey(30), u64::MAX, &mut [&mut a]));
        let mut c = [0.0f32; 4];
        assert!(!link.read_audio(SourceKey(30), 0, &mut [&mut a, &mut b, &mut c]));
        let mut short = [0.0f32; 3];
        assert!(!link.read_audio(SourceKey(30), 0, &mut [&mut a, &mut short]));
        assert!(!link.read_audio(SourceKey(30), 0, &mut []));
        assert!(!link.read_audio(SourceKey(31), 0, &mut [&mut a]));
        assert_eq!(host.reads.load(Ordering::Relaxed), reads);

        // The host changes the samples: the content version moves; access off: unreadable.
        entry::source_samples(d, 30, true);
        assert_eq!(link.document().unwrap().source(SourceKey(30)).unwrap().content, 2);
        entry::source_samples(d, 30, false);
        let s = link.document().unwrap().source(SourceKey(30)).unwrap().clone();
        assert!(!s.samples_readable && s.content == 2);
        assert!(!link.read_audio(SourceKey(30), 0, &mut [&mut a]));
        // Properties change without touching the content version.
        let mut renamed = source(30, "src-renamed", false);
        renamed.deactivated = true;
        entry::source_set(d, renamed);
        let s = link.document().unwrap().source(SourceKey(30)).unwrap().clone();
        assert!(s.deactivated && s.persistent_id == "src-renamed" && s.content == 2);
        entry::link_free(id);
        entry::close(d);
    }

    /// Each role has its own regions; the editor renderer also gets every region
    /// on its sequences, which follows the regions as they move between lanes.
    #[test]
    fn each_instance_has_its_own_regions() {
        let d = doc(4);
        entry::open(d, None);
        entry::source_set(d, source(40, "s", true));
        for (key, lane) in [(41, 1), (42, 1), (43, 2), (44, 0)] {
            entry::region_set(d, region(key, 40, lane, key as f64, 0.0, 1.0));
        }
        let player = entry::link_new();
        let editor = entry::link_new();
        entry::link_bind(player, d, 7, 1);
        entry::link_bind(editor, d, 7, 6);
        let (p, e) = (entry::link(player).unwrap(), entry::link(editor).unwrap());
        let heard_p = record(&p);
        let heard_e = record(&e);

        entry::link_assign(player, Role::PlaybackRenderer, &[43, 41], &[]);
        entry::link_assign(editor, Role::EditorRenderer, &[44], &[1]);
        entry::link_assign(editor, Role::EditorView, &[42], &[1]);
        assert_eq!(keys(&p.regions(Role::PlaybackRenderer)), [41, 43], "document order");
        assert!(p.regions(Role::EditorRenderer).is_empty());
        assert_eq!(keys(&e.regions(Role::EditorRenderer)), [41, 42, 44]);
        assert_eq!(keys(&e.regions(Role::EditorView)), [42]);

        // Region 43 moves onto lane 1: the editor renderer has it now.
        entry::region_set(d, region(43, 40, 1, 43.0, 0.0, 1.0));
        assert_eq!(keys(&e.regions(Role::EditorRenderer)), [41, 42, 43, 44]);
        // A removed region is gone from every role at once.
        entry::region_remove(d, 41);
        assert_eq!(keys(&p.regions(Role::PlaybackRenderer)), [43]);

        // The same assignment again is not an event.
        entry::link_assign(player, Role::PlaybackRenderer, &[43, 41], &[]);
        let assigned_p: Vec<_> = heard_p.lock().unwrap().iter().filter(|e| matches!(e, Event::Assigned(_))).cloned().collect();
        let assigned_e: Vec<_> = heard_e.lock().unwrap().iter().filter(|e| matches!(e, Event::Assigned(_))).cloned().collect();
        assert_eq!(assigned_p, [Event::Assigned(Role::PlaybackRenderer)]);
        assert_eq!(assigned_e, [Event::Assigned(Role::EditorRenderer), Event::Assigned(Role::EditorView)]);
        // Document events reach both instances.
        assert!(heard_p.lock().unwrap().contains(&Event::RegionChanged(RegionKey(43))));
        assert!(heard_e.lock().unwrap().contains(&Event::RegionChanged(RegionKey(43))));
        entry::link_free(player);
        entry::link_free(editor);
        entry::close(d);
    }

    /// A link stays usable by the plugin after the entry lets go of it, and the
    /// registry forgets it once nobody holds it.
    #[test]
    fn links_live_as_long_as_someone_holds_them() {
        let d = doc(5);
        entry::open(d, None);
        let id = entry::link_new();
        entry::link_bind(id, d, 0, 0);
        let plugin_side = entry::link(id).unwrap();
        assert!(plugin_side.same_as(&entry::link(id).unwrap()));
        entry::link_free(id);
        assert!(plugin_side.document().is_some(), "the plugin's clone keeps working");
        assert!(entry::link(id).is_some());
        drop(plugin_side);
        entry::source_set(d, source(50, "s", false)); // a dispatch forgets dead links
        assert!(entry::link(id).is_none());
        assert!(entry::link(0).is_none() && entry::link(u64::MAX).is_none());
        // Calls on an id that is not live do nothing.
        entry::link_bind(id, d, 0, 0);
        entry::link_assign(id, Role::PlaybackRenderer, &[1], &[]);
        entry::link_free(id);
        entry::close(d);
    }

    /// The entry's `link_free` drops the listener, so what it holds is freed
    /// even when it holds a clone of its own link.
    #[test]
    fn freeing_the_link_drops_its_listener() {
        let d = doc(9);
        entry::open(d, None);
        let id = entry::link_new();
        entry::link_bind(id, d, 0, 0);
        let link = entry::link(id).unwrap();
        let held = Arc::new(());
        let (mine, me) = (held.clone(), link.clone());
        link.set_listener(move |_, _| {
            let _ = (&mine, &me);
        });
        assert_eq!(Arc::strong_count(&held), 2);
        entry::link_free(id);
        assert_eq!(Arc::strong_count(&held), 1, "the listener and what it held are gone");
        drop(link);
        entry::source_set(d, source(90, "s", false));
        assert!(entry::link(id).is_none(), "no cycle keeps the link alive");
        entry::close(d);
    }

    /// A listener may set another listener and read the link; one that panics is
    /// dropped and the others still hear the event.
    #[test]
    fn listeners_are_called_safely() {
        let d = doc(6);
        entry::open(d, None);
        let a = entry::link_new();
        let b = entry::link_new();
        entry::link_bind(a, d, 0, 0);
        entry::link_bind(b, d, 0, 0);
        let (la, lb) = (entry::link(a).unwrap(), entry::link(b).unwrap());
        la.set_listener(|_, _| panic!("a broken listener"));
        let heard = record(&lb);
        let swapped = Arc::new(AtomicUsize::new(0));
        let count = swapped.clone();
        let inner = heard.clone();
        lb.set_listener(move |me, e| {
            inner.lock().unwrap().push(e.clone());
            assert!(me.document().is_some());
            let count = count.clone();
            me.set_listener(move |_, _| {
                count.fetch_add(1, Ordering::Relaxed);
            });
        });
        entry::source_set(d, source(60, "s", false)); // a panics (dropped); b swaps its listener
        entry::source_set(d, source(61, "t", false)); // a has none; b's new listener runs
        assert_eq!(heard.lock().unwrap().as_slice(), [Event::SourceAdded(SourceKey(60))]);
        assert_eq!(swapped.load(Ordering::Relaxed), 1);
        entry::link_free(a);
        entry::link_free(b);
        entry::close(d);
    }

    #[test]
    fn archive_round_trips() {
        let sections = [
            Section { source: None, data: b"document" },
            Section { source: Some("src-a"), data: &[1, 2, 3] },
            Section { source: Some("src-\u{e9}"), data: &[4] },
        ];
        let bytes = encode(&sections).unwrap();
        assert_eq!(&bytes[..4], b"OPAR");
        assert_eq!(decode(&bytes).unwrap(), sections);
        assert_eq!(decode(&[]).unwrap(), [], "no bytes is an empty archive");
        assert_eq!(decode(&encode(&[]).unwrap()).unwrap(), []);
    }

    #[test]
    fn damaged_archives_are_refused() {
        let good = encode(&[Section { source: None, data: b"doc" }, Section { source: Some("a"), data: b"xyz" }]).unwrap();
        // Every truncation and every flipped bit fails, never a panic.
        for n in 1..good.len() {
            assert!(decode(&good[..n]).is_err(), "truncated to {n}");
        }
        for i in 0..good.len() {
            for bit in 0..8 {
                let mut bad = good.clone();
                bad[i] ^= 1 << bit;
                assert!(decode(&bad).is_err(), "byte {i} bit {bit}");
            }
        }
        let mut wrong = good.clone();
        wrong[0] = b'X';
        assert_eq!(decode(&wrong), Err(Error::Magic));
        assert_eq!(decode(b"not an archive at all"), Err(Error::Magic));
        // A newer version is refused as such, before anything else is read.
        let mut newer = good.clone();
        newer[4] = 2;
        assert_eq!(decode(&newer), Err(Error::Version(2)));
        // Well-formed but wrong inside (valid checksum): each refused.
        let reseal = |mut body: Vec<u8>| {
            let crc = archive::crc32(&body);
            body.extend_from_slice(&crc.to_le_bytes());
            body
        };
        let body = good[..good.len() - 4].to_vec();
        let mut kind = body.clone();
        kind[12] = 9;
        assert_eq!(decode(&reseal(kind)), Err(Error::Section));
        let mut pad = body.clone();
        pad[13] = 1;
        assert_eq!(decode(&reseal(pad)), Err(Error::Section));
        let mut count = body.clone();
        count[8] = 1;
        assert_eq!(decode(&reseal(count)), Err(Error::Trailing));
        let mut huge = body.clone();
        huge[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(decode(&reseal(huge)), Err(Error::Truncated));
        assert_eq!(decode(&raw(&[(2, b"a", b"1"), (2, b"a", b"2")])), Err(Error::Duplicate));
        assert_eq!(decode(&raw(&[(1, b"", b"1"), (1, b"", b"2")])), Err(Error::Duplicate));
        let mut utf = encode(&[Section { source: Some("ab"), data: b"1" }]).unwrap();
        utf.truncate(utf.len() - 4);
        let at = utf.len() - 2;
        utf[at] = 0xFF;
        assert_eq!(decode(&reseal(utf)), Err(Error::Section));
        // Limits: an id over the limit is not written.
        let long = "x".repeat(archive::MAX_ID + 1);
        assert!(encode(&[Section { source: Some(&long), data: b"" }]).is_none());
    }

    /// The calls that reach the host (the data setters, reads) are taken on the ARA model thread
    /// only, the one that made the document: from another thread they change nothing and call
    /// nothing, and a link kept past its document's close calls nothing either.
    #[test]
    fn host_calls_stay_on_the_model_thread() {
        let d = doc(44);
        let host = Arc::new(FakeHost::default());
        entry::open(d, Some(host.clone()));
        entry::source_set(d, source(440, "src", true));
        let id = entry::link_new();
        entry::link_bind(id, d, 7, 7);
        let link = entry::link(id).unwrap();
        let model = std::thread::current().id();
        let worker = link.clone();
        let from_worker = std::thread::spawn(move || {
            let mut out = [0.0f32; 4];
            [
                worker.set_document_data(b"from a worker".to_vec()),
                worker.set_source_data(SourceKey(440), b"w".to_vec()),
                worker.read_audio(SourceKey(440), 0, &mut [&mut out[..]]),
            ]
        })
        .join()
        .unwrap();
        assert_eq!(from_worker, [false; 3], "nothing from another thread");
        assert!(host.threads.lock().unwrap().is_empty(), "the host was not called from it");
        assert!(link.document().unwrap().data().is_none());
        // On the model thread: done, and the host called there.
        assert!(link.set_document_data(b"model".to_vec()));
        let mut out = [0.0f32; 4];
        assert!(link.read_audio(SourceKey(440), 0, &mut [&mut out[..]]));
        let threads = host.threads.lock().unwrap().clone();
        assert!(threads.len() == 2 && threads.iter().all(|t| *t == model));
        // A clone kept past the close of its document calls nothing.
        let kept = link.clone();
        entry::close(d);
        assert!(!kept.set_document_data(b"late".to_vec()) && !kept.read_audio(SourceKey(440), 0, &mut [&mut out[..]]));
        assert_eq!(host.threads.lock().unwrap().len(), 2);
        entry::link_free(id);
    }

    /// A listener's own change (a data setter inside a listener) reaches every listener after the
    /// event being delivered has reached all of them, the one that made it included: everyone
    /// hears every event, in one order.
    #[test]
    fn nested_changes_reach_every_listener_in_order() {
        let d = doc(43);
        entry::open(d, None);
        let ids = [entry::link_new(), entry::link_new()];
        for id in ids {
            entry::link_bind(id, d, 7, 7);
        }
        let heard = Arc::new(Mutex::new(Vec::new()));
        for (n, id) in ids.iter().enumerate() {
            let log = heard.clone();
            entry::link(*id).unwrap().set_listener(move |link, event| {
                log.lock().unwrap().push((n + 1, event.clone()));
                if n == 0 && *event == Event::EditEnded {
                    assert!(link.set_document_data(b"from a listener".to_vec()));
                }
            });
        }
        entry::editing(d, true);
        heard.lock().unwrap().clear();
        entry::editing(d, false);
        let got = heard.lock().unwrap().clone();
        assert_eq!(got, [(1, Event::EditEnded), (2, Event::EditEnded), (1, Event::DataChanged), (2, Event::DataChanged)]);
        for id in ids {
            entry::link_free(id);
        }
        entry::close(d);
    }

    /// An archive made by hand: `(kind, id, data)` per section, sealed with its checksum.
    fn raw(sections: &[(u8, &[u8], &[u8])]) -> Vec<u8> {
        let mut out = b"OPAR".to_vec();
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&(sections.len() as u32).to_le_bytes());
        for (kind, id, data) in sections {
            out.extend_from_slice(&[*kind, 0, 0, 0]);
            out.extend_from_slice(&(id.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(id);
            out.extend_from_slice(data);
        }
        let crc = archive::crc32(&out);
        out.extend_from_slice(&crc.to_le_bytes());
        out
    }

    /// One rule (`archive::valid`) for the writer and the reader: the writer writes nothing the
    /// reader refuses, the reader refuses what the writer never writes, and a store leaves out a
    /// source whose persistent ID an archive cannot hold, so what it writes restores.
    #[test]
    fn writer_and_reader_keep_one_rule() {
        use super::archive::{valid, MAX_ID, MAX_SECTIONS};
        assert!(valid(None, 0) && valid(None, MAX_DATA) && !valid(None, MAX_DATA + 1));
        assert!(valid(Some(b"a"), 1) && !valid(Some(b"a"), 0) && !valid(Some(b""), 1));
        assert!(!valid(Some(b"a\0b"), 1) && !valid(Some(&[0xFF]), 1) && !valid(Some(b"a"), MAX_DATA + 1));
        assert!(!valid(Some("x".repeat(MAX_ID + 1).as_bytes()), 1));
        // The writer.
        assert!(encode(&[Section { source: Some(""), data: b"1" }]).is_none(), "an empty id");
        assert!(encode(&[Section { source: Some("a\0b"), data: b"1" }]).is_none(), "a NUL in the id");
        assert!(encode(&[Section { source: Some("a"), data: b"" }]).is_none(), "an empty source section");
        assert!(encode(&[Section { source: Some("a"), data: b"1" }, Section { source: Some("a"), data: b"2" }]).is_none(), "an id twice");
        assert!(encode(&[Section { source: None, data: b"" }, Section { source: None, data: b"" }]).is_none(), "two documents");
        // The reader, on archives made by hand.
        assert_eq!(decode(&raw(&[(2, b"", b"1")])), Err(Error::Section));
        assert_eq!(decode(&raw(&[(2, b"a\0b", b"1")])), Err(Error::Section));
        assert_eq!(decode(&raw(&[(2, b"a", b"")])), Err(Error::Section));
        assert_eq!(decode(&raw(&[(1, b"", b"")])).unwrap(), [Section { source: None, data: b"" }], "an empty document section is fine");
        let mut many = raw(&[]);
        many.truncate(many.len() - 4);
        many[8..12].copy_from_slice(&((MAX_SECTIONS + 1) as u32).to_le_bytes());
        many.resize(many.len() + 12 * (MAX_SECTIONS + 1), 0);
        let crc = archive::crc32(&many);
        many.extend_from_slice(&crc.to_le_bytes());
        assert_eq!(decode(&many), Err(Error::Section), "more sections than an archive holds");
        // A store leaves out what an archive cannot name; the rest restores.
        let d = doc(41);
        let host = Arc::new(FakeHost::default());
        entry::open(d, Some(host.clone()));
        entry::source_set(d, source(410, "", true));
        entry::source_set(d, source(411, "a\0b", true));
        entry::source_set(d, source(412, "kept", true));
        let id = entry::link_new();
        entry::link_bind(id, d, 7, 7);
        let link = entry::link(id).unwrap();
        for key in [410, 411, 412] {
            assert!(link.set_source_data(SourceKey(key), b"data".to_vec()));
        }
        let bytes = entry::store(d, true, &[SourceKey(410), SourceKey(411), SourceKey(412)]).unwrap();
        assert_eq!(decode(&bytes).unwrap(), [Section { source: None, data: b"" }, Section { source: Some("kept"), data: b"data" }]);
        let d2 = doc(42);
        entry::open(d2, Some(host));
        entry::source_set(d2, source(420, "kept", false));
        let mut map = |persistent: &str| fresh_map(d2, persistent);
        assert!(entry::restore(d2, true, &bytes, &mut map), "what the store wrote restores");
        entry::link_free(id);
        entry::close(d);
        entry::close(d2);
    }

    /// The plugin's data goes through the archive and back: by persistent ID,
    /// through the host's mapping, with the host's filters, and never from a
    /// damaged archive.
    #[test]
    fn data_survives_the_archive() {
        let d = doc(7);
        let host = Arc::new(FakeHost::default());
        entry::open(d, Some(host.clone()));
        entry::source_set(d, source(70, "src-a", true));
        entry::source_set(d, source(71, "src-b", true));
        let id = entry::link_new();
        entry::link_bind(id, d, 7, 7);
        let link = entry::link(id).unwrap();
        let heard = record(&link);
        // Nothing stored yet: no bytes, as before this API, unless the host asks for the
        // document data, whose section is there even when empty.
        assert_eq!(entry::store(d, false, &[SourceKey(70), SourceKey(71)]), Some(Vec::new()));
        let bare = entry::store(d, true, &[SourceKey(70), SourceKey(71)]).unwrap();
        assert_eq!(decode(&bare).unwrap(), [Section { source: None, data: b"" }]);
        assert!(link.set_document_data(b"doc v1".to_vec()));
        assert!(link.set_source_data(SourceKey(70), b"peak a".to_vec()));
        assert!(link.set_source_data(SourceKey(71), b"peak b".to_vec()));
        assert!(!link.set_source_data(SourceKey(79), b"no such source".to_vec()));
        assert!(!link.set_document_data(vec![0; MAX_DATA + 1]));
        assert_eq!(host.changed.load(Ordering::Relaxed), 3, "the host hears each change");
        assert_eq!(heard.lock().unwrap().iter().filter(|e| **e == Event::DataChanged).count(), 3);
        let snapshot = link.document().unwrap();
        assert_eq!(snapshot.data(), Some(&b"doc v1"[..]));
        assert_eq!(snapshot.source_data(SourceKey(71)), Some(&b"peak b"[..]));

        let whole = entry::store(d, true, &[SourceKey(70), SourceKey(71)]).unwrap();
        let partial = entry::store(d, false, &[SourceKey(71)]).unwrap();
        assert_eq!(decode(&partial).unwrap(), [Section { source: Some("src-b"), data: b"peak b" }]);
        assert!(entry::store(doc(799), true, &[]).is_none(), "unknown document");

        // A new document (the session is opened again): the same persistent IDs, new keys.
        let d2 = doc(8);
        entry::open(d2, Some(host.clone()));
        entry::source_set(d2, source(80, "src-a", false));
        entry::source_set(d2, source(81, "src-b", false));
        let id2 = entry::link_new();
        entry::link_bind(id2, d2, 7, 7);
        let fresh = entry::link(id2).unwrap();
        let mut map = |persistent: &str| fresh_map(d2, persistent);
        assert!(entry::restore(d2, true, &whole, &mut map));
        let restored = fresh.document().unwrap();
        assert_eq!(restored.data(), Some(&b"doc v1"[..]));
        assert_eq!(restored.source_data(SourceKey(80)), Some(&b"peak a"[..]));
        assert_eq!(restored.source_data(SourceKey(81)), Some(&b"peak b"[..]));

        // A damaged archive changes nothing.
        fresh.set_source_data(SourceKey(80), b"edited".to_vec());
        let mut bad = whole.clone();
        let at = bad.len() / 2;
        bad[at] ^= 0x10;
        assert!(!entry::restore(d2, true, &bad, &mut map));
        let mut newer = whole.clone();
        newer[4] = 2;
        assert!(!entry::restore(d2, true, &newer, &mut map));
        assert_eq!(fresh.document().unwrap().source_data(SourceKey(80)), Some(&b"edited"[..]));

        // A partial archive restores only what it holds, and only what the host
        // maps; the document data is left alone unless the host asks for it.
        assert!(entry::restore(d2, false, &partial, &mut map));
        let now = fresh.document().unwrap();
        assert_eq!(now.source_data(SourceKey(80)), Some(&b"edited"[..]));
        assert_eq!(now.data(), Some(&b"doc v1"[..]));
        // The host maps src-b onto src-a (a clip imported from another project).
        let mut onto_a = |persistent: &str| (persistent == "src-b").then_some(SourceKey(80));
        assert!(entry::restore(d2, false, &partial, &mut onto_a));
        assert_eq!(fresh.document().unwrap().source_data(SourceKey(80)), Some(&b"peak b"[..]));
        // An archive stored without the document data leaves it alone; one stored with
        // it when there was none clears it.
        assert!(entry::restore(d2, true, &partial, &mut map));
        assert_eq!(fresh.document().unwrap().data(), Some(&b"doc v1"[..]));
        assert!(entry::restore(d2, true, &bare, &mut map));
        assert_eq!(fresh.document().unwrap().data(), None);
        // An empty archive (what a plugin without data wrote) is fine and restores nothing.
        assert!(entry::restore(d2, false, &[], &mut map));
        assert!(!entry::restore(doc(899), true, &[], &mut map), "unknown document");

        // A removed source takes its data with it.
        entry::source_remove(d2, 81);
        assert_eq!(fresh.document().unwrap().source_data(SourceKey(81)), None);
        // Empty data removes it.
        fresh.set_source_data(SourceKey(80), Vec::new());
        assert_eq!(fresh.document().unwrap().source_data(SourceKey(80)), None);
        entry::link_free(id);
        entry::link_free(id2);
        entry::close(d);
        entry::close(d2);
    }

    fn fresh_map(d: DocumentKey, persistent: &str) -> Option<SourceKey> {
        let reg = registry();
        reg.doc(d)?.state.sources.iter().find(|s| s.persistent_id == persistent).map(|s| s.key)
    }

    /// The one call for the audio thread is lock-free: it works while another
    /// thread holds the registry.
    #[test]
    fn generation_never_takes_the_lock() {
        let id = entry::link_new();
        let link = entry::link(id).unwrap();
        let held = registry();
        let g = std::thread::spawn(move || link.generation()).join().unwrap();
        drop(held);
        assert_eq!(g, 0);
        entry::link_free(id);
    }
}
