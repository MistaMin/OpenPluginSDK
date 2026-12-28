//! 64-bit blocks through the shell ABI 15 calls (`op_shell_supports_f64`,
//! `op_shell_process_events_f64`): a plugin that opted in gets the host's doubles untouched,
//! on the main bus and the sidechain, also in a block cut by an event; one that did not is
//! still `f32`. Its own test binary: the shell caches one plugin's descriptor per binary.

use openplugin_core::{Category, IoConfig, ParamInfo, Plugin, PluginInfo, SpeakerLayout, Unit};
use openplugin_host::block::{OpEvent, OpProcess64, EVENT_PARAM_PLAIN};
use openplugin_host::shell;

/// Not exact in `f32`: it rounds to 1.0 there.
const X: f64 = 1.0 + 1.0 / (1u64 << 40) as f64;

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", 0.0, 2.0, 1.0, Unit::None)];
static INFO: PluginInfo = PluginInfo::new("com.opengrid.test.f64", "Wide", "Test", "1.0.0", Category::Utility, &PARAMS);
static LAYOUTS: [IoConfig; 1] = [IoConfig { input: SpeakerLayout::Stereo, output: SpeakerLayout::Stereo, sidechain: Some(SpeakerLayout::Mono) }];

/// Left out = left in times the gain; right out = the sidechain. The `f32` path writes a marker.
struct Wide {
    gain: f32,
}

impl Default for Wide {
    fn default() -> Self {
        Self { gain: 1.0 }
    }
}

impl Plugin for Wide {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, value: f32) -> bool {
        self.gain = value;
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        Some(self.gain)
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        for channel in io {
            channel[..frames].fill(-999.0);
        }
    }
    fn supports_f64(&self) -> bool {
        true
    }
    fn process_f64(&mut self, _: &mut [&mut [f64]], _: usize) {}
    fn process_buses_f64(&mut self, io: &mut [&mut [f64]], sidechain: Option<&[&[f64]]>, frames: usize) {
        for sample in &mut io[0][..frames] {
            *sample *= f64::from(self.gain);
        }
        if let Some(side) = sidechain {
            io[1][..frames].copy_from_slice(&side[0][..frames]);
        }
    }
    fn supported_layouts(&self) -> &'static [IoConfig] {
        &LAYOUTS
    }
}

/// The default: `supports_f64` false.
#[derive(Default)]
struct Narrow;

impl Plugin for Narrow {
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
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
}

#[test]
fn only_an_opted_in_plugin_reports_f64() {
    assert_eq!(shell::ABI, 15);
    assert_eq!(shell::supports_f64::<Wide>(), 1);
    assert_eq!(shell::supports_f64::<Narrow>(), 0);
}

#[test]
fn doubles_reach_the_plugin_and_come_back_unchanged() {
    const FRAMES: usize = 32;
    let instance = shell::create::<Wide>(48_000.0, 64, 2);
    assert!(!instance.is_null());
    assert_eq!(unsafe { shell::set_layout(instance, 0) }, 1);
    let mut left = [X; FRAMES];
    left[3] = f64::NAN;
    let right = [0.25f64; FRAMES];
    let side: [f64; FRAMES] = std::array::from_fn(|i| X + i as f64);
    let (mut out_l, mut out_r, mut extra) = ([0.0f64; FRAMES], [0.0f64; FRAMES], [0.0f64; FRAMES]);
    let ins = [left.as_ptr(), right.as_ptr()];
    let outs = [out_l.as_mut_ptr(), out_r.as_mut_ptr(), extra.as_mut_ptr()];
    let sides = [side.as_ptr()];
    // The gain doubles at sample 16: the block is cut there, and the second span must read
    // and write from sample 16 on.
    let events = [OpEvent { offset: 16, kind: EVENT_PARAM_PLAIN, index: 0, value: 2.0, ..OpEvent::default() }];
    let mut args = OpProcess64 {
        struct_size: std::mem::size_of::<OpProcess64>() as u32,
        frames: FRAMES as u32,
        inputs: ins.as_ptr(),
        input_channels: 2,
        output_channels: 3,
        outputs: outs.as_ptr(),
        sidechain: sides.as_ptr(),
        sidechain_channels: 1,
        event_count: 1,
        events: events.as_ptr(),
        transport: std::ptr::null(),
    };
    unsafe {
        assert_eq!(shell::process_events_f64(instance, &args), 1);
    }
    for i in 0..FRAMES {
        let gain = if i < 16 { 1.0 } else { 2.0 };
        let want = if i == 3 { 0.0 } else { X * gain };
        assert_eq!(out_l[i].to_bits(), want.to_bits(), "main, sample {i}");
        assert_eq!(out_r[i].to_bits(), side[i].to_bits(), "sidechain, sample {i}");
        // An output past the engine's channels repeats the last one.
        assert_eq!(extra[i].to_bits(), side[i].to_bits(), "extra output, sample {i}");
    }
    assert_ne!((X as f32) as f64, X);

    // In place, a null channel and no sidechain: silence in, no crash.
    let mut same = [X; FRAMES];
    let ins = [same.as_ptr(), std::ptr::null()];
    let outs = [same.as_mut_ptr(), out_r.as_mut_ptr()];
    args.inputs = ins.as_ptr();
    args.outputs = outs.as_ptr();
    args.output_channels = 2;
    args.sidechain = std::ptr::null();
    args.sidechain_channels = 0;
    args.event_count = 0;
    args.events = std::ptr::null();
    unsafe {
        assert_eq!(shell::process_events_f64(instance, &args), 1);
        assert_eq!(same[0].to_bits(), (X * 2.0).to_bits());
        // Refused whole: too small a struct, a block longer than prepared.
        args.struct_size -= 1;
        assert_eq!(shell::process_events_f64(instance, &args), 0);
        args.struct_size += 1;
        args.frames = 65;
        assert_eq!(shell::process_events_f64(instance, &args), 0);
        assert_eq!(shell::process_events_f64(instance, std::ptr::null()), 0);
        shell::destroy(instance);
    }
}

#[test]
fn a_plugin_that_did_not_opt_in_is_converted() {
    let instance = shell::create::<Narrow>(48_000.0, 64, 2);
    let mut left = [X; 8];
    let mut right = [0.5f64; 8];
    let ins = [left.as_ptr(), right.as_ptr()];
    let outs = [left.as_mut_ptr(), right.as_mut_ptr()];
    let args = OpProcess64 {
        struct_size: std::mem::size_of::<OpProcess64>() as u32,
        frames: 8,
        inputs: ins.as_ptr(),
        input_channels: 2,
        output_channels: 2,
        outputs: outs.as_ptr(),
        sidechain: std::ptr::null(),
        sidechain_channels: 0,
        event_count: 0,
        events: std::ptr::null(),
        transport: std::ptr::null(),
    };
    unsafe {
        assert_eq!(shell::process_events_f64(instance, &args), 1);
        shell::destroy(instance);
    }
    assert_eq!(left, [1.0; 8]);
    assert_eq!(right, [0.5; 8]);
}
