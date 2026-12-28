//! Two Keys: a stereo effect with two sidechain inputs, a stereo "Key A" and a
//! mono "Key B" ([`Plugin::bus_list`]). It is a meter, not a processor: each
//! block it publishes the peak of each sidechain in
//! [`MeterFrame::sidechain_db`] (slot 0 is Key A, slot 1 is Key B) and writes
//! the same two peaks, as linear levels times the Gain parameter, over the whole block of the main
//! output: Key A on the left channel, Key B on the right. The proofs of the
//! several-buses work feed the two inputs different levels and read both, the
//! meter where the format has one and the audio everywhere.

use openplugin::core::{AuxIo, BusInfo, BusList};
use openplugin::prelude::*;

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", 0.0, 2.0, 1.0, Unit::None)];

static INFO: PluginInfo = PluginInfo::new("com.opengrid.example.two-sidechains", "Two Keys", "OpenGrid", "1.0.0-beta.2", Category::Utility, &PARAMS);

/// The further buses: two sidechain inputs after the main one, no outputs.
pub static BUSES: BusList = BusList::new(&[BusInfo::sidechain("Key A", SpeakerLayout::Stereo), BusInfo::sidechain("Key B", SpeakerLayout::Mono)], &[]);

pub struct TwoKeys {
    gain: f32,
    key_db: [f32; 2],
}

impl Default for TwoKeys {
    fn default() -> Self {
        Self { gain: 1.0, key_db: [-100.0; 2] }
    }
}

impl Plugin for TwoKeys {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }

    fn prepare(&mut self, _sample_rate: f32, _max_block: usize, _channels: usize) {}

    fn reset(&mut self) {
        self.key_db = [-100.0; 2];
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id == "gain" {
            self.gain = PARAMS[0].clamp(value);
        }
        id == "gain"
    }

    fn param(&self, id: &str) -> Option<f32> {
        (id == "gain").then_some(self.gain)
    }

    fn state_is_parameters_only(&self) -> bool {
        true
    }

    fn note_ports(&self) -> NotePorts {
        NotePorts { input: false, output: false }
    }

    fn bus_list(&self) -> Option<&'static BusList> {
        Some(&BUSES)
    }

    /// Without the sidechains both meters rest.
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        self.key_db = [-100.0; 2];
        for channel in io.iter_mut() {
            let n = frames.min(channel.len());
            channel[..n].fill(0.0);
        }
    }

    fn process_aux(&mut self, io: &mut [&mut [f32]], aux: &mut AuxIo<'_, '_>, frames: usize) {
        for (bus, db) in self.key_db.iter_mut().enumerate() {
            let peak = aux
                .input(bus)
                .iter()
                .flat_map(|channel| &channel[..frames.min(channel.len())])
                .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
            *db = (20.0 * peak.max(1.0e-5).log10()).max(-100.0);
            if let Some(channel) = io.get_mut(bus) {
                let n = frames.min(channel.len());
                channel[..n].fill(peak * self.gain);
            }
        }
    }

    fn meters(&self) -> MeterFrame {
        let mut frame = MeterFrame::SILENT;
        frame.sidechain_db = self.key_db;
        frame
    }
}

openplugin::targets::export_clap!(TwoKeys);
openplugin::targets::export_lv2!(TwoKeys);
openplugin::targets::export_shell!(TwoKeys);
