//! `activate` prepares the plugin after it has read the host's control values, as the VST3 shell
//! does. A plugin whose parameters glide starts its glide at the target `prepare` finds, so the
//! first activation must start at the host's value, not at the instantiation default, and every
//! activation must render the same.

mod common;

use std::sync::Mutex;

use common::Host;
use openplugin_core::{Category, ParamInfo, Plugin, PluginInfo, Unit};
use openplugin_targets::lv2;

static SERIAL: Mutex<()> = Mutex::new(());

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", 0.0, 1.0, 0.0, Unit::None)];

static INFO: PluginInfo = PluginInfo::new("urn:openplugin:test-activate", "Test Activate", "Test", "0.1.0", Category::Dynamics, &PARAMS)
    .with_url("https://example.com")
    .with_email("a@b.c");

/// The gain glides to its target by 1/64 a frame. `prepare` starts the glide at the target it
/// holds then, as a plugin with smoothed parameters does.
#[derive(Default)]
struct Glide {
    target: f32,
    current: f32,
}

impl Plugin for Glide {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {
        self.current = self.target;
    }
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, value: f32) -> bool {
        self.target = value;
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        Some(self.target)
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        for frame in 0..frames {
            self.current += (self.target - self.current).clamp(-1.0 / 64.0, 1.0 / 64.0);
            for channel in io.iter_mut() {
                channel[frame] *= self.current;
            }
        }
    }
}

fn create() -> Box<dyn Plugin> {
    Box::new(Glide::default())
}

#[test]
fn every_activation_starts_at_the_host_value() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    lv2::set_creator(create);
    let desc = unsafe { &*lv2::descriptor(0) };
    let host = Host::new();
    let instance = (desc.instantiate)(desc, 48_000.0, std::ptr::null(), host.features());
    assert!(!instance.is_null());
    let mut input = [vec![1.0_f32; 256], vec![1.0_f32; 256]];
    let mut output = [vec![0.0_f32; 256], vec![0.0_f32; 256]];
    for c in 0..2 {
        (desc.connect_port)(instance, c as u32, input[c].as_mut_ptr().cast());
        (desc.connect_port)(instance, c as u32 + 2, output[c].as_mut_ptr().cast());
    }
    // The host sets the gain to 1.0; the instance was made with the default, 0.0.
    let mut gain = Box::new(1.0_f32);
    (desc.connect_port)(instance, 4, (&mut *gain as *mut f32).cast());

    let mut renders = Vec::new();
    for _ in 0..2 {
        (desc.activate)(instance);
        (desc.run)(instance, 256);
        (desc.deactivate)(instance);
        renders.push(output[0].clone());
    }
    (desc.cleanup)(instance);

    assert_eq!(renders[0][0], 1.0, "the first activation glided in from the instantiation default");
    assert_eq!(renders[0], renders[1], "the second activation renders differently from the first");
}
