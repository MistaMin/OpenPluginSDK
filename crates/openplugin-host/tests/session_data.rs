//! Session data ([`openplugin_core::session_data`]) through the library the native shells call: it
//! travels in the chunk field of a parameters-only plugin's state, loads without calling the plugin,
//! skips no block, reaches every engine before its first block, and leaves the parameters alone
//! when a record is missing or damaged. Also the C calls a shell uses (ABI 12).

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use openplugin_core::session_data::{encode_record, MAX_SESSION_DATA, RECORD_MAGIC, RECORD_VERSION};
use openplugin_core::{decode_session, encode_params, join_session, split_session};
use openplugin_core::{Category, ParamInfo, Plugin, PluginInfo, SessionData, Unit};
use openplugin_host::{shell, HostSession};

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", -24.0, 24.0, -6.0, Unit::Db)];
static INFO: PluginInfo = PluginInfo::new("com.example.session-data", "Session Data", "Test", "0.1.0", Category::Utility, &PARAMS)
    .with_url("https://example.com")
    .with_email("a@b.c");

/// A parameters-only gain that keeps its session data and notes, at its first block, the
/// generation of the data it holds (`u64::MAX`: none), as the audio thread may read it.
struct Keeper {
    gain_db: f32,
    data: Option<SessionData>,
    first_block: Arc<AtomicU64>,
    blocks: u64,
}

impl Default for Keeper {
    fn default() -> Self {
        Self { gain_db: 0.0, data: None, first_block: Arc::new(AtomicU64::new(u64::MAX - 1)), blocks: 0 }
    }
}

impl Plugin for Keeper {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id != "gain" {
            return false;
        }
        self.gain_db = PARAMS[0].clamp(value);
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        (id == "gain").then_some(self.gain_db)
    }
    fn state_is_parameters_only(&self) -> bool {
        true
    }
    fn set_session_data(&mut self, data: SessionData) {
        self.data = Some(data);
    }
    fn process(&mut self, buffers: &mut [&mut [f32]], frames: usize) {
        if self.blocks == 0 {
            self.first_block.store(self.data.as_ref().map_or(u64::MAX, SessionData::generation), Ordering::Relaxed);
        }
        self.blocks += 1;
        let gain = 10f32.powf(self.gain_db / 20.0);
        for channel in buffers.iter_mut() {
            for x in channel[..frames].iter_mut() {
                *x *= gain;
            }
        }
    }
}

const BLOCK: usize = 64;

fn engine(plugin: Keeper, data: Option<&SessionData>) -> HostSession {
    let engine = HostSession::new(Box::new(plugin), 48_000.0, BLOCK, 2).unwrap();
    if let Some(data) = data {
        assert!(engine.set_session_data(data.clone()));
    }
    engine
}

/// 200 blocks of a fixed signal, the left channel's bits.
fn render(engine: &HostSession) -> Vec<u32> {
    let mut out = Vec::new();
    for block in 0..200 {
        let mut l: Vec<f32> = (0..BLOCK).map(|i| ((block * BLOCK + i) as f32 * 0.01).sin()).collect();
        let mut r = l.clone();
        assert!(engine.process_stereo(&mut l, &mut r));
        out.extend(l.iter().map(|x| x.to_bits()));
    }
    out
}

#[test]
fn session_data_round_trips_with_the_parameters() {
    let data_a = SessionData::new();
    let a = engine(Keeper::default(), Some(&data_a));
    assert!(a.store_param(0, 3.5));
    assert!(data_a.set(b"folder=/stems;key=7f3a"));
    let bytes = a.save_bytes().unwrap();
    // The record sits in the chunk field of the envelope a parameters-only plugin already writes.
    let session = decode_session(&INFO, &bytes).unwrap();
    assert_eq!(session.values, [3.5]);
    assert_eq!(session.chunk, encode_record(b"folder=/stems;key=7f3a"));

    let data_b = SessionData::new();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let _listening = {
        let heard = Arc::clone(&heard);
        data_b.on_load(move |bytes| heard.lock().unwrap().push(bytes.to_vec()))
    };
    let b = engine(Keeper::default(), Some(&data_b));
    assert!(b.load_bytes(&bytes));
    assert_eq!(b.load_param(0), 3.5);
    assert_eq!(&*data_b.get(), b"folder=/stems;key=7f3a");
    assert_eq!(*heard.lock().unwrap(), vec![b"folder=/stems;key=7f3a".to_vec()]);
    assert!(!data_b.take_changed(), "a load does not tell the host the session changed");
    assert_eq!(b.save_bytes().unwrap(), bytes, "saved again byte for byte");
}

#[test]
fn without_data_the_state_is_what_it_was_and_an_older_build_ignores_the_data() {
    // An engine that never sets data writes the bytes a build before session data wrote.
    let plain = engine(Keeper::default(), Some(&SessionData::new()));
    assert!(plain.store_param(0, -2.0));
    let old = plain.save_bytes().unwrap();
    let before = engine(Keeper::default(), None);
    assert!(before.store_param(0, -2.0));
    assert_eq!(old, before.save_bytes().unwrap());

    // A session saved before session data existed loads with none.
    let data = SessionData::new();
    assert!(data.set(b"stale"));
    let loader = engine(Keeper::default(), Some(&data));
    assert!(loader.load_bytes(&old));
    assert!(data.get().is_empty());
    assert_eq!(loader.load_param(0), -2.0);

    // An older build (no session data at all) loads a session saved with data: parameters right.
    let with = SessionData::new();
    let saver = engine(Keeper::default(), Some(&with));
    assert!(saver.store_param(0, 11.0));
    assert!(with.set(b"x"));
    let new = saver.save_bytes().unwrap();
    let older = engine(Keeper::default(), None);
    assert!(older.load_bytes(&new));
    assert_eq!(older.load_param(0), 11.0);
    assert_eq!(older.save_bytes().unwrap().len() + encode_record(b"x").len(), new.len(), "its own save drops the record");
}

/// A later build of the plugin [`Keeper`] that has a chunk of its own (`GRN1`): it refuses any
/// other chunk, as ST-6 asks, and counts the calls of `load_state`.
struct Grown {
    gain: f32,
    loads: Arc<AtomicUsize>,
}

impl Plugin for Grown {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id != "gain" {
            return false;
        }
        self.gain = PARAMS[0].clamp(value);
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        (id == "gain").then_some(self.gain)
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
    fn save_state(&mut self) -> Option<Vec<u8>> {
        Some(b"GRN1".to_vec())
    }
    fn load_state(&mut self, data: &[u8]) -> bool {
        self.loads.fetch_add(1, Ordering::SeqCst);
        data == b"GRN1"
    }
}

#[test]
fn a_plugin_that_gets_a_chunk_later_opens_its_old_sessions() {
    // An earlier build, without a chunk, saved its parameters and its session data.
    let data_old = SessionData::new();
    let old = engine(Keeper::default(), Some(&data_old));
    assert!(old.store_param(0, 4.5));
    assert!(data_old.set(b"folder=/stems;key=7"));
    let bytes = old.save_bytes().unwrap();
    // The later build has a chunk: the old session opens, its parameters load, and the record goes
    // to the SDK's copy rather than to `load_state`, which would refuse it and the whole session.
    let loads = Arc::new(AtomicUsize::new(0));
    let data_new = SessionData::new();
    let new = HostSession::new(Box::new(Grown { gain: -6.0, loads: Arc::clone(&loads) }), 48_000.0, BLOCK, 2).unwrap();
    assert!(new.set_session_data(data_new.clone()));
    assert!(new.load_bytes(&bytes), "the old session opens");
    assert_eq!(new.load_param(0), 4.5);
    assert_eq!(loads.load(Ordering::SeqCst), 0, "load_state was not handed the record");
    assert_eq!(&*data_new.get(), b"folder=/stems;key=7", "the earlier build's data is there to take over");
    // Its own sessions still go to load_state.
    let own = new.save_bytes().unwrap();
    assert!(new.load_bytes(&own));
    assert_eq!(loads.load(Ordering::SeqCst), 1);
}

#[test]
fn damaged_records_leave_the_data_empty_and_the_parameters_loaded() {
    let plane = encode_params(&INFO, &[5.0]);
    let good = encode_record(b"hello");
    let mut cases: Vec<Vec<u8>> = (1..good.len()).map(|cut| good[..cut].to_vec()).collect();
    let mut magic = good.clone();
    magic[1] ^= 0xFF;
    let mut version = good.clone();
    version[4] = 9;
    let mut lying = good.clone();
    lying[6..10].copy_from_slice(&u32::MAX.to_le_bytes());
    let mut over = RECORD_MAGIC.to_vec();
    over.extend_from_slice(&RECORD_VERSION.to_le_bytes());
    over.extend_from_slice(&((MAX_SESSION_DATA + 1) as u32).to_le_bytes());
    over.extend(std::iter::repeat_n(1u8, MAX_SESSION_DATA + 1));
    cases.extend([magic, version, lying, over, vec![0xFF; 4096], b"not a record".to_vec()]);
    for (i, chunk) in cases.iter().enumerate() {
        let data = SessionData::new();
        assert!(data.set(b"before"));
        let e = engine(Keeper::default(), Some(&data));
        assert!(e.load_bytes(&join_session(&plane, chunk)), "case {i}: the state was refused");
        assert_eq!(e.load_param(0), 5.0, "case {i}");
        assert!(data.get().is_empty(), "case {i}: a damaged record left data");
    }
    // A damaged envelope is still refused whole: nothing changes, the data included.
    let data = SessionData::new();
    assert!(data.set(b"kept"));
    let e = engine(Keeper::default(), Some(&data));
    let before = e.load_param(0);
    let whole = join_session(&plane, &good);
    assert!(!e.load_bytes(&whole[..whole.len() - 1]));
    assert_eq!(&*data.get(), b"kept");
    assert_eq!(e.load_param(0), before);
}

#[test]
fn saves_and_loads_with_session_data_during_playback_never_skip_a_block() {
    let reference = render(&engine(Keeper::default(), None));
    let data = SessionData::new();
    let e = engine(Keeper::default(), Some(&data));
    let stop = AtomicBool::new(false);
    let rounds = AtomicU64::new(0);
    let differed = thread::scope(|scope| {
        let worker = scope.spawn(|| {
            while !stop.load(Ordering::Acquire) {
                let round = rounds.load(Ordering::Relaxed);
                assert!(data.set(format!("round {round}").as_bytes()));
                let bytes = e.save_bytes().unwrap();
                assert!(e.load_bytes(&bytes));
                rounds.fetch_add(1, Ordering::Release);
            }
        });
        // Whole passes until the other thread has saved and loaded beside them a few hundred
        // times (a loaded machine may start it late); every pass must equal an untouched run.
        let (mut passes, mut differed) = (0u32, None);
        while (passes < 2 || rounds.load(Ordering::Acquire) < 200) && !worker.is_finished() {
            if render(&e) != reference {
                differed = Some(passes);
                break;
            }
            passes += 1;
        }
        stop.store(true, Ordering::Release);
        worker.join().unwrap();
        differed
    });
    assert_eq!(differed, None, "a pass differed from an untouched run");
    assert!(rounds.into_inner() >= 200, "the other thread saved and loaded too rarely");
}

#[test]
fn every_engine_has_the_data_before_its_first_block() {
    let data = SessionData::new();
    assert!(data.set(b"set before the engine"));
    let generation = data.generation();
    for _ in 0..3 {
        // A new engine for the same instance, as a shell makes at each activation.
        let plugin = Keeper::default();
        let first = Arc::clone(&plugin.first_block);
        let e = engine(plugin, Some(&data));
        let (mut l, mut r) = ([0.5f32; BLOCK], [0.5f32; BLOCK]);
        assert!(e.process_stereo(&mut l, &mut r));
        assert_eq!(first.load(Ordering::Relaxed), generation, "the first block did not have the data");
    }
    assert_eq!(&*data.get(), b"set before the engine");
}

#[test]
fn compose_puts_the_data_held_now_into_a_kept_state() {
    let data = SessionData::new();
    let e = engine(Keeper::default(), Some(&data));
    assert!(e.store_param(0, 1.0));
    assert!(data.set(b"a"));
    let kept = e.save_bytes().unwrap();
    assert!(data.set(b"b"));
    let composed = shell::compose(&data, &kept);
    let session = decode_session(&INFO, &composed).unwrap();
    assert_eq!((session.values, session.chunk), (vec![1.0], encode_record(b"b")));
    // A bare plane gets the record too; empty data writes an empty chunk field.
    let bare = encode_params(&INFO, &[2.0]);
    assert_eq!(split_session(&shell::compose(&data, &bare)).unwrap().1, encode_record(b"b"));
    assert!(data.set(b""));
    assert_eq!(split_session(&shell::compose(&data, &kept)).unwrap().1, b"");
    // Not a state: unchanged. Data no engine described yet, or a plugin with a chunk: unchanged.
    assert_eq!(shell::compose(&data, b"garbage"), b"garbage");
    let fresh = SessionData::new();
    assert!(fresh.set(b"z"));
    assert_eq!(shell::compose(&fresh, &kept), kept);
    fresh.set_parameters_only(false);
    assert_eq!(shell::compose(&fresh, &kept), kept);
}

#[test]
fn the_c_calls_a_shell_uses() {
    unsafe {
        let data = shell::session_data_new();
        let a = shell::create::<Keeper>(48_000.0, 256, 2);
        assert!(!a.is_null());
        assert_eq!(shell::session_data_attach(a, data), 1);
        assert_eq!(shell::session_data_attach(a, std::ptr::null()), 0);
        assert_eq!(shell::session_data_take_changed(data), 0);
        // The plugin sets data through its handle (as its editor or a worker would).
        let handle = &*(data as *const SessionData);
        assert!(handle.set(b"from the editor"));
        assert_eq!(shell::session_data_take_changed(data), 1);
        assert_eq!(shell::session_data_take_changed(data), 0);
        // Saved with the engine's state.
        let mut needed = 0u32;
        assert_eq!(shell::save_state(a, std::ptr::null_mut(), 0, &mut needed), shell::STATE_TOO_SMALL);
        let mut bytes = vec![0u8; needed as usize];
        assert_eq!(shell::save_state(a, bytes.as_mut_ptr(), needed, &mut needed), shell::STATE_OK);
        assert_eq!(decode_session(&INFO, &bytes).unwrap().chunk, encode_record(b"from the editor"));
        // Composed for an instance without an engine: the size query, then the bytes.
        assert!(handle.set(b"later"));
        let mut size = 0u32;
        assert_eq!(shell::session_data_compose(data, bytes.as_ptr(), bytes.len() as u32, std::ptr::null_mut(), 0, &mut size), shell::STATE_TOO_SMALL);
        let mut out = vec![0u8; size as usize];
        assert_eq!(shell::session_data_compose(data, bytes.as_ptr(), bytes.len() as u32, out.as_mut_ptr(), size, &mut size), shell::STATE_OK);
        assert_eq!(decode_session(&INFO, &out).unwrap().chunk, encode_record(b"later"));
        // A second engine of the same instance loads it into the same data.
        let b = shell::create::<Keeper>(48_000.0, 256, 2);
        assert_eq!(shell::session_data_attach(b, data), 1);
        assert!(handle.set(b"x"));
        assert_eq!(shell::load_state(b, out.as_ptr(), out.len() as u32), 1);
        assert_eq!(&*handle.get(), b"later");
        shell::destroy(a);
        shell::destroy(b);
        shell::session_data_free(data);
        shell::session_data_free(std::ptr::null_mut());
    }
}
