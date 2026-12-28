//! Ported Echo: the worked port of `docs/porting/juce.md` as a crate, for the foreign state
//! proofs of the native shells (`native/vst3/foreign_host.cpp`, `native/au/foreign_host.cpp`,
//! `native/aax/host_foreign.cpp`) and as the example that lists every [`ForeignStateKind`].
//!
//! The old plugin saved the magic number `VC2!`, the length of an XML document (four bytes,
//! little-endian), the document with one `PARAM` element per parameter, and a zero byte. A CLAP host hands those bytes to `load_state`. The VST3, Audio Unit
//! and AAX shells keep formats of their own, so they offer a state they did not write to
//! `load_foreign_state`, each in its container:
//!
//! | Kind | Where the old bytes are |
//! |---|---|
//! | `Vst3Component`, `Vst3Controller` | the whole stream |
//! | `AuClassInfo` | the data under [`OLD_AU_KEY`] of the dictionary |
//! | `AaxChunk` | after the chunk id [`OLD_AAX_ID`] |
//!
//! The old echo is made up, and so are its states: this repository holds no state a real plugin
//! saved. The shape was compared once with `openplugin-port capture` of a VST3 and an Audio Unit
//! built with JUCE: the magic number, the length (the document's bytes, without the zero byte),
//! the zero byte, `PARAM` elements with `id` and `value`, the Audio Unit key, and that the VST3
//! component state has further bytes after the zero byte. Not compared with a real state: the
//! AAX chunk id (`capture` does not load AAX) and a VST3 controller state (that plugin wrote
//! none). Capture your own plugin and read what it shows.

use openplugin::core::foreign_state::bytes::Reader;
use openplugin::core::foreign_state::chunk::has_magic;
use openplugin::core::foreign_state::import::{import, ImportedState, ParamMap, StateFormat};
use openplugin::core::foreign_state::{plist, xml, ErrorKind, ForeignError, ForeignStateKind};
use openplugin::dsp::{Glide, Interpolation, ModDelay};
use openplugin::prelude::*;

pub static PARAMS: [ParamInfo; 3] = [
    ParamInfo::new("time", "Time", 10.0, 1_000.0, 300.0, Unit::Ms),
    ParamInfo::new("feedback", "Feedback", 0.0, 90.0, 35.0, Unit::Percent),
    ParamInfo::new("mix", "Mix", 0.0, 100.0, 30.0, Unit::Percent),
];

pub static INFO: PluginInfo =
    PluginInfo::new("com.example.ported-echo", "Ported Echo", "Example Audio", "2.0.0", Category::Delay, &PARAMS).with_url("https://example.com");

/// The key of the old Audio Unit's dictionary that holds its state.
pub const OLD_AU_KEY: &str = "jucePluginState";
/// The id of the old AAX plug-in's chunk, in reading order.
pub const OLD_AAX_ID: &[u8; 4] = b"juce";

// ---- The old plugin's state -------------------------------------------------

/// The four bytes every old state starts with.
const OLD_MAGIC: &[u8; 4] = b"VC2!";

/// The XML document inside an old state: after the magic number comes the
/// document's length in bytes, little-endian, then the document. What follows
/// it (a zero byte; in a VST3 state more bytes of the old wrapper) is not read.
fn xml_part(data: &[u8]) -> Option<&[u8]> {
    let mut reader = Reader::little(data);
    if !reader.eat(OLD_MAGIC) {
        return None;
    }
    let length = reader.u32().ok()?;
    reader.bytes(length as usize).ok()
}

fn old_detect(data: &[u8]) -> Option<u32> {
    has_magic(data, OLD_MAGIC).then_some(1)
}

fn old_decode(data: &[u8], version: u32) -> Result<ImportedState, ForeignError> {
    let invalid = |what| ForeignError { kind: ErrorKind::Invalid, offset: 0, what };
    let root = xml::parse(xml_part(data).ok_or(invalid("no XML document"))?)?;
    let mut state = ImportedState::new("old-echo-xml", version);
    for param in root.children_named("PARAM") {
        let id = param.attr("id").ok_or(invalid("a PARAM without an id"))?;
        let value = param.attr("value").and_then(|v| v.parse::<f64>().ok()).ok_or(invalid("a PARAM without a number"))?;
        state.push_plain(id.into(), value);
    }
    Ok(state)
}

static OLD_FORMATS: [StateFormat; 1] = [StateFormat { name: "old-echo-xml", detect: old_detect, decode: old_decode }];

/// Old ids and units to the port's.
fn old_params() -> ParamMap {
    let mut map = ParamMap::new();
    map.map_with("delayTime", "time", |seconds| seconds * 1_000.0);
    map.map("feedback", "feedback");
    map.map("mix", "mix");
    map
}

/// The values of an old state, all three or none: `None` when the bytes are not an old state,
/// `Some(None)` when they are one that is damaged. Nothing is changed here.
fn old_values(data: &[u8]) -> Option<Option<[f32; 3]>> {
    let state = match import(&OLD_FORMATS, data)? {
        Ok(state) => state,
        // Recognised but damaged: refuse it, do not guess.
        Err(_) => return Some(None),
    };
    let applied = old_params().apply(&PARAMS, &state);
    let mut values = [None; 3];
    for (index, value) in applied.values {
        values[index] = Some(value);
    }
    Some(match values {
        [Some(time), Some(feedback), Some(mix)] if applied.unmapped.is_empty() => Some([time, feedback, mix]),
        _ => None,
    })
}

// ---- The port's own state ---------------------------------------------------

const MAGIC: &[u8; 4] = b"ECH1";

fn encode_own(values: [f32; 3]) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    for value in values {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

fn decode_own(data: &[u8]) -> Option<[f32; 3]> {
    let body = data.strip_prefix(MAGIC)?;
    if body.len() != 12 {
        return None;
    }
    let mut values = [0.0f32; 3];
    for index in 0..3 {
        let value = f32::from_le_bytes(body[index * 4..index * 4 + 4].try_into().ok()?);
        if !value.is_finite() {
            return None;
        }
        values[index] = PARAMS[index].clamp(value);
    }
    Some(values)
}

// ---- The plugin ---------------------------------------------------------------

pub struct PortedEcho {
    values: [f32; 3],
    sample_rate: f32,
    lines: [ModDelay; 2],
    /// The delay in samples, moved gradually so a change of time is a short
    /// sweep and not a click.
    delay: Glide,
    tail: usize,
}

impl Default for PortedEcho {
    fn default() -> Self {
        let line = || ModDelay::new(48_000.0, PARAMS[0].max, Interpolation::Linear);
        let mut echo = Self {
            values: [PARAMS[0].default, PARAMS[1].default, PARAMS[2].default],
            sample_rate: 48_000.0,
            lines: [line(), line()],
            delay: Glide::new(48_000.0, 50.0),
            tail: 0,
        };
        echo.update();
        echo
    }
}

impl PortedEcho {
    fn delay_samples(&self) -> f32 {
        self.values[0] * 0.001 * self.sample_rate
    }

    /// The tail: the number of repeats until the echo is 120 dB down, times the delay.
    fn update(&mut self) {
        let feedback = self.values[1] / 100.0;
        let repeats = if feedback > 0.0 { (1e-6f32.ln() / feedback.ln()).ceil() } else { 1.0 };
        self.tail = (self.delay_samples() * repeats).ceil() as usize;
    }

    fn apply(&mut self, values: Option<[f32; 3]>) -> bool {
        if let Some(values) = values {
            self.values = values;
            self.update();
        }
        values.is_some()
    }
}

impl Plugin for PortedEcho {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, _channels: usize) {
        self.sample_rate = sample_rate;
        for line in &mut self.lines {
            line.prepare(sample_rate, PARAMS[0].max);
        }
        self.delay.set_time(sample_rate, 50.0);
        self.update();
        self.reset();
    }

    fn reset(&mut self) {
        for line in &mut self.lines {
            line.reset();
        }
        self.delay.set_immediate(self.delay_samples());
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        let Some(index) = PARAMS.iter().position(|p| p.id == id) else { return false };
        self.values[index] = PARAMS[index].clamp(value);
        self.update();
        true
    }

    fn param(&self, id: &str) -> Option<f32> {
        PARAMS.iter().position(|p| p.id == id).map(|index| self.values[index])
    }

    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        let target = self.delay_samples();
        let feedback = self.values[1] / 100.0;
        let mix = self.values[2] / 100.0;
        for i in 0..frames {
            // Read before writing, so a delay of `d` reads the sample `d` ago.
            let delay = (self.delay.next(target) - 1.0).max(0.0);
            for (channel, line) in io.iter_mut().zip(&mut self.lines) {
                let dry = channel[i];
                let wet = line.read(delay);
                line.write(dry + wet * feedback);
                channel[i] = dry + (wet - dry) * mix;
            }
        }
    }

    fn tail(&self) -> Tail {
        Tail::from_samples(self.tail)
    }

    fn note_ports(&self) -> NotePorts {
        NotePorts { input: false, output: false }
    }

    // The port has a chunk of its own so that it is handed the old plugin's
    // bytes; the chunk holds the parameters.
    fn save_state(&mut self) -> Option<Vec<u8>> {
        Some(encode_own(self.values))
    }

    // The old format if it is one, else the port's own. Everything is decoded
    // and checked before anything changes.
    fn load_state(&mut self, data: &[u8]) -> bool {
        let values = old_values(data).unwrap_or_else(|| decode_own(data));
        self.apply(values)
    }

    // The VST3, Audio Unit and AAX shells offer a state they did not write
    // only for a kind listed here.
    fn foreign_state_kinds(&self) -> &'static [ForeignStateKind] {
        &[ForeignStateKind::Vst3Component, ForeignStateKind::Vst3Controller, ForeignStateKind::AuClassInfo, ForeignStateKind::AaxChunk]
    }

    // The old bytes out of the shell's container, then the same reader. A
    // state the shell wrote itself is not an old state and is refused.
    fn load_foreign_state(&mut self, kind: ForeignStateKind, data: &[u8]) -> bool {
        let dictionary;
        let old = match kind {
            ForeignStateKind::Vst3Component | ForeignStateKind::Vst3Controller => Some(data),
            ForeignStateKind::AaxChunk => data.strip_prefix(OLD_AAX_ID),
            ForeignStateKind::AuClassInfo => {
                dictionary = plist::parse(data).ok();
                dictionary.as_ref().and_then(|d| d.get(OLD_AU_KEY)).and_then(|v| v.as_data())
            }
        };
        self.apply(old.and_then(old_values).flatten())
    }
}

openplugin::targets::export_shell!(PortedEcho);
