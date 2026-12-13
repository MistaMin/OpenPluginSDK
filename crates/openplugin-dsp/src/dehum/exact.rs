//! Exact-bit differential tests of the block path: the frozen copy in
//! `reference.rs` and the production code run side by side on the same signal,
//! the same calls and the same events. Every output sample is compared by bit
//! pattern (so the sign of zero counts), and every observable state after
//! every call. There is no tolerance anywhere: one differing bit fails.
//!
//! `quick_matrix` runs with the other tests, in any build. `full_matrix` is
//! the long proof (about half a billion samples); run it in a release build:
//!
//! ```text
//! cargo test --release -p openplugin-dsp --lib dehum::exact -- --include-ignored
//! ```
//!
//! The negative controls switch on one fault at a time in the production code
//! and require the matrix to notice it.

use super::reference as frozen;
use super::{Dehum, DehumParams, Mains};

/// Fault: one output bit of the block path flipped in every control segment.
const FAULT_BIT: u8 = 1;
/// Fault: a segment whose output overflows is not taken back and run again.
const FAULT_NO_REPLAY: u8 = 2;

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
                    8 => x = 3.0e38 * (tau * self.hum_hz * t).sin(),
                    _ => {}
                }
                o[i] = x;
            }
        }
        self.t += len as u64;
        out
    }
}

const BLOCKS: [usize; 16] = [
    1, 2, 3, 7, 31, 32, 33, 64, 97, 128, 480, 512, 1024, 2048, 4096, 4097,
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

fn mains_code(m: Option<Mains>) -> u8 {
    match m {
        None => 0,
        Some(Mains::Auto) => 1,
        Some(Mains::Hz50) => 2,
        Some(Mains::Hz60) => 3,
    }
}

fn frozen_mains_code(m: Option<frozen::Mains>) -> u8 {
    match m {
        None => 0,
        Some(frozen::Mains::Auto) => 1,
        Some(frozen::Mains::Hz50) => 2,
        Some(frozen::Mains::Hz60) => 3,
    }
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
#[derive(Clone, Copy, PartialEq)]
enum Calls {
    /// `process_all` with blocks of one length.
    All(usize),
    /// A call path drawn per block, with random lengths.
    Mixed,
}

struct Case {
    seed: u64,
    sr: f32,
    channels: usize,
    first: DehumParams,
    blocks: usize,
    calls: Calls,
    events: bool,
    hostile: bool,
    fault: u8,
}

/// The reference and the production code, driven together.
struct Pair {
    a: frozen::Dehum,
    b: Dehum,
}

impl Pair {
    fn new(sr: f32, channels: usize, fault: u8) -> Self {
        let mut b = Dehum::new(sr, channels);
        for c in &mut b.channels {
            c.fault = fault;
        }
        Pair {
            a: frozen::Dehum::new(sr, channels),
            b,
        }
    }

    fn set_params(&mut self, p: DehumParams) {
        self.a.set_params(to_frozen(p));
        self.b.set_params(p);
    }

    fn reset(&mut self) {
        self.a.reset();
        self.b.reset();
    }

    fn event(&mut self, r: &mut Rng) {
        if r.f() < 0.3 {
            self.reset();
        } else {
            let p = random_params(r);
            self.set_params(p);
        }
    }

    /// Every observable state, compared bit for bit.
    fn state(&self) -> Result<(), String> {
        let (pa, pb) = (self.a.params(), to_frozen(self.b.params()));
        if pa.mains != pb.mains
            || pa.harmonics != pb.harmonics
            || pa.width_hz.to_bits() != pb.width_hz.to_bits()
            || pa.depth_db.to_bits() != pb.depth_db.to_bits()
        {
            return Err("params".into());
        }
        if self.a.latency() != self.b.latency() || self.a.channels() != self.b.channels() {
            return Err("latency or channel count".into());
        }
        for c in 0..self.a.channels() + 2 {
            if self.a.tracked_hz(c).to_bits() != self.b.tracked_hz(c).to_bits() {
                return Err(format!(
                    "tracked_hz ch {c}: {} vs {}",
                    self.a.tracked_hz(c),
                    self.b.tracked_hz(c)
                ));
            }
            if frozen_mains_code(self.a.detected_mains(c)) != mains_code(self.b.detected_mains(c)) {
                return Err(format!("detected_mains ch {c}"));
            }
        }
        Ok(())
    }

    /// One stretch of one channel through an entry point of its own.
    fn stretch(&mut self, entry: usize, channel: usize, x: &[f32], ya: &mut [f32], yb: &mut [f32]) {
        match entry {
            0 => {
                self.a.process(channel, x, ya);
                self.b.process(channel, x, yb);
            }
            1 => {
                ya.copy_from_slice(x);
                yb.copy_from_slice(x);
                self.a.process_in_place(channel, ya);
                self.b.process_in_place(channel, yb);
            }
            _ => {
                for (i, v) in x.iter().enumerate() {
                    ya[i] = self.a.tick(channel, *v);
                    yb[i] = self.b.tick(channel, *v);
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

fn run(case: &Case, t: &mut Tally) {
    t.cases += 1;
    let Case {
        seed,
        sr,
        channels: ch,
        ..
    } = *case;
    let mut r = Rng::new(seed);
    let mut pair = Pair::new(sr, ch, case.fault);
    let signal_rate = if sr.is_finite() && sr >= 1000.0 { sr } else { 48_000.0 };
    // Two more signal channels than the processor has: the out-of-range ones
    // must pass through untouched.
    let mut sig = Sig::new(seed, signal_rate, case.hostile);
    pair.set_params(case.first);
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
                pair.a.process_all(&mut ra);
                let mut rb: Vec<&mut [f32]> = yb.iter_mut().take(ch).map(|v| &mut v[..]).collect();
                pair.b.process_all(&mut rb);
            }
            // `process_all` with a length of its own per channel, and more or
            // fewer slices than channels.
            4 => {
                let slices = r.pick(&[ch + 2, ch + 1, ch, ch, ch.saturating_sub(1).max(1)]);
                let lens: Vec<usize> = (0..slices)
                    .map(|_| if r.f() < 0.5 { len } else { r.range(len + 1) })
                    .collect();
                let mut ra: Vec<&mut [f32]> =
                    ya.iter_mut().zip(&lens).map(|(v, n)| &mut v[..*n]).collect();
                pair.a.process_all(&mut ra);
                let mut rb: Vec<&mut [f32]> =
                    yb.iter_mut().zip(&lens).map(|(v, n)| &mut v[..*n]).collect();
                pair.b.process_all(&mut rb);
            }
            // Sample by sample across the channels, the out-of-range ones too.
            5 => {
                for i in 0..len {
                    for c in 0..ch + 2 {
                        ya[c][i] = pair.a.tick(c, x[c][i]);
                        yb[c][i] = pair.b.tick(c, x[c][i]);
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
                        run(&case, t);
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
        run(&case, t);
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
        run(&case, t);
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
#[ignore = "the long proof: about half a billion samples, run it in a release build"]
fn full_matrix() {
    let mut t = Tally::default();
    golden(&[1, 16, 48], 4.0, usize::MAX, 0, &mut t);
    verdict("golden", &t);
    // The counts around the edges of the section groups.
    golden(&[2, 3, 4, 5, 7, 8, 9, 15, 17, 31, 32, 33, 47], 1.0, 48_000, 0, &mut t);
    verdict("golden and group edges", &t);
    fuzz(400, 200, 0, &mut t);
    verdict("golden, group edges and fuzz", &t);
    long(300.0, &mut t);
    verdict("full", &t);
}

/// The matrix must notice each fault. A fault that no case notices would mean
/// the matrix does not reach the code the fault sits in.
#[test]
fn negative_controls() {
    // One flipped output bit per segment: every case with a block of more
    // than five samples must fail.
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
}
