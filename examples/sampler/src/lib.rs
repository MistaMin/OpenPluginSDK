//! A small key- and velocity-zoned sampler instrument (roadmap 1.6 task 2).
//!
//! Three zones, all with sounds synthesized in code (no audio files in the
//! repository), built on [`openplugin::dsp::sampler::Sampler`] and the SDK's
//! [`VoiceAllocator`](openplugin::dsp::VoiceAllocator):
//!
//! | Zone | Keys | Velocities | Root | Sound |
//! |---|---|---|---|---|
//! | Low reed (mono, 44.1 kHz) | 36..=59 | 1..=127 | 48 | 262.5 Hz harmonic reed with a short lead-in and a forward loop |
//! | Upper pad soft (stereo, 48 kHz) | 60..=95 | 1..=95 | 72 | Soft harmonic pad with a forward loop |
//! | Upper pad bright (stereo, 48 kHz) | 60..=95 | 96..=127 | 72 | Brighter harmonic pad with a forward loop |
//!
//! Keys outside `36..=95` (`0..=35` and `96..=127`) match no zone and stay
//! silent without taking a voice. Loops keep looping through note-off release.
//! Pitch responds to key, root, fine tune (0 here), per-note `Expression::Tuning`
//! and MIDI channel pitch bend (`0xE0`, ±2 semitones by default). Voice count is
//! 32 from `VoiceAllocator`; a CLAP `voice-info` extension reports it and ended
//! notes are reported through `pull_note_end` (`CLAP_EVENT_NOTE_END`).

use std::sync::Arc;

use openplugin::core::{Category, Expression, ExpressionSet, IoConfig, NotePorts, NoteRef, ParamInfo, Plugin, PluginInfo, SpeakerLayout, Tail, Unit, VoiceInfo};
use openplugin::dsp::sampler::{SampleZone, Sampler, ZoneError, ZoneMap};
use openplugin::dsp::samples::Samples;

/// Polyphonic voice count of the instrument (`VoiceAllocator` capacity).
pub const VOICES: usize = 32;
/// Master gain parameter index.
pub const GAIN: usize = 0;
/// Envelope attack parameter index.
pub const ATTACK: usize = 1;
/// Envelope release parameter index.
pub const RELEASE: usize = 2;

static PARAMS: [ParamInfo; 3] = [
    ParamInfo::new("gain", "Gain", -60.0, 0.0, -6.0, Unit::Db),
    ParamInfo::new("attack", "Attack", 0.0, 1.0, 0.005, Unit::Seconds),
    ParamInfo::new("release", "Release", 0.005, 2.0, 0.2, Unit::Seconds),
];

static LAYOUTS: [IoConfig; 1] = [IoConfig { input: SpeakerLayout::Absent, output: SpeakerLayout::Stereo, sidechain: None }];

/// Plugin descriptor.
pub static INFO: PluginInfo = PluginInfo::new("com.opengrid.example.sampler", "Sampler", "OpenGrid", "1.0.0", Category::Instrument, &PARAMS)
    .with_url("https://github.com/MistaMin/OpenPluginSDK")
    .with_instrument(true);

fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Synthesizes a harmonic tone with `partials` amplitudes at integer multiples
/// of `f0`. `phase_spread` offsets right-channel phases slightly for stereo width.
fn harmonic_tone(rate: f64, f0: f64, frames: usize, partials: &[f32], stereo: bool, phase_spread: f32) -> Vec<Vec<f32>> {
    let make = |right: bool| -> Vec<f32> {
        (0..frames)
            .map(|i| {
                let t = i as f64 / rate;
                let mut v = 0.0f64;
                for (h, &amp) in partials.iter().enumerate() {
                    let mult = (h + 1) as f64;
                    let ph = if right { f64::from(phase_spread) * mult } else { 0.0 };
                    v += f64::from(amp) * (std::f64::consts::TAU * f0 * mult * t + ph).sin();
                }
                (v * 0.5) as f32
            })
            .collect()
    };
    let l = make(false);
    if stereo {
        let r = make(true);
        vec![l, r]
    } else {
        vec![l]
    }
}

/// The three default zones with their synthesized sound buffers. Every loop is
/// an exact integer number of fundamental periods so it repeats seamlessly.
pub fn default_zones() -> Vec<SampleZone> {
    // Zone 0: 262.5 Hz at 44.1 kHz -> 168 frames per period, 10-period loop after 6-period lead-in.
    let reed_rate = 44_100.0;
    let reed_period = 168usize;
    let reed_frames = 44_100usize;
    let reed = Arc::new(Samples {
        sample_rate: reed_rate,
        channels: harmonic_tone(reed_rate, reed_rate / reed_period as f64, reed_frames, &[1.0, 0.45, 0.25, 0.12], false, 0.0),
    });
    let reed_zone = SampleZone::new(reed, (36, 59), (1, 127), 48)
        .with_range(0, reed_frames)
        .with_loop(6 * reed_period, 16 * reed_period)
        .with_gain(0.55);

    // Zones 1 and 2: 48000 / 92 Hz at root 72, 20-period loop after 10-period lead-in.
    let pad_rate = 48_000.0;
    let pad_period = 92usize;
    let pad_frames = 48_000usize;
    let pad_f0 = pad_rate / pad_period as f64;
    let pad_soft = Arc::new(Samples { sample_rate: pad_rate, channels: harmonic_tone(pad_rate, pad_f0, pad_frames, &[1.0, 0.4, 0.2], true, 0.35) });
    let pad_bright = Arc::new(Samples { sample_rate: pad_rate, channels: harmonic_tone(pad_rate, pad_f0, pad_frames, &[1.0, 0.7, 0.45, 0.3, 0.2], true, 0.6) });
    let soft_zone = SampleZone::new(pad_soft, (60, 95), (1, 95), 72)
        .with_range(0, pad_frames)
        .with_loop(10 * pad_period, 30 * pad_period)
        .with_gain(0.6);
    let bright_zone = SampleZone::new(pad_bright, (60, 95), (96, 127), 72)
        .with_range(0, pad_frames)
        .with_loop(10 * pad_period, 30 * pad_period)
        .with_gain(0.6);

    vec![reed_zone, soft_zone, bright_zone]
}

/// The sampler instrument plugin.
pub struct SamplerPlugin {
    engine: Sampler<VOICES>,
    maps: openplugin::core::worker::Loader<ZoneMap>,
    values: [f32; 3],
    rate: f32,
}

impl Default for SamplerPlugin {
    fn default() -> Self {
        let map = ZoneMap::new(default_zones()).unwrap_or_default();
        let (engine, maps) = Sampler::<VOICES>::with_loader(48_000.0, map, 8);
        let mut s = Self { engine, maps, values: std::array::from_fn(|i| PARAMS[i].default), rate: 48_000.0 };
        s.apply_params();
        s
    }
}

impl SamplerPlugin {
    fn apply_params(&mut self) {
        self.engine.set_gain(db_to_gain(PARAMS[GAIN].clamp(self.values[GAIN])));
        let attack = PARAMS[ATTACK].clamp(self.values[ATTACK]);
        let release = PARAMS[RELEASE].clamp(self.values[RELEASE]);
        self.engine.set_adsr(attack, 0.05, 1.0, release);
    }

    fn set_value(&mut self, index: usize, value: f32) -> bool {
        if index >= PARAMS.len() {
            return false;
        }
        self.values[index] = PARAMS[index].clamp(value);
        self.apply_params();
        true
    }

    /// Builds and validates a new zone map off the audio thread and hands it to
    /// the running engine through the background loader. Bad zones return their
    /// `ZoneError` and leave the current map playing.
    pub fn set_zones(&mut self, zones: Vec<SampleZone>) -> Result<(), ZoneError> {
        let map = ZoneMap::new(zones)?;
        self.maps.submit(move || map).map_err(|_| ZoneError::QueueFull)
    }

    /// Number of voices currently not free (held or in release).
    pub fn active_voices(&self) -> usize {
        self.engine.active_voices()
    }

    /// The underlying DSP sampler.
    pub fn engine(&self) -> &Sampler<VOICES> {
        &self.engine
    }

    fn release_tail_samples(&self) -> usize {
        (f64::from(self.values[RELEASE]) * f64::from(self.rate)).ceil() as usize + 64
    }
}

impl Plugin for SamplerPlugin {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, _channels: usize) {
        if sample_rate.is_finite() && sample_rate > 0.0 {
            self.rate = sample_rate;
        }
        self.engine.prepare(sample_rate);
        self.apply_params();
    }

    fn reset(&mut self) {
        self.engine.reset();
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        match PARAMS.iter().position(|p| p.id == id) {
            Some(i) => self.set_value(i, value),
            None => false,
        }
    }

    fn set_param_index(&mut self, index: usize, value: f32) -> bool {
        self.set_value(index, value)
    }

    fn param(&self, id: &str) -> Option<f32> {
        PARAMS.iter().position(|p| p.id == id).map(|i| self.values[i])
    }

    fn state_is_parameters_only(&self) -> bool {
        true
    }

    fn tail(&self) -> Tail {
        Tail::from_samples(self.release_tail_samples())
    }

    fn supported_layouts(&self) -> &'static [IoConfig] {
        &LAYOUTS
    }

    fn note_ports(&self) -> NotePorts {
        NotePorts { input: true, output: false }
    }

    fn note_expressions(&self) -> ExpressionSet {
        ExpressionSet::NONE.with(Expression::Tuning)
    }

    fn voice_info(&self) -> Option<VoiceInfo> {
        Some(self.engine.allocator().voice_info())
    }

    fn pull_note_end(&mut self) -> Option<NoteRef> {
        self.engine.pop_ended()
    }

    fn set_offline(&mut self, offline: bool) {
        self.engine.set_offline(offline);
    }

    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        self.engine.note_on(offset, note, velocity);
    }

    fn note_on_channel(&mut self, offset: usize, channel: u8, note: u8, velocity: u8) {
        self.engine.note_on_ref(offset, NoteRef::midi(channel.min(15), note), velocity);
    }

    fn note_on_ref(&mut self, offset: usize, note: NoteRef, velocity: u8) {
        self.engine.note_on_ref(offset, note, velocity);
    }

    fn note_off(&mut self, offset: usize, note: u8) {
        self.engine.note_off(offset, note);
    }

    fn note_off_ref(&mut self, offset: usize, note: NoteRef, _velocity: u8) {
        self.engine.note_off_ref(offset, note);
    }

    fn note_expression(&mut self, offset: usize, note: NoteRef, expression: Expression, value: f32) {
        self.engine.note_expression(offset, note, expression, value);
    }

    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        self.engine.midi(offset, msg);
    }

    fn all_notes_off(&mut self) {
        self.engine.all_notes_off();
    }

    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        self.engine.process(io, frames);
    }
}

openplugin::targets::export_clap!(SamplerPlugin);
openplugin::targets::export_lv2!(SamplerPlugin);
openplugin::targets::export_shell!(SamplerPlugin);
