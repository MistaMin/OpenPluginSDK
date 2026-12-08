//! Task 30r review evidence for `Depop`. This file is not part of the author's branch; it lives
//! in the review clone only. Each test is an input the review names in its report. The ones that
//! assert the behaviour the task asks for fail on the reviewed commit.

use std::f64::consts::{PI, TAU};
use std::time::Instant;

use openplugin_core::{
    Category, MAX_AUDIO_CHANNELS, NotePorts, ParamInfo, Plugin, PluginInfo, Tail, Unit,
};
use openplugin_dsp::{Depop, DepopMode, DepopParams, MAX_DEPOP_HIGHPASS_HZ, MIN_DEPOP_HIGHPASS_HZ};
use openplugin_testing::{Check, Options, Status, conformance};

openplugin_testing::install_allocator!();

const SR: usize = 48_000;
const S: f64 = SR as f64;

// ---- the conformance test plug-in from tests/depop_conformance.rs, so the strict kit can run ----

static PARAMS: [ParamInfo; 4] = [
    ParamInfo::new("mode", "Mode", 0.0, 1.0, 1.0, Unit::None).with_steps(2),
    ParamInfo::new("sensitivity", "Sensitivity", 0.0, 1.0, 0.5, Unit::None),
    ParamInfo::new(
        "highpass",
        "High-pass",
        MIN_DEPOP_HIGHPASS_HZ,
        MAX_DEPOP_HIGHPASS_HZ,
        120.0,
        Unit::Hz,
    ),
    ParamInfo::new("monitor", "Monitor", 0.0, 1.0, 0.0, Unit::None).with_steps(2),
];

static INFO: PluginInfo = PluginInfo::new(
    "test.depop.review",
    "Test Depop Review",
    "test",
    "0",
    Category::Other,
    &PARAMS,
);

struct DepopPlugin {
    depop: Depop,
    values: [f32; 4],
}

impl Default for DepopPlugin {
    fn default() -> Self {
        Self {
            depop: Depop::new(48_000.0, 2),
            values: [1.0, 0.5, 120.0, 0.0],
        }
    }
}

impl DepopPlugin {
    fn apply(&mut self) {
        self.depop.set_params(DepopParams {
            mode: if self.values[0] < 0.5 {
                DepopMode::Thump
            } else {
                DepopMode::Plosive
            },
            sensitivity: self.values[1],
            highpass_hz: self.values[2],
            monitor: self.values[3] >= 0.5,
        });
    }
}

impl Plugin for DepopPlugin {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.depop = Depop::new(sample_rate, channels.clamp(1, MAX_AUDIO_CHANNELS));
        self.apply();
        self.depop.reset();
    }

    fn reset(&mut self) {
        self.depop.reset();
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        let Some(i) = PARAMS.iter().position(|p| p.id == id) else {
            return false;
        };
        self.values[i] = PARAMS[i].clamp(value);
        self.apply();
        true
    }

    fn param(&self, id: &str) -> Option<f32> {
        PARAMS
            .iter()
            .position(|p| p.id == id)
            .map(|i| self.values[i])
    }

    fn note_ports(&self) -> NotePorts {
        NotePorts {
            input: false,
            output: false,
        }
    }

    fn latency(&self) -> usize {
        self.depop.latency()
    }

    fn tail(&self) -> Tail {
        Tail::Finite(self.depop.latency() as u32)
    }

    fn state_is_parameters_only(&self) -> bool {
        true
    }

    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        let mut channels: [&mut [f32]; MAX_AUDIO_CHANNELS] =
            std::array::from_fn(|_| &mut [] as &mut [f32]);
        let used = io.len().min(MAX_AUDIO_CHANNELS);
        for (slot, buffer) in channels.iter_mut().zip(io.iter_mut()) {
            let n = frames.min(buffer.len());
            *slot = &mut buffer[..n];
        }
        self.depop.process(&mut channels[..used]);
    }
}

// ---- helpers (the same signals as tests/depop_proof.rs) ----

fn params(mode: DepopMode) -> DepopParams {
    DepopParams {
        mode,
        ..DepopParams::default()
    }
}

fn run(p: DepopParams, input: &[f32]) -> (Depop, Vec<f32>) {
    run_at(p, input, S)
}

fn run_at(p: DepopParams, input: &[f32], rate: f64) -> (Depop, Vec<f32>) {
    let mut d = Depop::new(rate as f32, 1);
    d.set_params(p);
    let mut out = input.to_vec();
    out.resize(input.len() + d.latency(), 0.0);
    for block in out.chunks_mut(512) {
        d.process(&mut [block]);
    }
    let latency = d.latency();
    out.drain(..latency);
    (d, out)
}

fn stereo(p: DepopParams, left: &[f32], right: &[f32]) -> (Depop, Vec<f32>, Vec<f32>) {
    let mut d = Depop::new(S as f32, 2);
    d.set_params(p);
    let n = left.len().min(right.len());
    let total = n + d.latency();
    let mut l = left[..n].to_vec();
    let mut r = right[..n].to_vec();
    l.resize(total, 0.0);
    r.resize(total, 0.0);
    for i in (0..total).step_by(512) {
        let end = (i + 512).min(total);
        let (lm, rm) = (&mut l[i..end], &mut r[i..end]);
        d.process(&mut [lm, rm]);
    }
    let latency = d.latency();
    l.drain(..latency);
    r.drain(..latency);
    (d, l, r)
}

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|v| f64::from(*v).powi(2)).sum()
}

fn db(a: f64, b: f64) -> f64 {
    10.0 * (a / b).log10()
}

fn add(a: &[f32], b: &[f32]) -> Vec<f32> {
    a.iter().zip(b).map(|(x, y)| x + y).collect()
}

fn sub(a: &[f32], b: &[f32]) -> Vec<f32> {
    a.iter().zip(b).map(|(x, y)| x - y).collect()
}

fn music(seconds: usize) -> Vec<f32> {
    const PARTS: &[(f64, f64)] = &[
        (55.0, 0.05),
        (110.0, 0.04),
        (220.0, 0.08),
        (277.2, 0.06),
        (329.6, 0.06),
        (659.3, 0.04),
        (1318.5, 0.025),
        (2637.0, 0.012),
    ];
    (0..seconds * SR)
        .map(|n| {
            let t = n as f64 / S;
            let swell = 0.8 + 0.2 * (TAU * 0.4 * t).sin();
            (swell
                * PARTS
                    .iter()
                    .map(|(f, a)| a * (TAU * f * t + f).sin())
                    .sum::<f64>()) as f32
        })
        .collect()
}

fn thump(into: &mut [f32], at: usize, level: f64) {
    thump_at(into, at, level, S);
}

fn thump_at(into: &mut [f32], at: usize, level: f64, rate: f64) {
    let click = (rate / 2000.0).max(1.0) as usize;
    for n in 0..click {
        if let Some(sample) = into.get_mut(at + n) {
            *sample += (level * 1.4 * (PI * n as f64 / click as f64).sin()) as f32;
        }
    }
    let mut phase = 0.0_f64;
    for n in 0..rate as usize / 2 {
        let t = n as f64 / rate;
        phase += TAU * (25.0 + 95.0 * (-t / 0.05).exp()) / rate;
        if let Some(sample) = into.get_mut(at + n) {
            *sample += (level * (-t / 0.08).exp() * phase.cos()) as f32;
        }
    }
}

/// A plucked bass note: 55 Hz, 5 ms attack, 250 ms decay.
fn pluck(into: &mut [f32], at: usize, level: f64) {
    for n in 0..SR / 3 {
        let t = n as f64 / S;
        let envelope = (1.0 - (-t / 0.005).exp()) * (-t / 0.25).exp();
        if let Some(sample) = into.get_mut(at + n) {
            *sample += (level * envelope * (TAU * 55.0 * t).sin()) as f32;
        }
    }
}

// ---- findings and checks ----

/// The kit as the task asks for it: every rate, and the denormal stimulus inspected strictly.
/// The author's `tests/depop_conformance.rs` leaves `strict_denormals` at its default of false.
#[test]
fn the_conformance_kit_with_strict_denormals() {
    let options = Options {
        strict_denormals: true,
        ..Options::default()
    };
    let report = conformance(DepopPlugin::default, options);
    println!("{report}");
    assert_eq!(report.status(Check::NoAlloc), Status::Pass);
    report.assert_pass();
}

/// A subnormal input passes straight to the output after the latency, outside any event.
#[test]
fn subnormal_input_reaches_the_output() {
    let mut d = Depop::new(SR as f32, 1);
    let latency = d.latency();
    let mut buf = vec![0.0f32; latency + 1000];
    for sample in buf.iter_mut().take(1000) {
        *sample = f32::from_bits(1);
    }
    d.process(&mut [&mut buf]);
    let subnormal = buf[latency..latency + 1000]
        .iter()
        .filter(|v| v.is_subnormal())
        .count();
    println!("subnormal input: {subnormal} of 1000 output samples are subnormal");
    assert_eq!(subnormal, 0, "subnormal input reached the output");
}

/// A clear pop on the left with loud high-frequency music on the right. The decision is one
/// for all channels: the band level is the loudest channel's and the whole level is the loudest
/// channel's, not the same channel's, so the share asks the wrong question.
#[test]
fn a_pop_on_one_channel_with_a_loud_other_channel() {
    let n = 2 * SR;
    let mut left = vec![0.0f32; n];
    let mut right = vec![0.0f32; n];
    thump(&mut left, SR, 0.8);
    for (i, sample) in right.iter_mut().enumerate() {
        *sample = (2.0 * (TAU * 2000.0 * i as f64 / S).sin()) as f32;
    }
    let (d, out, _) = stereo(params(DepopMode::Thump), &left, &right);
    let thump_energy = energy(&left);
    let left_removed = energy(&sub(&left, &out));
    println!(
        "left pop, right tone at 2.0: {} events, {:.1} dB of the left pop removed",
        d.events(),
        db(left_removed, thump_energy)
    );
    assert!(
        d.events() >= 1 && db(left_removed, thump_energy) > 10.0,
        "the left pop was missed with the loud right channel"
    );
}

/// A quiet steady 55 Hz note on the right, a pop on the left. One shared gain opens for both, and
/// the right channel's own low note is subtracted as if it were the pop.
#[test]
fn the_other_channel_loses_its_low_note_during_an_event() {
    let n = 2 * SR;
    let mut left = vec![0.0f32; n];
    let mut right = vec![0.0f32; n];
    thump(&mut left, SR, 0.8);
    for (i, sample) in right.iter_mut().enumerate() {
        *sample = (0.02 * (TAU * 55.0 * i as f64 / S).sin()) as f32;
    }
    let (d, _, out) = stereo(params(DepopMode::Thump), &left, &right);
    let (a, b) = (SR, SR + SR / 3);
    let error: f64 = out[a..b]
        .iter()
        .zip(&right[a..b])
        .map(|(o, i)| (f64::from(*o) - f64::from(*i)).powi(2))
        .sum();
    let note: f64 = right[a..b].iter().map(|v| f64::from(*v).powi(2)).sum();
    println!(
        "right 55 Hz note under the left pop: {} events, its energy changed by {:.1} dB",
        d.events(),
        db(error, note)
    );
    assert!(
        db(error, note) < -20.0,
        "the other channel's low note was removed by the shared event"
    );
}

/// Two pops 200 ms apart: the second starts while the first event is open and is not a new event.
#[test]
fn a_second_pop_inside_an_open_event() {
    let mut input = vec![0.0f32; 3 * SR];
    thump(&mut input, SR, 0.8);
    thump(&mut input, SR + SR / 5, 0.8);
    let (d, out) = run(params(DepopMode::Thump), &input);
    let first = SR..SR + SR / 5;
    let second = SR + SR / 5..SR + 2 * SR / 5;
    let first_removed = db(
        energy(&sub(&input[first.clone()], &out[first.clone()])),
        energy(&input[first]),
    );
    let second_removed = db(
        energy(&sub(&input[second.clone()], &out[second.clone()])),
        energy(&input[second]),
    );
    println!(
        "two pops 200 ms apart: {} events, first removed {:.1} dB, second {:.1} dB",
        d.events(),
        first_removed,
        second_removed
    );
    assert!(
        (first_removed - second_removed).abs() < 3.0,
        "the second pop was not removed like the first"
    );
}

/// The warm-up is one look-ahead: a pop inside the first 50 ms is treated as the start of the
/// programme; the next one is found.
#[test]
fn warm_up_is_one_look_ahead() {
    let mut early = vec![0.0f32; 2 * SR];
    thump(&mut early, SR / 100, 0.8); // 10 ms
    let (at_10ms, _) = run(params(DepopMode::Thump), &early);
    let mut after = vec![0.0f32; 2 * SR];
    thump(&mut after, SR * 3 / 50, 0.8); // 60 ms
    let (at_60ms, _) = run(params(DepopMode::Thump), &after);
    println!(
        "pop at 10 ms: {} events; pop at 60 ms: {} events",
        at_10ms.events(),
        at_60ms.events()
    );
    assert_eq!(at_10ms.events(), 0, "the stated one-look-ahead warm-up");
    assert_eq!(at_60ms.events(), 1, "a pop after the warm-up was missed");
}

/// A pop at 0.5 % of full scale (the low band below the absolute -40 dB floor) is never an event,
/// however the sensitivity is set.
#[test]
fn a_quiet_pop_is_below_the_absolute_floor() {
    let mut input = vec![0.0f32; 2 * SR];
    thump(&mut input, SR, 0.005);
    let (quiet, out) = run(params(DepopMode::Thump), &input);
    let removed = energy(&sub(&input, &out));
    println!(
        "pop at -46 dBFS: {} events, {:.1} dB of it removed",
        quiet.events(),
        db(removed, energy(&input))
    );
    assert!(quiet.events() >= 1, "a quiet pop was below the floor");
}

/// Plucked bass notes, 0.5 s apart: every attack starts out of near quiet and looks like a pop.
#[test]
fn a_plucked_bass_opens_events() {
    let mut input = vec![0.0f32; 4 * SR];
    for k in 0..6 {
        pluck(&mut input, k * SR / 2, 0.5);
    }
    let (d, _) = run(params(DepopMode::Thump), &input);
    println!("six plucked bass notes: {} events", d.events());
    assert_eq!(d.events(), 0, "a plucked bass note was taken for a pop");
}

/// The same thump at 22.05, 48 and 384 kHz: found, latency reported, and reduced within 3 dB of
/// the 48 kHz removal.
#[test]
fn a_thump_at_22_05_48_and_384_khz() {
    let mut measured = Vec::new();
    for rate in [22_050.0, 48_000.0, 384_000.0] {
        let n = rate as usize * 2;
        let mut input = vec![0.0f32; n];
        thump_at(&mut input, rate as usize, 0.8, rate);
        let (d, out) = run_at(params(DepopMode::Thump), &input, rate);
        let removed = db(energy(&sub(&input, &out)), energy(&input));
        println!(
            "{rate} Hz: {} events, latency {}, removed {:.1} dB",
            d.events(),
            d.latency(),
            removed
        );
        assert!(d.events() >= 1, "no event at {rate} Hz");
        measured.push((rate, removed));
    }
    let reference = measured
        .iter()
        .find(|(rate, _)| *rate == 48_000.0)
        .unwrap()
        .1;
    for (rate, removed) in measured {
        assert!(
            (removed - reference).abs() < 3.0,
            "{rate} Hz removes {removed:.1} dB against {reference:.1} at 48 kHz"
        );
    }
}

/// Reset mid-stream: no event, no output, no state carried over.
#[test]
fn reset_clears_the_state() {
    let mut d = Depop::new(SR as f32, 1);
    let mut first = vec![0.0f32; SR];
    thump(&mut first, SR / 5, 0.8); // after the warm-up
    d.process(&mut [&mut first]);
    let before = d.events();
    d.reset();
    let mut silence = vec![0.0f32; 2 * d.latency()];
    d.process(&mut [&mut silence]);
    println!("reset: {before} event(s) before, {} after", d.events());
    assert_eq!(before, 1);
    assert_eq!(d.events(), 0);
    assert!(silence.iter().all(|v| *v == 0.0));
}

/// Hostile hosts: NaN, infinities and huge finite values stay out of the output.
#[test]
fn hostile_input_stays_finite() {
    let mut d = Depop::new(SR as f32, 1);
    let values = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        1e30,
        -1e30,
        f32::from_bits(1),
    ];
    let mut buf = vec![0.0f32; 2 * SR];
    for (i, sample) in buf.iter_mut().enumerate() {
        if i % 97 == 0 {
            *sample = values[(i / 97) % values.len()];
        }
    }
    d.process(&mut [&mut buf]);
    assert!(buf.iter().all(|v| v.is_finite()), "non-finite output");
    println!("hostile input: output finite");
}

/// The puff of a "p": 30 to 90 Hz, up in 4 ms and gone in some 60 ms.
fn puff(into: &mut [f32], at: usize, level: f64) {
    for n in 0..SR / 5 {
        let t = n as f64 / S;
        let envelope = (1.0 - (-t / 0.004).exp()) * (-t / 0.025).exp();
        let body = (TAU * 38.0 * t).sin()
            + 0.6 * (TAU * 63.0 * t + 1.0).sin()
            + 0.4 * (TAU * 87.0 * t + 2.0).sin();
        if let Some(sample) = into.get_mut(at + n) {
            *sample += (level * envelope * body) as f32;
        }
    }
}

/// A plosive event still open, the mode switched to thump, and a thump inside it: the two modes
/// overlap and the output must not step.
#[test]
fn an_overlap_of_the_two_modes_makes_no_click() {
    let mut input = vec![0.0f32; 3 * SR];
    puff(&mut input, SR, 0.5);
    thump(&mut input, SR + SR / 10, 0.6); // 100 ms into the puff
    let mut d = Depop::new(S as f32, 1);
    d.set_params(params(DepopMode::Plosive));
    let mut out = input.clone();
    out.resize(input.len() + d.latency(), 0.0);
    let switch = SR + SR / 20; // 50 ms into the puff, while its event is open
    let mut start = 0;
    while start < out.len() {
        let end = (start + 512).min(out.len());
        if start <= switch && switch < end {
            d.process(&mut [&mut out[start..switch]]);
            d.set_params(params(DepopMode::Thump));
            d.process(&mut [&mut out[switch..end]]);
        } else {
            d.process(&mut [&mut out[start..end]]);
        }
        start = end;
    }
    let latency = d.latency();
    out.drain(..latency);
    assert!(d.events() >= 2, "the thump inside the plosive did not open");
    let step = |x: &[f32]| {
        x.windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max)
    };
    let input_step = step(&input);
    let output_step = step(&out);
    println!(
        "mode overlap: largest step {output_step:.4}, input {input_step:.4}"
    );
    assert!(
        output_step <= input_step * 1.1 + 1e-4,
        "the mode overlap clicked: {output_step:.4} against {input_step:.4}"
    );
}

/// A rough cost figure for one stereo second at 48 kHz, against the cookbook's 0.1 % claim.
#[test]
fn cost_of_ten_seconds() {
    let mut d = Depop::new(SR as f32, 2);
    let left = music(10);
    let right = music(10);
    let mut l = left.clone();
    let mut r = right.clone();
    let start = Instant::now();
    for i in (0..left.len()).step_by(512) {
        let end = (i + 512).min(left.len());
        let (lm, rm) = (&mut l[i..end], &mut r[i..end]);
        d.process(&mut [lm, rm]);
    }
    let elapsed = start.elapsed().as_secs_f64();
    println!(
        "ten stereo seconds processed in {:.3} s: {:.2} % of one core",
        elapsed,
        100.0 * elapsed / 10.0
    );
}

/// A thump level with the music, the case the task asks about: found or missed, and how much.
#[test]
fn a_pop_level_with_the_music() {
    let mut bed = music(2);
    let clean = bed.clone();
    thump(&mut bed, SR, 0.8);
    let (d, out) = run(params(DepopMode::Thump), &bed);
    let pulse = sub(&bed, &clean);
    let removed = energy(&sub(&bed, &out));
    let left = energy(&sub(&add(&clean, &pulse), &out));
    println!(
        "pop at the music's level: {} events, removed {:.1} dB against the pop, error {:.1} dB against the music",
        d.events(),
        db(removed, energy(&pulse)),
        db(left, energy(&clean))
    );
}
