//! Checks that every factory preset is complete and makes a sound.

use openplugin_core::{Category, ParamFlags, Plugin};

use crate::rig::{all_finite, Rig};

/// How [`check_presets`] plays each preset, and how loud it must be.
///
/// The struct may get more fields, so set them on a default:
///
/// ```
/// use openplugin_testing::PresetOptions;
///
/// let mut options = PresetOptions::default();
/// options.seconds = 6.0; // pads with a slow attack
/// assert_eq!(options.max_peak, 8.0);
/// ```
#[non_exhaustive]
#[derive(Clone, Debug)]
pub struct PresetOptions {
    /// Sample rate in Hz, one the plugin accepts. Default 48 kHz.
    pub sample_rate: f32,
    /// Block size in frames, also the `max_block` given to `prepare`. Default 256.
    pub block: usize,
    /// Length of each render. The input or the note lasts for the first third. Default 1.5.
    pub seconds: f32,
    /// A lower output peak counts as silent. Default 0.001 (-60 dBFS).
    pub min_peak: f32,
    /// A higher output peak counts as far too loud. Default 8 (+18 dBFS).
    pub max_peak: f32,
}

impl Default for PresetOptions {
    fn default() -> Self {
        Self { sample_rate: 48_000.0, block: 256, seconds: 1.5, min_peak: 0.001, max_peak: 8.0 }
    }
}

/// Check every factory preset: it has a name of its own and one value inside the range for every
/// parameter, and with it the plugin puts out a finite signal that is neither silent nor far too
/// loud.
///
/// Each preset gets a fresh plugin in its default layout. An effect plays noise at -12 dBFS for
/// the first third and silence after it. An instrument ([`Category::Instrument`], or a layout
/// without an input) plays one held note for the first third and gets no noise, which it could
/// pass on and hide a silent voice. A plugin without presets passes. Every fault is one message
/// that names the preset.
///
/// The check hears the whole output. So a reverb preset whose reverb is silent passes when its
/// mix lets the dry signal through; test such a plugin with the mix at 100 % as well.
///
/// ```
/// # use example_editor::EditorGain as MyPlugin;
/// use openplugin_testing::{check_presets, PresetOptions};
///
/// check_presets(MyPlugin::default, &PresetOptions::default()).unwrap();
/// ```
pub fn check_presets<P: Plugin>(make: impl Fn() -> P, options: &PresetOptions) -> Result<(), Vec<String>> {
    let mut faults = Vec::new();
    let mut names: Vec<&'static str> = Vec::new();
    for index in 0..make().preset_count() {
        let plugin = make();
        let name = plugin.preset_name(index);
        let mut fault = |text: String| faults.push(format!("preset {index} {name:?}: {text}"));
        if name.trim().is_empty() {
            fault("it has no name".to_string());
        } else if names.contains(&name) {
            fault("an earlier preset has the same name".to_string());
        }
        names.push(name);
        let params = plugin.info().params;
        let Some(values) = plugin.preset_values(index) else {
            fault("preset_values is None".to_string());
            continue;
        };
        if values.len() != params.len() {
            fault(format!("{} values for {} parameters", values.len(), params.len()));
            continue;
        }
        for (p, v) in params.iter().zip(values) {
            if !(p.min..=p.max).contains(v) {
                fault(format!("{:?} is {v}, outside {}..{}", p.id, p.min, p.max));
            }
        }
        match play(plugin, values, options) {
            Err(text) => fault(text),
            Ok(peak) if peak < options.min_peak => fault(format!("silent: its peak is {peak}, under {}", options.min_peak)),
            Ok(peak) if peak > options.max_peak => fault(format!("too loud: its peak is {peak}, over {}", options.max_peak)),
            Ok(_) => {}
        }
    }
    if faults.is_empty() { Ok(()) } else { Err(faults) }
}

/// The peak of the output with `values` set.
fn play<P: Plugin>(mut plugin: P, values: &[f32], options: &PresetOptions) -> Result<f32, String> {
    let info = plugin.info();
    for (index, (p, &value)) in info.params.iter().zip(values).enumerate() {
        if !p.flags.contains(ParamFlags::READ_ONLY) {
            plugin.set_param_index(index, value);
        }
    }
    let mut rig = Rig::new(plugin, options.sample_rate, options.block);
    let frames = (options.seconds * options.sample_rate) as usize;
    let third = frames / 3;
    let mut input = rig.noise(0x0BE0_5EED, frames);
    let instrument = info.category == Category::Instrument || rig.inputs() == 0;
    input.mute(if instrument { 0 } else { third });
    let mut out = rig.output();
    rig.note_on();
    rig.play(&input, 0..third, &mut out);
    rig.note_off();
    rig.play(&input, third..frames, &mut out);
    all_finite("while it plays", &out)?;
    Ok(out.iter().flatten().fold(0.0, |peak, s| s.abs().max(peak)))
}
