//! The ARA calls of shell ABI 11 (`native/include/op_shell.h`, `docs/SHELL.md`).
//!
//! `native/ara` (the ARA glue of the VST3, Audio Unit and CLAP entries) feeds the
//! model of [`openplugin_core::ara`] through these: the host's document, its
//! audio sources and playback regions, each instance's binding, and the
//! plugin's data in the ARA archive. `export_shell!` exports each one under its
//! `op_ara_*` name; the CLAP entry hands the same functions to the glue's library
//! as callbacks. Every call is for the host's ARA model thread (its main thread),
//! never for the audio thread, and none of them can unwind into C: a panic is
//! caught and the call does nothing.

use std::ffi::{c_char, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;

use openplugin_core::ara::{entry, DocumentKey, Role, SourceKey, MAX_ARCHIVE};

/// `op_ara_document`: the host made the document (with its [`OpAraHost`]).
pub const DOCUMENT_OPEN: u32 = 1;
/// `op_ara_document`: the host destroyed the document.
pub const DOCUMENT_CLOSE: u32 = 2;
/// `op_ara_document`: the host began a batch of edits.
pub const EDIT_BEGIN: u32 = 3;
/// `op_ara_document`: the batch of edits ended.
pub const EDIT_END: u32 = 4;
/// `op_ara_source` / `op_ara_region`: added, or properties changed.
pub const SET: u32 = 1;
/// `op_ara_source` / `op_ara_region`: removed.
pub const REMOVE: u32 = 2;
/// `op_ara_source`: the samples became readable (they may differ from before)
/// or unreadable, as [`SOURCE_READABLE`] says.
pub const SAMPLES: u32 = 3;
/// [`OpAraSource::flags`]: sample access is enabled.
pub const SOURCE_READABLE: u32 = 1;
/// [`OpAraSource::flags`]: deactivated for the undo history.
pub const SOURCE_DEACTIVATED: u32 = 2;
/// [`OpAraRegion::flags`]: `kARAPlaybackTransformationTimestretch`.
pub const REGION_TIME_STRETCH: u32 = 1;
/// [`OpAraRegion::flags`]: `kARAPlaybackTransformationTimestretchReflectingTempo`.
pub const REGION_STRETCH_FOLLOWS_TEMPO: u32 = 2;
/// [`OpAraRegion::flags`]: `kARAPlaybackTransformationContentBasedFadeAtHead`.
pub const REGION_FADE_AT_HEAD: u32 = 4;
/// [`OpAraRegion::flags`]: `kARAPlaybackTransformationContentBasedFadeAtTail`.
pub const REGION_FADE_AT_TAIL: u32 = 8;
/// `op_ara_link_assign` role: `kARAPlaybackRendererRole`.
pub const ROLE_PLAYBACK: u32 = 1;
/// `op_ara_link_assign` role: `kARAEditorRendererRole`.
pub const ROLE_EDITOR: u32 = 2;
/// `op_ara_link_assign` role: `kARAEditorViewRole` (the host's selection).
pub const ROLE_VIEW: u32 = 4;
/// `op_ara_archive_store` / `_restore` flag: the document data too
/// (`ARAStoreObjectsFilter::documentData`, `ARARestoreObjectsFilter::documentData`).
pub const ARCHIVE_DOCUMENT: u32 = 1;

/// Copies `frames` samples of each of channels `0..channels` of `source`,
/// from `start`, into `out[channel]`. 1 when done, 0 otherwise.
pub type OpAraRead = unsafe extern "C" fn(context: *mut c_void, source: u64, start: i64, frames: i64, channels: u32, out: *const *mut f32) -> u32;
/// Writes the archive; 1 when the host took it.
pub type OpAraWrite = unsafe extern "C" fn(context: *mut c_void, data: *const u8, size: usize) -> u32;
/// The key of the current source to restore the archived persistent ID onto;
/// 0 for none.
pub type OpAraMap = unsafe extern "C" fn(context: *mut c_void, persistent_id: *const c_char) -> u64;

/// The structure behind `ptr` when it is the whole one: `None` for null and for a shorter one (an
/// older caller's), which is ignored as `op_shell.h` promises. The leading `struct_size` is read on
/// its own first, so no reference to the whole structure exists before its size says it is there.
///
/// # Safety
/// `ptr` is null, or points to a structure that starts with its own size as a `u32`, readable for
/// that many bytes.
unsafe fn whole<'a, T: Sized>(ptr: *const T) -> Option<&'a T> {
    if ptr.is_null() {
        return None;
    }
    // Every `OpAra*` structure starts with `struct_size: u32` (repr(C)), so this reads its first field.
    let size = unsafe { ptr.cast::<u32>().read() } as usize;
    (size >= std::mem::size_of::<T>()).then(|| unsafe { &*ptr })
}

/// What the glue does for one document (`OpAraHost` in C).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct OpAraHost {
    /// `sizeof(OpAraHost)`.
    pub struct_size: u32,
    /// Reserved, 0.
    pub reserved: u32,
    /// Passed back to the two calls.
    pub context: *mut c_void,
    /// Reads samples of a source (ARA model thread only; 0 on any other).
    pub read: Option<OpAraRead>,
    /// The plugin's archive data changed (`notifyDocumentDataChanged`).
    pub data_changed: Option<unsafe extern "C" fn(context: *mut c_void)>,
}

/// One audio source (`OpAraSource` in C).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct OpAraSource {
    /// `sizeof(OpAraSource)`.
    pub struct_size: u32,
    /// [`SOURCE_READABLE`], [`SOURCE_DEACTIVATED`].
    pub flags: u32,
    /// The glue's key, unique in the process.
    pub key: u64,
    /// The host's persistent ID, NUL-terminated UTF-8.
    pub persistent_id: *const c_char,
    /// The host's name, or NULL.
    pub name: *const c_char,
    /// Samples per second.
    pub sample_rate: f64,
    /// Length in samples.
    pub sample_count: i64,
    /// Channel count.
    pub channels: u32,
    /// Reserved, 0.
    pub reserved: u32,
}

/// One playback region (`OpAraRegion` in C). Times in seconds.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct OpAraRegion {
    /// `sizeof(OpAraRegion)`.
    pub struct_size: u32,
    /// `REGION_*` flags.
    pub flags: u32,
    /// The glue's key, unique in the process.
    pub key: u64,
    /// Its source's key.
    pub source: u64,
    /// Its region sequence's key, 0 for none.
    pub sequence: u64,
    /// Start in the song (playback time).
    pub start_in_song: f64,
    /// Duration in the song.
    pub duration_in_song: f64,
    /// Start in the source (modification time).
    pub start_in_source: f64,
    /// Duration in the source.
    pub duration_in_source: f64,
    /// The host's name, or NULL.
    pub name: *const c_char,
}

fn guard(f: impl FnOnce()) {
    let _ = catch_unwind(AssertUnwindSafe(f));
}

/// # Safety
/// `text` is null or a NUL-terminated string.
unsafe fn text(text: *const c_char) -> Option<String> {
    (!text.is_null()).then(|| unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned())
}

/// # Safety
/// `items` is null or holds `count` values.
unsafe fn keys<'a>(items: *const u64, count: usize) -> Option<&'a [u64]> {
    match (items.is_null(), count) {
        (_, 0) => Some(&[]),
        (true, _) => None,
        (false, n) => Some(unsafe { std::slice::from_raw_parts(items, n) }),
    }
}

/// The glue's [`OpAraHost`] as the model's host. The context and the function
/// pointers stay valid until the document is closed (the glue's promise).
struct CHost {
    context: usize,
    read: Option<OpAraRead>,
    data_changed: Option<unsafe extern "C" fn(*mut c_void)>,
}

impl entry::Host for CHost {
    fn read(&self, source: SourceKey, start: u64, out: &mut [&mut [f32]]) -> bool {
        let Some(read) = self.read else { return false };
        let frames = out.first().map_or(0, |c| c.len());
        let (Ok(start), Ok(frames), Ok(channels)) = (i64::try_from(start), i64::try_from(frames), u32::try_from(out.len())) else {
            return false;
        };
        let ptrs: Vec<*mut f32> = out.iter_mut().map(|c| c.as_mut_ptr()).collect();
        unsafe { read(self.context as *mut c_void, source.0, start, frames, channels, ptrs.as_ptr()) == 1 }
    }

    fn data_changed(&self) {
        if let Some(changed) = self.data_changed {
            unsafe { changed(self.context as *mut c_void) };
        }
    }
}

/// `op_ara_document`: [`DOCUMENT_OPEN`] (with `host`, which may be NULL: no
/// reads, no change notices), [`DOCUMENT_CLOSE`], [`EDIT_BEGIN`], [`EDIT_END`].
/// Other values are ignored.
///
/// # Safety
/// `host` is null, or a structure that starts with its size: a shorter one than
/// [`OpAraHost`] is ignored; a whole one's context and functions stay valid until
/// [`DOCUMENT_CLOSE`].
pub unsafe extern "C" fn document_event(document: u64, what: u32, host: *const OpAraHost) {
    guard(|| {
        let doc = DocumentKey(document);
        match what {
            DOCUMENT_OPEN => {
                let host = unsafe { whole(host) }
                    .map(|h| Arc::new(CHost { context: h.context as usize, read: h.read, data_changed: h.data_changed }) as Arc<dyn entry::Host>);
                entry::open(doc, host);
            }
            DOCUMENT_CLOSE => entry::close(doc),
            EDIT_BEGIN => entry::editing(doc, true),
            EDIT_END => entry::editing(doc, false),
            _ => {}
        }
    })
}

/// `op_ara_source`: [`SET`], [`SAMPLES`] or [`REMOVE`] for one source. A NULL
/// or short struct, or another value, is ignored.
///
/// # Safety
/// `source` is null, or a structure that starts with its size: a shorter one than
/// [`OpAraSource`] is ignored; a whole one's strings are null or NUL-terminated.
pub unsafe extern "C" fn source_event(document: u64, what: u32, source: *const OpAraSource) {
    guard(|| {
        let Some(s) = (unsafe { whole(source) }) else { return };
        let doc = DocumentKey(document);
        match what {
            SET => entry::source_set(
                doc,
                entry::SourceFields {
                    key: s.key,
                    persistent_id: unsafe { text(s.persistent_id) }.unwrap_or_default(),
                    name: unsafe { text(s.name) },
                    sample_rate: s.sample_rate,
                    sample_count: u64::try_from(s.sample_count).unwrap_or(0),
                    channels: s.channels,
                    samples_readable: s.flags & SOURCE_READABLE != 0,
                    deactivated: s.flags & SOURCE_DEACTIVATED != 0,
                },
            ),
            SAMPLES => entry::source_samples(doc, s.key, s.flags & SOURCE_READABLE != 0),
            REMOVE => entry::source_remove(doc, s.key),
            _ => {}
        }
    })
}

/// `op_ara_region`: [`SET`] or [`REMOVE`] for one region. A NULL or short
/// struct, or another value, is ignored.
///
/// # Safety
/// `region` is null, or a structure that starts with its size: a shorter one than
/// [`OpAraRegion`] is ignored; a whole one's name is null or NUL-terminated.
pub unsafe extern "C" fn region_event(document: u64, what: u32, region: *const OpAraRegion) {
    guard(|| {
        let Some(r) = (unsafe { whole(region) }) else { return };
        let doc = DocumentKey(document);
        match what {
            SET => entry::region_set(
                doc,
                entry::RegionFields {
                    key: r.key,
                    source: r.source,
                    sequence: r.sequence,
                    start_in_song: r.start_in_song,
                    duration_in_song: r.duration_in_song,
                    start_in_source: r.start_in_source,
                    duration_in_source: r.duration_in_source,
                    time_stretch: r.flags & REGION_TIME_STRETCH != 0,
                    stretch_follows_tempo: r.flags & REGION_STRETCH_FOLLOWS_TEMPO != 0,
                    fade_at_head: r.flags & REGION_FADE_AT_HEAD != 0,
                    fade_at_tail: r.flags & REGION_FADE_AT_TAIL != 0,
                    name: unsafe { text(r.name) },
                },
            ),
            REMOVE => entry::region_remove(doc, r.key),
            _ => {}
        }
    })
}

/// `op_ara_link_new`: a link for one instance; the glue holds it until
/// [`link_free`]. Never 0 (0 only if the call failed).
pub extern "C" fn link_new() -> u64 {
    catch_unwind(entry::link_new).unwrap_or(0)
}

/// `op_ara_link_free`: the glue lets go of its link; the plugin's clones keep
/// working. An id that is not live is ignored.
pub extern "C" fn link_free(link: u64) {
    guard(|| entry::link_free(link))
}

/// `op_ara_link_bind`: the instance of `link` was bound to `document` with
/// ARA's `known` and `assigned` role flags.
pub extern "C" fn link_bind(link: u64, document: u64, known: u32, assigned: u32) {
    guard(|| entry::link_bind(link, DocumentKey(document), known, assigned))
}

/// `op_ara_link_assign`: the regions (and, for [`ROLE_EDITOR`], the region
/// sequences) of `role` for the instance of `link` are now these. An unknown
/// role, or a NULL array with a non-zero count, is ignored.
///
/// # Safety
/// `regions` holds `region_count` keys and `sequences` `sequence_count` (each
/// may be NULL when its count is 0).
pub unsafe extern "C" fn link_assign(link: u64, role: u32, regions: *const u64, region_count: usize, sequences: *const u64, sequence_count: usize) {
    guard(|| {
        let role = match role {
            ROLE_PLAYBACK => Role::PlaybackRenderer,
            ROLE_EDITOR => Role::EditorRenderer,
            ROLE_VIEW => Role::EditorView,
            _ => return,
        };
        let (Some(regions), Some(sequences)) = (unsafe { keys(regions, region_count) }, unsafe { keys(sequences, sequence_count) }) else { return };
        entry::link_assign(link, role, regions, sequences);
    })
}

/// `op_ara_archive_store`: writes the plugin's data for the host's
/// `storeObjectsToArchive` through `write`: the document's section with
/// [`ARCHIVE_DOCUMENT`] (empty when there is no document data), and the data of
/// each of `sources`. Nothing to store writes nothing (an empty archive) and
/// returns 1. Returns 0 for an unknown
/// document, an archive over the size limit, no `write`, or a `write` that
/// failed.
///
/// # Safety
/// `sources` holds `count` keys (NULL when 0); `write` is called with `context`.
pub unsafe extern "C" fn archive_store(document: u64, flags: u32, sources: *const u64, count: usize, write: Option<OpAraWrite>, context: *mut c_void) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(sources) = (unsafe { keys(sources, count) }) else { return 0 };
        let sources: Vec<SourceKey> = sources.iter().map(|&k| SourceKey(k)).collect();
        let Some(bytes) = entry::store(DocumentKey(document), flags & ARCHIVE_DOCUMENT != 0, &sources) else { return 0 };
        if bytes.is_empty() {
            return 1;
        }
        match write {
            Some(write) => u32::from(unsafe { write(context, bytes.as_ptr(), bytes.len()) } == 1),
            None => 0,
        }
    }))
    .unwrap_or(0)
}

/// `op_ara_archive_restore`: restores the plugin's data from the host's
/// archive for `restoreObjectsFromArchive`: the document data with
/// [`ARCHIVE_DOCUMENT`] when the archive has the document's section, and each
/// archived source onto the source `map` names (0: skipped). Returns 1, or 0 with nothing restored for an unknown
/// document, a NULL `data` with a non-zero `size`, or an archive that is
/// damaged, truncated, too large or from a newer SDK. `size` 0 is an archive
/// with no data (what a plugin without data always wrote).
///
/// # Safety
/// `data` holds `size` bytes; `map` is called with `context` and a
/// NUL-terminated persistent ID valid for the call.
pub unsafe extern "C" fn archive_restore(document: u64, flags: u32, data: *const u8, size: usize, map: Option<OpAraMap>, context: *mut c_void) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if size > MAX_ARCHIVE || (data.is_null() && size > 0) {
            return 0;
        }
        let bytes = if size == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(data, size) } };
        let mut lookup = |id: &str| -> Option<SourceKey> {
            let map = map?;
            let id = CString::new(id).ok()?;
            let key = unsafe { map(context, id.as_ptr()) };
            (key != 0).then_some(SourceKey(key))
        };
        u32::from(entry::restore(DocumentKey(document), flags & ARCHIVE_DOCUMENT != 0, bytes, &mut lookup))
    }))
    .unwrap_or(0)
}
