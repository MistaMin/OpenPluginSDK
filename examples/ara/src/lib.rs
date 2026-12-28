//! ARA Example: the worked example of `docs/ARA.md`, "analyse each source once,
//! play back per region".
//!
//! An ARA host hands the plugin its audio sources and playback regions
//! ([`openplugin::core::ara`]). This plugin:
//!
//! - **analyses each source once.** When a source's samples become readable it
//!   copies the audio (two channels at most) and measures its peak, the stand-in
//!   for a real analysis. One copy and one result serve every instance in the
//!   process. The peak goes into the host's ARA archive under the source's
//!   persistent ID ([`Link::set_source_data`]), so a reopened session takes the
//!   stored result and measures nothing.
//! - **plays back per region.** An instance that is a playback renderer plays
//!   each region assigned to it from its own copy of the source, at the region's
//!   place on the song timeline, scaled so that the source's peak lands at
//!   `Target`. The audio thread gets its table of regions through
//!   [`openplugin::core::worker::loader`], so it never locks, allocates or frees.
//!
//! Without ARA, or bound in another role than playback renderer, it passes its
//! input through. The document data in the archive counts the sources it
//! measured. [`op_stub_ara_report`] tells the ARA proofs
//! (`native/ara/ara_host.cpp`) what the plugin knows.
//!
//! Test and documentation build only.

use std::ffi::c_char;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use openplugin::core::ara::{Document, DocumentKey, Event, Link, Region, Role, SourceKey};
use openplugin::core::worker::{loader, Loader, Slot};
use openplugin::prelude::*;

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("target", "Target", -24.0, 0.0, -6.0, Unit::Db)];

static INFO: PluginInfo = PluginInfo::new("com.opengrid.example.ara", "ARA Example", "OpenGrid", "1.0.0", Category::Utility, &PARAMS);

/// A source's data in the archive: format version 1, then its peak (f32,
/// little-endian).
pub fn encode_peak(peak: f32) -> Vec<u8> {
    let mut data = vec![1];
    data.extend_from_slice(&peak.to_le_bytes());
    data
}

/// The peak in a source's archive data; `None` for anything this version does
/// not write (another version, another length, a value that is not a peak).
pub fn decode_peak(data: &[u8]) -> Option<f32> {
    match *data {
        [1, a, b, c, d] => Some(f32::from_le_bytes([a, b, c, d])).filter(|p| p.is_finite() && *p >= 0.0),
        _ => None,
    }
}

/// The document data: format version 1, then how many sources were measured
/// (u32, little-endian).
pub fn encode_count(count: u32) -> Vec<u8> {
    let mut data = vec![1];
    data.extend_from_slice(&count.to_le_bytes());
    data
}

/// The count in the document data, as [`decode_peak`] reads a peak.
pub fn decode_count(data: &[u8]) -> Option<u32> {
    match *data {
        [1, a, b, c, d] => Some(u32::from_le_bytes([a, b, c, d])),
        _ => None,
    }
}

/// The longest source copied, in samples per channel (ten minutes at 48 kHz).
const MAX_FRAMES: u64 = 48_000 * 600;

/// Room for tables on their way to the audio thread.
const QUEUE: usize = 64;

/// One analysed source: its audio, at most two channels, at its own rate.
struct Clip {
    rate: f64,
    channels: Vec<Vec<f32>>,
    peak: f32,
}

/// The sources analysed in this process: document, source, content version, clip.
type Clips = Vec<(DocumentKey, SourceKey, u64, Arc<Clip>)>;
static CLIPS: Mutex<Clips> = Mutex::new(Vec::new());
/// How many sources were measured (rather than taken from the archive).
static MEASURED: AtomicUsize = AtomicUsize::new(0);
/// The link of every live engine, for the report.
static LINKS: Mutex<Vec<Link>> = Mutex::new(Vec::new());

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the audio thread plays: this instance's regions, each with its
/// source's audio and the peak to scale it by.
#[derive(Default)]
struct Table {
    renderer: bool,
    plays: Vec<(Region, Arc<Clip>, f32)>,
}

/// Copies and measures every readable source not analysed at its current
/// content. Main thread (the ARA model thread, where the samples are read).
fn analyse(link: &Link, doc: &Document) {
    for source in doc.sources() {
        if !source.samples_readable || source.deactivated || source.sample_count > MAX_FRAMES || source.channels == 0 {
            continue;
        }
        // Measured at this content already: nothing to do. Measured at another content in this run:
        // the samples changed under it, so the stored result is old and is measured again.
        let changed = {
            let clips = lock(&CLIPS);
            if clips.iter().any(|c| c.1 == source.key && c.2 == source.content) {
                continue;
            }
            clips.iter().any(|c| c.1 == source.key)
        };
        let mut audio = vec![vec![0.0f32; source.sample_count as usize]; source.channels.min(2) as usize];
        let mut out: Vec<&mut [f32]> = audio.iter_mut().map(Vec::as_mut_slice).collect();
        if !link.read_audio(source.key, 0, &mut out) {
            continue;
        }
        // The session's stored result if it has one (a reopened session) and the samples did not
        // change since; else measure and store it.
        let stored = if changed { None } else { doc.source_data(source.key).and_then(decode_peak) };
        let peak = match stored {
            Some(peak) => peak,
            None => {
                let peak = audio.iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()));
                MEASURED.fetch_add(1, Ordering::Relaxed);
                link.set_source_data(source.key, encode_peak(peak));
                let count = link.document().and_then(|d| d.data().and_then(decode_count)).unwrap_or(0);
                link.set_document_data(encode_count(count + 1));
                peak
            }
        };
        let mut clips = lock(&CLIPS);
        clips.retain(|c| c.1 != source.key);
        clips.push((doc.key(), source.key, source.content, Arc::new(Clip { rate: source.sample_rate, channels: audio, peak })));
    }
}

/// This instance's table: its playback regions with their clips. Main thread.
fn table(link: &Link) -> Table {
    let Some(doc) = link.document() else { return Table::default() };
    let renderer = link.roles().playback_renderer;
    let regions = link.regions(Role::PlaybackRenderer);
    let clips = lock(&CLIPS);
    let plays = regions
        .into_iter()
        .filter_map(|region| {
            let clip = clips.iter().find(|c| c.1 == region.source)?.3.clone();
            let peak = doc.source_data(region.source).and_then(decode_peak).unwrap_or(clip.peak);
            Some((region, clip, peak))
        })
        .collect();
    Table { renderer, plays }
}

/// The main-thread half of an engine: it listens to the link and sends tables.
struct Main {
    loader: Loader<Arc<Table>>,
    doc: Option<DocumentKey>,
    /// The newest table. Every job queued hands over the newest when it runs, so a change whose
    /// job the full queue refused is not lost: a job already queued delivers it.
    latest: Arc<Mutex<Arc<Table>>>,
}

impl Main {
    fn refresh(&mut self, link: &Link) {
        let doc = link.document();
        if let Some(doc) = &doc {
            if doc.is_editing() {
                return; // act once the edit is over
            }
            self.doc = Some(doc.key());
            analyse(link, doc);
        }
        *lock(&self.latest) = Arc::new(table(link));
        let latest = self.latest.clone();
        // A full queue refuses the job; one of those queued hands this table over all the same.
        let _ = self.loader.submit(move || lock(&latest).clone());
    }

    fn heard(&mut self, link: &Link, event: &Event) {
        match event {
            Event::EditBegan => {}
            Event::SourceRemoved(source) => {
                lock(&CLIPS).retain(|c| c.1 != source.key);
                self.refresh(link);
            }
            Event::Closed => {
                if let Some(doc) = self.doc {
                    lock(&CLIPS).retain(|c| c.0 != doc);
                }
                self.refresh(link);
            }
            _ => self.refresh(link),
        }
    }
}

/// The plugin.
pub struct AraExample {
    target_db: f32,
    rate: f64,
    playing: bool,
    position: i64,
    offline: bool,
    slot: Option<Slot<Arc<Table>>>,
    link: Option<Link>,
}

impl Default for AraExample {
    fn default() -> Self {
        Self { target_db: PARAMS[0].default, rate: 48_000.0, playing: false, position: 0, offline: false, slot: None, link: None }
    }
}

impl Drop for AraExample {
    fn drop(&mut self) {
        if let Some(link) = &self.link {
            lock(&LINKS).retain(|l| !l.same_as(link));
        }
    }
}

impl Plugin for AraExample {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, _channels: usize) {
        self.rate = f64::from(sample_rate);
    }

    fn reset(&mut self) {}

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id != "target" {
            return false;
        }
        self.target_db = PARAMS[0].clamp(value);
        true
    }

    fn param(&self, id: &str) -> Option<f32> {
        (id == "target").then_some(self.target_db)
    }

    fn set_offline(&mut self, offline: bool) {
        self.offline = offline;
    }

    fn set_transport(&mut self, transport: &Transport) {
        self.playing = transport.playing;
        self.position = transport.sample_pos;
    }

    fn set_ara(&mut self, link: Link) {
        let (loader, slot) = loader(Arc::new(Table::default()), QUEUE);
        self.slot = Some(slot);
        let mut main = Main { loader, doc: None, latest: Arc::new(Mutex::new(Arc::new(Table::default()))) };
        main.refresh(&link);
        link.set_listener(move |link, event| main.heard(link, event));
        let mut links = lock(&LINKS);
        if !links.iter().any(|l| l.same_as(&link)) {
            links.push(link.clone());
        }
        self.link = Some(link);
    }

    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        let Some(slot) = self.slot.as_mut() else { return };
        if self.offline {
            // A bounce that starts right after an edit renders that edit. Never in real time: it sleeps.
            slot.wait_offline(Duration::from_secs(10));
        } else {
            slot.poll();
        }
        let table = slot.get();
        if !table.renderer {
            return;
        }
        for channel in io.iter_mut() {
            channel[..frames].fill(0.0);
        }
        if !self.playing {
            return;
        }
        let target = 10f32.powf(self.target_db / 20.0);
        let (start, end) = (self.position, self.position + frames as i64);
        for (region, clip, peak) in &table.plays {
            let Some(last) = clip.channels.len().checked_sub(1) else { continue };
            if clip.rate != self.rate {
                continue; // no resampling in this example (the shells resample: docs/ARA.md)
            }
            let song = region.song_samples(self.rate);
            let first_in_source = region.source_samples(clip.rate).start;
            let (from, to) = (song.start.max(start), song.end.min(end));
            let gain = if *peak > 0.0 { target / peak } else { 0.0 };
            for (c, out) in io.iter_mut().enumerate() {
                let audio = &clip.channels[c.min(last)];
                for t in from..to {
                    let i = t - song.start + first_in_source;
                    if let Some(&x) = usize::try_from(i).ok().and_then(|i| audio.get(i)) {
                        out[(t - start) as usize] += x * gain;
                    }
                }
            }
        }
    }
}

/// What the plugin knows, as text, for the ARA proofs: one line per live
/// engine's link, then the totals.
///
/// ```text
/// link roles=PEV playback=R1,R2 editor=R3 view=- document=2
/// measured=2 clips=2
/// ```
///
/// `roles` holds P (playback renderer), E (editor renderer), V (editor view) or
/// `-` each; the lists name the regions of each role (`-` for none); `document`
/// is the count in the document data (`-` for none).
pub fn report() -> String {
    let mut out = String::new();
    for link in lock(&LINKS).iter() {
        let roles = link.roles();
        let names = |role| {
            let names: Vec<String> = link.regions(role).into_iter().map(|r| r.name.unwrap_or_else(|| "?".to_string())).collect();
            if names.is_empty() { "-".to_string() } else { names.join(",") }
        };
        let count = link.document().and_then(|d| d.data().and_then(decode_count)).map_or("-".to_string(), |n| n.to_string());
        let flag = |on, c| if on { c } else { '-' };
        let _ = writeln!(
            out,
            "link roles={}{}{} playback={} editor={} view={} document={}",
            flag(roles.playback_renderer, 'P'),
            flag(roles.editor_renderer, 'E'),
            flag(roles.editor_view, 'V'),
            names(Role::PlaybackRenderer),
            names(Role::EditorRenderer),
            names(Role::EditorView),
            count
        );
    }
    let _ = writeln!(out, "measured={} clips={}", MEASURED.load(Ordering::Relaxed), lock(&CLIPS).len());
    out
}

/// [`report`] for the native ARA proofs, written to `buf` (room for `cap`
/// bytes) with a NUL; returns the whole length, so `buf` NULL with `cap` 0 asks
/// for it.
///
/// # Safety
/// `buf` is null or has room for `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn op_stub_ara_report(buf: *mut c_char, cap: usize) -> usize {
    let text = std::panic::catch_unwind(report).unwrap_or_default();
    if !buf.is_null() && cap > 0 {
        let n = text.len().min(cap - 1);
        unsafe {
            std::ptr::copy_nonoverlapping(text.as_ptr(), buf as *mut u8, n);
            *buf.add(n) = 0;
        }
    }
    text.len()
}

openplugin::targets::export_clap!(AraExample);
openplugin::targets::export_shell!(AraExample);
openplugin::targets::export_ara!("https://github.com/MistaMin/OpenPluginSDK/blob/main/docs/ARA.md");

#[cfg(test)]
mod tests {
    use super::*;
    use openplugin::core::ara::entry::{self, Host, RegionFields, SourceFields};
    use openplugin::core::ara::{DocumentKey, Role, SourceKey};
    use openplugin::core::worker::{with_executor, Executor, Step, Task, Waker};

    // An executor that runs the loader's task only when the test says so.
    type Held = Arc<Mutex<Option<Box<dyn Task>>>>;
    #[derive(Default)]
    struct Manual(Held);
    struct Wake;
    impl Waker for Wake {
        fn wake(&self) {}
        fn detach(&self) {}
    }
    impl Executor for Manual {
        fn spawn(&self, task: Box<dyn Task>) -> Result<Arc<dyn Waker>, Box<dyn Task>> {
            *self.0.lock().unwrap() = Some(task);
            Ok(Arc::new(Wake))
        }
    }

    struct Level;
    impl Host for Level {
        fn read(&self, _: SourceKey, _: u64, out: &mut [&mut [f32]]) -> bool {
            out.iter_mut().for_each(|c| c.fill(0.25));
            true
        }
        fn data_changed(&self) {}
    }

    /// A change whose job the full queue refuses still reaches the audio side: the jobs already
    /// queued hand over the newest table when they run. As the independent review stages it: the
    /// worker held, its queue filled with edits, then a final removal.
    #[test]
    fn the_newest_table_arrives_though_the_queue_was_full() {
        let doc = DocumentKey(0xE1A0_0F01);
        entry::open(doc, Some(Arc::new(Level)));
        entry::source_set(doc, SourceFields { key: 1, persistent_id: "q".into(), sample_rate: 48_000.0, sample_count: 480, channels: 1, ..Default::default() });
        entry::source_samples(doc, 1, true);
        let id = entry::link_new();
        entry::link_bind(id, doc, 7, 7);
        let link = entry::link(id).unwrap();
        let executor = Arc::new(Manual::default());
        let (loader, mut slot) = with_executor(executor.clone(), || loader(Arc::new(Table::default()), 2));
        let mut main = Main { loader, doc: None, latest: Arc::new(Mutex::new(Arc::new(Table::default()))) };
        // Two edits fill the queue while the worker does not run; the final removal finds it full.
        for n in 1..=2u64 {
            let fields = RegionFields { key: 10 + n, source: 1, start_in_song: n as f64, duration_in_song: 0.005, duration_in_source: 0.005, ..Default::default() };
            entry::region_set(doc, fields);
            entry::link_assign(id, Role::PlaybackRenderer, &[11, 12][..n as usize], &[]);
            main.refresh(&link);
        }
        entry::region_remove(doc, 11);
        main.refresh(&link);
        // Now the worker runs what was queued.
        loop {
            let step = executor.0.lock().unwrap().as_mut().unwrap().work();
            while slot.poll() {}
            if step == Step::Idle {
                break;
            }
        }
        let plays: Vec<u64> = slot.get().plays.iter().map(|play| play.0.key.0).collect();
        assert_eq!(plays, [12], "the audio side has the table after the removal");
        entry::link_free(id);
        entry::close(doc);
    }
}
