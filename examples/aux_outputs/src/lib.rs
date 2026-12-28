//! Drum Outs: an instrument with a stereo main output and two mono aux
//! outputs, "Kick" and "Snare" ([`Plugin::bus_list`]). A note-on is one click,
//! one sample of `velocity / 127` times the Level parameter, on the output its key names: 36 on Kick,
//! 38 on Snare, any other key on both main channels. The proofs of the
//! several-buses work look for that sample on one bus and silence on the rest.

use openplugin::core::{AuxIo, BusInfo, BusList};
use openplugin::prelude::*;

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("level", "Level", 0.0, 1.0, 1.0, Unit::None)];

static INFO: PluginInfo =
    PluginInfo::new("com.opengrid.example.aux-outputs", "Drum Outs", "OpenGrid", "1.0.0-beta.2", Category::Instrument, &PARAMS).with_instrument(true);

static LAYOUTS: [IoConfig; 1] = [IoConfig { input: SpeakerLayout::Absent, output: SpeakerLayout::Stereo, sidechain: None }];

/// The further buses: no inputs, two mono outputs after the main one.
pub static BUSES: BusList = BusList::new(&[], &[BusInfo::aux("Kick", SpeakerLayout::Mono), BusInfo::aux("Snare", SpeakerLayout::Mono)]);

/// The key that clicks on aux output 0 ("Kick").
pub const KICK: u8 = 36;
/// The key that clicks on aux output 1 ("Snare").
pub const SNARE: u8 = 38;

/// Clicks waiting for the next block: more than a host sends at one offset.
const PENDING: usize = 16;

pub struct DrumOuts {
    level: f32,
    pending: [(usize, u8, u8); PENDING],
    count: usize,
}

impl Default for DrumOuts {
    fn default() -> Self {
        Self { level: 1.0, pending: [(0, 0, 0); PENDING], count: 0 }
    }
}

impl Plugin for DrumOuts {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }

    fn prepare(&mut self, _sample_rate: f32, _max_block: usize, _channels: usize) {
        self.count = 0;
    }

    fn reset(&mut self) {
        self.count = 0;
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id == "level" {
            self.level = PARAMS[0].clamp(value);
        }
        id == "level"
    }

    fn param(&self, id: &str) -> Option<f32> {
        (id == "level").then_some(self.level)
    }

    fn state_is_parameters_only(&self) -> bool {
        true
    }

    fn supported_layouts(&self) -> &'static [IoConfig] {
        &LAYOUTS
    }

    fn bus_list(&self) -> Option<&'static BusList> {
        Some(&BUSES)
    }

    fn note_ports(&self) -> NotePorts {
        NotePorts { input: true, output: false }
    }

    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        if self.count < PENDING {
            self.pending[self.count] = (offset, note, velocity);
            self.count += 1;
        }
    }

    /// Without the aux buses only the main clicks sound.
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        for channel in io.iter_mut() {
            let n = frames.min(channel.len());
            channel[..n].fill(0.0);
        }
        for &(offset, note, velocity) in &self.pending[..self.count] {
            if note != KICK && note != SNARE {
                click(io, offset, self.level * f32::from(velocity), frames);
            }
        }
        self.count = 0;
    }

    fn process_aux(&mut self, io: &mut [&mut [f32]], aux: &mut AuxIo<'_, '_>, frames: usize) {
        // The aux outputs arrive silent.
        for &(offset, note, velocity) in &self.pending[..self.count] {
            match note {
                KICK => click(aux.output(0), offset, self.level * f32::from(velocity), frames),
                SNARE => click(aux.output(1), offset, self.level * f32::from(velocity), frames),
                _ => {}
            }
        }
        self.process(io, frames);
    }
}

fn click(bus: &mut [&mut [f32]], offset: usize, velocity: f32, frames: usize) {
    for channel in bus.iter_mut() {
        if offset < frames.min(channel.len()) {
            channel[offset] = velocity / 127.0;
        }
    }
}

openplugin::targets::export_clap!(DrumOuts);
openplugin::targets::export_lv2!(DrumOuts);
openplugin::targets::export_shell!(DrumOuts);
