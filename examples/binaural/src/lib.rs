use openplugin::core::MAX_AUDIO_CHANNELS;
use openplugin::prelude::*;
use openplugin_binaural::{Binaural, Head};

static PARAMS: [ParamInfo; 2] = [
    ParamInfo::new("head", "Head", 0.0, 1.0, 0.0, Unit::Choice).with_choices(&["KU100", "KEMAR"]),
    ParamInfo::new("lfe", "LFE level", -120.0, 0.0, -120.0, Unit::Db),
];

static INFO: PluginInfo = PluginInfo::new("com.opengrid.example.binaural", "OpenPlugin Binaural", "OpenGrid", "1.0.0-beta.2", Category::Utility, &PARAMS)
    .with_url("https://github.com/MistaMin/OpenPluginSDK")
    .with_email("contact@mistamin.com");

const fn to_stereo(layout: SpeakerLayout) -> IoConfig {
    IoConfig { input: layout, output: SpeakerLayout::Stereo, sidechain: None }
}

/// Every speaker layout from mono to 9.1.6 and ambisonic inputs of orders 1 to 7 (ACN, SN3D), rendered to stereo headphones.
pub static LAYOUTS: [IoConfig; 20] = [
    to_stereo(SpeakerLayout::Stereo),
    to_stereo(SpeakerLayout::Mono),
    to_stereo(SpeakerLayout::Lcr),
    to_stereo(SpeakerLayout::Quad),
    to_stereo(SpeakerLayout::Surround50),
    to_stereo(SpeakerLayout::Surround51),
    to_stereo(SpeakerLayout::Surround61),
    to_stereo(SpeakerLayout::Surround71),
    to_stereo(SpeakerLayout::Surround714),
    to_stereo(SpeakerLayout::Surround512),
    to_stereo(SpeakerLayout::Surround514),
    to_stereo(SpeakerLayout::Surround712),
    to_stereo(SpeakerLayout::Surround916),
    to_stereo(SpeakerLayout::Ambisonic(1)),
    to_stereo(SpeakerLayout::Ambisonic(2)),
    to_stereo(SpeakerLayout::Ambisonic(3)),
    to_stereo(SpeakerLayout::Ambisonic(4)),
    to_stereo(SpeakerLayout::Ambisonic(5)),
    to_stereo(SpeakerLayout::Ambisonic(6)),
    to_stereo(SpeakerLayout::Ambisonic(7)),
];

pub struct BinauralPlugin {
    head: f32,
    lfe_db: f32,
    layout: IoConfig,
    binaural: Option<Binaural>,
    left: Vec<f32>,
    right: Vec<f32>,
}

impl Default for BinauralPlugin {
    fn default() -> Self {
        Self { head: 0.0, lfe_db: -120.0, layout: LAYOUTS[0], binaural: None, left: Vec::new(), right: Vec::new() }
    }
}

impl BinauralPlugin {
    fn head_value(&self) -> Head {
        if self.head >= 0.5 { Head::Kemar } else { Head::Ku100 }
    }

    fn rebuild(&mut self, sample_rate: f32, max_block: usize) {
        let cap = max_block.max(1);
        self.left.resize(cap, 0.0);
        self.right.resize(cap, 0.0);
        match Binaural::new(self.layout.input, self.head_value(), sample_rate) {
            Ok(mut b) => {
                b.set_lfe_db(self.lfe_db);
                b.reset(); // start at this level, without the glide
                self.binaural = Some(b);
            }
            Err(_) => self.binaural = None,
        }
    }
}

impl Plugin for BinauralPlugin {
    fn state_is_parameters_only(&self) -> bool {
        true
    }

    fn info(&self) -> &'static PluginInfo {
        &INFO
    }

    fn note_ports(&self) -> NotePorts {
        NotePorts { input: false, output: false }
    }

    fn supported_layouts(&self) -> &'static [IoConfig] {
        &LAYOUTS
    }

    fn set_layout(&mut self, layout: IoConfig) -> bool {
        if !LAYOUTS.contains(&layout) {
            return false;
        }
        self.layout = layout;
        true
    }

    fn prepare(&mut self, sample_rate: f32, max_block: usize, _channels: usize) {
        self.rebuild(sample_rate, max_block);
    }

    fn prepare_layout(&mut self, sample_rate: f32, max_block: usize, layout: IoConfig) {
        if LAYOUTS.contains(&layout) {
            self.layout = layout;
        }
        self.rebuild(sample_rate, max_block);
    }

    fn reset(&mut self) {
        if let Some(binaural) = &mut self.binaural {
            binaural.reset();
        }
    }

    fn tail(&self) -> Tail {
        Tail::from_samples(self.binaural.as_ref().map_or(0, Binaural::taps))
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        match id {
            "head" => {
                self.head = PARAMS[0].clamp(value);
                let head = self.head_value();
                if let Some(binaural) = &mut self.binaural {
                    binaural.set_head(head);
                }
                true
            }
            "lfe" => {
                self.lfe_db = PARAMS[1].clamp(value);
                if let Some(binaural) = &mut self.binaural {
                    binaural.set_lfe_db(self.lfe_db);
                }
                true
            }
            _ => false,
        }
    }

    fn param(&self, id: &str) -> Option<f32> {
        match id {
            "head" => Some(self.head),
            "lfe" => Some(self.lfe_db),
            _ => None,
        }
    }

    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        let frames = frames.min(io.iter().map(|c| c.len()).min().unwrap_or(0));
        if frames == 0 {
            return;
        }
        if io.len() < 2 {
            for ch in io.iter_mut() {
                ch[..frames].fill(0.0);
            }
            return;
        }
        let Some(binaural) = &mut self.binaural else {
            for ch in io.iter_mut() {
                ch[..frames].fill(0.0);
            }
            return;
        };
        let frames = frames.min(self.left.len()).min(self.right.len());
        if frames == 0 {
            return;
        }
        let nin = binaural.channels().min(io.len());
        {
            let mut inputs: [&[f32]; MAX_AUDIO_CHANNELS] = [&[]; MAX_AUDIO_CHANNELS];
            for (slot, ch) in inputs.iter_mut().zip(io.iter()).take(nin) {
                *slot = &ch[..frames];
            }
            binaural.process(&inputs[..nin], &mut self.left[..frames], &mut self.right[..frames]);
        }
        io[0][..frames].copy_from_slice(&self.left[..frames]);
        io[1][..frames].copy_from_slice(&self.right[..frames]);
        for ch in io.iter_mut().skip(2) {
            ch[..frames].fill(0.0);
        }
    }
}

export_clap!(BinauralPlugin);
export_lv2!(BinauralPlugin);
export_shell!(BinauralPlugin);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_processing_is_silent_on_zero_input() {
        let mut plugin = BinauralPlugin::default();
        plugin.prepare(48_000.0, 64, 2);
        let mut buffer = vec![vec![0.0; 64], vec![0.0; 64]];
        plugin.process(&mut ChannelsMut::new(&mut buffer), 64);
        assert!(buffer[0].iter().all(|&s| s == 0.0));
        assert!(buffer[1].iter().all(|&s| s == 0.0));
    }

    #[test]
    fn offered_ambisonic_layouts_render_to_stereo() {
        for order in 1..=7u8 {
            let layout = to_stereo(SpeakerLayout::Ambisonic(order));
            assert!(LAYOUTS.contains(&layout));
            let mut plugin = BinauralPlugin::default();
            assert!(plugin.set_layout(layout));
            plugin.prepare_layout(48_000.0, 64, layout);
            let channels = (usize::from(order) + 1).pow(2);
            let mut buffer: Vec<Vec<f32>> = (0..channels).map(|c| (0..64).map(|i| ((i * 3 + c * 11) as f32 * 0.07).sin() * 0.25).collect()).collect();
            plugin.process(&mut ChannelsMut::new(&mut buffer), 64);
            assert!(buffer[0].iter().any(|&s| s != 0.0), "order {order} left silent");
            assert!(buffer[1].iter().any(|&s| s != 0.0), "order {order} right silent");
            assert!(buffer[0].iter().all(|s| s.is_finite()) && buffer[1].iter().all(|s| s.is_finite()));
            assert!(buffer.iter().skip(2).all(|ch| ch.iter().all(|&s| s == 0.0)));
        }
        assert_eq!(LAYOUTS.len(), 20);
    }
}
