use std::f64::consts::TAU;

use openplugin::prelude::*;
use openplugin_testing::{check_latency_follows, Options};

static PARAMS: [ParamInfo; 2] = [
    ParamInfo::new("gain", "Gain", 0.0, 2.0, 1.0, Unit::None),
    ParamInfo::new("long", "Long", 0.0, 1.0, 0.0, Unit::Toggle),
];
static INFO: PluginInfo = PluginInfo::new("test.follows", "Follows", "test", "0", Category::Dynamics, &PARAMS);

/// Samples of latency without and with "Long".
const LATENCY: [usize; 2] = [64, 304];
const RING: usize = 4_096;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Right in every way, with a crossfade of this many samples.
    Fades(usize),
    FigureOnly,
    DelayOnly,
    /// The sound moves by 5 samples too few.
    Short,
    /// A write during a change of 5 ms is ignored, or moves only the figure.
    LosesWrite,
    LosesDelay,
    /// The change comes this many samples after the write.
    Late(usize),
    /// Takes the latency over at the next `prepare`.
    AtPrepare,
    /// `prepare` sets the parameters back to their defaults.
    Forgets,
    /// Half of the signal is distorted, behind the same delay.
    Mix,
    /// The delay moves by up to 96 samples, twice in a second.
    Vibrato,
    /// A tone of this many Hz behind the delay, whatever the input.
    Tone(f64),
    Silent,
    Fixed,
}

struct Model {
    kind: Kind,
    values: [f32; 2],
    figure: usize,
    /// The delay a crossfade comes from and the one it goes to.
    from: usize,
    to: usize,
    blend: f32,
    step: f32,
    busy: usize,
    pending: Option<usize>,
    ring: [Vec<f32>; 2],
    frame: usize,
}

fn model(kind: Kind, long: bool) -> impl Fn() -> Model {
    move || Model {
        kind,
        values: [1.0, f32::from(long)],
        figure: 0,
        from: 0,
        to: 0,
        blend: 1.0,
        step: 1.0,
        busy: 0,
        pending: None,
        ring: [vec![0.0; RING], vec![0.0; RING]],
        frame: 0,
    }
}

impl Model {
    fn wanted(&self) -> usize {
        if self.kind == Kind::Fixed { LATENCY[0] } else { LATENCY[self.values[1] as usize] }
    }
    fn fade(&mut self, to: usize, frames: usize) {
        (self.from, self.to, self.blend, self.step) = (self.to, to, 0.0, 1.0 / frames as f32);
    }
}

impl Plugin for Model {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {
        if self.kind == Kind::Forgets {
            self.values = [1.0, 0.0];
        }
        let latency = self.wanted();
        (self.figure, self.from, self.to, self.blend) = (latency, latency, latency, 1.0);
        (self.busy, self.pending) = (0, None);
    }
    fn reset(&mut self) {
        self.ring.iter_mut().for_each(|ring| ring.fill(0.0));
        self.frame = 0;
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        let Some(i) = PARAMS.iter().position(|p| p.id == id) else { return false };
        let value = PARAMS[i].clamp(value);
        if self.values[i] == value || (self.kind == Kind::LosesWrite && self.busy > 0) {
            return true;
        }
        self.values[i] = value;
        let latency = self.wanted();
        match self.kind {
            _ if i == 0 => {}
            Kind::Fades(frames) => (self.figure, _) = (latency, self.fade(latency, frames)),
            Kind::FigureOnly => self.figure = latency,
            Kind::DelayOnly => self.fade(latency, 1),
            Kind::Short => (self.figure, _) = (latency, self.fade(if latency > self.to { latency - 5 } else { latency + 5 }, 1)),
            Kind::LosesWrite | Kind::LosesDelay => {
                self.figure = latency;
                if self.busy == 0 {
                    self.busy = 240;
                    self.fade(latency, 240);
                }
            }
            Kind::Late(frames) => self.pending = Some(frames),
            Kind::AtPrepare => {}
            _ => (self.figure, _) = (latency, self.fade(latency, 1)),
        }
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        PARAMS.iter().position(|p| p.id == id).map(|i| self.values[i])
    }
    fn latency(&self) -> usize {
        self.figure
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        for i in 0..frames {
            match self.pending {
                Some(0) => {
                    (self.figure, self.pending) = (self.wanted(), None);
                    self.fade(self.figure, 1);
                }
                Some(left) => self.pending = Some(left - 1),
                None => {}
            }
            self.busy = self.busy.saturating_sub(1);
            self.blend = (self.blend + self.step).min(1.0);
            let seconds = self.frame as f64 / 48_000.0;
            let sway = if self.kind == Kind::Vibrato { (96.0 + 96.0 * (TAU * 0.5 * seconds).sin()) as usize } else { 0 };
            for (channel, ring) in io.iter_mut().zip(&mut self.ring) {
                ring[self.frame % RING] = match self.kind {
                    Kind::Tone(hz) => 0.25 * (TAU * hz * seconds).sin() as f32,
                    _ => channel[i],
                };
                let late = |delay: usize| ring[(self.frame + RING - delay - sway) % RING];
                let x = late(self.from) * (1.0 - self.blend) + late(self.to) * self.blend;
                channel[i] = match self.kind {
                    Kind::Silent => 0.0,
                    Kind::Mix => 0.5 * x + 0.5 * (4.0 * x).tanh(),
                    _ => x,
                };
            }
            self.frame += 1;
        }
    }
}

/// The check on a change upwards, then on one downwards.
fn both_ways(kind: Kind, options: &Options) -> [Result<(), String>; 2] {
    [false, true].map(|long| check_latency_follows(model(kind, long), &[], options))
}

#[test]
fn a_latency_that_the_sound_follows_passes() {
    let free = Kind::Tone(233.08);
    let whole = Kind::Tone(240.0); // its period is 200 samples, so other shifts fit equally well
    for (i, kind) in [Kind::Fades(1), Kind::Fades(960), Kind::Fades(48_000), Kind::Forgets, Kind::Mix, Kind::Vibrato, free, whole, Kind::Fixed]
        .into_iter()
        .enumerate()
    {
        assert_eq!(both_ways(kind, &Options::default()), [Ok(()), Ok(())], "plugin {i}");
    }
}

#[test]
fn a_figure_or_a_delay_that_stays_is_found() {
    for (kind, up, down) in [
        (Kind::FigureOnly, "240 samples too early, and latency() is 304", "240 samples too late, and latency() is 64"),
        (Kind::DelayOnly, "latency() is 64 samples, but 304", "latency() is 304 samples, but 64"),
        (Kind::Short, "channel 0 is 5 samples too early", "channel 0 is 5 samples too late"),
    ] {
        for (result, (expected, change)) in
            both_ways(kind, &Options::default()).into_iter().zip([(up, "\"long\" went from 0 to 1, "), (down, "\"long\" went from 1 to 0, ")])
        {
            let message = result.unwrap_err();
            assert!(message.contains(expected) && message.contains(change), "{message}");
        }
    }
}

#[test]
fn a_write_lost_during_a_change_is_found() {
    for kind in [Kind::LosesWrite, Kind::LosesDelay] {
        for result in both_ways(kind, &Options::default()) {
            let message = result.unwrap_err();
            assert!(message.contains("and 1 ms later to"), "{message}");
        }
    }
}

#[test]
fn a_late_change_needs_an_allowance() {
    let kind = Kind::Late(2 * 48_000);
    for result in both_ways(kind, &Options::default()) {
        let message = result.unwrap_err();
        assert!(message.contains("in a new plugin"), "{message}");
    }
    let options = Options { latency_settle_wall_ms: 60_000.0, ..Options::default() }; // ends when the change is there
    assert_eq!(both_ways(kind, &options), [Ok(()), Ok(())]);
}

#[test]
fn a_silent_output_is_an_error() {
    for result in both_ways(Kind::Silent, &Options::default()) {
        assert!(result.unwrap_err().contains("silent"));
    }
}

#[test]
fn except_leaves_a_parameter_out() {
    let make = model(Kind::AtPrepare, false);
    assert!(check_latency_follows(&make, &[], &Options::default()).is_err());
    check_latency_follows(&make, &["long"], &Options::default()).unwrap();
    assert!(check_latency_follows(&make, &["lnog"], &Options::default()).unwrap_err().contains("lnog"));
}
