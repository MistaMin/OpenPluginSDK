//! Checks that a released parameter table keeps its meaning: hosts store ids, positions and
//! normalised values, so a change of any of them breaks saved projects.

use openplugin_core::identity::{param_aax_ids, state_is_keyed, AAX_PARAM_ID_MAX};
use openplugin_core::{HostSpace, ParamIdMap, ParamInfo, PinFormat, Taper, Unit};

/// The first line of a table, before the format number.
const HEADER: &str = "# openplugin parameter table, format ";
const FORMAT: &str = "1";
/// One tab-separated column each. New ones go at the end: [`check_param_table`] ignores columns
/// it does not know, and compares every one from `min` on.
const COLUMNS: [&str; 12] =
    ["id", "name", "min", "max", "default", "taper", "steps", "normalized_in", "clap_id", "vst3_id", "au_id", "aax_id"];

/// The shortest text that reads back to the same bits, with -0 written as 0.
fn number(v: f32) -> String {
    (v + 0.0).to_string()
}

fn row(p: &ParamInfo, ids: [Option<u32>; 3], aax: &str) -> [String; COLUMNS.len()] {
    let taper = match p.taper {
        Taper::Linear => "linear".to_string(),
        Taper::Log => "log".to_string(),
        Taper::Skew(s) => format!("skew {}", number(s.get())),
        other => format!("{other:?}"),
    };
    // `ParamInfo::clamp` rounds these two to whole values and ignores `steps`.
    let steps = match p.unit {
        Unit::Toggle | Unit::Choice => "whole".to_string(),
        _ if p.steps <= 1 => "0".to_string(),
        _ => p.steps.to_string(),
    };
    let normalized = match (p.normalized_in.contains(HostSpace::CLAP), p.normalized_in.contains(HostSpace::SHELLS)) {
        (false, false) => "-",
        (true, false) => "clap",
        (false, true) => "shells",
        (true, true) => "clap+shells",
    };
    let [clap, vst3, au] = ids.map(|id| id.map_or_else(String::new, |id| id.to_string()));
    [
        p.id.to_string(),
        p.name.to_string(),
        number(p.min),
        number(p.max),
        number(p.default),
        taper,
        steps,
        normalized.to_string(),
        clap,
        vst3,
        au,
        aax.to_string(),
    ]
}

/// Every parameter as it is written, with the ids each format really uses.
fn rows(params: &[ParamInfo]) -> Result<Vec<[String; COLUMNS.len()]>, Vec<String>> {
    let refused: Vec<String> = params
        .iter()
        .filter(|p| [p.id, p.name].iter().any(|t| t.contains(['\t', '\n', '\r'])))
        .map(|p| format!("parameter {:?} ({:?}) has a tab or a line break in its id or name", p.id, p.name))
        .collect();
    if !refused.is_empty() {
        return Err(refused);
    }
    let maps = [PinFormat::Clap, PinFormat::Vst3, PinFormat::Au].map(|format| ParamIdMap::new(params, format));
    // A set of pins AAX cannot carry is ignored as a whole.
    let aax = param_aax_ids(params).unwrap_or_else(|_| params.iter().map(|p| p.id).collect());
    Ok(params.iter().enumerate().map(|(i, p)| row(p, std::array::from_fn(|f| maps[f].id(i)), aax[i])).collect())
}

/// The parameter table as text, to save in the repository when a version is released and to give
/// to [`check_param_table`] from then on.
///
/// The first line holds the format number and the column names. Then comes one line per
/// parameter, with tabs between the columns and every number written so that it reads back to the
/// same bits. A later SDK may add columns at the end; this one ignores columns it does not know.
///
/// # Panics
///
/// When an id or a name holds a tab or a line break, which the text cannot carry.
///
/// ```
/// use openplugin_core::{ParamInfo, Unit};
/// use openplugin_testing::{check_param_table, write_param_table};
///
/// let released = write_param_table(&[ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db)]);
/// let wider = [ParamInfo::new("gain", "Gain", -48.0, 24.0, 0.0, Unit::Db)];
/// assert_eq!(check_param_table(&released, &wider).unwrap_err(), [r#"parameter "gain": min was -24, now -48"#]);
/// ```
pub fn write_param_table(params: &[ParamInfo]) -> String {
    let rows = rows(params).unwrap_or_else(|refused| panic!("{}", refused.join("; ")));
    let mut text = format!("{HEADER}{FORMAT}: {}\n", COLUMNS.join(", "));
    for row in rows {
        text.push_str(&row.join("\t"));
        text.push('\n');
    }
    text
}

/// Compare the parameter table of now with a `released` one from [`write_param_table`].
///
/// The rules are those of `docs/VERSIONING.md`, "Parameter ids and order":
///
/// - Without identity pins every released parameter keeps its position, and new ones go at the end.
/// - A table saved by id ([`state_is_keyed`]) may be reordered; every released parameter is then
///   found by its id.
/// - Either way a parameter keeps its range, default, taper, steps, `normalized_in`, and its ids
///   in CLAP, VST3, Audio Unit and AAX. A wider range is an error too: hosts store automation
///   normalised, so the same stored value would mean something else.
/// - A new display name, unit label or choice text is not an error.
///
/// Every difference is one message that names the parameter. A removed parameter is an error,
/// because its automation is lost; if you mean it, write the table again.
pub fn check_param_table(released: &str, now: &[ParamInfo]) -> Result<(), Vec<String>> {
    let rows = rows(now)?;
    let mut lines = released.lines();
    let format = lines.next().and_then(|l| l.strip_prefix(HEADER)).and_then(|l| l.split(':').next());
    if format != Some(FORMAT) {
        return Err(vec![format!("the released table does not start with \"{HEADER}{FORMAT}\"")]);
    }
    let keyed = state_is_keyed(now);
    let mut faults = Vec::new();
    for (index, line) in lines.filter(|l| !l.is_empty()).enumerate() {
        let old: Vec<&str> = line.split('\t').collect();
        if old.len() < COLUMNS.len() {
            faults.push(format!("the released table has {} columns instead of {} for parameter {index}", old.len(), COLUMNS.len()));
            continue;
        }
        let id = old[0];
        let in_place = rows.get(index).filter(|row| row[0] == id);
        let found = in_place.map(|_| index).or_else(|| rows.iter().position(|row| row[0] == id));
        match found {
            None => faults.push(format!("parameter {id:?} is gone: its automation and saved values are lost")),
            Some(at) if at != index && !keyed => faults.push(format!(
                "parameter {id:?} moved from position {index} to {at}: without identity pins, new parameters go at the end"
            )),
            Some(at) => {
                for (column, (was, is)) in COLUMNS.iter().zip(old.iter().zip(&rows[at])).skip(2) {
                    if was != is {
                        faults.push(format!("parameter {id:?}: {column} was {was}, now {is}"));
                    }
                }
            }
        }
    }
    if faults.is_empty() { Ok(()) } else { Err(faults) }
}

/// Check the parameter ids themselves, before a first release: none is empty or used twice, and
/// each is an id AAX can carry (its pin, or else [`ParamInfo::id`]).
///
/// An AAX id is 1 to 31 printable ASCII characters. The SDK checks that for pinned ids only
/// ([`openplugin_core::identity::check_pins`]), because older tables were never checked, so a
/// longer `id` without a pin goes unnoticed until Pro Tools.
///
/// ```
/// use openplugin_core::{ParamInfo, Unit};
/// use openplugin_testing::check_param_ids;
///
/// let long = ParamInfo::new("lookahead_time_in_milliseconds_x", "Lookahead", 0.0, 10.0, 5.0, Unit::Ms);
/// assert!(check_param_ids(&[long.clone()]).is_err());
/// assert!(check_param_ids(&[long.with_aax_id("lookahead")]).is_ok());
/// ```
pub fn check_param_ids(params: &[ParamInfo]) -> Result<(), Vec<String>> {
    let mut faults = Vec::new();
    for (index, p) in params.iter().enumerate() {
        if p.id.is_empty() {
            faults.push(format!("parameter {index} ({:?}) has an empty id", p.name));
            continue;
        }
        if let Some(first) = params[..index].iter().position(|earlier| earlier.id == p.id) {
            faults.push(format!("parameters {first} and {index} both have the id {:?}", p.id));
        }
        // As a pin, so the SDK's own rule for pinned ids applies.
        let aax = p.pins.aax.unwrap_or(p.id);
        if param_aax_ids(&[p.clone().with_aax_id(aax)]).is_err() {
            faults.push(format!(
                "parameter {:?}: the AAX id {aax:?} is not 1 to {AAX_PARAM_ID_MAX} printable ASCII characters, or is the bypass id",
                p.id
            ));
        }
    }
    if faults.is_empty() { Ok(()) } else { Err(faults) }
}
