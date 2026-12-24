//! Parameter metadata, units, tapers, host value spaces, and formatting/parsing.

use crate::groups::{check_group, GROUP_SEPARATOR};
use crate::identity::ParamPins;
use crate::layout::ParamFlags;

/// Display unit of a parameter. `Toggle` and `Choice` are more than a label:
/// they make [`ParamInfo::clamp`] round to whole values, and select what
/// [`ParamInfo::format`] prints and [`ParamInfo::parse`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub enum Unit {
    /// No unit; prints two decimals.
    None,
    /// Decibels; prints `-inf dB` at or below -95.9.
    Db,
    /// Hertz; prints in kHz from 1000 up.
    Hz,
    /// Milliseconds; prints two decimals below 1 ms.
    Ms,
    /// Percent (the value is 0..100, not 0..1).
    Percent,
    /// A ratio printed as `n:1`.
    Ratio,
    /// Semitones.
    Semitones,
    /// Cents.
    Cents,
    /// Seconds.
    Seconds,
    /// A switch: values round to whole numbers, 0.5 and up prints `On`.
    Toggle,
    /// An index into [`ParamInfo::choices`]: values round to whole numbers.
    Choice,
}

/// Taper describing how normalized 0..1 travel maps onto parameter values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub enum Taper {
    /// Travel is proportional to the value.
    Linear,
    /// Travel is proportional to the logarithm of the value (equal travel per
    /// octave or decade). Needs `min > 0`; with `min <= 0` it acts as [`Taper::Linear`].
    Log,
    /// Travel is the linear proportion raised to the skew: `t = ((v - min) / (max - min)) ^ skew`,
    /// so a skew below 1 gives the low end more travel. The skewed ranges many plugin SDKs offer;
    /// a port keeps the old curve, and with it the meaning of saved normalized automation.
    Skew(Skew),
}

/// The exponent of [`Taper::Skew`], kept as `f32` bits so a taper stays `Eq` and `Hash`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
///
/// ```
/// use openplugin_core::{ParamInfo, Skew, Taper, Unit};
/// let p = ParamInfo::new("time", "Time", 0.0, 1000.0, 100.0, Unit::Ms)
///     .with_taper(Taper::Skew(Skew::new(0.5)));
/// assert!((p.to_normalized(250.0) - 0.5).abs() < 1e-6);
/// ```
pub struct Skew(u32);

impl Skew {
    /// The exponent `skew`. One that is not finite and positive makes the
    /// taper act as [`Taper::Linear`].
    ///
    /// `ln(0.5) / ln((c - min) / (max - min))` puts the value `c` in the middle of
    /// the travel: 0.2299 for 1 kHz in 20 Hz to 20 kHz. Write the number into a
    /// `static` table, because `ln` is not `const`.
    pub const fn new(skew: f32) -> Self {
        Self(skew.to_bits())
    }

    /// The exponent given to [`Skew::new`].
    pub fn get(self) -> f32 {
        f32::from_bits(self.0)
    }
}

/// The formats in which a parameter shows hosts its normalized 0..1 travel instead of plain units
/// ([`ParamInfo::with_normalized_in`]). The plugin, its editor and `set_param` still see plain values;
/// only the host-facing value, range and default change. It is the value space of a plugin from an
/// SDK that published normalized values, so automation saved with that plugin replays on a port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize)]
///
/// ```
/// use openplugin_core::{HostSpace, ParamInfo, Unit};
/// let p = ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db)
///     .with_normalized_in(HostSpace::CLAP.union(HostSpace::SHELLS));
/// assert_eq!(p.to_host(HostSpace::CLAP, 0.0), 0.5);
/// assert_eq!(p.to_host(HostSpace::PLAIN, 0.0), 0.0);
/// ```
pub struct HostSpace(u8);

impl HostSpace {
    /// Plain units in every format (the default).
    pub const PLAIN: Self = Self(0);
    /// CLAP `param_info`, values, events and text.
    pub const CLAP: Self = Self(1);
    /// The VST3, Audio Unit and AAX shells (`op_shell_*` and the editor bridge). VST3 and AAX
    /// automation is normalized anyway; the Audio Unit's values and ranges become 0..1.
    pub const SHELLS: Self = Self(4);

    /// Both sets of formats.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Whether every format in `other` is in `self`. Always `false` for
    /// [`HostSpace::PLAIN`], which names no format.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0 && other.0 != 0
    }

    /// Whether no format is named: plain units everywhere.
    pub const fn is_plain(&self) -> bool {
        self.0 == 0
    }
}

/// A parameter's own value text: how a plain value prints and how typed text reads back
/// ([`ParamInfo::with_text`]). `parse` returns a plain value; the result is clamped afterwards.
/// Two `ParamText`s are equal when both function pointers are.
///
/// ```
/// use openplugin_core::{ParamInfo, Unit};
/// fn format(v: f32) -> String { format!("{v:.0} voices") }
/// fn parse(t: &str) -> Option<f32> { t.trim_end_matches(" voices").parse().ok() }
/// let p = ParamInfo::new("voices", "Voices", 1.0, 16.0, 8.0, Unit::None).with_text(format, parse);
/// assert_eq!(p.format(4.0), "4 voices");
/// assert_eq!(p.parse("99 voices"), Some(16.0));
/// ```
#[derive(Clone, Copy)]
pub struct ParamText {
    /// Prints a plain value; it is given the value already clamped. Main
    /// thread; it may allocate.
    pub format: fn(f32) -> String,
    /// Reads typed text as a plain value, or `None` when it is not one. A
    /// value that is not finite is refused; others are clamped.
    pub parse: fn(&str) -> Option<f32>,
}

impl std::fmt::Debug for ParamText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ParamText")
    }
}

impl PartialEq for ParamText {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::fn_addr_eq(self.format, other.format) && std::ptr::fn_addr_eq(self.parse, other.parse)
    }
}

/// Static description of a single plugin parameter.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[non_exhaustive]
pub struct ParamInfo {
    /// Stable identifier, unique in the table. Saved state is keyed by it,
    /// and AAX uses it as the parameter id unless pinned.
    pub id: &'static str,
    /// Name shown to the user.
    pub name: &'static str,
    /// Lowest plain value.
    pub min: f32,
    /// Highest plain value.
    pub max: f32,
    /// Plain value on load and reset; also what NaN clamps to.
    pub default: f32,
    /// Display unit; `Toggle` and `Choice` also make values whole.
    pub unit: Unit,
    /// How normalized 0..1 travel maps to the plain range.
    pub taper: Taper,
    /// Choice labels for `Unit::Choice` (value is integer index).
    pub choices: &'static [&'static str],
    /// Discrete positions including the endpoints. `0` or `1` means continuous.
    /// A host turns this into `(max - min) / (steps - 1)`.
    pub steps: u32,
    /// Host roles. [`ParamInfo::new`] sets [`ParamFlags::AUTOMATABLE`].
    pub flags: ParamFlags,
    /// The group a host lists the parameter under: names separated by `/`,
    /// outermost first (`"Filter/Envelope"`). Empty is the top level. Set it
    /// with [`ParamInfo::with_group`]; [`crate::check_group`] says what a valid path
    /// is, and a host is shown an invalid one as the top level.
    #[serde(skip_serializing_if = "str::is_empty")]
    pub group: &'static str,
    /// The identifiers hosts store for this parameter, where they are set
    /// explicitly ([`crate::identity`]). Empty leaves every one derived: the
    /// parameter's position for CLAP, VST3 and Audio Unit, and [`Self::id`]
    /// for AAX. Set them with [`ParamInfo::with_host_id`] and the per-format
    /// forms.
    #[serde(skip_serializing_if = "ParamPins::is_empty")]
    pub pins: ParamPins,
    /// Formats that show hosts normalized values ([`ParamInfo::with_normalized_in`]).
    #[serde(skip_serializing_if = "HostSpace::is_plain")]
    pub normalized_in: HostSpace,
    /// The parameter's own value text ([`ParamInfo::with_text`]); `None` prints by [`Unit`].
    #[serde(skip)]
    pub text: Option<ParamText>,
}

impl ParamInfo {
    /// An automatable parameter from `min` to `max` (plain units) starting at
    /// `default`, linear taper, continuous, top-level group, no pins. `const`,
    /// so a parameter table can be a `static`. Nothing is checked here, and
    /// [`ParamInfo::clamp`] uses [`f32::clamp`], which panics when `min > max`
    /// or either is NaN: keep `min <= max`.
    ///
    /// ```
    /// use openplugin_core::{ParamInfo, Taper, Unit};
    /// static PARAMS: [ParamInfo; 2] = [
    ///     ParamInfo::new("cutoff", "Cutoff", 20.0, 20_000.0, 1_000.0, Unit::Hz).with_taper(Taper::Log),
    ///     ParamInfo::new("mode", "Mode", 0.0, 2.0, 0.0, Unit::Choice).with_choices(&["A", "B", "C"]),
    /// ];
    /// assert_eq!(PARAMS[0].format(1500.0), "1.50 kHz");
    /// assert_eq!(PARAMS[1].parse("b"), Some(1.0));
    /// ```
    pub const fn new(
        id: &'static str,
        name: &'static str,
        min: f32,
        max: f32,
        default: f32,
        unit: Unit,
    ) -> Self {
        Self {
            id,
            name,
            min,
            max,
            default,
            unit,
            taper: Taper::Linear,
            choices: &[],
            steps: 0,
            flags: ParamFlags::AUTOMATABLE,
            group: "",
            pins: ParamPins::NONE,
            normalized_in: HostSpace::PLAIN,
            text: None,
        }
    }

    /// Set the taper ([`Taper::Linear`] by default).
    pub const fn with_taper(mut self, taper: Taper) -> Self {
        self.taper = taper;
        self
    }

    /// Show hosts normalized 0..1 values in `formats` ([`HostSpace`]).
    pub const fn with_normalized_in(mut self, formats: HostSpace) -> Self {
        self.normalized_in = formats;
        self
    }

    /// Print and read values with the plugin's own functions instead of by [`Unit`].
    pub const fn with_text(mut self, format: fn(f32) -> String, parse: fn(&str) -> Option<f32>) -> Self {
        self.text = Some(ParamText { format, parse });
        self
    }

    /// The value a host in `format` sees for the plain value `plain`.
    pub fn to_host(&self, format: HostSpace, plain: f32) -> f32 {
        if self.normalized_in.contains(format) { self.to_normalized(plain) } else { plain }
    }

    /// The plain value for a value a host in `format` sent, clamped.
    pub fn from_host(&self, format: HostSpace, value: f32) -> f32 {
        if self.normalized_in.contains(format) { self.from_normalized(value) } else { self.clamp(value) }
    }

    /// Minimum, maximum and default as a host in `format` sees them.
    pub fn host_range(&self, format: HostSpace) -> (f32, f32, f32) {
        if self.normalized_in.contains(format) {
            (0.0, 1.0, self.to_normalized(self.default))
        } else {
            (self.min, self.max, self.default)
        }
    }

    /// Snap the value to `steps` positions, including both endpoints.
    pub const fn with_steps(mut self, steps: u32) -> Self {
        self.steps = steps;
        self
    }

    /// Set the choice labels and make the unit [`Unit::Choice`]. `min` and
    /// `max` are not changed: set them to `0` and `choices.len() - 1`.
    pub const fn with_choices(mut self, choices: &'static [&'static str]) -> Self {
        self.choices = choices;
        self.unit = Unit::Choice;
        self
    }

    /// Replace the flag word.
    pub const fn with_flags(mut self, flags: ParamFlags) -> Self {
        self.flags = flags;
        self
    }

    /// List the parameter under a group: names separated by `/`, outermost
    /// first, as in `"Filter/Envelope"`. `""` is the top level. A path that
    /// [`crate::check_group`] refuses is shown to hosts as the top level; assert
    /// [`crate::groups_valid`] on the parameter table to catch one at build time.
    pub const fn with_group(mut self, group: &'static str) -> Self {
        self.group = group;
        self
    }

    /// Pin the number hosts store for this parameter in CLAP (`param_id`),
    /// VST3 (`ParamID`) and Audio Unit (`AudioUnitParameterID`) to `id`, in
    /// place of the parameter's position in the table. Automation and saved
    /// projects then follow the parameter when the table is reordered or
    /// grows. Once released, the number never changes. Ids must be unique in
    /// the table; a parameter without a pin keeps its position as its id. See
    /// [`crate::identity`] for the ids a format reserves, and
    /// [`crate::identity::check_pins`] to test a table.
    ///
    /// A table with any pin is also saved by [`Self::id`] instead of by
    /// position ([`crate::identity::state_is_keyed`]).
    pub const fn with_host_id(mut self, id: u32) -> Self {
        self.pins.clap = Some(id);
        self.pins.vst3 = Some(id);
        self.pins.au = Some(id);
        self
    }

    /// Pin the CLAP `param_id` alone, for a port whose formats used different numbers.
    pub const fn with_clap_id(mut self, id: u32) -> Self {
        self.pins.clap = Some(id);
        self
    }

    /// Pin the VST3 `ParamID` alone. At most `0x7FFF_FFFF`.
    pub const fn with_vst3_id(mut self, id: u32) -> Self {
        self.pins.vst3 = Some(id);
        self
    }

    /// Pin the `AudioUnitParameterID` alone.
    pub const fn with_au_id(mut self, id: u32) -> Self {
        self.pins.au = Some(id);
        self
    }

    /// Pin the AAX parameter id (1 to 31 printable ASCII characters) in place
    /// of [`Self::id`]. Pro Tools stores automation by it.
    pub const fn with_aax_id(mut self, id: &'static str) -> Self {
        self.pins.aax = Some(id);
        self
    }

    /// The group path every format shows: [`Self::group`] when [`crate::check_group`]
    /// accepts it, otherwise `""` (the top level).
    pub const fn host_group(&self) -> &'static str {
        match check_group(self.group) {
            Ok(()) => self.group,
            Err(_) => "",
        }
    }

    /// The names of [`Self::host_group`], outermost first; none at the top level.
    pub fn group_names(&self) -> impl Iterator<Item = &'static str> {
        let group = self.host_group();
        group.split(GROUP_SEPARATOR).filter(move |_| !group.is_empty())
    }

    /// Add one flag. Read-only and not-realtime clear [`ParamFlags::AUTOMATABLE`].
    pub const fn with_flag(mut self, flag: ParamFlags) -> Self {
        self.flags = self.flags.union(flag);
        if flag.contains(ParamFlags::READ_ONLY) || flag.contains(ParamFlags::NOT_REALTIME) {
            self.flags = self.flags.difference(ParamFlags::AUTOMATABLE);
        }
        self
    }

    /// Clamps value safely into range; NaN falls back to default.
    pub fn clamp(&self, value: f32) -> f32 {
        let v = if value.is_nan() { self.default } else { value };
        let v = v.clamp(self.min, self.max);
        let v = match self.unit {
            Unit::Toggle | Unit::Choice => v.round().clamp(self.min, self.max),
            _ => v,
        };
        self.snap_steps(v)
    }

    fn snap_steps(&self, value: f32) -> f32 {
        if self.steps <= 1 || matches!(self.unit, Unit::Toggle | Unit::Choice) {
            return value;
        }
        let span = self.max - self.min;
        let divisions = (self.steps - 1) as f32;
        if span <= 0.0 || !divisions.is_finite() {
            return value;
        }
        let position = ((value - self.min) / span * divisions).round() / divisions;
        self.min + span * position.clamp(0.0, 1.0)
    }

    /// Maps a raw value to normalized 0..1 travel honoring the taper.
    pub fn to_normalized(&self, value: f32) -> f32 {
        let v = self.clamp(value);
        let span = self.max - self.min;
        if span <= 0.0 {
            return 0.0;
        }
        match self.taper {
            Taper::Log if self.min > 0.0 => {
                ((v / self.min).ln() / (self.max / self.min).ln()).clamp(0.0, 1.0)
            }
            Taper::Skew(s) if s.get() > 0.0 && s.get().is_finite() => {
                let p = ((v - self.min) / span).clamp(0.0, 1.0);
                if p > 0.0 { (p.ln() * s.get()).exp().clamp(0.0, 1.0) } else { 0.0 }
            }
            _ => ((v - self.min) / span).clamp(0.0, 1.0),
        }
    }

    /// Maps normalized 0..1 travel back to raw parameter value honoring the taper.
    pub fn from_normalized(&self, t: f32) -> f32 {
        let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
        let v = match self.taper {
            Taper::Log if self.min > 0.0 => self.min * (self.max / self.min).powf(t),
            Taper::Skew(s) if s.get() > 0.0 && s.get().is_finite() => {
                let p = if t > 0.0 { (t.ln() / s.get()).exp() } else { 0.0 };
                self.min + (self.max - self.min) * p
            }
            _ => self.min + (self.max - self.min) * t,
        };
        self.clamp(v)
    }

    /// Reads a value a user typed, or one [`Self::format`] printed, back into
    /// plain units. It accepts a choice name or its index, `On`/`Off` (also
    /// `yes`/`no`, `true`/`false`), `-inf`, and a number with an optional
    /// unit: `kHz`/`Hz`, `ms`/`s`, `dB`, `%`, `:1`, `st`, `ct`. A unit that
    /// scales converts to the parameter's own unit (`1.5 kHz` is 1500 for a
    /// Hz parameter, `250 ms` is 0.25 for a seconds parameter). The result is
    /// clamped like [`Self::clamp`]. `None` when the text is not a value.
    pub fn parse(&self, text: &str) -> Option<f32> {
        let t = text.trim();
        if t.is_empty() {
            return None;
        }
        if let Some(own) = self.text {
            return (own.parse)(t).filter(|v| v.is_finite()).map(|v| self.clamp(v));
        }
        // `format` names a choice by its value, so the position is the value.
        if let Some(i) = self.choices.iter().position(|c| c.trim().eq_ignore_ascii_case(t)) {
            return Some(self.clamp(i as f32));
        }
        let lower = t.to_ascii_lowercase();
        let switch = match lower.as_str() {
            "on" | "yes" | "true" => Some(1.0),
            "off" | "no" | "false" => Some(0.0),
            _ => None,
        };
        if let Some(v) = switch {
            if matches!(self.unit, Unit::Toggle) || (self.min <= v && v <= self.max) {
                return Some(self.clamp(v));
            }
        }
        if lower.starts_with("-inf") {
            return Some(self.min);
        }
        let end = lower
            .char_indices()
            .find(|&(i, c)| {
                !(c.is_ascii_digit()
                    || c == '.'
                    || ((c == '-' || c == '+') && i == 0)
                    || (c == 'e' && i > 0 && lower[i + 1..].starts_with(|n: char| n.is_ascii_digit() || n == '-' || n == '+')))
            })
            .map(|(i, _)| i)
            .unwrap_or(lower.len());
        let number: f32 = lower[..end].parse().ok()?;
        if !number.is_finite() {
            return None;
        }
        let suffix = lower[end..].trim();
        let value = match (suffix, self.unit) {
            ("khz", Unit::Hz) => number * 1000.0,
            ("hz", Unit::Hz) => number,
            ("ms", Unit::Seconds) => number / 1000.0,
            ("s" | "sec", Unit::Ms) => number * 1000.0,
            ("", _)
            | ("hz", _)
            | ("khz", _)
            | ("ms", _)
            | ("s" | "sec", _)
            | ("db", _)
            | ("%", _)
            | (":1", _)
            | ("st", _)
            | ("ct", _) => number,
            _ => return None,
        };
        Some(self.clamp(value))
    }

    /// Formats a parameter value for display with appropriate units.
    pub fn format(&self, value: f32) -> String {
        let v = self.clamp(value);
        if let Some(own) = self.text {
            return (own.format)(v);
        }
        match self.unit {
            Unit::Choice => self
                .choices
                .get(v as usize)
                .map(|s| (*s).to_string())
                .unwrap_or_else(|| format!("{v}")),
            Unit::Toggle => (if v >= 0.5 { "On" } else { "Off" }).to_string(),
            Unit::Db => {
                if v <= -95.9 {
                    "-inf dB".to_string()
                } else {
                    format!("{} dB", number(v, 1))
                }
            }
            Unit::Hz => {
                if v >= 1000.0 {
                    format!("{:.2} kHz", v / 1000.0)
                } else {
                    format!("{} Hz", number(v, 1))
                }
            }
            Unit::Ms => format!("{} ms", number(v, if v.abs() < 1.0 { 2 } else { 1 })),
            Unit::Percent => format!("{}%", number(v, 0)),
            Unit::Ratio => format!("{v:.1}:1"),
            Unit::Semitones => format!("{} st", number(v, 0)),
            Unit::Cents => format!("{} ct", number(v, 0)),
            Unit::Seconds => format!("{} s", number(v, 2)),
            Unit::None => number(v, 2),
        }
    }
}

/// `v` with `decimals` places, without the minus sign when every digit is 0 (no "-0.0").
fn number(v: f32, decimals: usize) -> String {
    let text = format!("{v:.decimals$}");
    match text.strip_prefix('-') {
        Some(zero) if zero.bytes().all(|b| matches!(b, b'0' | b'.')) => zero.to_string(),
        _ => text,
    }
}
