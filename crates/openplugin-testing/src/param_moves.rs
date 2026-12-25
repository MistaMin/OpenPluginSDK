//! Checks that move a parameter while the plugin plays.

use std::cell::Cell;

use openplugin_core::Plugin;

use crate::conformance::Plan;
use crate::determinism::{compare, DeterminismOptions};
use crate::param_rewrite::writable;
use crate::rig::{Rig, Signal};
use crate::rng::{derive_seed, Rng};

/// How long a change has run when `reset` comes.
const RESET_AFTER_MS: [f32; 4] = [1.0, 7.0, 30.0, 120.0];

/// Check that the output does not depend on the block size while a parameter moves.
///
/// Plays noise once per parameter: after a third of the run the parameter jumps to its maximum,
/// after two thirds to its minimum, and the others stay at their defaults. Each run is repeated
/// in blocks of 1, 64 and random sizes and compared with blocks of `max_block`. As in a real
/// host, a block ends where the value changes, in every run at the same sample.
///
/// [`check_block_invariance`](crate::check_block_invariance) never moves a parameter, so it
/// passes a plugin that steps a glide once per block, or every 32 samples from the start of the
/// block. Such a plugin sounds a little different in every host;
/// [`ControlGrid`](openplugin_core::ControlGrid) is the cure. Let that check pass first: signal,
/// layout and tolerance are the same here.
///
/// These cannot pass as they are:
///
/// - A plugin that smooths once per block on purpose. Set a higher
///   [`tolerance`](DeterminismOptions::tolerance) and write the reason beside the number.
/// - A parameter whose change is built by a background job
///   ([`Loader`](openplugin_core::worker::Loader)): it arrives at a moment that depends on the clock.
///   List it in `except`.
///
/// Read-only parameters are left out, and so are those in `except`; an id there that is not a
/// parameter is an error. Each parameter renders [`DeterminismOptions::frames`] four times, once
/// in blocks of 1. Set fewer frames for a plugin with many parameters.
///
/// ```
/// # use example_editor::EditorGain as MyPlugin;
/// use openplugin_testing::{check_automation_blocks, DeterminismOptions};
///
/// let mut options = DeterminismOptions::default();
/// options.frames = 12_000;
/// check_automation_blocks(MyPlugin::default, &[], &options).unwrap();
/// ```
pub fn check_automation_blocks<P: Plugin>(make: impl Fn() -> P, except: &[&str], options: &DeterminismOptions) -> Result<(), String> {
    let rig = options.rig(make());
    let signal = rig.noise(options.seed, options.frames);
    for (index, p) in writable(rig.plugin.info().params, except)? {
        let writes = [(options.frames / 3, p.max), (options.frames / 3 * 2, p.min)];
        let play = |plan| render(&mut options.rig(make()), &signal, options, plan, index, &writes, options.frames);
        let expected = play(Plan::Fixed(options.max_block));
        for (case, plan) in [("blocks of 1", Plan::Fixed(1)), ("blocks of 64", Plan::Fixed(64)), ("blocks of random size", Plan::Random)] {
            compare(case, &expected, &play(plan), options.tolerance).map_err(|m| {
                format!(
                    "parameter {:?} jumps to {} at sample {} and to {} at sample {}: in {}, channel {}, sample {} is {} instead of {} as in blocks of {}",
                    p.id, p.max, writes[0].0, p.min, writes[1].0, m.case, m.channel, m.frame, m.got, m.expected, options.max_block
                )
            })?;
        }
    }
    Ok(())
}

/// Check that `reset` ends a change that is still running.
///
/// Plays noise, moves one parameter to the end of its range that is farther from its default,
/// plays 1, 7, 30 or 120 ms more and calls `reset`. From there `latency()` and the output must be
/// those of a new instance that was given the same value and a `reset`, which is what
/// [`Plugin::reset`] asks for.
///
/// Hosts write new values while the transport stands still and reset the plugin before it starts
/// again. A plugin that goes on with the old glide then begins with a fade that nobody asked for.
/// [`check_reset_is_fresh`](crate::check_reset_is_fresh) never moves a parameter; let it pass
/// first.
///
/// `except`, [`tolerance`](DeterminismOptions::tolerance) and what cannot pass are as for
/// [`check_automation_blocks`]. Each parameter renders [`DeterminismOptions::frames`] about six
/// times, in blocks of `max_block`.
///
/// ```
/// # use example_editor::EditorGain as MyPlugin;
/// use openplugin_testing::{check_reset_after_write, DeterminismOptions};
///
/// let mut options = DeterminismOptions::default();
/// options.frames = 12_000;
/// check_reset_after_write(MyPlugin::default, &[], &options).unwrap();
/// ```
pub fn check_reset_after_write<P: Plugin>(make: impl Fn() -> P, except: &[&str], options: &DeterminismOptions) -> Result<(), String> {
    let rig = options.rig(make());
    let signal = rig.noise(options.seed, options.frames);
    let write_at = options.frames / 3;
    let longest = write_at + frames_in(RESET_AFTER_MS[3], options);
    let before = rig.noise(derive_seed(options.seed, "before reset"), longest);
    let whole = Plan::Fixed(options.max_block);
    for (index, p) in writable(rig.plugin.info().params, except)? {
        let value = if p.to_normalized(p.default) < 0.5 { p.max } else { p.min };
        let mut new = options.rig(make());
        new.plugin.set_param_index(index, value);
        new.plugin.reset();
        let latency = new.plugin.latency();
        let expected = render(&mut new, &signal, options, whole, index, &[], options.frames);
        for ms in RESET_AFTER_MS {
            let when = || format!("after `reset`, {ms} ms after parameter {:?} went to {value},", p.id);
            let mut used = options.rig(make());
            render(&mut used, &before, options, whole, index, &[(write_at, value)], write_at + frames_in(ms, options));
            used.plugin.reset();
            if used.plugin.latency() != latency {
                return Err(format!("{} latency() is {} instead of the {latency} of a new instance", when(), used.plugin.latency()));
            }
            let got = render(&mut used, &signal, options, whole, index, &[], options.frames);
            compare("", &expected, &got, options.tolerance).map_err(|m| {
                format!("{} channel {}, sample {} is {} instead of the {} of a new instance", when(), m.channel, m.frame, m.got, m.expected)
            })?;
        }
    }
    Ok(())
}

fn frames_in(ms: f32, options: &DeterminismOptions) -> usize {
    (ms * 0.001 * options.sample_rate) as usize
}

/// Play `frames` of `signal` and set parameter `index` at each `(frame, value)` of `writes`, in
/// order. A block ends at each of them.
fn render<P: Plugin>(
    rig: &mut Rig<P>,
    signal: &Signal,
    options: &DeterminismOptions,
    plan: Plan,
    index: usize,
    writes: &[(usize, f32)],
    frames: usize,
) -> Vec<Vec<f32>> {
    let mut rng = Rng::new(derive_seed(options.seed, "blocks"));
    let max_block = rig.max_block;
    // Where the block that comes next starts and ends.
    let (start, end) = (Cell::new(0), Cell::new(0));
    let next = || {
        start.set(end.get());
        let stop = writes.iter().map(|w| w.0).find(|&at| at > start.get()).unwrap_or(frames);
        let n = plan.next(&mut rng, max_block).min(stop - start.get());
        end.set(start.get() + n);
        n
    };
    rig.render(signal, frames, next, |plugin, _| {
        for (_, value) in writes.iter().filter(|w| w.0 == start.get()) {
            plugin.set_param_index(index, *value);
        }
    })
}
