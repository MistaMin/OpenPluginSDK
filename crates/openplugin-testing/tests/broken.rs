//! Deliberately broken plugins. Each must fail exactly the check it breaks,
//! and the control plugin must pass all of them. A loud plugin only warns.

use openplugin::prelude::*;
use openplugin_testing::{bench, conformance, Check, Options, Status};

openplugin_testing::install_allocator!();

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", 0.0, 2.0, 1.0, Unit::None)];

/// The same parameter in a group path no host can show (an empty name).
static BAD_GROUP_PARAMS: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", 0.0, 2.0, 1.0, Unit::None).with_group("Filter//Env")];
static BAD_GROUP_INFO: PluginInfo = info(&BAD_GROUP_PARAMS);

/// The same parameter pinned to a VST3 id the shell keeps for its own bypass.
static BAD_PIN_PARAMS: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", 0.0, 2.0, 1.0, Unit::None).with_vst3_id(0x4259_5053)];
static BAD_PIN_INFO: PluginInfo = info(&BAD_PIN_PARAMS);

const fn info(params: &'static [ParamInfo]) -> PluginInfo {
    PluginInfo::new("test.faulty", "Faulty", "test", "0", Category::Utility, params)
}

static INFO: PluginInfo = info(&PARAMS);

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    Alloc,
    Nan,
    Panic,
    LatencyFlaps,
    LatencyLies,
    WrongState,
    NeverDecays,
    PoisonedByNan,
    Slow(u32),
    BadGroup,
    BadPin,
    /// Latency follows the gain two process calls after it is written (a fade before a mode switch).
    LatencyLags,
    /// Latency follows the gain 60 ms of audio after it is written, in no time on the clock
    /// (what another thread prepared arrives): too late for the 50 ms of audio.
    LatencyComesLate,
    /// The same, and 5 ms on the clock pass in between.
    LatencyComesLateSlowly,
    /// Correct, with 40 dB of gain after its clipper: peaks of up to 800.
    Loud,
    /// Reads its session data as the text it wrote, and panics on bytes that are not.
    SessionDataPanics,
    /// Takes notes and panics on the SysEx the kit sends.
    LongMidiPanics,
}

struct Faulty {
    fault: Fault,
    gain: f32,
    calls: u64,
    state: f32,
    delay: Vec<f32>,
    pos: usize,
    lag_latency: usize,
    lag_wait: u32,
    rate: f32,
    /// Frames until the latency follows the gain, and whether the clock was held up for them.
    late_wait: Option<u64>,
    late_slept: bool,
    /// The listener of its session data (Fault::SessionDataPanics).
    listening: Option<openplugin::core::OnLoad>,
}

impl Faulty {
    fn new(fault: Fault) -> Self {
        Self {
            fault,
            gain: 1.0,
            calls: 0,
            state: 0.0,
            delay: vec![0.0; 32],
            pos: 0,
            lag_latency: 0,
            lag_wait: 0,
            rate: 48_000.0,
            late_wait: None,
            late_slept: false,
            listening: None,
        }
    }
}

impl Faulty {
    fn lag_target(gain: f32) -> usize {
        if gain > 1.0 { 64 } else { 0 }
    }
}

impl Plugin for Faulty {
    fn info(&self) -> &'static PluginInfo {
        match self.fault {
            Fault::BadGroup => &BAD_GROUP_INFO,
            Fault::BadPin => &BAD_PIN_INFO,
            _ => &INFO,
        }
    }
    fn prepare(&mut self, rate: f32, _: usize, _: usize) {
        self.calls = 0;
        self.lag_latency = Self::lag_target(self.gain);
        self.lag_wait = 0;
        (self.rate, self.late_wait, self.late_slept) = (rate, None, false);
        self.state = 0.0;
        self.pos = 0;
        self.delay.iter_mut().for_each(|s| *s = 0.0);
    }
    fn reset(&mut self) {
        self.state = 0.0;
        self.pos = 0;
        self.delay.iter_mut().for_each(|s| *s = 0.0);
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id == "gain" {
            self.gain = PARAMS[0].clamp(value);
            self.lag_wait = 2;
            (self.late_wait, self.late_slept) = (Some((0.060 * self.rate) as u64), false);
            true
        } else {
            false
        }
    }
    fn param(&self, id: &str) -> Option<f32> {
        (id == "gain").then_some(self.gain)
    }
    fn note_ports(&self) -> NotePorts {
        NotePorts { input: self.fault == Fault::LongMidiPanics, output: false }
    }
    fn midi_long(&mut self, _: usize, msg: &[u8]) {
        assert!(openplugin_core::midi::is_long(msg) && msg.len() > 3, "the kit sends a whole SysEx");
        if self.fault == Fault::LongMidiPanics {
            panic!("deliberate panic");
        }
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        self.calls += 1;
        if self.lag_wait > 0 {
            self.lag_wait -= 1;
            if self.lag_wait == 0 && self.fault == Fault::LatencyLags {
                self.lag_latency = Self::lag_target(self.gain);
            }
        }
        if let (Some(wait), true) = (self.late_wait, matches!(self.fault, Fault::LatencyComesLate | Fault::LatencyComesLateSlowly)) {
            let wait = wait.saturating_sub(frames as u64);
            self.late_wait = Some(wait);
            let moves = Self::lag_target(self.gain) != self.lag_latency;
            // Halfway there the clock is held up once: the block in which the latency moves
            // then starts at least that long after the write.
            if self.fault == Fault::LatencyComesLateSlowly && moves && !self.late_slept && wait <= (0.030 * self.rate) as u64 {
                self.late_slept = true;
                std::thread::sleep(std::time::Duration::from_millis(5));
            } else if wait == 0 {
                self.lag_latency = Self::lag_target(self.gain);
                self.late_wait = None;
            }
        }
        match self.fault {
            Fault::Alloc => {
                let v = vec![0u8; 16];
                std::hint::black_box(&v);
            }
            Fault::Panic if frames == 7 => panic!("deliberate panic"),
            Fault::Slow(n) => {
                for ch in io.iter_mut() {
                    for s in &mut ch[..frames] {
                        let mut x = *s;
                        for _ in 0..n {
                            x = (x * 1.0001).sin();
                        }
                        *s = std::hint::black_box(x);
                    }
                }
            }
            Fault::NeverDecays => {
                // A leaky integrator: the tail it reports (1000) is far shorter than its real decay.
                for ch in io.iter_mut().take(1) {
                    for s in &mut ch[..frames] {
                        let x = if s.is_finite() { *s } else { 0.0 };
                        self.state = 0.01 * x + 0.9995 * self.state;
                        if self.state.abs() < 1e-20 {
                            self.state = 0.0;
                        }
                        *s = self.state;
                    }
                }
                for ch in io.iter_mut().skip(1) {
                    ch[..frames].fill(0.0);
                }
                return;
            }
            Fault::PoisonedByNan => {
                for ch in io.iter_mut().take(1) {
                    for s in &mut ch[..frames] {
                        self.state = *s + 0.5 * self.state;
                        if self.state.abs() < 1e-20 {
                            self.state = 0.0;
                        }
                        *s = self.state;
                    }
                }
                for ch in io.iter_mut().skip(1) {
                    ch[..frames].fill(0.0);
                }
                return;
            }
            Fault::LatencyLies => {
                // Delays by 32 samples and says 0.
                for ch in io.iter_mut().take(1) {
                    for s in &mut ch[..frames] {
                        let out = self.delay[self.pos];
                        self.delay[self.pos] = *s;
                        self.pos = (self.pos + 1) % 32;
                        *s = out;
                    }
                }
                for ch in io.iter_mut().skip(1) {
                    ch[..frames].fill(0.0);
                }
                return;
            }
            _ => {}
        }
        for ch in io.iter_mut() {
            for s in &mut ch[..frames] {
                *s = (*s * self.gain).clamp(-8.0, 8.0);
            }
        }
        if self.fault == Fault::Loud {
            for ch in io.iter_mut() {
                ch[..frames].iter_mut().for_each(|s| *s *= 100.0);
            }
        }
        if self.fault == Fault::Nan && self.calls == 50 {
            io[0][0] = f32::NAN;
        }
    }
    fn latency(&self) -> usize {
        match self.fault {
            Fault::LatencyFlaps if self.calls > 3 => 64,
            Fault::LatencyLags | Fault::LatencyComesLate | Fault::LatencyComesLateSlowly => self.lag_latency,
            _ => 0,
        }
    }
    fn tail(&self) -> Tail {
        Tail::from_samples({
            match self.fault {
                Fault::NeverDecays => 1000,
                Fault::PoisonedByNan => 64,
                Fault::LatencyLies => 32,
                _ => 0,
            }
        })
    }
    fn save_state(&mut self) -> Option<Vec<u8>> {
        (self.fault == Fault::WrongState).then(|| self.gain.to_le_bytes().to_vec())
    }
    fn set_session_data(&mut self, data: SessionData) {
        if self.fault == Fault::SessionDataPanics {
            self.listening = Some(data.on_load(|bytes| {
                // Bug: trusts that the data is the text it wrote.
                let _ = std::str::from_utf8(bytes).unwrap();
            }));
        }
    }
    fn load_state(&mut self, data: &[u8]) -> bool {
        if self.fault != Fault::WrongState {
            return false;
        }
        // Bug: reads the chunk wrongly and zeroes the gain.
        let _ = data;
        self.gain = 0.0;
        true
    }
}

fn run(fault: Fault, options: Options) -> openplugin_testing::Report {
    conformance(move || Faulty::new(fault), options)
}

fn only(fault: Fault, check: Check) {
    only_with(fault, check, Options::quick());
}

fn only_with(fault: Fault, check: Check, options: Options) {
    let report = run(fault, options);
    println!("{report}");
    assert_eq!(report.failed_checks(), vec![check], "{report}");
}

#[test]
fn control_plugin_passes_everything() {
    let report = run(Fault::None, Options::quick());
    println!("{report}");
    assert!(report.passed(), "{report}");
    assert_eq!(report.status(Check::NoAlloc), Status::Pass);
    assert_eq!(report.status(Check::Locks), Status::Skip);
    assert_eq!(report.status(Check::Tail), Status::Pass);
    assert_eq!(report.status(Check::Reset), Status::Pass);
    assert_eq!(report.status(Check::State), Status::Pass);
}

#[test]
fn output_over_the_bound_warns_and_does_not_fail() {
    let report = run(Fault::Loud, Options::quick());
    println!("{report}");
    assert!(report.passed(), "{report}");
    assert_eq!(report.status(Check::BoundedOutput), Status::Warn);
    assert_eq!(report.warned_checks(), vec![Check::BoundedOutput]);
    assert!(report.failed_checks().is_empty());
    let first = report.result(Check::BoundedOutput).first_failure.as_ref().expect("the first case over the bound");
    assert!(first.message.contains("over the bound 64"), "{}", first.message);
    assert!(report.to_string().contains("result: PASS (1 warning)"), "{report}");
    // A bound the plugin stays under: no warning.
    let report = run(Fault::Loud, Options { max_output: 1000.0, ..Options::quick() });
    assert_eq!(report.status(Check::BoundedOutput), Status::Pass, "{report}");
}

#[test]
fn allocation_in_process_fails_no_alloc() {
    only(Fault::Alloc, Check::NoAlloc);
}

#[test]
fn nan_output_fails_finite_output() {
    only(Fault::Nan, Check::FiniteOutput);
}

#[test]
fn panic_fails_no_panic() {
    only(Fault::Panic, Check::NoPanic);
}

#[test]
fn panic_in_midi_long_fails_no_panic() {
    only(Fault::LongMidiPanics, Check::NoPanic);
}

#[test]
fn changing_latency_fails_latency() {
    only(Fault::LatencyFlaps, Check::Latency);
}

#[test]
fn latency_that_settles_after_a_parameter_write_passes_when_allowed() {
    let report = run(Fault::LatencyLags, Options { latency_depends_on_params: true, ..Options::quick() });
    assert!(report.failed_checks().is_empty(), "{report}");
}

#[test]
fn latency_that_settles_after_a_parameter_write_fails_when_not_allowed() {
    only(Fault::LatencyLags, Check::Latency);
}

/// A plugin that prepares what a parameter needs on another thread moves its latency when that
/// is ready: many frames after the write when the kit plays faster than real time, and soon on
/// the clock. The 50 ms of audio do not cover it, at the default as before.
#[test]
fn latency_that_comes_late_fails_without_an_allowance_on_the_clock() {
    only_with(Fault::LatencyComesLate, Check::Latency, Options { latency_depends_on_params: true, ..Options::quick() });
    // The allowance is part of `latency_depends_on_params`: alone it allows nothing.
    only_with(Fault::LatencyComesLate, Check::Latency, Options { latency_settle_wall_ms: 60_000.0, ..Options::quick() });
}

#[test]
fn latency_that_comes_late_passes_inside_the_allowance_on_the_clock() {
    let report = run(Fault::LatencyComesLate, Options { latency_depends_on_params: true, latency_settle_wall_ms: 60_000.0, ..Options::quick() });
    assert!(report.failed_checks().is_empty(), "{report}");
}

#[test]
fn latency_that_comes_late_fails_outside_the_allowance_on_the_clock() {
    // 5 ms on the clock pass before the block in which the latency moves; 2 ms are allowed.
    only_with(Fault::LatencyComesLateSlowly, Check::Latency, Options { latency_depends_on_params: true, latency_settle_wall_ms: 2.0, ..Options::quick() });
    let report = run(Fault::LatencyComesLateSlowly, Options { latency_depends_on_params: true, latency_settle_wall_ms: 60_000.0, ..Options::quick() });
    assert!(report.failed_checks().is_empty(), "{report}");
}

#[test]
fn lying_latency_fails_latency_when_measured() {
    // Without the impulse option a constant lie cannot be seen.
    let report = run(Fault::LatencyLies, Options::quick());
    assert!(report.passed(), "{report}");
    only_with(Fault::LatencyLies, Check::Latency, Options { verify_latency_by_impulse: true, ..Options::quick() });
}

#[test]
fn an_invalid_group_path_fails_param_fuzz() {
    only(Fault::BadGroup, Check::ParamFuzz);
    let report = run(Fault::BadGroup, Options::quick());
    let failure = report.result(Check::ParamFuzz).first_failure.clone().expect("a failure");
    assert_eq!(failure.case, "param-groups");
    assert!(failure.message.contains("Filter//Env") && failure.message.contains("EmptyName"), "{}", failure.message);
}

#[test]
fn an_unusable_identity_pin_fails_param_fuzz() {
    only(Fault::BadPin, Check::ParamFuzz);
    let report = run(Fault::BadPin, Options::quick());
    let failure = report.result(Check::ParamFuzz).first_failure.clone().expect("a failure");
    assert_eq!(failure.case, "identity-pins");
    assert!(failure.message.contains("VST3") && failure.message.contains("reserved"), "{}", failure.message);
}

#[test]
fn wrong_state_round_trip_fails_state() {
    only(Fault::WrongState, Check::State);
}

#[test]
fn a_session_data_listener_that_panics_fails_state() {
    only(Fault::SessionDataPanics, Check::State);
}

#[test]
fn tail_longer_than_reported_fails_tail() {
    only(Fault::NeverDecays, Check::Tail);
}

#[test]
fn poisoned_by_nan_fails_hostile_input() {
    only(Fault::PoisonedByNan, Check::HostileInput);
}

#[test]
fn failure_is_reproducible_from_seed_and_case() {
    let first = run(Fault::Panic, Options::quick());
    let failure = first.result(Check::NoPanic).first_failure.clone().expect("a failure");
    let again = run(Fault::Panic, Options { filter: Some(failure.case.clone()), ..Options::quick() });
    let repeated = again.result(Check::NoPanic).first_failure.clone().expect("the same failure");
    assert_eq!(repeated.case, failure.case);
    assert_eq!(repeated.case_seed, failure.case_seed);
    assert_eq!(repeated.message, failure.message);
    let other_seed = run(Fault::Nan, Options::quick().with_seed(7));
    let same_seed = run(Fault::Nan, Options::quick().with_seed(7));
    assert_eq!(other_seed, same_seed, "same seed, same report");
}

#[test]
fn skipped_rates_are_reported() {
    struct Narrow(Faulty);
    impl Plugin for Narrow {
        fn info(&self) -> &'static PluginInfo {
            self.0.info()
        }
        fn prepare(&mut self, a: f32, b: usize, c: usize) {
            self.0.prepare(a, b, c)
        }
        fn reset(&mut self) {
            self.0.reset()
        }
        fn set_param(&mut self, id: &str, v: f32) -> bool {
            self.0.set_param(id, v)
        }
        fn param(&self, id: &str) -> Option<f32> {
            self.0.param(id)
        }
        fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
            self.0.process(io, frames)
        }
        fn note_ports(&self) -> NotePorts {
            NotePorts { input: false, output: false }
        }
        fn accepts_sample_rate(&self, rate: f32) -> bool {
            rate <= 96_000.0
        }
    }
    let report = conformance(|| Narrow(Faulty::new(Fault::None)), Options::default());
    assert!(report.passed(), "{report}");
    assert_eq!(report.rates_skipped, vec![176_400.0, 192_000.0, 384_000.0]);
}

#[test]
fn compare_does_not_take_a_step_of_the_clock_for_a_slowdown() {
    // One case of `block` frames at 48 kHz whose median block takes `ns` nanoseconds.
    let report = |block: usize, ns: f64| {
        let load = ns * 1e-9 * 48_000.0 / block as f64;
        let case = bench::BenchCase { sample_rate: 48_000.0, block, channels: 2, layout: "2".into(), median: load, p99: load, mean: load, min: load, max: load };
        bench::BenchReport { plugin: "clock".into(), debug_build: false, iterations: 1, cases: vec![case] }
    };
    let slower = |block, base, new| bench::compare(&report(block, base), &report(block, new), 0.25).has_regression();
    // Zero in one run and one step of 42 ns (Apple silicon) or 100 ns (Windows) in the next.
    for block in [16, 64, 512, 4096] {
        assert!(!slower(block, 0.0, 41.7), "{block} frames");
        assert!(!slower(block, 0.0, 100.0), "{block} frames");
    }
    // A real slowdown of a small plugin is still found.
    assert!(slower(64, 0.0, 300.0));
    assert!(slower(64, 500.0, 750.0));
    assert!(!slower(64, 5_000.0, 6_000.0), "20 % is within the tolerance");
}

#[test]
fn a_deliberate_slowdown_is_detected_by_compare() {
    let options = bench::BenchOptions { sample_rates: vec![48_000.0], block_sizes: vec![64, 512], iterations: 300, warmup_blocks: 50, ..Default::default() };
    let base = bench::bench(|| Faulty::new(Fault::None), &options);
    let same = bench::bench(|| Faulty::new(Fault::None), &options);
    let slow = bench::bench(|| Faulty::new(Fault::Slow(40)), &options);
    assert!(!base.cases.is_empty());
    let cmp = bench::compare(&base, &slow, 0.25);
    println!("{}", cmp.to_text());
    assert!(cmp.has_regression(), "a 40x slowdown must be flagged");
    assert_eq!(cmp.regressions().len(), cmp.rows.len());
    // Two runs of the same plugin are not flagged by an ordinary tolerance.
    let calm = bench::compare(&base, &same, 3.0);
    assert!(!calm.has_regression(), "{}", calm.to_text());
    // The JSON report reads back.
    let back = bench::BenchReport::from_json(&base.to_json()).expect("json");
    assert_eq!(back.cases.len(), base.cases.len());
    assert_eq!(back.to_json(), base.to_json());
}

#[test]
fn the_bench_keeps_an_instrument_playing() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NOTES: AtomicUsize = AtomicUsize::new(0);
    struct Synth;
    impl Plugin for Synth {
        fn info(&self) -> &'static PluginInfo {
            &INFO
        }
        fn prepare(&mut self, _: f32, _: usize, _: usize) {}
        fn reset(&mut self) {}
        fn set_param(&mut self, _: &str, _: f32) -> bool {
            true
        }
        fn param(&self, _: &str) -> Option<f32> {
            Some(1.0)
        }
        fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
        fn note_on(&mut self, _: usize, _: u8, _: u8) {
            NOTES.fetch_add(1, Ordering::Relaxed);
        }
    }
    // 48 kHz in 64-sample blocks: 350 blocks are 0.47 s, so a note every 100 ms is 5 notes.
    let options = bench::BenchOptions {
        sample_rates: vec![48_000.0],
        block_sizes: vec![64],
        channel_counts: Some(vec![2]),
        iterations: 300,
        warmup_blocks: 50,
        ..Default::default()
    };
    bench::bench(|| Synth, &options);
    assert_eq!(NOTES.load(Ordering::Relaxed), 5);
}
