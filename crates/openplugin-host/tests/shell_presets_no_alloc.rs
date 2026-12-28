//! Choosing shell presets rapidly while `process_events` runs: no allocation or free on the
//! audio thread, no block passes dry from a plugin gate, and no torn preset left at the end.
//! One `#[test]` in this binary so the global allocator only sees this test's audio thread.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};

use openplugin_core::{Category, ParamInfo, Plugin, PluginInfo, Unit};
use openplugin_host::shell::{self, OpProcess, ShellInstance};

thread_local! {
    static ARMED_HERE: Cell<bool> = const { Cell::new(false) };
}

struct ThreadArm;

impl ThreadArm {
    fn load(&self) -> bool {
        ARMED_HERE.try_with(|a| a.get()).unwrap_or(false)
    }
}

static ARMED: ThreadArm = ThreadArm;
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static FREES: AtomicUsize = AtomicUsize::new(0);
static SAW_MIXED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ARMED.load() {
            ALLOCS.fetch_add(1, Ordering::SeqCst);
        }
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ARMED.load() {
            FREES.fetch_add(1, Ordering::SeqCst);
        }
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if ARMED.load() {
            ALLOCS.fetch_add(1, Ordering::SeqCst);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

static PARAMS: [ParamInfo; 3] = [
    ParamInfo::new("a", "A", 0.0, 1.0, 0.5, Unit::None),
    ParamInfo::new("b", "B", 0.0, 1.0, 0.5, Unit::None),
    ParamInfo::new("c", "C", 0.0, 1.0, 0.5, Unit::None),
];
static INFO: PluginInfo = PluginInfo::new("test.shell.noalloc.presets", "NoAlloc Presets", "Tests", "1", Category::Utility, &PARAMS);

const ROWS: [[f32; 3]; 3] = [[0.1, 0.9, 0.2], [0.8, 0.2, 0.95], [0.35, 0.65, 0.05]];

struct LoudBank {
    v: [f32; 3],
    blocks: u64,
}

impl Default for LoudBank {
    fn default() -> Self {
        Self { v: [0.5, 0.5, 0.5], blocks: 0 }
    }
}

impl Plugin for LoudBank {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        let Some(i) = PARAMS.iter().position(|p| p.id == id) else { return false };
        self.v[i] = PARAMS[i].clamp(value);
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        PARAMS.iter().position(|p| p.id == id).map(|i| self.v[i])
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        let allowed = self.v == [0.5, 0.5, 0.5] || ROWS.iter().any(|r| r.iter().zip(&self.v).all(|(x, y)| (x - y).abs() < 1e-5));
        if !allowed {
            SAW_MIXED.store(true, Ordering::SeqCst);
        }
        self.blocks += 1;
        let g = self.v[0] * (1.0 - self.v[1] * 0.5) + self.v[2] * 0.25;
        for ch in io.iter_mut() {
            for s in &mut ch[..frames] {
                *s *= g;
            }
        }
    }
    fn save_state(&mut self) -> Option<Vec<u8>> {
        Some(self.v.iter().flat_map(|f| f.to_le_bytes()).collect())
    }
    fn load_state(&mut self, d: &[u8]) -> bool {
        if d.len() != 12 {
            return false;
        }
        for i in 0..3 {
            let mut b = [0u8; 4];
            b.copy_from_slice(&d[i * 4..i * 4 + 4]);
            self.v[i] = f32::from_le_bytes(b);
        }
        true
    }
    fn preset_count(&self) -> usize {
        3
    }
    fn preset_name(&self, index: usize) -> &'static str {
        ["R0", "R1", "R2"].get(index).copied().unwrap_or("")
    }
    fn preset_values(&self, index: usize) -> Option<&'static [f32]> {
        ROWS.get(index).map(|r| &r[..])
    }
}

#[test]
fn rapid_shell_presets_never_allocate_or_mix_on_the_audio_thread() {
    assert_eq!(shell::ABI, 15);
    let p: *mut ShellInstance = shell::create::<LoudBank>(48_000.0, 256, 2);
    assert!(!p.is_null());

    let mut l = vec![0.5f32; 64];
    let mut r = vec![0.5f32; 64];
    let ins = [l.as_ptr(), l.as_ptr()];
    let outs = [l.as_mut_ptr(), r.as_mut_ptr()];
    let args = OpProcess {
        struct_size: std::mem::size_of::<OpProcess>() as u32,
        frames: 64,
        inputs: ins.as_ptr(),
        input_channels: 2,
        output_channels: 2,
        outputs: outs.as_ptr(),
        sidechain: ptr::null(),
        sidechain_channels: 0,
        event_count: 0,
        events: ptr::null(),
        transport: ptr::null(),
    };

    // Run audio loop on this thread while writer threads hammer apply_preset: audio thread
    // allocation check is exact on the thread that arms itself.
    ALLOCS.store(0, Ordering::SeqCst);
    FREES.store(0, Ordering::SeqCst);
    let p_u = p as usize;
    let stop_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    std::thread::scope(|scope| {
        let stop_w = stop_flag.clone();
        let mut writers = Vec::new();
        for w in 0..3 {
            let stop_w = stop_w.clone();
            writers.push(scope.spawn(move || {
                let p = p_u as *mut ShellInstance;
                let mut i = w;
                while !stop_w.load(Ordering::Acquire) {
                    assert_eq!(unsafe { shell::apply_preset(p, (i % 3) as u32) }, 1);
                    i += 1;
                }
            }));
        }
        ARMED_HERE.with(|a| a.set(true));
        let mut processed = 0usize;
        for _ in 0..20_000 {
            if unsafe { shell::process_events(p, &args) } == 1 {
                processed += 1;
            }
        }
        ARMED_HERE.with(|a| a.set(false));
        stop_flag.store(true, Ordering::Release);
        for w in writers {
            w.join().unwrap();
        }
        assert!(processed > 0, "no block ran while presets were applied (plugin gate blocked or refused)");
    });

    assert_eq!(ALLOCS.load(Ordering::SeqCst), 0, "audio thread allocated during rapid preset apply");
    assert_eq!(FREES.load(Ordering::SeqCst), 0, "audio thread freed during rapid preset apply");
    assert!(!SAW_MIXED.load(Ordering::SeqCst), "audio thread processed a torn mixture of two presets");
    assert!(unsafe { shell::preset_index(p) } >= 0);

    // Settle on preset 2: after one more block the plugin must hold exactly row 2 (no torn mix).
    assert_eq!(unsafe { shell::apply_preset(p, 2) }, 1);
    assert_eq!(unsafe { shell::process_events(p, &args) }, 1);
    for i in 0..3 {
        assert!((unsafe { shell::get_plain(p, i) } - ROWS[2][i as usize]).abs() < 1e-6, "param {i} is a mixture");
    }

    unsafe { shell::destroy(p) };
}
