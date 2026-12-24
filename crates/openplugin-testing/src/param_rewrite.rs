//! Checks that writing a parameter's own value again changes nothing.

use openplugin_core::{ParamFlags, ParamInfo, Plugin};

use crate::determinism::{compare, DeterminismOptions};

/// Check that writing the value a parameter already has does not change the output.
///
/// Hosts write values that did not change: at the start of playback, with every automation point
/// on a flat line, after a state load. A plugin that restarts a smoother or clears a filter on
/// each write then clicks, or loses its tail.
///
/// Renders noise once, and then once more per parameter with its current value written before
/// every block. The output must stay the same. Signal, layout and tolerance are those of
/// [`check_block_invariance`](crate::check_block_invariance), in blocks of `max_block`. So the
/// plugin must give the same output twice to begin with, and a plugin with 100 parameters
/// renders 101 times [`DeterminismOptions::frames`].
///
/// Read-only parameters are left out, and so are those in `except`: a trigger or a "clear"
/// button is meant to act on every write. An id in `except` that is not a parameter is an error.
/// The message names the first parameter that fails and the first sample that differs.
///
/// ```
/// # use example_editor::EditorGain as MyPlugin;
/// use openplugin_testing::{check_param_rewrite, DeterminismOptions};
///
/// check_param_rewrite(MyPlugin::default, &[], &DeterminismOptions::default()).unwrap();
/// assert!(check_param_rewrite(MyPlugin::default, &["no such id"], &DeterminismOptions::default()).is_err());
/// ```
pub fn check_param_rewrite<P: Plugin>(make: impl Fn() -> P, except: &[&str], options: &DeterminismOptions) -> Result<(), String> {
    let mut rig = options.rig(make());
    let params = writable(rig.plugin.info().params, except)?;
    let signal = rig.noise(options.seed, options.frames);
    let whole = || options.max_block;
    let expected = rig.render(&signal, options.frames, whole, |_, _| {});
    for (index, p) in params {
        let mut rig = options.rig(make());
        let Some(value) = rig.plugin.param(p.id) else {
            return Err(format!("param({:?}) is None for a parameter in the table", p.id));
        };
        let got = rig.render(&signal, options.frames, whole, |plugin, _| {
            plugin.set_param_index(index, value);
        });
        compare(p.id, &expected, &got, options.tolerance).map_err(|m| {
            format!(
                "writing the current value {value} of parameter {:?} again changed the output: channel {}, sample {} is {} instead of {}",
                m.case, m.channel, m.frame, m.got, m.expected
            )
        })?;
    }
    Ok(())
}

/// The parameters a check may write, with their index: neither read-only nor in `except`, where
/// every id must be a parameter.
pub(crate) fn writable(params: &'static [ParamInfo], except: &[&str]) -> Result<Vec<(usize, &'static ParamInfo)>, String> {
    if let Some(id) = except.iter().find(|id| params.iter().all(|p| p.id != **id)) {
        return Err(format!("{id:?} in `except` is not a parameter"));
    }
    let wanted = |p: &ParamInfo| !p.flags.contains(ParamFlags::READ_ONLY) && !except.contains(&p.id);
    Ok(params.iter().enumerate().filter(|(_, p)| wanted(p)).collect())
}
