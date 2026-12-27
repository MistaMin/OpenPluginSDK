//! Checks that a plugin's latency stays within what it promised at `prepare`.

use openplugin_core::{ParamFlags, ParamInfo, Plugin, Unit};

use crate::conformance::HOST_SAMPLE_RATES;
use crate::rig::Rig;
use crate::rng::Rng;

const BLOCK: usize = 512;
/// Over 50 ms at 48 kHz, for a plugin that fades out before it changes its latency.
const BLOCKS: usize = 6;
const RANDOM_SETTINGS: usize = 200;

/// Check that [`Plugin::latency`] never goes over [`Plugin::max_latency`] until the next
/// `prepare`, or over the latency right after `prepare` when `max_latency` is `None`.
///
/// Hosts size the delay of a bypassed plugin from that promise, so a larger latency leaves the
/// bypassed signal out of time with the rest of the project.
///
/// Sets every parameter in turn to its minimum, its maximum and, when it has at most 32, each of
/// its steps, with the others at their defaults. Then it sets all of them together to 200 random
/// settings, always the same ones. After each change the plugin plays 64 ms of noise at 48 kHz,
/// or at the first rate it accepts. The message names the parameter, or lists the random setting.
///
/// ```
/// # use example_editor::EditorGain as MyPlugin;
/// openplugin_testing::check_latency_bound(MyPlugin::default).unwrap();
/// ```
pub fn check_latency_bound<P: Plugin>(make: impl Fn() -> P) -> Result<(), String> {
    let plugin = make();
    let rate = first_rate(&plugin);
    let mut rig = Rig::new(plugin, rate, BLOCK);
    let noise = rig.noise(0x0BE0_5EED, BLOCK * BLOCKS);
    let promised = rig.plugin.max_latency();
    let limit = promised.unwrap_or(rig.plugin.latency());
    let source = if promised.is_some() {
        "max_latency()"
    } else {
        "latency() after `prepare`, as max_latency() is None"
    };
    let check = |latency: usize, when: &str| {
        if latency > limit {
            return Err(format!("latency() is {latency} samples {when}, over the {limit} of {source}"));
        }
        Ok(())
    };
    check(rig.plugin.latency(), "right after `prepare`")?;

    let mut out = rig.output();
    let mut play = |rig: &mut Rig<P>, when: &str| {
        for block in 0..BLOCKS {
            out.iter_mut().for_each(Vec::clear);
            rig.play(&noise, block * BLOCK..(block + 1) * BLOCK, &mut out);
            check(rig.plugin.latency(), when)?;
        }
        Ok::<(), String>(())
    };
    let params = rig.plugin.info().params;
    let writable = || params.iter().enumerate().filter(|(_, p)| !p.flags.contains(ParamFlags::READ_ONLY));
    for (index, p) in writable() {
        let last = positions(p) - 1;
        for i in 0..=last {
            let value = p.from_normalized(i as f32 / last as f32);
            rig.plugin.set_param_index(index, value);
            play(&mut rig, &format!("with parameter {:?} at {value}", p.id))?;
        }
        rig.plugin.set_param_index(index, p.default);
    }
    let mut rng = Rng::new(0x0BE0_5EED);
    for _ in 0..RANDOM_SETTINGS {
        let mut setting = Vec::new();
        for (index, p) in writable() {
            let value = p.from_normalized(rng.unit());
            rig.plugin.set_param_index(index, value);
            setting.push(format!("{} = {value}", p.id));
        }
        play(&mut rig, &format!("with {}", setting.join(", ")))?;
    }
    Ok(())
}

/// 48 kHz, or the first rate the plugin accepts.
pub(crate) fn first_rate(plugin: &impl Plugin) -> f32 {
    std::iter::once(48_000.0).chain(HOST_SAMPLE_RATES).find(|&r| plugin.accepts_sample_rate(r)).unwrap_or(48_000.0)
}

/// How many values to try, both ends included.
pub(crate) fn positions(p: &ParamInfo) -> usize {
    let count = match p.unit {
        Unit::Toggle | Unit::Choice => (p.max - p.min) as usize + 1,
        _ => p.steps as usize,
    };
    if (2..=32).contains(&count) { count } else { 2 }
}
