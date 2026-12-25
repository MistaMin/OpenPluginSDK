use openplugin::dsp::{Limiter, TruePeak};
use openplugin::prelude::*;
use openplugin_testing::check_ceiling;

static PARAMS: [ParamInfo; 2] = [
    ParamInfo::new("ceiling", "Ceiling", -12.0, 0.0, -1.0, Unit::Db),
    ParamInfo::new("mix", "Mix", 0.0, 100.0, 100.0, Unit::Percent),
];
static INFO: PluginInfo = PluginInfo::new("test.ceiling", "Ceiling", "test", "0", Category::Dynamics, &PARAMS);
static MONO: [IoConfig; 1] = [IoConfig { input: SpeakerLayout::Mono, output: SpeakerLayout::Mono, sidechain: None }];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Clamp,
    HalfADecibelHigh,
    LeftOnly,
    /// The clamp glides to a new ceiling; `reset` ends the glide.
    Glides,
    Mono,
    /// Accepts 48 kHz only.
    OneRate,
    /// Accepts no rate of the check.
    NoRate,
    /// The SDK's true-peak limiter, mono and at 48 kHz only: `openplugin-dsp` tests it at every rate.
    Limiter,
}

struct Clip {
    kind: Kind,
    db: f32,
    glide: f32,
    limiter: Option<Limiter>,
}

fn clip(kind: Kind) -> impl Fn() -> Clip {
    move || Clip { kind, db: -1.0, glide: -1.0, limiter: None }
}

impl Plugin for Clip {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn supported_layouts(&self) -> &'static [IoConfig] {
        if matches!(self.kind, Kind::Mono | Kind::Limiter) { &MONO } else { &[IoConfig::STEREO] }
    }
    fn accepts_sample_rate(&self, rate: f32) -> bool {
        match self.kind {
            Kind::OneRate | Kind::Limiter => rate == 48_000.0,
            Kind::NoRate => rate == 32_000.0,
            _ => true,
        }
    }
    fn prepare(&mut self, rate: f32, _: usize, channels: usize) {
        assert!(self.accepts_sample_rate(rate), "{rate}");
        self.limiter = (self.kind == Kind::Limiter).then(|| Limiter::prepare(rate, channels, 1.5, 100.0));
    }
    fn reset(&mut self) {
        self.glide = self.db;
        if let Some(limiter) = &mut self.limiter {
            limiter.reset();
        }
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id == "ceiling" {
            self.db = value;
        }
        id == "ceiling" || id == "mix"
    }
    fn param(&self, id: &str) -> Option<f32> {
        match id {
            "ceiling" => Some(self.db),
            "mix" => Some(100.0),
            _ => None,
        }
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        if let Some(limiter) = &mut self.limiter {
            limiter.set_ceiling_db(self.db);
            return limiter.process(io);
        }
        for i in 0..frames {
            self.glide += 0.001 * (self.db - self.glide);
            let db = match self.kind {
                Kind::Glides => self.glide,
                Kind::HalfADecibelHigh => self.db + 0.5,
                _ => self.db,
            };
            let ceiling = 10f32.powf(db / 20.0);
            let clipped = if self.kind == Kind::LeftOnly { 1 } else { io.len() };
            for channel in &mut io[..clipped] {
                channel[i] = channel[i].clamp(-ceiling, ceiling);
            }
        }
    }
}

fn sample_peak(channel: &[f32], _: f32) -> f32 {
    channel.iter().fold(0.0, |m, s| m.max(s.abs()))
}

fn true_peak(channel: &[f32], _: f32) -> f32 {
    let mut reader = TruePeak::precise();
    channel.iter().fold(0.0, |m, &s| m.max(reader.push(s)))
}

#[test]
fn a_clamp_holds_its_sample_peak() {
    for kind in [Kind::Clamp, Kind::Glides, Kind::Mono, Kind::OneRate] {
        check_ceiling(clip(kind), "ceiling", 0.01, sample_peak).unwrap();
    }
}

#[test]
fn a_ceiling_that_is_too_high_or_misses_a_channel_fails() {
    let message = check_ceiling(clip(Kind::HalfADecibelHigh), "ceiling", 0.01, sample_peak).unwrap_err();
    assert!(message.starts_with("the output is 0.500 dB over the ceiling (allowed: 0.01 dB) with "), "{message}");
    // +12 dBFS goes through the right channel; the lowest ceiling is -12 dB.
    let message = check_ceiling(clip(Kind::LeftOnly), "ceiling", 0.01, sample_peak).unwrap_err();
    assert!(message.starts_with("the output is 24.000 dB over") && message.ends_with("in channel 1"), "{message}");
}

#[test]
fn a_clamp_does_not_hold_the_true_peak_but_the_limiter_does() {
    let message = check_ceiling(clip(Kind::OneRate), "ceiling", 0.1, true_peak).unwrap_err();
    assert!(message.contains(" dB over the ceiling"), "{message}");
    check_ceiling(clip(Kind::Limiter), "ceiling", 0.1, true_peak).unwrap();
}

#[test]
fn what_cannot_be_checked_is_an_error() {
    let check = |kind, id, tolerance| check_ceiling(clip(kind), id, tolerance, sample_peak).unwrap_err();
    assert!(check(Kind::Clamp, "celling", 0.01).contains("\"celling\" is not a parameter"));
    assert!(check(Kind::Clamp, "mix", 0.01).contains("must be in dB"));
    assert!(check(Kind::Clamp, "ceiling", f32::NAN).contains("tolerance"));
    assert!(check(Kind::NoRate, "ceiling", 0.01).contains("none of the rates"));
    assert!(check_ceiling(clip(Kind::Clamp), "ceiling", 0.01, |_, _| f32::NAN).unwrap_err().contains("NaN"));
}
