//! Shell ABI 11, the ARA calls: what `native/ara` calls on the host's ARA model
//! thread to keep the plugin's model of the document, bind an instance, and
//! store and restore the plugin's data in the ARA archive. Driven through the
//! same functions `export_shell!` exports (`openplugin_host::ara`), with a fake
//! glue written here in place of the C++ one.

use std::ffi::{c_char, c_void, CStr};
use std::sync::{Arc, Mutex};

use openplugin_core::ara::{Event, Link, Role, SourceKey};
use openplugin_core::{Category, ParamInfo, Plugin, PluginInfo, Unit};
use openplugin_host::ara::*;
use openplugin_host::shell::{self, ShellInstance};

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", 0.0, 100.0, 0.0, Unit::None)];
static INFO: PluginInfo = PluginInfo::new("com.opengrid.test.ara", "Ara Probe", "OpenGrid", "0.0.1", Category::Utility, &PARAMS);

/// The link each engine was handed, by the engine's id.
static HANDED: Mutex<Vec<(u32, Link)>> = Mutex::new(Vec::new());

#[derive(Default)]
struct Probe {
    id: u32,
}

impl Plugin for Probe {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id == "gain" {
            self.id = value as u32;
        }
        id == "gain"
    }
    fn param(&self, id: &str) -> Option<f32> {
        (id == "gain").then_some(self.id as f32)
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
    fn set_ara(&mut self, link: Link) {
        HANDED.lock().unwrap().push((self.id, link));
    }
}

/// The fake glue's side of one document: its sources' samples and what it heard.
struct Glue {
    samples: Vec<(u64, Vec<f32>)>,
    changed: u32,
    archive: Vec<u8>,
    mapping: Vec<(String, u64)>,
}

unsafe extern "C" fn glue_read(context: *mut c_void, source: u64, start: i64, frames: i64, channels: u32, out: *const *mut f32) -> u32 {
    let glue = unsafe { &*(context as *const Mutex<Glue>) };
    let glue = glue.lock().unwrap();
    let Some((_, data)) = glue.samples.iter().find(|(k, _)| *k == source) else { return 0 };
    for c in 0..channels as usize {
        let dst = unsafe { std::slice::from_raw_parts_mut(*out.add(c), frames as usize) };
        dst.copy_from_slice(&data[start as usize..(start + frames) as usize]);
    }
    1
}

unsafe extern "C" fn glue_changed(context: *mut c_void) {
    let glue = unsafe { &*(context as *const Mutex<Glue>) };
    glue.lock().unwrap().changed += 1;
}

unsafe extern "C" fn glue_write(context: *mut c_void, data: *const u8, size: usize) -> u32 {
    let glue = unsafe { &*(context as *const Mutex<Glue>) };
    glue.lock().unwrap().archive = unsafe { std::slice::from_raw_parts(data, size) }.to_vec();
    1
}

unsafe extern "C" fn glue_refuse(_: *mut c_void, _: *const u8, _: usize) -> u32 {
    0
}

unsafe extern "C" fn glue_map(context: *mut c_void, id: *const c_char) -> u64 {
    let glue = unsafe { &*(context as *const Mutex<Glue>) };
    let id = unsafe { CStr::from_ptr(id) }.to_str().unwrap();
    glue.lock().unwrap().mapping.iter().find(|(p, _)| p == id).map_or(0, |(_, k)| *k)
}

fn host_of(glue: &Arc<Mutex<Glue>>) -> OpAraHost {
    OpAraHost {
        struct_size: std::mem::size_of::<OpAraHost>() as u32,
        reserved: 0,
        context: Arc::as_ptr(glue) as *mut c_void,
        read: Some(glue_read),
        data_changed: Some(glue_changed),
    }
}

fn source(key: u64, id: &CStr, flags: u32) -> OpAraSource {
    OpAraSource {
        struct_size: std::mem::size_of::<OpAraSource>() as u32,
        flags,
        key,
        persistent_id: id.as_ptr(),
        name: c"Clip".as_ptr(),
        sample_rate: 48_000.0,
        sample_count: 8,
        channels: 1,
        reserved: 0,
    }
}

fn region(key: u64, source: u64, song: f64) -> OpAraRegion {
    OpAraRegion {
        struct_size: std::mem::size_of::<OpAraRegion>() as u32,
        flags: REGION_TIME_STRETCH | REGION_FADE_AT_TAIL,
        key,
        source,
        sequence: 1,
        start_in_song: song,
        duration_in_song: 0.5,
        start_in_source: 0.0,
        duration_in_source: 0.25,
        name: std::ptr::null(),
    }
}

fn engine(id: u32) -> *mut ShellInstance {
    let instance = shell::create::<Probe>(48_000.0, 64, 2);
    assert!(!instance.is_null());
    unsafe {
        assert_eq!(shell::set_plain(instance, 0, id as f32), 1);
        shell::reset(instance);
    }
    instance
}

fn handed(id: u32) -> Option<Link> {
    HANDED.lock().unwrap().iter().rev().find(|(e, _)| *e == id).map(|(_, l)| l.clone())
}

/// A document filled through the C calls, an instance bound and handed to two
/// engines in turn (as a VST3 shell makes a new engine at each activation), the
/// model read back through the plugin's link.
#[test]
fn the_glue_feeds_the_model_and_binds_the_instance() {
    const DOC: u64 = 0xC0DE_0001;
    let glue = Arc::new(Mutex::new(Glue { samples: vec![(1, (0..8).map(|i| i as f32).collect())], changed: 0, archive: Vec::new(), mapping: Vec::new() }));
    let host = host_of(&glue);
    unsafe {
        document_event(DOC, DOCUMENT_OPEN, &host);
        document_event(DOC, EDIT_BEGIN, std::ptr::null());
        source_event(DOC, SET, &source(1, c"take-1", 0));
        region_event(DOC, SET, &region(2, 1, 1.0));
        document_event(DOC, EDIT_END, std::ptr::null());
    }
    let link = link_new();
    assert_ne!(link, 0);
    link_bind(link, DOC, ROLE_PLAYBACK | ROLE_EDITOR | ROLE_VIEW, ROLE_PLAYBACK);
    let first = engine(7);
    assert_eq!(unsafe { shell::set_ara_link(first, link) }, 1);
    let plugin_link = handed(7).expect("the engine's plugin got the link");
    let heard = Arc::new(Mutex::new(Vec::new()));
    let sink = heard.clone();
    plugin_link.set_listener(move |_, e| sink.lock().unwrap().push(e.clone()));

    // The region and its source as the plugin reads them.
    let doc = plugin_link.document().unwrap();
    let r = doc.region(openplugin_core::ara::RegionKey(2)).unwrap();
    assert_eq!((r.source, r.start_in_song, r.duration_in_song, r.duration_in_source), (SourceKey(1), 1.0, 0.5, 0.25));
    assert!(r.time_stretch && r.fade_at_tail && !r.fade_at_head && !r.stretch_follows_tempo && r.name.is_none());
    let s = doc.source(SourceKey(1)).unwrap();
    assert_eq!((s.persistent_id.as_str(), s.name.as_deref(), s.channels, s.sample_count), ("take-1", Some("Clip"), 1, 8));
    assert!(plugin_link.roles().playback_renderer && !plugin_link.roles().editor_renderer);

    // The renderer's regions, then sample access and a read through the glue.
    let assigned = [2u64];
    unsafe { link_assign(link, ROLE_PLAYBACK, assigned.as_ptr(), 1, std::ptr::null(), 0) };
    assert_eq!(plugin_link.regions(Role::PlaybackRenderer).len(), 1);
    let mut out = [0.0f32; 3];
    assert!(!plugin_link.read_audio(SourceKey(1), 2, &mut [&mut out]), "access not enabled yet");
    unsafe { source_event(DOC, SAMPLES, &source(1, c"take-1", SOURCE_READABLE)) };
    assert!(plugin_link.read_audio(SourceKey(1), 2, &mut [&mut out]));
    assert_eq!(out, [2.0, 3.0, 4.0]);

    // A new engine for the same instance gets the same link.
    unsafe { shell::destroy(first) };
    let second = engine(8);
    assert_eq!(unsafe { shell::set_ara_link(second, link) }, 1);
    assert!(handed(8).unwrap().same_as(&plugin_link));

    // Moves and removals reach the listener.
    unsafe {
        document_event(DOC, EDIT_BEGIN, std::ptr::null());
        region_event(DOC, SET, &region(2, 1, 3.0));
        document_event(DOC, EDIT_END, std::ptr::null());
        link_assign(link, ROLE_PLAYBACK, std::ptr::null(), 0, std::ptr::null(), 0);
    }
    assert_eq!(plugin_link.document().unwrap().region(openplugin_core::ara::RegionKey(2)).unwrap().start_in_song, 3.0);
    assert!(plugin_link.regions(Role::PlaybackRenderer).is_empty());
    assert_eq!(
        heard.lock().unwrap().as_slice(),
        [
            Event::Assigned(Role::PlaybackRenderer),
            Event::SourceSamples(SourceKey(1)),
            Event::EditBegan,
            Event::RegionChanged(openplugin_core::ara::RegionKey(2)),
            Event::EditEnded,
            Event::Assigned(Role::PlaybackRenderer),
        ]
    );

    // Hostile calls: NULL or short structs, unknown values and links, are ignored.
    unsafe {
        source_event(DOC, SET, std::ptr::null());
        let mut short = source(9, c"x", 0);
        short.struct_size = 8;
        source_event(DOC, SET, &short);
        region_event(DOC, 99, &region(9, 1, 0.0));
        document_event(DOC, 99, std::ptr::null());
        link_assign(link, 99, assigned.as_ptr(), 1, std::ptr::null(), 0);
        link_assign(0xDEAD, ROLE_PLAYBACK, std::ptr::null(), 5, std::ptr::null(), 0);
        assert_eq!(shell::set_ara_link(second, 0xDEAD_BEEF), 0);
        assert_eq!(shell::set_ara_link(std::ptr::null_mut(), link), 0);
    }
    assert!(plugin_link.document().unwrap().source(SourceKey(9)).is_none());

    unsafe {
        shell::destroy(second);
        document_event(DOC, DOCUMENT_CLOSE, std::ptr::null());
    }
    assert!(plugin_link.document().is_none());
    assert_eq!(heard.lock().unwrap().last(), Some(&Event::Closed));
    // The instance goes: the glue frees its link, which drops the listener; the plugin's
    // clone stays usable.
    link_free(link);
    assert_eq!(Arc::strong_count(&heard), 1, "the listener is gone");
    assert!(plugin_link.document().is_none());
}

/// The archive through the C calls: written once through the glue's writer,
/// restored onto mapped sources in a new document, refused whole when damaged.
#[test]
fn the_archive_goes_through_the_glue() {
    const DOC: u64 = 0xC0DE_0002;
    const DOC2: u64 = 0xC0DE_0003;
    let glue = Arc::new(Mutex::new(Glue { samples: Vec::new(), changed: 0, archive: Vec::new(), mapping: Vec::new() }));
    let host = host_of(&glue);
    let ctx = Arc::as_ptr(&glue) as *mut c_void;
    unsafe {
        document_event(DOC, DOCUMENT_OPEN, &host);
        source_event(DOC, SET, &source(11, c"take-a", 0));
        source_event(DOC, SET, &source(12, c"take-b", 0));
    }
    let link = link_new();
    link_bind(link, DOC, 0, 0);
    let plugin = openplugin_core::ara::entry::link(link).unwrap();
    // Nothing stored: an empty archive, and the writer is not called; with the
    // document data asked for, its (empty) section is written.
    let both = [11u64, 12];
    assert_eq!(unsafe { archive_store(DOC, 0, both.as_ptr(), 2, Some(glue_refuse), ctx) }, 1);
    assert_eq!(unsafe { archive_store(DOC, ARCHIVE_DOCUMENT, both.as_ptr(), 2, Some(glue_write), ctx) }, 1);
    assert_eq!(glue.lock().unwrap().archive.len(), 28, "the container with one empty section");
    assert!(plugin.set_document_data(b"settings".to_vec()));
    assert!(plugin.set_source_data(SourceKey(11), vec![1, 2, 3, 4]));
    assert_eq!(glue.lock().unwrap().changed, 2, "notifyDocumentDataChanged for each change");
    assert_eq!(unsafe { archive_store(DOC, ARCHIVE_DOCUMENT, both.as_ptr(), 2, Some(glue_write), ctx) }, 1);
    let archive = glue.lock().unwrap().archive.clone();
    assert_eq!(&archive[..4], b"OPAR");
    // A writer that fails, no writer, or an unknown document: 0.
    assert_eq!(unsafe { archive_store(DOC, ARCHIVE_DOCUMENT, both.as_ptr(), 2, Some(glue_refuse), ctx) }, 0);
    assert_eq!(unsafe { archive_store(DOC, ARCHIVE_DOCUMENT, both.as_ptr(), 2, None, ctx) }, 0);
    assert_eq!(unsafe { archive_store(0xBAD, ARCHIVE_DOCUMENT, both.as_ptr(), 2, Some(glue_write), ctx) }, 0);
    assert_eq!(unsafe { archive_store(DOC, 0, std::ptr::null(), 3, Some(glue_write), ctx) }, 0, "NULL sources with a count");

    // The session again: new keys; the host maps take-a onto source 21.
    unsafe {
        document_event(DOC2, DOCUMENT_OPEN, &host);
        document_event(DOC2, EDIT_BEGIN, std::ptr::null());
        source_event(DOC2, SET, &source(21, c"take-a", 0));
    }
    glue.lock().unwrap().mapping = vec![("take-a".to_string(), 21)];
    let link2 = link_new();
    link_bind(link2, DOC2, 0, 0);
    let fresh = openplugin_core::ara::entry::link(link2).unwrap();
    let mut damaged = archive.clone();
    let at = damaged.len() - 9;
    damaged[at] ^= 0x40;
    unsafe {
        assert_eq!(archive_restore(DOC2, ARCHIVE_DOCUMENT, damaged.as_ptr(), damaged.len(), Some(glue_map), ctx), 0);
        assert_eq!(archive_restore(DOC2, ARCHIVE_DOCUMENT, archive.as_ptr(), archive.len() - 1, Some(glue_map), ctx), 0);
        assert_eq!(archive_restore(DOC2, ARCHIVE_DOCUMENT, std::ptr::null(), 10, Some(glue_map), ctx), 0);
        assert!(fresh.document().unwrap().data().is_none(), "nothing from a refused archive");
        assert_eq!(archive_restore(DOC2, ARCHIVE_DOCUMENT, archive.as_ptr(), archive.len(), Some(glue_map), ctx), 1);
        // An empty archive (a plugin without data wrote one) is fine.
        assert_eq!(archive_restore(DOC2, 0, std::ptr::null(), 0, None, ctx), 1);
        document_event(DOC2, EDIT_END, std::ptr::null());
    }
    let doc = fresh.document().unwrap();
    assert_eq!(doc.data(), Some(&b"settings"[..]));
    assert_eq!(doc.source_data(SourceKey(21)), Some(&[1u8, 2, 3, 4][..]));
    // Without a map nothing is restored onto a source.
    unsafe {
        assert_eq!(archive_restore(DOC2, 0, archive.as_ptr(), archive.len(), None, ctx), 1);
    }
    link_free(link);
    link_free(link2);
    drop((plugin, fresh));
    unsafe {
        document_event(DOC, DOCUMENT_CLOSE, std::ptr::null());
        document_event(DOC2, DOCUMENT_CLOSE, std::ptr::null());
    }
}

/// A structure shorter than this ABI's (an older caller's) is ignored, read no further than its
/// leading size: each prefix here is all there is of it, aligned as the structure. The bridge reads
/// `struct_size` through the raw pointer and makes no reference to a whole structure before its
/// size says it is there (an interpreter that checks references, such as Miri, shows the
/// difference; a plain run shows the behaviour).
#[test]
fn short_structures_are_ignored() {
    use std::alloc::{alloc_zeroed, dealloc, Layout};
    const DOC: u64 = 0xC0DE_0004;
    // An 8-byte prefix: the size it claims, then its flags.
    fn prefix<T>(claims: u32, flags: u32) -> (*mut u8, Layout) {
        let layout = Layout::from_size_align(8, std::mem::align_of::<T>()).unwrap();
        let at = unsafe { alloc_zeroed(layout) };
        assert!(!at.is_null());
        unsafe {
            at.cast::<u32>().write(claims);
            at.cast::<u32>().add(1).write(flags);
        }
        (at, layout)
    }
    let (host, host_layout) = prefix::<OpAraHost>(8, 0);
    let (src, src_layout) = prefix::<OpAraSource>(8, SOURCE_READABLE);
    let (reg, reg_layout) = prefix::<OpAraRegion>(8, 0);
    unsafe {
        document_event(DOC, DOCUMENT_OPEN, host.cast::<OpAraHost>());
        source_event(DOC, SET, src.cast::<OpAraSource>());
        region_event(DOC, SET, reg.cast::<OpAraRegion>());
    }
    let id = link_new();
    link_bind(id, DOC, ROLE_PLAYBACK, ROLE_PLAYBACK);
    let link = openplugin_core::ara::entry::link(id).expect("a link");
    let doc = link.document().expect("the document opened, without a host");
    assert!(doc.sources().is_empty() && doc.regions().is_empty(), "short structures change nothing");
    // Whole ones do, afterwards.
    unsafe {
        source_event(DOC, SET, &source(1, c"take-1", SOURCE_READABLE));
        region_event(DOC, SET, &region(2, 1, 0.0));
    }
    let doc = link.document().unwrap();
    assert_eq!((doc.sources().len(), doc.regions().len()), (1, 1));
    // No host: reading fails cleanly.
    let mut out = [0.0f32; 4];
    assert!(!link.read_audio(SourceKey(1), 0, &mut [&mut out[..]]));
    link_free(id);
    unsafe {
        document_event(DOC, DOCUMENT_CLOSE, std::ptr::null());
        dealloc(host, host_layout);
        dealloc(src, src_layout);
        dealloc(reg, reg_layout);
    }
}
