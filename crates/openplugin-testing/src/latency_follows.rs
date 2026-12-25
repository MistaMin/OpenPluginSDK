//! Checks that the sound moves with the latency a plugin reports.

use std::time::{Duration, Instant};

use openplugin_core::Plugin;

use crate::conformance::Options;
use crate::latency_bound::{first_rate, positions};
use crate::param_rewrite::writable;
use crate::rig::{Rig, Signal};

const BLOCK: usize = 512;
/// The noise repeats after this many frames, a little over a second at 48 kHz.
const NOISE: usize = 96 * BLOCK;
/// What a new plugin plays before its latency is read: 64 ms, as in `check_latency_bound`.
const FIRST: usize = 6 * BLOCK;
/// Frames compared for each shift.
const WINDOW: usize = 8_192;
/// How much better another shift must fit. A vibrato or a steady tone fits some shifts equally well.
const TIE: f64 = 1.0e-3;

/// Check that a parameter that changes [`Plugin::latency`] moves the sound by the same number of
/// samples: both must become those of a new plugin with the same values.
///
/// A plugin that reports the new figure and keeps its old delay, or the other way round, puts its
/// track out of time with the rest of the project. `conformance` cannot see it: it measures the
/// delay once, with the values the plugin starts with.
///
/// Sets every parameter in turn to its minimum, its maximum and, when it has at most 32, each of
/// its steps. Only the values that change the latency of a new plugin count, so a plugin with a
/// fixed latency passes at once. For each of them a running plugin gets the value while noise
/// plays, and a second later its output is compared with that of a new plugin. Then it gets the
/// old value and, 1 ms later, the new one again: a write that comes during a change must not be
/// lost. The rate is 48 kHz or the first one the plugin accepts.
///
/// Of `options` only `seed` and `latency_settle_wall_ms` are used, the latter for a plugin whose
/// new latency comes from another thread, as in [`conformance`](crate::conformance()).
///
/// List in `except` a parameter that is right and still cannot pass:
///
/// - it crossfades to the new delay over more than about a second;
/// - its latency only grows until the next `prepare`, and `make` does not start at the smallest;
/// - its latency changes only at the next `prepare`, the one place where CLAP allows it;
/// - it makes the sound random on purpose.
///
/// An id in `except` that is not a parameter is an error. So is an output that cannot be compared,
/// because it is silent or unlike that of the new plugin: let the signal through in `make`.
///
/// What a new plugin reports is taken as true here;
/// [`Options::verify_latency_by_impulse`](crate::Options::verify_latency_by_impulse) measures it.
/// An output that is not that of the new plugin almost to the bit is compared at every shift up to
/// the change of the latency, which takes a while in a debug build for a change of thousands of
/// samples.
///
/// ```
/// # use example_editor::EditorGain as MyPlugin;
/// use openplugin_testing::{check_latency_follows, Options};
///
/// check_latency_follows(MyPlugin::default, &[], &Options::default()).unwrap();
/// ```
pub fn check_latency_follows<P: Plugin>(make: impl Fn() -> P, except: &[&str], options: &Options) -> Result<(), String> {
    let rate = first_rate(&make());
    let ms = |ms: usize| rate as usize * ms / 1_000;
    let allowance = Duration::from_secs_f64(options.latency_settle_wall_ms.max(0.0) * 1.0e-3);
    // Hosts prepare first and write afterwards. The second `prepare` builds everything for the value.
    let new = |change: Option<(usize, f32)>| {
        let mut rig = Rig::new(make(), rate, BLOCK);
        if let Some((index, value)) = change {
            rig.plugin.set_param_index(index, value);
            rig.prepare(rate);
            rig.plugin.set_param_index(index, value);
            rig.plugin.reset();
        }
        rig.note_on();
        rig
    };

    let mut plain = new(None);
    let params = writable(plain.plugin.info().params, except)?;
    let noise = plain.noise(options.seed, NOISE);
    plain.play(&noise, 0..FIRST, &mut []);
    for (index, p) in params {
        let old = plain.plugin.param(p.id).ok_or_else(|| format!("param({:?}) is None for a parameter in the table", p.id))?;
        let last = positions(p) - 1;
        for value in (0..=last).map(|i| p.from_normalized(i as f32 / last as f32)) {
            let mut wanted = new(Some((index, value)));
            wanted.play(&noise, 0..FIRST, &mut []);
            let change = wanted.plugin.latency().abs_diff(plain.plugin.latency());
            if change == 0 {
                continue;
            }
            let mut moved = new(None);
            moved.play(&noise, 0..FIRST, &mut []);
            let mut pair = Pair { rigs: [wanted, moved], noise: &noise, at: FIRST };
            pair.play(ms(250));
            for (again, how) in [(false, String::new()), (true, format!(", back to {old} and 1 ms later to {value} again"))] {
                if again {
                    pair.rigs[1].plugin.set_param_index(index, old);
                    pair.play(ms(1));
                }
                pair.rigs[1].plugin.set_param_index(index, value);
                pair.follows(ms(500), change + 64, allowance)
                    .map_err(|e| format!("after parameter {:?} went from {old} to {value}{how}, {e}", p.id))?;
            }
        }
    }
    Ok(())
}

/// A new plugin with the value, and the running one that was given it, on the same noise.
struct Pair<'a, P: Plugin> {
    rigs: [Rig<P>; 2],
    noise: &'a Signal,
    at: usize,
}

impl<P: Plugin> Pair<'_, P> {
    /// Play `frames` through both, and return what came out of each.
    fn play(&mut self, frames: usize) -> [Vec<Vec<f32>>; 2] {
        let mut out = [self.rigs[0].output(), self.rigs[1].output()];
        let mut left = frames;
        while left > 0 {
            let from = self.at % NOISE;
            let n = left.min(NOISE - from);
            for (rig, out) in self.rigs.iter_mut().zip(&mut out) {
                rig.play(self.noise, from..from + n, out);
            }
            self.at += n;
            left -= n;
        }
        out
    }

    /// `half` is half a second. The best fit is searched up to `range` samples to either side.
    fn follows(&mut self, half: usize, range: usize, allowance: Duration) -> Result<(), String> {
        let written = Instant::now();
        self.play(half);
        if self.latencies_differ() {
            while self.latencies_differ() && written.elapsed() < allowance {
                self.play(BLOCK);
            }
            self.play(half);
        }
        let [wanted, moved] = [0, 1].map(|i| self.rigs[i].plugin.latency());
        if wanted != moved {
            return Err(format!("latency() is {moved} samples, but {wanted} in a new plugin with that value"));
        }
        let frames = WINDOW + 2 * range;
        let out = self.play(half.max(frames));
        let mut silent = true;
        for (c, (new, running)) in out[0].iter().zip(&out[1]).enumerate() {
            let [new, running] = [new, running].map(|channel| &channel[channel.len() - frames..]);
            if new.iter().chain(running).all(|&x| x == 0.0) {
                continue;
            }
            silent = false;
            let new = &new[range..range + WINDOW];
            let fit = |start: usize| likeness(new, &running[start..start + WINDOW]);
            let here = fit(range);
            if here >= 1.0 - TIE {
                continue; // nothing can fit better by more than a tie
            }
            let (best, start) = (0..=2 * range).map(|start| (fit(start), start)).fold((here, range), |a, b| if b.0 > a.0 { b } else { a });
            if best < 0.5 {
                return Err(format!("channel {c} cannot be compared: it is too unlike that of a new plugin with that value"));
            }
            if best > here + TIE {
                let side = if start > range { "late" } else { "early" };
                return Err(format!("channel {c} is {} samples too {side}, and latency() is {wanted}", start.abs_diff(range)));
            }
        }
        if silent {
            return Err("the output is silent, so its delay cannot be compared".into());
        }
        Ok(())
    }

    fn latencies_differ(&self) -> bool {
        self.rigs[0].plugin.latency() != self.rigs[1].plugin.latency()
    }
}

/// Normalised cross-correlation: 1 for the same signal at any level, 0 for unrelated ones.
fn likeness(a: &[f32], b: &[f32]) -> f64 {
    let (mut ab, mut aa, mut bb) = (0.0f64, 0.0f64, 0.0f64);
    for (&x, &y) in a.iter().zip(b) {
        let (x, y) = (f64::from(x), f64::from(y));
        ab += x * y;
        aa += x * x;
        bb += y * y;
    }
    let power = aa * bb;
    if power > 0.0 { ab / power.sqrt() } else { 0.0 }
}
