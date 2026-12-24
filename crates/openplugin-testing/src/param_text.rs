//! Checks that the text a host shows for a parameter reads back as the value it stands for.

use openplugin_core::{ParamInfo, Unit};

/// Check that every parameter's text reads back: what [`ParamInfo::format`] prints,
/// [`ParamInfo::parse`] must understand, because hosts let the user type into the field they show.
///
/// Tries 41 even steps of the normalised range, or every whole value of a switch or a choice. A
/// parameter fails when a text
///
/// - is empty or does not parse,
/// - reads back further away than 2 % of the range and 1 % of the value (not for `-inf`), or
/// - gives yet another value when the value it read back is printed and read again.
///
/// The texts themselves may differ: 999.96 Hz prints `1000.0 Hz`, which reads back as `1.00 kHz`.
/// Each parameter gives one message at most, for its first bad value.
///
/// ```
/// use openplugin_core::{ParamInfo, Unit};
/// use openplugin_testing::check_param_text;
///
/// // Percent is 0 to 100. This one shows "0%" up to one half.
/// let mix = ParamInfo::new("mix", "Mix", 0.0, 1.0, 1.0, Unit::Percent);
/// assert!(check_param_text(&[mix]).is_err());
/// ```
pub fn check_param_text(params: &[ParamInfo]) -> Result<(), Vec<String>> {
    let faults: Vec<String> = params.iter().filter_map(|p| fault(p).map(|text| format!("parameter {:?}: {text}", p.id))).collect();
    if faults.is_empty() { Ok(()) } else { Err(faults) }
}

fn fault(p: &ParamInfo) -> Option<String> {
    let steps = match p.unit {
        Unit::Toggle | Unit::Choice => ((p.max - p.min) as usize).clamp(1, 4096),
        _ => 40,
    };
    (0..=steps).find_map(|i| {
        let value = p.from_normalized(i as f32 / steps as f32);
        let text = p.format(value);
        if text.trim().is_empty() {
            return Some(format!("{value} prints an empty text"));
        }
        let Some(back) = p.parse(&text) else {
            return Some(format!("{value} prints {text:?}, which does not parse"));
        };
        let limit = (0.02 * (p.max - p.min)).max(0.01 * value.abs());
        if (back - value).abs() > limit && !text.trim().to_ascii_lowercase().starts_with("-inf") {
            return Some(format!("{value} prints {text:?}, which reads back as {back}"));
        }
        let second = p.format(back);
        match p.parse(&second) {
            Some(again) if again == back => None,
            again => Some(format!("{text:?} reads back as {back}, which prints {second:?} and then reads back as {again:?}")),
        }
    })
}
