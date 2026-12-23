//! Exact-bit differential tests of the block path. Two processors run side by
//! side on the same signal, the same calls and the same events:
//!
//! - the frozen copy in `reference.rs` against the production code, and
//! - the production code fed through `tick` alone, one sample at a time,
//!   whatever the call asks for, against the production code. This twin
//!   computes every block-end angle where it is used, as the frozen code
//!   does, with none shared and none left out.
//!
//! Every output sample is compared by bit pattern (so the sign of zero
//! counts), and after every call every observable state: settings, latency,
//! channel count, tracked frequency and detected mains. The second pairing is
//! the same code on both sides, so it also compares everything inside: every
//! field of every section, tone, vote and the tracker. There is no tolerance
//! anywhere: one differing bit fails.
//!
//! `quick_matrix` runs with the other tests, in any build, and `float_modes`
//! runs a part of it in every float mode the block path is exact in: rounding
//! to nearest and toward zero, each with and without flush to zero (and
//! denormals-are-zero on x86_64). `full_matrix` is the long proof (more than
//! a billion samples) and `full_float_modes` the whole quick matrix in every
//! mode; run them in a release build:
//!
//! ```text
//! cargo test --release -p openplugin-dsp --lib dehum::exact -- --include-ignored
//! ```
//!
//! The negative controls switch on one fault at a time in the production code
//! and require the matrix to notice it.

use super::reference as frozen;
use super::{Angles, Cpx, Dehum, DehumParams, Mains, Tone, ToneReading, dry, pair};
use openplugin_core::denormal::host_mode;
use std::hint::black_box;

/// Fault: one output bit of the block path flipped in every run.
pub(super) const FAULT_BIT: u16 = 1;
/// Fault: a run whose output overflows is not done again by the sample path.
pub(super) const FAULT_NO_REPLAY: u16 = 2;
/// Fault: a run in which a lane left the arithmetic of the sample path is kept.
pub(super) const FAULT_NO_EVENT: u16 = 4;
/// Fault: a lane whose coefficients arrive at their targets, the mix being
/// there already, is written back as if they had not.
pub(super) const FAULT_ARRIVAL: u16 = 8;
/// Fault: a group in which only some sections glide runs without any glide.
pub(super) const FAULT_STILL: u16 = 16;
/// Fault: the two tone lanes take each other's oscillator step.
pub(super) const FAULT_LANES: u16 = 32;
/// Fault: the test for settled tones leaves out one filter state.
pub(super) const FAULT_SETTLED: u16 = 64;
/// Fault: an angle row is kept for a later bank time.
pub(super) const FAULT_STALE: u16 = 128;
/// Fault: the angle rows are not dropped when a processing call starts.
pub(super) const FAULT_KEPT: u16 = 256;
/// Fault: a harmonic takes no angle when the real part of its output is zero.
pub(super) const FAULT_ZR: u16 = 512;
/// No fault: every angle is computed where it is used, as the frozen code
/// does. What the tick-driven twin runs.
pub(super) const PLAIN: u16 = 1024;
/// Fault: the test for settled tones leaves out the fast stages.
pub(super) const FAULT_FAST: u16 = 2048;

/// What [`Angles::row`] takes for "this harmonic needs no angle".
pub(super) fn quiet(test: u16, quiet: bool, zr: f64) -> bool {
    if test & PLAIN != 0 {
        false
    } else if test & FAULT_ZR != 0 {
        zr == 0.0
    } else {
        quiet
    }
}

/// What [`Angles::row`] takes for "the rows are for another bank time".
pub(super) fn moved(test: u16, moved: bool) -> bool {
    test & PLAIN != 0 || (moved && test & FAULT_STALE == 0)
}

/// `FAULT_STILL`: whether a group that is not at rest runs as if it were.
pub(super) fn still(fault: u16, all_gliding: bool) -> bool {
    fault & FAULT_STILL != 0 && !all_gliding
}

/// [`Tone::settled`]; with `FAULT_SETTLED`, the same without the imaginary
/// part of the first harmonic's second pole, which is the last value to
/// decay after a hum in sine phase; with `FAULT_FAST`, the poles alone.
pub(super) fn settled(fault: u16, tone: &Tone) -> bool {
    let zero = |c: &Cpx| c.re == 0.0 && c.im == 0.0;
    if fault & FAULT_FAST != 0 {
        return tone.harm.iter().all(|h| zero(&h.p1) && zero(&h.p2));
    }
    if fault & FAULT_SETTLED == 0 {
        return tone.settled();
    }
    tone.fast.iter().all(zero)
        && tone.harm.iter().all(|h| zero(&h.p1))
        && tone.harm[1..].iter().all(|h| zero(&h.p2))
        && tone.harm[0].p2.re == 0.0
}

/// `FAULT_LANES`: the two tones swap their oscillator steps.
pub(super) fn cross(tones: &mut [Tone; 2]) {
    let [a, b] = tones;
    std::mem::swap(&mut a.step_cos, &mut b.step_cos);
    std::mem::swap(&mut a.step_sin, &mut b.step_sin);
}

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn f(&mut self) -> f32 {
        (self.next() >> 40) as f32 / 16_777_216.0
    }

    fn range(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn pick<T: Copy>(&mut self, xs: &[T]) -> T {
        xs[self.range(xs.len())]
    }

    fn gauss(&mut self) -> f32 {
        self.f() + self.f() + self.f() + self.f() - 2.0
    }
}

/// Values whose sign, payload or size arithmetic may treat apart: both zeros,
/// subnormals, the smallest normal values, values at the flush threshold,
/// NaNs with payloads, infinities and the largest finite values.
fn specials() -> [f32; 24] {
    let b = f32::from_bits;
    [
        0.0,
        -0.0,
        b(1),
        b(0x8000_0001),
        b(0x007f_ffff),
        b(0x807f_ffff),
        f32::MIN_POSITIVE,
        -f32::MIN_POSITIVE,
        1e-30,
        -1e-30,
        9.9999e-31,
        1.000_000_1e-30,
        f32::NAN,
        b(0xffc0_0000),
        b(0x7f80_0001),
        b(0xff80_0001),
        b(0x7fc1_2345),
        b(0xffff_ffff),
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MAX,
        -f32::MAX,
        1.0,
        -1.0,
    ]
}

/// What a case plays in place of the signal drawn from its seed. Times are
/// in seconds.
#[derive(Clone, Copy)]
enum Shape {
    Drawn,
    /// Partials with an envelope and nothing near the mains: in fixed mode
    /// the tracker stands still, so every glide of the notches arrives.
    Still,
    /// A hum of this frequency in sine phase under a partial, with digital
    /// silence (one zero in a hundred negative) between the two times.
    Gap(f64, f64, f64),
    /// A sine of this frequency and size, nothing else.
    Sine(f64, f64),
    /// One sample of this size at this sample, digital silence around it.
    Spark(u64, f64),
    /// Segments of this length, in turn: 50 Hz hum under music, music alone,
    /// 60 Hz hum, 50 Hz hum that wanders by 0.6 Hz, digital silence, and
    /// 60 Hz hum with special values strewn in.
    Tour(f64),
}

/// Test signal: noise, partials with an envelope, drifting mains hum with a
/// third harmonic; at times gated to digital silence (so notch tails decay
/// through the denormal flush) and scaled far down or up; and, when hostile,
/// bursts of NaN, infinity, the largest finite values, subnormals, DC and
/// the special values. Or one of the shapes.
struct Sig {
    rng: Rng,
    t: u64,
    sr: f32,
    noise: f32,
    tone: f32,
    hum_hz: f32,
    hum: f32,
    scale: f32,
    /// Samples of signal, then as many of silence; zero for no gate.
    gate: u64,
    hostile: bool,
    shape: Shape,
}

impl Sig {
    fn new(seed: u64, sr: f32, hostile: bool) -> Self {
        let mut rng = Rng::new(seed ^ 0xABCD);
        let noise = rng.pick(&[0.0, 1e-4, 0.003, 0.03, 0.3]);
        let tone = rng.pick(&[0.0, 0.1, 0.5]);
        let hum_hz = rng.pick(&[50.0, 60.0, 49.7, 60.4]);
        let hum = rng.pick(&[0.01, 0.1, 0.5]);
        let scale = rng.pick(&[1.0, 1.0, 1.0, 1.0, 1e-27, 1e-33, 1e-38, 1e30]);
        let gate = rng.pick(&[0, 0, 0, 3_000, 40_000]);
        Sig {
            rng,
            t: 0,
            sr,
            noise,
            tone,
            hum_hz,
            hum,
            scale,
            gate,
            hostile,
            shape: Shape::Drawn,
        }
    }

    /// One sample of a shape other than `Drawn`.
    fn shaped(&mut self, now: u64, c: usize) -> f32 {
        let tau = std::f64::consts::TAU;
        let t = now as f64 / f64::from(self.sr);
        let partial = (tau * (220.0 + 110.0 * c as f64) * t).sin();
        let zero = |rng: &mut Rng| if rng.f() < 0.01 { -0.0 } else { 0.0 };
        match self.shape {
            Shape::Drawn => 0.0,
            Shape::Still => (0.3 * (0.5 + 0.5 * (tau * 0.7 * t).sin()) * partial) as f32,
            Shape::Gap(hz, from, to) => {
                if t >= from && t < to {
                    zero(&mut self.rng)
                } else {
                    (0.2 * (tau * hz * t).sin() + 0.1 * partial) as f32
                }
            }
            Shape::Sine(hz, size) => (size * (tau * hz * t).sin()) as f32,
            Shape::Spark(at, size) => if now == at { size as f32 } else { 0.0 },
            Shape::Tour(segment) => {
                let part = (t / segment) as usize % 6;
                let (hz, hum) = match part {
                    0 => (50.0, 0.05),
                    2 => (60.0, 0.05),
                    3 => (50.0 + 0.6 * (tau * t / 200.0).sin(), 0.03),
                    5 => (60.0, 0.08),
                    _ => (50.0, 0.0),
                };
                let music = 0.2 * partial * (0.6 + 0.4 * (tau * 0.3 * t).sin());
                let hum = hum * ((tau * hz * t).sin() + 0.3 * (tau * 3.0 * hz * t).sin());
                let noise = 0.001 * f64::from(self.rng.gauss());
                if part == 4 {
                    zero(&mut self.rng)
                } else if part == 5 && self.rng.f() < 0.0005 {
                    self.rng.pick(&specials())
                } else {
                    (music + hum + noise) as f32
                }
            }
        }
    }

    fn block(&mut self, channels: usize, len: usize) -> Vec<Vec<f32>> {
        let mut out = vec![vec![0.0_f32; len]; channels];
        if !matches!(self.shape, Shape::Drawn) {
            for i in 0..len {
                for (c, o) in out.iter_mut().enumerate() {
                    o[i] = self.shaped(self.t + i as u64, c);
                }
            }
            self.t += len as u64;
            return out;
        }
        let burst = if self.hostile && self.rng.f() < 0.15 {
            self.rng.range(9) + 1
        } else {
            0
        };
        let tau = std::f32::consts::TAU;
        for i in 0..len {
            let now = self.t + i as u64;
            let t = now as f32 / self.sr;
            let env = 0.5 + 0.5 * (tau * 0.7 * t).sin();
            let open = self.gate == 0 || (now / self.gate) & 1 == 0;
            for (c, o) in out.iter_mut().enumerate() {
                let tone = self.tone
                    * env
                    * ((tau * (220.0 + 110.0 * c as f32) * t).sin()
                        + 0.3 * (tau * 1375.0 * t).sin());
                let drift = self.hum_hz + 0.2 * (tau * 0.05 * t).sin();
                let hum =
                    self.hum * ((tau * drift * t).sin() + 0.3 * (tau * 3.0 * drift * t).sin());
                let mut x = self.scale * (self.noise * self.rng.gauss() + tone + hum);
                if !open {
                    x = 0.0;
                }
                match burst {
                    1 if i % 97 == 3 => x = f32::NAN,
                    2 if i % 89 == 5 => {
                        x = if c % 2 == 0 {
                            f32::INFINITY
                        } else {
                            f32::NEG_INFINITY
                        }
                    }
                    3 if i % 31 < 4 => x = if i % 2 == 0 { f32::MAX } else { -f32::MAX },
                    4 => x = 1e-40 * self.rng.gauss(),
                    5 => x = 0.0,
                    6 => x = 0.9,
                    7 => x = if (i / 7) % 2 == 0 { 1.0 } else { -1.0 },
                    8 => x = if (i / 7) % 2 == 0 { f32::MAX } else { -f32::MAX },
                    9 if i % 5 == 0 => x = specials()[(i / 5 + c) % 24],
                    _ => {}
                }
                o[i] = x;
            }
        }
        self.t += len as u64;
        out
    }
}

const BLOCKS: [usize; 18] = [
    1, 2, 3, 7, 8, 9, 31, 32, 33, 64, 97, 128, 255, 256, 257, 512, 1024, 4097,
];
const RATES: [f32; 5] = [44_100.0, 48_000.0, 96_000.0, 192_000.0, 384_000.0];

fn to_frozen(p: DehumParams) -> frozen::DehumParams {
    frozen::DehumParams {
        mains: match p.mains {
            Mains::Auto => frozen::Mains::Auto,
            Mains::Hz50 => frozen::Mains::Hz50,
            Mains::Hz60 => frozen::Mains::Hz60,
        },
        harmonics: p.harmonics,
        width_hz: p.width_hz,
        depth_db: p.depth_db,
    }
}

/// One side of a comparison.
trait Unit {
    fn create(sample_rate: f32, channels: usize, fault: u16) -> Self;
    fn set(&mut self, p: DehumParams);
    fn clear(&mut self);
    fn copy(&mut self, channel: usize, x: &[f32], y: &mut [f32]);
    fn in_place(&mut self, channel: usize, y: &mut [f32]);
    fn one(&mut self, channel: usize, x: f32) -> f32;
    fn all(&mut self, io: &mut [&mut [f32]]);
    /// Every observable state, as words.
    fn observable(&self) -> Vec<u64>;
    /// Everything inside, for two sides of the same code.
    fn inside(&self) -> Option<u64>;
}

impl Unit for frozen::Dehum {
    fn create(sample_rate: f32, channels: usize, _fault: u16) -> Self {
        frozen::Dehum::new(sample_rate, channels)
    }

    fn set(&mut self, p: DehumParams) {
        self.set_params(to_frozen(p));
    }

    fn clear(&mut self) {
        self.reset();
    }

    fn copy(&mut self, channel: usize, x: &[f32], y: &mut [f32]) {
        self.process(channel, x, y);
    }

    fn in_place(&mut self, channel: usize, y: &mut [f32]) {
        self.process_in_place(channel, y);
    }

    fn one(&mut self, channel: usize, x: f32) -> f32 {
        self.tick(channel, x)
    }

    fn all(&mut self, io: &mut [&mut [f32]]) {
        self.process_all(io);
    }

    fn observable(&self) -> Vec<u64> {
        let p = self.params();
        let mains = |m: Option<frozen::Mains>| match m {
            None => 0,
            Some(frozen::Mains::Auto) => 1,
            Some(frozen::Mains::Hz50) => 2,
            Some(frozen::Mains::Hz60) => 3,
        };
        let mut v = vec![
            mains(Some(p.mains)),
            p.harmonics as u64,
            u64::from(p.width_hz.to_bits()),
            u64::from(p.depth_db.to_bits()),
            self.latency() as u64,
            self.channels() as u64,
        ];
        for c in 0..self.channels() + 2 {
            v.push(u64::from(self.tracked_hz(c).to_bits()));
            v.push(mains(self.detected_mains(c)));
        }
        v
    }

    fn inside(&self) -> Option<u64> {
        None
    }
}

impl Unit for Dehum {
    fn create(sample_rate: f32, channels: usize, fault: u16) -> Self {
        let mut d = Dehum::new(sample_rate, channels);
        for c in &mut d.channels {
            c.fault = fault;
        }
        d.angles.test = fault;
        d
    }

    fn set(&mut self, p: DehumParams) {
        self.set_params(p);
    }

    fn clear(&mut self) {
        self.reset();
    }

    fn copy(&mut self, channel: usize, x: &[f32], y: &mut [f32]) {
        self.process(channel, x, y);
    }

    fn in_place(&mut self, channel: usize, y: &mut [f32]) {
        self.process_in_place(channel, y);
    }

    fn one(&mut self, channel: usize, x: f32) -> f32 {
        self.tick(channel, x)
    }

    fn all(&mut self, io: &mut [&mut [f32]]) {
        self.process_all(io);
    }

    fn observable(&self) -> Vec<u64> {
        let p = self.params();
        let mains = |m: Option<Mains>| match m {
            None => 0,
            Some(Mains::Auto) => 1,
            Some(Mains::Hz50) => 2,
            Some(Mains::Hz60) => 3,
        };
        let mut v = vec![
            mains(Some(p.mains)),
            p.harmonics as u64,
            u64::from(p.width_hz.to_bits()),
            u64::from(p.depth_db.to_bits()),
            self.latency() as u64,
            self.channels() as u64,
        ];
        for c in 0..self.channels() + 2 {
            v.push(u64::from(self.tracked_hz(c).to_bits()));
            v.push(mains(self.detected_mains(c)));
        }
        v
    }

    fn inside(&self) -> Option<u64> {
        Some(inside(self))
    }
}

/// The production code, reached through `tick` alone: every block call is
/// spelt out sample by sample, channel after channel, as the block calls
/// order them.
struct Ticked(Dehum);

impl Unit for Ticked {
    fn create(sample_rate: f32, channels: usize, _fault: u16) -> Self {
        Ticked(<Dehum as Unit>::create(sample_rate, channels, PLAIN))
    }

    fn set(&mut self, p: DehumParams) {
        self.0.set_params(p);
    }

    fn clear(&mut self) {
        self.0.reset();
    }

    fn copy(&mut self, channel: usize, x: &[f32], y: &mut [f32]) {
        let n = x.len().min(y.len());
        y[..n].copy_from_slice(&x[..n]);
        self.in_place(channel, &mut y[..n]);
    }

    fn in_place(&mut self, channel: usize, y: &mut [f32]) {
        if channel < self.0.channels() {
            for v in y {
                *v = self.0.tick(channel, *v);
            }
        }
    }

    fn one(&mut self, channel: usize, x: f32) -> f32 {
        self.0.tick(channel, x)
    }

    fn all(&mut self, io: &mut [&mut [f32]]) {
        for (channel, y) in io.iter_mut().enumerate() {
            self.in_place(channel, y);
        }
    }

    fn observable(&self) -> Vec<u64> {
        self.0.observable()
    }

    fn inside(&self) -> Option<u64> {
        Some(inside(&self.0))
    }
}

/// A running hash of state words.
struct Hash(u64);

impl Hash {
    fn new() -> Self {
        Hash(0xcbf2_9ce4_8422_2325)
    }

    fn word(&mut self, w: u64) {
        self.0 = (self.0 ^ w).wrapping_mul(0x100_0000_01b3);
    }

    fn f(&mut self, x: f64) {
        self.word(x.to_bits());
    }

    fn cpx(&mut self, xs: &[Cpx]) {
        for x in xs {
            self.f(x.re);
            self.f(x.im);
        }
    }

    fn reading(&mut self, r: &ToneReading) {
        self.f(r.freq_hz);
        self.f(r.notch_hz);
        self.f(r.snr);
        self.word(u64::from(r.auto_on) | (u64::from(r.auto_keep) << 1));
    }

    /// Every field of a tone that a sample can change.
    fn tone(&mut self, tone: &Tone) {
        self.word(tone.block_left as u64);
        for x in [
            tone.bank_time,
            tone.phase,
            tone.osc_cos,
            tone.osc_sin,
            tone.mean1,
            tone.dev1,
            tone.df_fast,
            tone.vel_hz_s,
            tone.held_df,
            tone.held_vel,
        ] {
            self.f(x);
        }
        self.cpx(&tone.fast);
        self.cpx(&[tone.prev_fast]);
        for harm in &tone.harm {
            self.cpx(&[harm.p1, harm.p2]);
            self.cpx(&harm.c1);
            self.cpx(&harm.c2);
            self.cpx(&harm.bg1);
            self.cpx(&harm.bg2);
        }
    }
}

/// A hash over every field of the processor that processing can change.
fn inside(d: &Dehum) -> u64 {
    let mut h = Hash::new();
    let t = &d.tracker;
    h.word(t.selected.map_or(9, |i| i as u64));
    h.word(t.on_cnt[0] as u64);
    h.word(t.on_cnt[1] as u64);
    h.word(t.off_cnt as u64);
    h.word(t.block_idx);
    for x in t.freq_hz.iter().chain(&t.notch_hz) {
        h.f(*x);
    }
    for v in d.votes.iter().chain(d.channels.iter().map(|c| &c.vote)) {
        h.word(u64::from(v.seen));
        h.reading(&v.r50);
        h.reading(&v.r60);
    }
    for c in &d.channels {
        h.word(c.block_idx);
        h.word(c.control_left as u64);
        h.word(c.active_until as u64);
        h.f(c.aimed_hz);
        for s in &c.sections {
            for x in [
                s.coeff.b0,
                s.coeff.c,
                s.coeff.r,
                s.target.b0,
                s.target.c,
                s.target.r,
                s.mix,
                s.mix_target,
                s.fundamental,
                s.x1,
                s.x2,
                s.y1,
                s.y2,
            ] {
                h.f(x);
            }
            h.word(u64::from(s.ramping));
        }
        for tone in &c.tones {
            h.tone(tone);
        }
    }
    h.0
}

fn random_params(r: &mut Rng) -> DehumParams {
    DehumParams {
        mains: r.pick(&[Mains::Auto, Mains::Hz50, Mains::Hz60]),
        harmonics: r.pick(&[0, 1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 31, 33, 47, 48, 100]),
        width_hz: r.pick(&[0.1, 0.25, 1.0, 5.0, 20.0, 50.0, f32::NAN]),
        depth_db: r.pick(&[-3.0, 0.0, 12.0, 48.0, 60.0, 90.0, f32::NAN]),
    }
}

#[derive(Default)]
struct Tally {
    cases: u32,
    samples: u64,
    events: u32,
    failures: Vec<String>,
}

/// How the blocks of a case reach the processor.
#[derive(Clone, Copy)]
enum Calls {
    /// `process_all` with blocks of one length.
    All(usize),
    /// A call path drawn per block, with random lengths.
    Mixed,
}

#[derive(Clone, Copy)]
struct Case {
    seed: u64,
    sr: f32,
    channels: usize,
    first: DehumParams,
    blocks: usize,
    calls: Calls,
    events: bool,
    hostile: bool,
    /// Fault switches of the production side.
    fault: u16,
    shape: Shape,
    /// Setting changes at fixed times: seconds, how many notches fewer than
    /// at first, and the width.
    changes: &'static [(f64, usize, f32)],
    /// Where the case ends whatever its block count, in seconds; zero for
    /// no such end.
    stop: f64,
}

/// Two processors driven together.
struct Pair<A, B> {
    a: A,
    b: B,
}

impl<A: Unit, B: Unit> Pair<A, B> {
    fn event(&mut self, r: &mut Rng) {
        if r.f() < 0.3 {
            self.a.clear();
            self.b.clear();
        } else {
            let p = random_params(r);
            self.a.set(p);
            self.b.set(p);
        }
    }

    fn state(&self) -> Result<(), String> {
        let (oa, ob) = (self.a.observable(), self.b.observable());
        if let Some(i) = oa.iter().zip(&ob).position(|(p, q)| p != q) {
            return Err(format!(
                "observable state, word {i}: {:x} vs {:x}",
                oa[i], ob[i]
            ));
        }
        let (ia, ib) = (self.a.inside(), self.b.inside());
        if ia.is_some() && ib.is_some() && ia != ib {
            return Err("state inside".into());
        }
        Ok(())
    }

    /// One stretch of one channel through an entry point of its own.
    fn stretch(&mut self, entry: usize, channel: usize, x: &[f32], ya: &mut [f32], yb: &mut [f32]) {
        match entry {
            0 => {
                self.a.copy(channel, x, ya);
                self.b.copy(channel, x, yb);
            }
            1 => {
                ya.copy_from_slice(x);
                yb.copy_from_slice(x);
                self.a.in_place(channel, ya);
                self.b.in_place(channel, yb);
            }
            _ => {
                for (i, v) in x.iter().enumerate() {
                    ya[i] = self.a.one(channel, *v);
                    yb[i] = self.b.one(channel, *v);
                }
            }
        }
    }
}

fn first_difference(ya: &[Vec<f32>], yb: &[Vec<f32>]) -> Option<String> {
    for (c, (a, b)) in ya.iter().zip(yb).enumerate() {
        if let Some(i) = a.iter().zip(b).position(|(p, q)| p.to_bits() != q.to_bits()) {
            return Some(format!(
                "ch {c} sample {i}: {:e} ({:08x}) vs {:e} ({:08x})",
                a[i],
                a[i].to_bits(),
                b[i],
                b[i].to_bits()
            ));
        }
    }
    None
}

/// Runs `case` on an `A` without faults and a `B` with the case's.
fn run<A: Unit, B: Unit>(case: &Case, t: &mut Tally) {
    t.cases += 1;
    let Case {
        seed,
        sr,
        channels: ch,
        ..
    } = *case;
    let mut r = Rng::new(seed);
    let mut pair = Pair {
        a: A::create(sr, ch, 0),
        b: B::create(sr, ch, case.fault),
    };
    let signal_rate = if sr.is_finite() && sr >= 1000.0 {
        sr
    } else {
        48_000.0
    };
    let mut sig = Sig::new(seed, signal_rate, case.hostile);
    sig.shape = case.shape;
    let mut changes = case.changes.iter().peekable();
    let frames = |seconds: f64| (seconds * f64::from(signal_rate)) as u64;
    pair.a.set(case.first);
    pair.b.set(case.first);
    let fail = |t: &mut Tally, blk: usize, what: String| {
        t.failures
            .push(format!("seed {seed} sr {sr} ch {ch} block {blk}: {what}"));
    };
    for blk in 0..case.blocks {
        if case.stop > 0.0 && sig.t >= frames(case.stop) {
            break;
        }
        while let Some((_, fewer, width_hz)) = changes.next_if(|(at, _, _)| sig.t >= frames(*at)) {
            let p = DehumParams {
                harmonics: case.first.harmonics - fewer,
                width_hz: *width_hz,
                ..case.first
            };
            pair.a.set(p);
            pair.b.set(p);
        }
        let (len, method) = match case.calls {
            Calls::All(len) => (len, 3),
            Calls::Mixed => {
                let len = if r.f() < 0.3 {
                    r.range(4096) + 1
                } else {
                    r.pick(&BLOCKS)
                };
                (len, r.range(7))
            }
        };
        // Two more signal channels than the processor has: the calls that
        // name them must leave them untouched.
        let x = sig.block(ch + 2, len);
        let (mut ya, mut yb) = (x.clone(), x.clone());
        match method {
            // One entry point for the whole block, channel after channel.
            0..=2 => {
                for c in 0..ch {
                    pair.stretch(method, c, &x[c], &mut ya[c], &mut yb[c]);
                }
            }
            3 => {
                let mut ra: Vec<&mut [f32]> = ya.iter_mut().take(ch).map(|v| &mut v[..]).collect();
                pair.a.all(&mut ra);
                let mut rb: Vec<&mut [f32]> = yb.iter_mut().take(ch).map(|v| &mut v[..]).collect();
                pair.b.all(&mut rb);
            }
            // `process_all` with a length of its own per channel, and more or
            // fewer slices than channels.
            4 => {
                let slices = r.pick(&[ch + 2, ch + 1, ch, ch, ch.saturating_sub(1).max(1)]);
                let lens: Vec<usize> = (0..slices)
                    .map(|_| if r.f() < 0.5 { len } else { r.range(len + 1) })
                    .collect();
                let mut ra: Vec<&mut [f32]> = ya
                    .iter_mut()
                    .zip(&lens)
                    .map(|(v, n)| &mut v[..*n])
                    .collect();
                pair.a.all(&mut ra);
                let mut rb: Vec<&mut [f32]> = yb
                    .iter_mut()
                    .zip(&lens)
                    .map(|(v, n)| &mut v[..*n])
                    .collect();
                pair.b.all(&mut rb);
            }
            // Sample by sample across the channels, the out-of-range ones too.
            5 => {
                for i in 0..len {
                    for c in 0..ch + 2 {
                        ya[c][i] = pair.a.one(c, x[c][i]);
                        yb[c][i] = pair.b.one(c, x[c][i]);
                    }
                }
            }
            // Ragged: stretches of unequal length, channels in any order, an
            // entry point drawn per stretch, events in the middle of a block.
            _ => {
                let mut at = vec![0_usize; ch + 1];
                loop {
                    let open: Vec<usize> = (0..ch + 1).filter(|c| at[*c] < len).collect();
                    if open.is_empty() {
                        break;
                    }
                    let c = r.pick(&open);
                    let n = r
                        .pick(&[1, 1, 2, 5, 31, 32, 33, 64, 100, 257, 4096])
                        .min(len - at[c]);
                    let span = at[c]..at[c] + n;
                    pair.stretch(
                        r.range(3),
                        c,
                        &x[c][span.clone()],
                        &mut ya[c][span.clone()],
                        &mut yb[c][span],
                    );
                    at[c] += n;
                    if case.events && r.f() < 0.02 {
                        t.events += 1;
                        pair.event(&mut r);
                    }
                    if let Err(what) = pair.state() {
                        return fail(t, blk, format!("{what} (inside a ragged block)"));
                    }
                }
            }
        }
        t.samples += (len * ch) as u64;
        if let Some(what) = first_difference(&ya, &yb) {
            return fail(t, blk, format!("output, call path {method}, {what}"));
        }
        if let Err(what) = pair.state() {
            return fail(t, blk, what);
        }
        if case.events && r.f() < 0.1 {
            t.events += 1;
            pair.event(&mut r);
            if let Err(what) = pair.state() {
                return fail(t, blk, format!("{what} after an event"));
            }
        }
    }
}

/// Both pairings of one case.
fn both(case: &Case, t: &mut Tally) {
    run::<frozen::Dehum, Dehum>(case, t);
    run::<Ticked, Dehum>(case, t);
}

/// Fixed settings by fixed block sizes: mains by harmonic count by width and
/// depth by rate by layout, `seconds` of signal each (at most `cap` frames).
fn golden(harmonics: &[usize], seconds: f32, cap: usize, fault: u16, t: &mut Tally) {
    let mut seed = 20_000;
    for mains in [Mains::Auto, Mains::Hz50, Mains::Hz60] {
        for &harmonics in harmonics {
            for (width_hz, depth_db) in [(1.0, 48.0), (0.25, 60.0), (20.0, 0.0), (20.0, 60.0)] {
                for sr in RATES {
                    for (channels, block) in [(1, 97), (2, 512)] {
                        seed += 1;
                        let frames = ((seconds * sr) as usize).min(cap);
                        let case = Case {
                            seed,
                            sr,
                            channels,
                            first: DehumParams {
                                mains,
                                harmonics,
                                width_hz,
                                depth_db,
                            },
                            blocks: frames / block,
                            calls: Calls::All(block),
                            events: false,
                            hostile: false,
                            fault,
                            shape: Shape::Drawn,
                            changes: &[],
                            stop: 0.0,
                        };
                        both(&case, t);
                    }
                }
            }
        }
    }
}

/// Random rates (two of them invalid), layouts, settings, call paths, block
/// lengths, resets and setting changes, half of the cases with hostile input.
fn fuzz(cases: u64, max_blocks: usize, fault: u16, t: &mut Tally) {
    for s in 0..cases {
        let mut r = Rng::new(30_000 + s);
        let sr = r.pick(&[
            8_000.0,
            44_100.0,
            48_000.0,
            96_000.0,
            192_000.0,
            384_000.0,
            500.0,
            f32::NAN,
        ]);
        let channels = r.pick(&[1, 2, 2, 3, 6]);
        let first = random_params(&mut r);
        let case = Case {
            seed: 31_000 + s,
            sr,
            channels,
            first,
            blocks: max_blocks / 6 + r.range(max_blocks),
            calls: Calls::Mixed,
            events: true,
            hostile: r.f() < 0.5,
            fault,
            shape: Shape::Drawn,
            changes: &[],
            stop: 0.0,
        };
        both(&case, t);
    }
}

/// The layouts of the scripted cases: channels and calls.
const LAYOUTS: [(usize, Calls); 3] = [(2, Calls::All(512)), (1, Calls::All(97)), (2, Calls::Mixed)];

/// A case that plays `shape` for `stop` seconds at 8 kHz, where the time
/// constants of the detector and of the glides take few samples.
fn scripted(
    seed: u64,
    (channels, calls): (usize, Calls),
    first: DehumParams,
    shape: Shape,
    stop: f64,
    fault: u16,
) -> Case {
    Case {
        seed,
        sr: 8_000.0,
        channels,
        first,
        blocks: usize::MAX,
        calls,
        events: false,
        hostile: false,
        fault,
        shape,
        changes: &[],
        stop,
    }
}

/// Glides that arrive. The notches fade in under a signal that leaves the
/// tracker where it is. Then every notch moves to another width: the mix is
/// on its target already, the coefficients arrive one section after the
/// other, so for a while a group holds sections that glide beside sections
/// at rest. Then four notches fade out beside the others, and come back.
fn arrivals(fault: u16, t: &mut Tally) {
    let mut seed = 50_000;
    for mains in [Mains::Hz50, Mains::Hz60] {
        for harmonics in [16, 48] {
            for layout in LAYOUTS {
                seed += 1;
                let first = DehumParams {
                    mains,
                    harmonics,
                    width_hz: 1.0,
                    depth_db: 48.0,
                };
                let case = Case {
                    changes: &[(0.6, 0, 3.0), (1.9, 4, 3.0), (2.4, 0, 3.0)],
                    ..scripted(seed, layout, first, Shape::Still, 3.0, fault)
                };
                both(&case, t);
            }
        }
    }
}

/// Silence after sound, long enough for the detector to decay, flush and
/// settle, then sound again: `seconds` of digital silence after two seconds
/// of hum in sine phase, in automatic and in fixed mode.
fn silences(seconds: f64, fault: u16, t: &mut Tally) {
    let mut seed = 51_000;
    for (mains, hz) in [
        (Mains::Auto, 50.0),
        (Mains::Auto, 60.0),
        (Mains::Hz50, 50.0),
        (Mains::Hz60, 60.0),
    ] {
        for layout in [(2, Calls::All(512)), (2, Calls::All(32)), (1, Calls::Mixed)] {
            seed += 1;
            let first = DehumParams {
                mains,
                ..DehumParams::default()
            };
            let shape = Shape::Gap(hz, 2.0, 2.0 + seconds);
            both(&scripted(seed, layout, first, shape, 3.0 + seconds, fault), t);
        }
    }
}

/// A sine so small that the real part of its demodulator output is flushed
/// to zero at every block end while the imaginary part is not, into a fresh
/// processor: a harmonic with one zero part still needs its angles.
fn whispers(fault: u16, t: &mut Tally) {
    let mut seed = 52_000;
    for (mains, hz) in [(Mains::Hz50, 50.0), (Mains::Auto, 60.0)] {
        for size in [1e-28, 2e-28, 5e-28, 2e-27] {
            for layout in [(1, Calls::All(512)), (2, Calls::All(64))] {
                seed += 1;
                let first = DehumParams {
                    mains,
                    ..DehumParams::default()
                };
                both(&scripted(seed, layout, first, Shape::Sine(hz, size), 0.5, fault), t);
            }
        }
    }
}

/// A spark one sample before the fifth measurement block end (sample 799 at
/// 8 kHz), then digital silence, into a fresh processor. A fast stage takes
/// 7.04e-3 of a sample and a pole 3.53e-3, so from 2.02e-28 to 2.84e-28 that
/// block end keeps the first fast stage and flushes every pole, whatever the
/// phase: the fast stages still decay while the poles are zero.
fn sparks(fault: u16, t: &mut Tally) {
    let mut seed = 54_000;
    for mains in [Mains::Hz50, Mains::Auto] {
        for size in [2.1e-28, 2.4e-28, 2.7e-28] {
            for layout in [(1, Calls::All(97)), (2, Calls::All(512))] {
                seed += 1;
                let first = DehumParams {
                    mains,
                    ..DehumParams::default()
                };
                both(&scripted(seed, layout, first, Shape::Spark(798, size), 1.0, fault), t);
            }
        }
    }
}

/// `seconds` in six segments at 48 kHz stereo, automatic mode, 48 notches,
/// blocks of 512: hum that comes, goes, changes mains and wanders, digital
/// silence, and special values.
fn tour(seconds: f64, t: &mut Tally) {
    let case = Case {
        sr: 48_000.0,
        ..scripted(
            53_000,
            (2, Calls::All(512)),
            DehumParams {
                harmonics: 48,
                ..DehumParams::default()
            },
            Shape::Tour(seconds / 6.0),
            seconds,
            0,
        )
    };
    both(&case, t);
}

/// Streams of `seconds` at 48 kHz stereo in blocks of 512: automatic mode with
/// 16 harmonics and 60 Hz with 48.
fn long(seconds: f32, t: &mut Tally) {
    let blocks = (seconds * 48_000.0) as usize / 512;
    for (seed, first) in [
        (40_000, DehumParams::default()),
        (
            40_001,
            DehumParams {
                mains: Mains::Hz60,
                harmonics: 48,
                ..DehumParams::default()
            },
        ),
    ] {
        let case = Case {
            seed,
            sr: 48_000.0,
            channels: 2,
            first,
            blocks,
            calls: Calls::All(512),
            events: false,
            hostile: false,
            fault: 0,
            shape: Shape::Drawn,
            changes: &[],
            stop: 0.0,
        };
        both(&case, t);
    }
}

fn verdict(name: &str, t: &Tally) {
    println!(
        "dehum exact {name}: {} cases, {} samples, {} events, {} failures",
        t.cases,
        t.samples,
        t.events,
        t.failures.len()
    );
    for line in t.failures.iter().take(12) {
        println!("  {line}");
    }
    assert!(t.failures.is_empty(), "{} cases differ", t.failures.len());
}

/// The matrix that runs with the other tests.
fn quick(t: &mut Tally) {
    golden(&[1, 16, 48], 1.5, 24_000, 0, t);
    fuzz(48, 36, 0, t);
    long(4.0, t);
    arrivals(0, t);
    silences(5.0, 0, t);
    whispers(0, t);
    sparks(0, t);
}

#[test]
fn quick_matrix() {
    let mut t = Tally::default();
    quick(&mut t);
    verdict("quick", &t);
}

#[test]
#[ignore = "the long proof: more than a billion samples, run it in a release build"]
fn full_matrix() {
    let mut t = Tally::default();
    golden(&[1, 16, 48], 4.0, usize::MAX, 0, &mut t);
    verdict("golden", &t);
    // The counts around the edges of the section groups.
    golden(
        &[2, 3, 4, 5, 7, 8, 9, 15, 17, 31, 32, 33, 47],
        1.0,
        48_000,
        0,
        &mut t,
    );
    verdict("golden and group edges", &t);
    fuzz(400, 200, 0, &mut t);
    verdict("golden, group edges and fuzz", &t);
    long(300.0, &mut t);
    verdict("golden, group edges, fuzz and long streams", &t);
    arrivals(0, &mut t);
    silences(12.0, 0, &mut t);
    whispers(0, &mut t);
    // Half an hour.
    tour(1800.0, &mut t);
    verdict("full", &t);
}

/// A section whose state overflows in the middle of a run: the sample path
/// resets that one section and goes on, the lanes carry the overflow into the
/// output, where the run is caught and done again. Afterwards the section
/// sits idle among active ones, which the lanes leave to the tick schedule.
#[test]
fn a_section_that_overflows_inside_a_run() {
    for fault in [0, FAULT_NO_REPLAY] {
        let p = DehumParams {
            mains: Mains::Hz50,
            harmonics: 48,
            ..DehumParams::default()
        };
        let mut plain = Ticked::create(48_000.0, 1, 0);
        let mut lanes = <Dehum as Unit>::create(48_000.0, 1, fault);
        plain.set(p);
        lanes.set_params(p);
        let mut sig = Sig::new(77, 48_000.0, false);
        let mut differ = false;
        for blk in 0..160 {
            if blk == 40 || blk == 90 {
                for d in [&mut plain.0, &mut lanes] {
                    let s = &mut d.channels[0].sections[3 + blk % 7];
                    s.y1 = 1e308;
                    s.y2 = -1e308;
                }
            }
            let x = sig.block(1, 480).remove(0);
            let (mut ya, mut yb) = (x.clone(), x);
            plain.in_place(0, &mut ya);
            lanes.process_in_place(0, &mut yb);
            differ |= ya.iter().zip(&yb).any(|(p, q)| p.to_bits() != q.to_bits());
            differ |= inside(&plain.0) != inside(&lanes);
        }
        assert_eq!(differ, fault != 0, "fault {fault}");
    }
}

/// Input whose output overflows again and again: the first overflowing run
/// is done again by the sample path, and from then on the channel stays on
/// the sample path, because every further overflow keeps its caution up.
#[test]
fn overflow_again_and_again() {
    let p = DehumParams {
        mains: Mains::Hz50,
        harmonics: 48,
        ..DehumParams::default()
    };
    let mut plain = Ticked::create(48_000.0, 2, 0);
    let mut lanes = <Dehum as Unit>::create(48_000.0, 2, 0);
    plain.set(p);
    lanes.set_params(p);
    let mut cautious = 0;
    for blk in 0..400_usize {
        let x: Vec<f32> = (0..512)
            .map(|i| if ((blk * 512 + i) / 7) & 1 == 0 { f32::MAX } else { -f32::MAX })
            .collect();
        let (mut ya, mut yb) = (vec![x.clone(), x.clone()], vec![x.clone(), x]);
        let mut ra: Vec<&mut [f32]> = ya.iter_mut().map(|v| &mut v[..]).collect();
        plain.all(&mut ra);
        let mut rb: Vec<&mut [f32]> = yb.iter_mut().map(|v| &mut v[..]).collect();
        lanes.process_all(&mut rb);
        assert!(first_difference(&ya, &yb).is_none(), "block {blk}");
        assert_eq!(inside(&plain.0), inside(&lanes), "block {blk}");
        cautious += usize::from(lanes.channels[0].caution > 0);
    }
    // Cautious at the end of nearly every block.
    assert!(cautious > 360, "cautious after {cautious} of 400 blocks");
}

/// The matrix must notice each fault. A fault that no case notices would mean
/// the matrix does not reach the code the fault sits in.
#[test]
fn negative_controls() {
    // One flipped output bit per run: every case must fail, in both pairings.
    let mut t = Tally::default();
    golden(&[16], 0.2, 9_600, FAULT_BIT, &mut t);
    println!(
        "dehum exact control, flipped bit: {} of {} cases fail",
        t.failures.len(),
        t.cases
    );
    assert_eq!(t.failures.len(), t.cases as usize);

    // No second run after an overflowing output: hostile cases must fail.
    // `quick_matrix` runs the same cases without the fault, and they pass.
    let mut t = Tally::default();
    fuzz(48, 36, FAULT_NO_REPLAY, &mut t);
    println!(
        "dehum exact control, no replay: {} of {} cases fail",
        t.failures.len(),
        t.cases
    );
    assert!(!t.failures.is_empty());

    // Arrivals of a glide ignored: the notches fade in at the start of every
    // case with a fixed mains setting and a depth above zero (half of the
    // cases), and most of those must fail.
    let mut t = Tally::default();
    golden(&[16], 1.5, 72_000, FAULT_NO_EVENT, &mut t);
    println!(
        "dehum exact control, glide arrivals ignored: {} of {} cases fail",
        t.failures.len(),
        t.cases
    );
    assert!(t.failures.len() * 4 >= t.cases as usize);

    // The faults below sit in code that only some cases reach, so each is
    // held against the cases that reach it; `quick_matrix` runs the same
    // cases without a fault, and they pass. The tick-driven pairing sees
    // every state, so at least a quarter of all runs must fail: half of that
    // pairing.
    let control = |name: &str, t: &Tally, least: usize| {
        println!(
            "dehum exact control, {name}: {} of {} cases fail",
            t.failures.len(),
            t.cases
        );
        assert!(t.failures.len() >= least, "{name}");
    };

    // Coefficients that arrive while the mix rests: every case meets them.
    let mut t = Tally::default();
    arrivals(FAULT_ARRIVAL, &mut t);
    control("coefficient arrivals ignored", &t, t.cases as usize / 2);

    // Sections at rest beside gliding ones in a group: every case has them.
    let mut t = Tally::default();
    arrivals(FAULT_STILL, &mut t);
    control("a mixed group run at rest", &t, t.cases as usize / 2);

    // The tone lanes crossed: automatic mode, a third of the cases.
    let mut t = Tally::default();
    golden(&[16], 0.2, 9_600, FAULT_LANES, &mut t);
    control("tone lanes crossed", &t, t.cases as usize / 6);

    // A filter state left out of the settled test: the cases with 50 Hz hum
    // before the silence, half of them.
    let mut t = Tally::default();
    silences(5.0, FAULT_SETTLED, &mut t);
    control("a state left out of the settled test", &t, t.cases as usize / 4);

    // A row kept for the next bank time: the calls of 512 samples and more
    // end three measurement blocks each at this rate.
    let mut t = Tally::default();
    silences(1.0, FAULT_STALE, &mut t);
    control("an angle row kept for a later bank time", &t, t.cases as usize / 4);

    // Quiet by the real part alone.
    let mut t = Tally::default();
    whispers(FAULT_ZR, &mut t);
    control("quiet by the real part alone", &t, t.cases as usize / 4);

    // The fast stages left out of the settled test: every spark case keeps a
    // fast stage with no pole, so the whole tick-driven pairing fails.
    let mut t = Tally::default();
    sparks(FAULT_FAST, &mut t);
    control("the fast stages left out of the settled test", &t, t.cases as usize / 2);
}

// ---------------------------------------------------------------- float modes

/// The bits of the control register (FPCR, MXCSR) that pick a float mode.
#[cfg(target_arch = "aarch64")]
mod fp {
    pub const FLUSH: &[(&str, u64)] = &[("no flush", 0), ("flush to zero", 1 << 24)];
    pub const NEAREST: u64 = 0;
    pub const ZERO: u64 = 3 << 22;
    pub const UP: u64 = 1 << 22;
    pub const DOWN: u64 = 2 << 22;
    /// FZ flushes results and operands alike.
    pub const RESULT_FLUSH: u64 = 1 << 24;
    pub const INPUT_FLUSH: u64 = 1 << 24;
    pub const MASK: u64 = (1 << 24) | (3 << 22);
}

#[cfg(target_arch = "x86_64")]
mod fp {
    pub const FLUSH: &[(&str, u64)] = &[
        ("no flush", 0),
        ("flush to zero", 1 << 15),
        ("denormals are zero", 1 << 6),
        ("flush to zero, denormals are zero", (1 << 15) | (1 << 6)),
    ];
    pub const NEAREST: u64 = 0;
    pub const ZERO: u64 = 3 << 13;
    pub const UP: u64 = 2 << 13;
    pub const DOWN: u64 = 1 << 13;
    /// FTZ flushes results, DAZ reads a subnormal operand as zero.
    pub const RESULT_FLUSH: u64 = 1 << 15;
    pub const INPUT_FLUSH: u64 = 1 << 6;
    pub const MASK: u64 = (1 << 15) | (1 << 6) | (3 << 13);
}

#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
mod fp {
    pub const FLUSH: &[(&str, u64)] = &[("the default mode", 0)];
    pub const NEAREST: u64 = 0;
    pub const ZERO: u64 = 0;
    pub const UP: u64 = 0;
    pub const DOWN: u64 = 0;
    pub const RESULT_FLUSH: u64 = 0;
    pub const INPUT_FLUSH: u64 = 0;
    pub const MASK: u64 = 0;
}

/// The modes by name and bits: with `directed` those that round toward plus
/// and minus infinity, without it those the block path is exact in.
fn modes(directed: bool) -> Vec<(String, u64)> {
    let rounding: &[(&str, u64)] = match (fp::MASK, directed) {
        (0, false) => &[("", 0)],
        (0, true) => &[],
        (_, false) => &[("to nearest", fp::NEAREST), ("toward zero", fp::ZERO)],
        (_, true) => &[("toward plus infinity", fp::UP), ("toward minus infinity", fp::DOWN)],
    };
    let mut list = Vec::new();
    for (flush, f) in fp::FLUSH {
        for (round, r) in rounding {
            list.push((format!("{flush}, {round}"), f | r));
        }
    }
    list
}

/// Runs `f` with the mode bits `bits` on this thread, then puts the thread's
/// own mode back.
fn in_mode<T>(bits: u64, f: impl FnOnce() -> T) -> T {
    let own = host_mode::control();
    // SAFETY: the word is this thread's own control word with nothing but
    // the flush and rounding bits of `fp` changed, so no reserved bit is set.
    unsafe { host_mode::set((own & !fp::MASK) | bits) };
    let out = f();
    // SAFETY: the word this thread had.
    unsafe { host_mode::set(own) };
    out
}

/// What the mode in force does, measured: `(rounds up, rounds down, flushes
/// results, reads a subnormal operand as zero)`. The last is DAZ on x86_64
/// and FZ on aarch64; the product is normal without it, so rounding cannot
/// make it zero.
fn canary() -> (bool, bool, bool, bool) {
    let two = |e: i64| f64::from_bits(((1023 + e) as u64) << 52);
    let up = black_box(1.0_f64) + black_box(two(-60)) > 1.0;
    let down = black_box(1.0_f64) - black_box(two(-60)) < 1.0;
    let flushed = black_box(two(-1000)) * black_box(two(-40)) == 0.0;
    let input = black_box(f64::from_bits(1)) * black_box(two(1023)) == 0.0;
    (up, down, flushed, input)
}

/// The two tones side by side, in vector lanes and in plain pairs, against
/// two tones that go through `tick`: the trials (of `trials`) in which any
/// state bit differs.
fn tone_pairs(trials: u64) -> usize {
    let tones = |sr: f64| [Tone::new(50.0, sr), Tone::new(60.0, sr)];
    let hash = |pair: &[Tone; 2]| {
        let mut h = Hash::new();
        h.tone(&pair[0]);
        h.tone(&pair[1]);
        h.0
    };
    let mut angles = Angles::EMPTY;
    angles.test = PLAIN;
    let mut differing = 0;
    for trial in 0..trials {
        let mut r = Rng::new(60_000 + trial);
        let sr = r.pick(&[8_000.0, 44_100.0, 48_000.0, 96_000.0]);
        let mut sig = Sig::new(60_000 + trial, sr, trial % 2 == 0);
        let (mut wide, mut plain, mut ticked) = (tones(sr.into()), tones(sr.into()), tones(sr.into()));
        for x in sig.block(1, r.range(3_000) + 1).remove(0) {
            for tone in wide.iter_mut().chain(&mut plain).chain(&mut ticked) {
                tone.tick(dry(x), &mut angles);
            }
        }
        // Fewer samples than the measurement block has left.
        let len = r.range(ticked[0].block_left.min(ticked[1].block_left));
        let xs: Vec<f64> = sig.block(1, len).remove(0).into_iter().map(dry).collect();
        pair::demodulate(&mut wide, &xs);
        pair::demodulate_plain(&mut plain, &xs);
        for x in &xs {
            for tone in &mut ticked {
                assert!(tone.tick(*x, &mut angles).is_none());
            }
        }
        if hash(&wide) != hash(&ticked) || hash(&plain) != hash(&ticked) {
            differing += 1;
        }
    }
    differing
}

#[test]
fn the_tone_lanes_equal_tick() {
    assert_eq!(tone_pairs(300), 0);
}

/// Whether a processor that worked under rounding toward zero, was reset and
/// then works under rounding to nearest differs from one that only did the
/// latter. A measurement block ends in each call at the same bank time, so a
/// row of angles that outlived the first call would be read in the second.
/// `entry` picks the calls on two channels: `process_in_place` channel after
/// channel, one ragged `process_all`, or `tick` sample by sample across them.
fn a_row_outlives_its_call(fault: u16, entry: usize) -> bool {
    let p = DehumParams {
        mains: Mains::Hz50,
        harmonics: 4,
        ..DehumParams::default()
    };
    let x: Vec<f32> = (0..1_000)
        .map(|n| 0.3 * (std::f32::consts::TAU * 50.0 * n as f32 / 48_000.0).sin())
        .collect();
    let calls = |d: &mut Dehum, [y0, y1]: &mut [Vec<f32>; 2]| match entry {
        0 => {
            d.process_in_place(0, y0);
            d.process_in_place(1, y1);
        }
        1 => d.process_all(&mut [&mut y0[..], &mut y1[..700]]),
        _ => {
            for (a, b) in y0.iter_mut().zip(y1.iter_mut()) {
                *a = d.tick(0, *a);
                *b = d.tick(1, *b);
            }
        }
    };
    let mut twice = <Dehum as Unit>::create(48_000.0, 2, fault);
    let mut once = <Dehum as Unit>::create(48_000.0, 2, 0);
    twice.set_params(p);
    once.set_params(p);
    in_mode(fp::ZERO, || calls(&mut twice, &mut [x.clone(), x.clone()]));
    twice.reset();
    let (mut ya, mut yb) = ([x.clone(), x.clone()], [x.clone(), x]);
    in_mode(fp::NEAREST, || {
        calls(&mut twice, &mut ya);
        calls(&mut once, &mut yb);
    });
    inside(&twice) != inside(&once)
        || ya.iter().flatten().zip(yb.iter().flatten()).any(|(p, q)| p.to_bits() != q.to_bits())
}

/// The part of the quick matrix that every mode runs with the other tests.
fn sample(t: &mut Tally) {
    let debug = cfg!(debug_assertions);
    golden(&[16], 0.25, if debug { 1_200 } else { 6_000 }, 0, t);
    fuzz(if debug { 4 } else { 16 }, if debug { 6 } else { 24 }, 0, t);
    arrivals(0, t);
    silences(if debug { 3.0 } else { 5.0 }, 0, t);
    whispers(0, t);
    sparks(0, t);
}

/// Runs `matrix` and the tone lanes in each of `list`'s modes; the names of
/// the modes with a difference. With `supported`, the mode is one the block
/// path is exact in, so the flush bits are checked too; directed rounding is
/// only counted.
fn in_modes(list: &[(String, u64)], matrix: fn(&mut Tally), supported: bool) -> Vec<String> {
    let mut differing = Vec::new();
    for (name, bits) in list {
        let (seen, t, lanes) = in_mode(*bits, || {
            let mut t = Tally::default();
            matrix(&mut t);
            (canary(), t, tone_pairs(100))
        });
        println!(
            "dehum exact, {name} (rounds up {}, down {}, flushes results {}, operands {}): \
             {} cases, {} samples, {} failures; tone lanes differ in {lanes} of 100 trials",
            seen.0,
            seen.1,
            seen.2,
            seen.3,
            t.cases,
            t.samples,
            t.failures.len()
        );
        for line in t.failures.iter().take(3) {
            println!("  {line}");
        }
        // The mode asked for is the mode that ran.
        if fp::MASK != 0 {
            let round = bits & (fp::UP | fp::DOWN | fp::ZERO);
            assert_eq!(seen.0, round == fp::UP, "{name}");
            assert_eq!(seen.1, round == fp::DOWN || round == fp::ZERO, "{name}");
            if supported {
                // DAZ reads a subnormal operand as zero. Whether it also
                // flushes a subnormal result is the CPU's business (it does
                // here), so the result is asserted only with FTZ, or with no
                // flush bit at all.
                assert_eq!(seen.3, bits & fp::INPUT_FLUSH != 0, "{name}");
                if bits & fp::RESULT_FLUSH != 0 {
                    assert!(seen.2, "{name}");
                } else if bits & fp::INPUT_FLUSH == 0 {
                    assert!(!seen.2, "{name}");
                }
            }
        }
        if !t.failures.is_empty() || lanes > 0 {
            differing.push(name.clone());
        }
    }
    differing
}

#[test]
fn float_modes() {
    assert_eq!(in_modes(&modes(false), sample, true), Vec::<String>::new());
    if fp::MASK != 0 {
        for entry in 0..3 {
            assert!(!a_row_outlives_its_call(0, entry), "entry {entry}");
            let control = a_row_outlives_its_call(FAULT_KEPT, entry);
            assert!(control, "the control: rows kept between calls, entry {entry}");
        }
    }
}

#[test]
#[ignore = "the quick matrix in every float mode: run it in a release build"]
fn full_float_modes() {
    assert_eq!(in_modes(&modes(false), quick, true), Vec::<String>::new());
    // Outside the promise: counted, not required.
    let directed = in_modes(&modes(true), sample, false);
    println!("dehum exact, directed rounding: differences in {directed:?}");
}
