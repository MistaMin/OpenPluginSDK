//! Exact-bit differential tests of the block path. Two processors run side by
//! side on the same signal, the same calls and the same events:
//!
//! - the frozen copy in `reference.rs` against the production code, and
//! - the production code fed through `tick` alone, one sample at a time,
//!   whatever the call asks for, against the production code.
//!
//! Every output sample is compared by bit pattern (so the sign of zero
//! counts), and after every call every observable state: settings, latency,
//! channel count, tracked frequency and detected mains. The second pairing is
//! the same code on both sides, so it also compares everything inside: every
//! field of every section, tone, vote and the tracker. There is no tolerance
//! anywhere: one differing bit fails.
//!
//! `quick_matrix` runs with the other tests, in any build. `full_matrix` is
//! the long proof (more than a billion samples); run it in a release build:
//!
//! ```text
//! cargo test --release -p openplugin-dsp --lib dehum::exact -- --include-ignored
//! ```
//!
//! The negative controls switch on one fault at a time in the production code
//! and require the matrix to notice it.

use super::reference as frozen;
use super::{Cpx, Dehum, DehumParams, Mains, Tone, ToneReading};

/// Fault: one output bit of the block path flipped in every run.
pub(super) const FAULT_BIT: u8 = 1;
/// Fault: a run whose output overflows is not done again by the sample path.
pub(super) const FAULT_NO_REPLAY: u8 = 2;
/// Fault: a run in which a lane left the arithmetic of the sample path is kept.
pub(super) const FAULT_NO_EVENT: u8 = 4;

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

/// Test signal: noise, partials with an envelope, drifting mains hum with a
/// third harmonic; at times gated to digital silence (so notch tails decay
/// through the denormal flush) and scaled far down or up; and, when hostile,
/// bursts of NaN, infinity, the largest finite values, subnormals and DC.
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
        }
    }

    fn block(&mut self, channels: usize, len: usize) -> Vec<Vec<f32>> {
        let mut out = vec![vec![0.0_f32; len]; channels];
        let burst = if self.hostile && self.rng.f() < 0.15 {
            self.rng.range(8) + 1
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
    fn create(sample_rate: f32, channels: usize, fault: u8) -> Self;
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
    fn create(sample_rate: f32, channels: usize, _fault: u8) -> Self {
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
    fn create(sample_rate: f32, channels: usize, fault: u8) -> Self {
        let mut d = Dehum::new(sample_rate, channels);
        for c in &mut d.channels {
            c.fault = fault;
        }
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
    fn create(sample_rate: f32, channels: usize, _fault: u8) -> Self {
        Ticked(Dehum::new(sample_rate, channels))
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
    fault: u8,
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
    pair.a.set(case.first);
    pair.b.set(case.first);
    let fail = |t: &mut Tally, blk: usize, what: String| {
        t.failures
            .push(format!("seed {seed} sr {sr} ch {ch} block {blk}: {what}"));
    };
    for blk in 0..case.blocks {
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
fn golden(harmonics: &[usize], seconds: f32, cap: usize, fault: u8, t: &mut Tally) {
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
fn fuzz(cases: u64, max_blocks: usize, fault: u8, t: &mut Tally) {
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
        };
        both(&case, t);
    }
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

#[test]
fn quick_matrix() {
    let mut t = Tally::default();
    golden(&[1, 16, 48], 1.5, 24_000, 0, &mut t);
    fuzz(48, 36, 0, &mut t);
    long(4.0, &mut t);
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
}
