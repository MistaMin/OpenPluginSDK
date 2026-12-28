//! Loop, timecode rate, host clock and edit origin through the shell ABI 15
//! function `op_shell_set_transport_extras`: the plugin reads all four with the
//! block's transport, and a host that sends none leaves them empty.

use std::sync::Mutex;

use openplugin_core::{Category, FrameRate, ParamInfo, Plugin, PluginInfo, Transport, Unit};
use openplugin_host::shell::*;

static LOCK: Mutex<()> = Mutex::new(());
static SEEN: Mutex<Vec<Transport>> = Mutex::new(Vec::new());

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", 0.0, 2.0, 1.0, Unit::None)];
static INFO: PluginInfo = PluginInfo::new("com.example.shell-extras", "Shell Extras", "Test", "0.1.0", Category::Utility, &PARAMS);

#[derive(Default)]
struct Probe;

impl Plugin for Probe {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        Some(1.0)
    }
    fn set_transport(&mut self, t: &Transport) {
        SEEN.lock().unwrap().push(*t);
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
}

/// One block of `frames`; `transport` None passes NULL. Returns what the plugin saw in it.
fn run(instance: *mut ShellInstance, frames: u32, transport: Option<OpTransport>, struct_size: usize) -> (u32, Vec<Transport>) {
    let (mut l, mut r) = ([0.0f32; 16], [0.0f32; 16]);
    let ins = [l.as_ptr(), r.as_ptr()];
    let outs = [l.as_mut_ptr(), r.as_mut_ptr()];
    let args = OpProcess {
        struct_size: struct_size as u32,
        frames,
        inputs: ins.as_ptr(),
        input_channels: 2,
        output_channels: 2,
        outputs: outs.as_ptr(),
        sidechain: std::ptr::null(),
        sidechain_channels: 0,
        event_count: 0,
        events: std::ptr::null(),
        transport: transport.as_ref().map_or(std::ptr::null(), |t| t as *const _),
    };
    let ok = unsafe { process_events(instance, &args) };
    (ok, std::mem::take(&mut *SEEN.lock().unwrap()))
}

fn block(instance: *mut ShellInstance, transport: Option<OpTransport>) -> Vec<Transport> {
    let (ok, seen) = run(instance, 16, transport, std::mem::size_of::<OpProcess>());
    assert_eq!(ok, 1);
    seen
}

fn extras(flags: u32) -> OpTransportExtras {
    OpTransportExtras {
        struct_size: std::mem::size_of::<OpTransportExtras>() as u32,
        flags,
        loop_start: 8.0,
        loop_end: 16.0,
        timecode_base: 30,
        timecode_flags: TIMECODE_DROP | TIMECODE_PULL_DOWN,
        host_time_ns: 1_234_567_890_123,
        edit_origin: 3600.0,
    }
}

const ALL: u32 = EXTRA_LOOP | EXTRA_TIMECODE | EXTRA_HOST_TIME | EXTRA_EDIT_ORIGIN;

fn playing() -> OpTransport {
    OpTransport { flags: TRANSPORT_PLAYING | TRANSPORT_HAS_TEMPO, tempo: 120.0, sample_pos: 4800, ..OpTransport::default() }
}

fn assert_empty(t: &Transport) {
    assert_eq!((t.loop_range, t.timecode, t.host_time_ns, t.edit_origin), (None, None, None, None));
}

#[test]
fn the_abi_struct_has_its_c_layout() {
    assert_eq!(ABI, 15);
    assert_eq!(std::mem::size_of::<OpTransportExtras>(), 48);
    assert_eq!(std::mem::offset_of!(OpTransportExtras, timecode_base), 24);
    assert_eq!(std::mem::offset_of!(OpTransportExtras, edit_origin), 40);
    // `OpTransport` is as it was: no size field, so it could not grow.
    assert_eq!(std::mem::size_of::<OpTransport>(), 64);
}

#[test]
fn the_plugin_reads_all_four_and_none_when_the_host_sends_none() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let i = create::<Probe>(48_000.0, 256, 2);
    let other = create::<Probe>(48_000.0, 256, 2);
    // A host that never calls the function: all four empty, the old fields as before.
    let seen = block(i, Some(playing()));
    assert_empty(&seen[0]);
    assert!(seen[0].playing && seen[0].tempo == 120.0 && seen[0].sample_pos == 4800);
    assert_eq!(Transport::default().loop_range, None);
    assert_empty(&Transport::default());

    // A loop, 29.97 drop-frame, a clock time and an edit origin.
    assert_eq!(unsafe { set_transport_extras(i, &extras(ALL)) }, 1);
    // Another instance does not see them.
    assert_empty(&block(other, Some(playing()))[0]);
    let seen = block(i, Some(playing()));
    assert_eq!(seen.len(), 1);
    let t = seen[0];
    assert_eq!(t.loop_range, Some((8.0, 16.0)));
    assert_eq!(t.timecode, Some(FrameRate { base: 30, drop_frame: true, pull_down: true }));
    assert!((t.timecode.unwrap().fps() - 29.97002997).abs() < 1e-8);
    assert_eq!(t.host_time_ns, Some(1_234_567_890_123));
    assert_eq!(t.edit_origin, Some(3600.0));
    assert!(t.playing && t.tempo == 120.0 && t.sample_pos == 4800);

    // The next block brings none: all four are empty again.
    assert_empty(&block(i, Some(playing()))[0]);

    // Each flag alone gives that value alone.
    for (flag, which) in [(EXTRA_LOOP, 0), (EXTRA_TIMECODE, 1), (EXTRA_HOST_TIME, 2), (EXTRA_EDIT_ORIGIN, 3)] {
        unsafe { set_transport_extras(i, &extras(flag)) };
        let t = block(i, Some(playing()))[0];
        assert_eq!([t.loop_range.is_some(), t.timecode.is_some(), t.host_time_ns.is_some(), t.edit_origin.is_some()], std::array::from_fn(|k| k == which));
    }
    unsafe {
        destroy(i);
        destroy(other);
    }
}

#[test]
fn rates_and_edge_values() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let i = create::<Probe>(48_000.0, 256, 2);
    let with = |change: &dyn Fn(&mut OpTransportExtras)| {
        let mut e = extras(ALL);
        change(&mut e);
        unsafe { set_transport_extras(i, &e) };
        block(i, Some(playing()))[0]
    };
    // 29.97 drop, 29.97, 30 and 30 drop are four different rates.
    let rates: Vec<_> = [3, 2, 0, 1].iter().map(|&f| with(&|e| e.timecode_flags = f).timecode.unwrap()).collect();
    assert_eq!(rates[1], FrameRate { base: 30, drop_frame: false, pull_down: true });
    assert_eq!(rates[2], FrameRate { base: 30, drop_frame: false, pull_down: false });
    assert_eq!(rates[3], FrameRate { base: 30, drop_frame: true, pull_down: false });
    assert!(rates[0] != rates[1] && rates[0] != rates[3]);
    assert_eq!(rates[2].fps(), 30.0);
    // A rate of 0 is no rate; unknown flag bits are ignored.
    assert_eq!(with(&|e| e.timecode_base = 0).timecode, None);
    assert_eq!(with(&|e| e.timecode_flags = u32::MAX).timecode, rates.first().copied());
    // A loop of length zero, backwards, NaN or infinite is no loop; a negative start is one.
    assert_eq!(with(&|e| e.loop_end = 8.0).loop_range, None);
    assert_eq!(with(&|e| e.loop_end = 4.0).loop_range, None);
    assert_eq!(with(&|e| e.loop_start = f64::NAN).loop_range, None);
    assert_eq!(with(&|e| e.loop_end = f64::INFINITY).loop_range, None);
    assert_eq!(with(&|e| e.loop_start = -4.0).loop_range, Some((-4.0, 16.0)));
    // The origin may be negative or 0; NaN is none. The clock keeps all 64 bits.
    assert_eq!(with(&|e| e.edit_origin = -2.5).edit_origin, Some(-2.5));
    assert_eq!(with(&|e| e.edit_origin = 0.0).edit_origin, Some(0.0));
    assert_eq!(with(&|e| e.edit_origin = f64::NAN).edit_origin, None);
    assert_eq!(with(&|e| e.host_time_ns = u64::MAX).host_time_ns, Some(u64::MAX));
    assert_eq!(with(&|e| e.host_time_ns = 0).host_time_ns, Some(0));
    // The other values of a block with one bad value still arrive.
    assert!(with(&|e| e.loop_end = f64::NAN).timecode.is_some());
    unsafe { destroy(i) };
}

#[test]
fn extras_never_reach_a_later_block() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let i = create::<Probe>(48_000.0, 256, 2);
    let size = std::mem::size_of::<OpProcess>();
    // A block without a transport keeps the plugin's last one and uses up the extras.
    unsafe { set_transport_extras(i, &extras(ALL)) };
    assert!(block(i, None).is_empty());
    assert_empty(&block(i, Some(playing()))[0]);
    // A refused block (struct too small, longer than prepared) and an empty one use them up too.
    for (frames, struct_size) in [(16, size - 1), (4096, size), (0, size)] {
        unsafe { set_transport_extras(i, &extras(ALL)) };
        let (ok, seen) = run(i, frames, Some(playing()), struct_size);
        assert_eq!((ok, seen.len()), (u32::from(frames == 0), 0));
        assert_empty(&block(i, Some(playing()))[0]);
    }
    // NULL extras and a struct that is too small clear what was pending; a NULL instance is refused.
    unsafe {
        set_transport_extras(i, &extras(ALL));
        assert_eq!(set_transport_extras(i, std::ptr::null()), 0);
    }
    assert_empty(&block(i, Some(playing()))[0]);
    let mut small = extras(ALL);
    small.struct_size -= 1;
    unsafe {
        set_transport_extras(i, &extras(ALL));
        assert_eq!(set_transport_extras(i, &small), 0);
        assert_eq!(set_transport_extras(std::ptr::null_mut(), &extras(ALL)), 0);
    }
    assert_empty(&block(i, Some(playing()))[0]);
    unsafe { destroy(i) };
}
