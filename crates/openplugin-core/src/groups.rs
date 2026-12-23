//! Parameter group path validation and hierarchy helpers.

use crate::ParamInfo;

/// Separates the names in a [`ParamInfo::group`] path.
pub const GROUP_SEPARATOR: char = '/';
/// Longest [`ParamInfo::group`] path, in bytes.
pub const GROUP_MAX_BYTES: usize = 255;

/// Why [`check_group`] refused a group path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum GroupError {
    /// A name is empty: the path starts or ends with `/`, or has `//`.
    EmptyName,
    /// A name starts or ends with a space (`"Filter / Envelope"`).
    UntrimmedName,
    /// A control character (below U+0020, or U+007F) is in the path.
    ControlCharacter,
    /// The path is longer than [`GROUP_MAX_BYTES`].
    TooLong,
}

/// Checks a group path: `""` (the top level), or names separated by `/`,
/// none empty, none starting or ending with a space, no control characters,
/// at most [`GROUP_MAX_BYTES`] bytes in all. `const`, so a parameter table
/// can be checked at build time (see [`groups_valid`]).
pub const fn check_group(path: &str) -> Result<(), GroupError> {
    let bytes = path.as_bytes();
    if bytes.is_empty() {
        return Ok(());
    }
    if bytes.len() > GROUP_MAX_BYTES {
        return Err(GroupError::TooLong);
    }
    let mut start = 0;
    let mut i = 0;
    while i <= bytes.len() {
        if i == bytes.len() || bytes[i] == b'/' {
            if i == start {
                return Err(GroupError::EmptyName);
            }
            if bytes[start] == b' ' || bytes[i - 1] == b' ' {
                return Err(GroupError::UntrimmedName);
            }
            start = i + 1;
        } else if bytes[i] < 0x20 || bytes[i] == 0x7f {
            return Err(GroupError::ControlCharacter);
        }
        i += 1;
    }
    Ok(())
}

/// Whether every parameter's group passes [`check_group`]. For a build-time
/// check of a parameter table:
///
/// ```
/// # use openplugin_core::{groups_valid, ParamInfo, Unit};
/// static PARAMS: [ParamInfo; 2] = [
///     ParamInfo::new("cutoff", "Cutoff", 20.0, 20_000.0, 1_000.0, Unit::Hz).with_group("Filter"),
///     ParamInfo::new("attack", "Attack", 0.0, 1.0, 0.01, Unit::Seconds).with_group("Filter/Envelope"),
/// ];
/// const _: () = assert!(groups_valid(&PARAMS));
/// ```
pub const fn groups_valid(params: &[ParamInfo]) -> bool {
    let mut i = 0;
    while i < params.len() {
        if check_group(params[i].group).is_err() {
            return false;
        }
        i += 1;
    }
    true
}

/// Every group path a parameter table uses, each once, parents included and
/// listed before their children: `"Filter/Envelope"` alone gives `"Filter"`,
/// then `"Filter/Envelope"`. Paths come in the order their first parameter
/// is declared. Empty when no parameter has a group. For format entries that
/// declare groups up front (LV2 `pg:Group`, VST3 units); main thread.
pub fn group_paths(params: &[ParamInfo]) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for param in params {
        let group = param.host_group();
        if group.is_empty() {
            continue;
        }
        for (at, _) in group.match_indices(GROUP_SEPARATOR).chain(std::iter::once((group.len(), ""))) {
            let path = &group[..at];
            if !out.contains(&path) {
                out.push(path);
            }
        }
    }
    out
}

/// The parent of a group path (`"Filter"` for `"Filter/Envelope"`), and `""`
/// for a top-level group. The last name is [`group_name`].
pub fn group_parent(path: &str) -> &str {
    path.rfind(GROUP_SEPARATOR).map_or("", |at| &path[..at])
}

/// The last name of a group path (`"Envelope"` for `"Filter/Envelope"`).
pub fn group_name(path: &str) -> &str {
    path.rfind(GROUP_SEPARATOR).map_or(path, |at| &path[at + 1..])
}
