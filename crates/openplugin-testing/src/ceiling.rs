//! Checks that a limiter or clipper keeps its output under its ceiling.

use std::f32::consts::{FRAC_PI_4, TAU};

use openplugin_core::{Plugin, Unit};

use crate::rig::{all_finite, Rig};
use crate::rng::Rng;

const RATES: [f32; 4] = [44_100.0, 48_000.0, 96_000.0, 192_000.0];
const FRAMES: usize = 12_000;
const BLOCK: usize = 512;

/// Check that no output is louder than the plugin's ceiling.
///
/// `ceiling_id` names the parameter that sets the ceiling, in dB ([`Unit::Db`]). `peak` reads one
/// channel at a sample rate and returns its peak, linear: it says which peak the plugin promises
/// to hold. An output may be over the ceiling by `tolerance_db`.
///
/// Plays nine short signals that are hard on a limiter, each with its sample peak at 0 and at
/// +12 dBFS: a tone at a quarter of the sample rate whose samples miss the crests, a tone just
/// below half the rate, two high tones that beat, a square wave, single clicks, steady and gated
/// noise, and noise in opposite phase and on one channel only (both with two channels or more).
/// Each plays with the ceiling at its minimum, default and maximum, at 44.1, 48, 96 and 192 kHz
/// where the plugin accepts the rate: up to 216 renders of 12,000 samples. The ceiling is written
/// before a [`reset`](Plugin::reset), so a glide to the new value does not count as a fault; see
/// [`check_reset_after_write`](crate::check_reset_after_write).
///
/// All other parameters stay as `make` set them. A trim behind the ceiling must be at 0 dB there,
/// and gain in front of it makes the check harder. The sidechain is silent. The message gives the
/// worst case with its signal, level, rate and ceiling.
///
/// For a sample-peak limiter `peak` is the largest sample:
///
/// ```
/// # use openplugin_core::{Category, ParamInfo, Plugin, PluginInfo, Unit};
/// # static PARAMS: [ParamInfo; 1] = [ParamInfo::new("ceiling", "Ceiling", -12.0, 0.0, -1.0, Unit::Db)];
/// # static INFO: PluginInfo = PluginInfo::new("com.example.clip", "Clip", "Example", "1.0.0", Category::Utility, &PARAMS);
/// # struct MyClipper { db: f32 }
/// # impl Default for MyClipper { fn default() -> Self { Self { db: -1.0 } } }
/// # impl Plugin for MyClipper {
/// #     fn info(&self) -> &'static PluginInfo { &INFO }
/// #     fn prepare(&mut self, _: f32, _: usize, _: usize) {}
/// #     fn reset(&mut self) {}
/// #     fn set_param(&mut self, id: &str, v: f32) -> bool { if id != "ceiling" { return false; } self.db = PARAMS[0].clamp(v); true }
/// #     fn param(&self, id: &str) -> Option<f32> { (id == "ceiling").then_some(self.db) }
/// #     fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
/// #         let c = 10f32.powf(self.db / 20.0);
/// #         for channel in io { for s in &mut channel[..frames] { *s = s.clamp(-c, c); } }
/// #     }
/// # }
/// use openplugin_testing::check_ceiling;
///
/// let sample_peak = |channel: &[f32], _rate: f32| channel.iter().fold(0.0f32, |m, s| m.max(s.abs()));
/// check_ceiling(MyClipper::default, "ceiling", 0.01, sample_peak).unwrap();
/// ```
///
/// For a true-peak limiter use a reader from `openplugin_dsp`:
///
/// - `TruePeak::precise()` reads -0.05 to +0.03 dB off up to 0.4 of the sample rate.
/// - `TruePeakMeter` reads the first tone 0.11 dB too high, so it needs a tolerance of at least
///   0.11 dB. Close to half the rate it reads up to 2.8 dB too low, so a pass there proves
///   little, and from 192 kHz on it reads the sample peak.
pub fn check_ceiling<P: Plugin>(
    make: impl Fn() -> P,
    ceiling_id: &str,
    tolerance_db: f32,
    peak: impl Fn(&[f32], f32) -> f32,
) -> Result<(), String> {
    let plugin = make();
    let Some(p) = plugin.info().params.iter().find(|p| p.id == ceiling_id) else {
        return Err(format!("{ceiling_id:?} is not a parameter"));
    };
    if p.unit != Unit::Db {
        return Err(format!("parameter {ceiling_id:?} has the unit {:?}; the ceiling must be in dB", p.unit));
    }
    if tolerance_db.is_nan() {
        return Err("the tolerance is not a number".to_string());
    }
    let rates: Vec<f32> = RATES.into_iter().filter(|&r| plugin.accepts_sample_rate(r)).collect();
    if rates.is_empty() {
        return Err(format!("the plugin accepts none of the rates {RATES:?}"));
    }

    // How far over the ceiling, and where.
    let mut worst = (f32::NEG_INFINITY, String::new());
    for rate in rates {
        let mut rig = Rig::new(make(), rate, BLOCK);
        for (name, channels) in signals(rate, rig.layout.main_channels()) {
            for level_db in [0.0, 12.0] {
                let gain = amplitude(level_db);
                let loud = channels.iter().map(|c| c.iter().map(|s| s * gain).collect()).collect();
                let signal = rig.signal(loud, FRAMES);
                for ceiling_db in [p.min, p.default, p.max] {
                    if !rig.plugin.set_param(ceiling_id, ceiling_db) {
                        return Err(format!("the plugin refuses {ceiling_db} dB for parameter {ceiling_id:?}"));
                    }
                    rig.plugin.reset();
                    let out = rig.render(&signal, FRAMES, || BLOCK, |_, _| {});
                    let case = format!("with {name} at {level_db:+} dBFS, {rate} Hz and the ceiling at {ceiling_db} dB");
                    all_finite(&case, &out)?;
                    for (c, channel) in out.iter().enumerate() {
                        let peak = peak(channel, rate);
                        if peak.is_nan() {
                            return Err(format!("{case}, `peak` gives NaN for channel {c}"));
                        }
                        let over = 20.0 * peak.log10() - ceiling_db;
                        if over > worst.0 {
                            worst = (over, format!("{case}, in channel {c}"));
                        }
                    }
                }
            }
        }
    }
    let (over, case) = worst;
    if over > tolerance_db {
        return Err(format!("the output is {over:.3} dB over the ceiling (allowed: {tolerance_db} dB) {case}"));
    }
    Ok(())
}

fn amplitude(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// The signals, one vector per main input, with a sample peak of 1.
fn signals(rate: f32, inputs: usize) -> Vec<(&'static str, Vec<Vec<f32>>)> {
    let mut rng = Rng::new(0x0BE0_5EED);
    // A tone whose frequency is a share of the sample rate.
    let tone = |share: f64, phase: f32| move |i: usize| (TAU * (share * i as f64).fract() as f32 + phase).sin();
    let (low, high) = (tone(0.4375, 0.0), tone(0.46875, 1.0));
    let square = tone(997.0 / f64::from(rate), 0.0);
    let gate = rate as usize / 20;
    let click = |i: usize| match i % 3331 {
        1000 => 1.0,
        1001 => -0.9,
        _ => 0.0,
    };
    let noise: Vec<f32> = (0..FRAMES).map(|_| rng.bipolar()).collect();
    let render = |f: &dyn Fn(usize) -> f32| {
        let samples: Vec<f32> = (0..FRAMES).map(f).collect();
        let top = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        samples.iter().map(|s| s / top).collect::<Vec<f32>>()
    };
    let steady = render(&|i| noise[i]);
    let same = [
        ("a tone at a quarter of the rate, 45 degrees off the crests,", render(&tone(0.25, FRAC_PI_4))),
        ("a tone at 0.479 of the rate", render(&tone(0.479, 0.3))),
        ("two high tones that beat", render(&|i| low(i) + high(i))),
        ("a 997 Hz square wave", render(&|i| if square(i) >= 0.0 { 1.0 } else { -1.0 })),
        ("single clicks of alternating sign", render(&|i| if (i / 3331) % 2 == 0 { click(i) } else { -click(i) })),
        ("gated noise", render(&|i| if (i / gate) % 2 == 0 { noise[i] } else { 0.0 })),
        ("steady noise", steady.clone()),
    ];
    let mut all: Vec<_> = same.into_iter().map(|(name, samples)| (name, vec![samples; inputs])).collect();
    if inputs >= 2 {
        let flipped: Vec<f32> = steady.iter().map(|s| -s).collect();
        all.push(("noise in opposite phase", (0..inputs).map(|c| if c % 2 == 0 { steady.clone() } else { flipped.clone() }).collect()));
        // The other inputs get silence from the rig.
        all.push(("noise on the first channel only", vec![steady]));
    }
    all
}
