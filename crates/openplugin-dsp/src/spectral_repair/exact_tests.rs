//! Bit-exact differential tests: the optimised [`SpectralRepair`] against the
//! frozen reference in `reference.rs` (the module before the optimisations).
//!
//! Every output sample is compared by bit pattern, and so is every word of
//! state: the saved profile bytes, the parameters, and the internal vectors and
//! counters of both modules and of their transforms. One differing bit fails a
//! case, the sign and payload of a NaN included.
//!
//! NaN bits are not a property of the source: when a sum meets a NaN on both
//! sides, the one that survives follows the instruction the compiler picks.
//! The reference is therefore compiled here, in the same build as the module
//! it is compared with, and `report` prints two fingerprints of the
//! reference's own output, with its bits and with every NaN as one pattern:
//! across optimisation levels the first changes and the second does not.
//!
//! What this matrix can and cannot see. It sees any difference that reaches an
//! f32 gain, a sample or a state word. It cannot see a difference in an
//! intermediate f64 that the final rounding to f32 absorbs. Two of the
//! shortcuts rely on exactly that absorption, with a proof each
//! (`lsa_below_floor`, `certified_lsa`); the matrix and the kernel tests can
//! only fail to contradict those proofs, on the bins they happen to draw.
//! `close_values_are_close` compares the f64 values themselves.
//!
//! The quick tests run with `cargo test`. The full matrix, the full negative
//! controls and the benchmark are ignored by default:
//!
//! ```text
//! cargo test --release -p openplugin-dsp --lib spectral_repair::exact_tests -- --ignored --nocapture
//! ```
//!
//! The benchmark reads 32-bit float WAV files named by `OPENPLUGIN_SR_BENCH_FILES`
//! (paths separated by `:`); without it, it uses generated noise and partials.

use super::reference as r;
use super::*;
use std::cell::Cell;
use std::time::Instant;

/// Debug builds are far slower: the quick tests shrink there.
const DEBUG: bool = cfg!(debug_assertions);

thread_local! {
    /// The fault the optimised module injects on this thread: `FAULT_*` bits.
    pub(super) static FAULT: Cell<u32> = const { Cell::new(0) };
    static COUNTS: Cell<Counts> = const { Cell::new(Counts::ZERO) };
}

fn mix(h: u64, bits: u32) -> u64 {
    (h ^ bits as u64).wrapping_mul(0x0000_0100_0000_01b3)
}

/// How often each path of the LSA rules ran on this thread.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Counts {
    /// Bins the spectral floor decided.
    skipped: u64,
    /// Bins below one: the series polynomial, of which `series_fell_back` ran the series loop.
    series: u64,
    series_fell_back: u64,
    /// Bins with a continued fraction; those not counted below ran all 128 steps side by side.
    parked: u64,
    /// Bracketed bins whose two fractions had the same bits.
    same: u64,
    /// Bracketed bins whose two fractions were within `BRACKET` (the f32 check may still fail).
    close: u64,
    /// Bracketed bins that ran all 128 steps after all.
    fell_back: u64,
}

impl Counts {
    const ZERO: Counts =
        Counts { skipped: 0, series: 0, series_fell_back: 0, parked: 0, same: 0, close: 0, fell_back: 0 };

    fn every_path_ran(&self) -> bool {
        self.skipped > 0
            && self.series > self.series_fell_back
            && self.series_fell_back > 0
            && self.parked > self.same + self.close
            && self.same > 0
            && self.close > 0
            && self.fell_back > 0
    }
}

fn counting(change: impl FnOnce(&mut Counts)) {
    COUNTS.with(|c| {
        let mut v = c.get();
        change(&mut v);
        c.set(v);
    });
}

pub(super) fn count(skipped: u64, series: u64, parked: u64) {
    counting(|c| {
        c.skipped += skipped;
        c.series += series;
        c.parked += parked;
    });
}

pub(super) fn count_series_fallback() {
    counting(|c| c.series_fell_back += 1);
}

pub(super) fn count_bracketed(same: u64, close: u64, fell_back: u64) {
    counting(|c| {
        c.same += same;
        c.close += close;
        c.fell_back += fell_back;
    });
}

fn take_counts() -> Counts {
    COUNTS.with(|c| c.replace(Counts::ZERO))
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
    /// Uniform in `[0, 1)`.
    fn f(&mut self) -> f32 {
        (self.next() >> 40) as f32 / 16_777_216.0
    }
    fn d(&mut self) -> f64 {
        (self.next() >> 11) as f64 / 9_007_199_254_740_992.0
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
    /// Log-uniform in `[lo, hi]`.
    fn log(&mut self, lo: f64, hi: f64) -> f64 {
        (lo.ln() + (hi.ln() - lo.ln()) * self.d()).exp()
    }
}

/// Test signal: noise, partials with an envelope, hum with drift, a slow level
/// sweep of 80 dB (so the a-posteriori SNR covers every branch of the rules),
/// and, when hostile, bursts of NaN, infinity, `f32::MAX`, subnormals, silence,
/// DC and a square wave.
struct Sig {
    rng: Rng,
    t: u64,
    sr: f32,
    noise: f32,
    tone: f32,
    hum_hz: f32,
    hum: f32,
    sweep: bool,
    hostile: bool,
    /// Applied to everything but the hostile bursts.
    gain: f32,
}

impl Sig {
    fn new(seed: u64, sr: f32, hostile: bool) -> Self {
        let mut rng = Rng::new(seed ^ 0xABCD);
        let noise = rng.pick(&[0.0, 1e-4, 0.003, 0.03, 0.3]);
        let tone = rng.pick(&[0.0, 0.1, 0.5]);
        let hum_hz = rng.pick(&[50.0, 60.0, 49.7, 60.4]);
        let hum = rng.pick(&[0.0, 0.01, 0.1]);
        let sweep = rng.f() < 0.4;
        Sig { rng, t: 0, sr, noise, tone, hum_hz, hum, sweep, hostile, gain: 1.0 }
    }

    fn block(&mut self, ch: usize, len: usize) -> Vec<Vec<f32>> {
        let mut out = vec![vec![0.0f32; len]; ch];
        let burst = if self.hostile && self.rng.f() < 0.15 { self.rng.range(7) + 1 } else { 0 };
        let tau = std::f32::consts::TAU;
        for i in 0..len {
            let t = (self.t + i as u64) as f32 / self.sr;
            let env = 0.5 + 0.5 * (tau * 0.7 * t).sin();
            let level = if self.sweep { 10f32.powf(-2.0 - 2.0 * (tau * 0.9 * t).sin()) } else { 1.0 };
            for (c, o) in out.iter_mut().enumerate() {
                let tone = self.tone
                    * env
                    * ((tau * (220.0 + 110.0 * c as f32) * t).sin() + 0.3 * (tau * 1375.0 * t).sin());
                let drift = self.hum_hz + 0.2 * (tau * 0.05 * t).sin();
                let hum = self.hum * ((tau * drift * t).sin() + 0.3 * (tau * 3.0 * drift * t).sin());
                let mut x = self.gain * (level * (self.noise * self.rng.gauss() + tone) + hum);
                match burst {
                    1 if i % 97 == 3 => x = f32::NAN,
                    2 if i % 89 == 5 => x = if c % 2 == 0 { f32::INFINITY } else { f32::NEG_INFINITY },
                    3 if i % 31 < 4 => x = if i % 2 == 0 { f32::MAX } else { -f32::MAX },
                    4 => x = 1e-40 * self.rng.gauss(),
                    5 => x = 0.0,
                    6 => x = 0.9,
                    7 => x = if (i / 7) % 2 == 0 { 1.0 } else { -1.0 },
                    _ => {}
                }
                o[i] = x;
            }
        }
        self.t += len as u64;
        out
    }
}

fn conv(p: RepairParams) -> r::RepairParams {
    r::RepairParams {
        enabled: p.enabled,
        mode: match p.mode {
            RepairMode::Gate => r::RepairMode::Gate,
            RepairMode::Reduce => r::RepairMode::Reduce,
        },
        amount_db: p.amount_db,
        listen_removed: p.listen_removed,
        threshold_db: p.threshold_db,
        rule: match p.rule {
            GainRule::SpectralSubtraction => r::GainRule::SpectralSubtraction,
            GainRule::Wiener => r::GainRule::Wiener,
            GainRule::MmseStsa => r::GainRule::MmseStsa,
            GainRule::LogSpectralAmplitude => r::GainRule::LogSpectralAmplitude,
            GainRule::OmLsa => r::GainRule::OmLsa,
        },
        over_subtraction: p.over_subtraction,
        spectral_floor: p.spectral_floor,
        decision_directed: p.decision_directed,
        dd_alpha: p.dd_alpha,
        attack_ms: p.attack_ms,
        release_ms: p.release_ms,
        freq_smooth_bins: p.freq_smooth_bins,
        noise_source: match p.noise_source {
            NoiseSource::Learned => r::NoiseSource::Learned,
            NoiseSource::Tracked => r::NoiseSource::Tracked,
        },
        track_window_ms: p.track_window_ms,
        track_limit_db: p.track_limit_db,
        stereo_link: match p.stereo_link {
            StereoLink::Independent => r::StereoLink::Independent,
            StereoLink::LinkedMax => r::StereoLink::LinkedMax,
            StereoLink::MidSide => r::StereoLink::MidSide,
        },
        transient_preserve: p.transient_preserve,
        transient_hold_ms: p.transient_hold_ms,
        transient_sensitivity: p.transient_sensitivity,
        masking_strength: p.masking_strength,
        soft_knee: p.soft_knee,
        two_step_snr: p.two_step_snr,
        xi_min_db: p.xi_min_db,
    }
}

/// Every word of the optimised module's internal state, in the order of the
/// reference's `state_words`.
fn state_words(m: &SpectralRepair, out: &mut Vec<u64>) {
    let c = &m.core;
    let f = |out: &mut Vec<u64>, v: &[f32]| out.extend(v.iter().map(|x| x.to_bits() as u64));
    for s in &c.ch {
        f(out, &s.profile);
        f(out, &s.profile_ms);
        out.push(s.profile_frames as u64);
        out.extend(s.sum.iter().map(|x| x.to_bits()));
        out.extend(s.sum_ms.iter().map(|x| x.to_bits()));
        out.push(s.sum_frames as u64);
        out.push(s.sum_ms_frames as u64);
        f(out, &s.gain);
        f(out, &s.prev_clean);
        f(out, &s.prev_pw);
        out.extend(s.bin_hold.iter().map(|&x| x as u64));
        out.push(s.flux_avg.to_bits() as u64);
        out.push(s.warm as u64);
        f(out, &s.track);
        f(out, &s.track_smooth);
        f(out, &s.min_hist);
        f(out, &s.sub_sum);
        out.extend([
            s.sub_count as u64,
            s.finalized as u64,
            s.track_ready as u64,
            s.min_phase as u64,
            s.min_slot as u64,
        ]);
    }
    f(out, &c.raw);
    f(out, &c.sm);
    f(out, &[c.att, c.rel, c.g_min, c.g_floor, c.xi_min, c.track_smoothing, c.thr, c.sample_rate]);
    out.extend([
        c.learning as u64,
        c.bins as u64,
        c.warm_frames as u64,
        c.hold_frames as u64,
        c.hop as u64,
    ]);
    m.stft.state_words(out);
}

fn same(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

/// Compares what a caller can observe and, when `deep`, every internal word.
fn compare_state(
    a: &r::SpectralRepair,
    b: &SpectralRepair,
    deep: bool,
    wa: &mut Vec<u64>,
    wb: &mut Vec<u64>,
) -> Result<(), String> {
    if a.save_profile() != b.save_profile() {
        return Err("saved profile bytes".into());
    }
    if a.params() != conv(b.params()) {
        return Err("params".into());
    }
    if a.is_learning() != b.is_learning() || a.latency() != b.latency() || a.bins() != b.bins() {
        return Err("flags".into());
    }
    for c in 0..a.channels() + 1 {
        if a.profile_frames(c) != b.profile_frames(c) {
            return Err(format!("profile frames ch {c}"));
        }
        match (a.profile(c), b.profile(c)) {
            (None, None) => {}
            (Some(x), Some(y)) if same(x, y) => {}
            _ => return Err(format!("profile ch {c}")),
        }
    }
    if deep {
        wa.clear();
        wb.clear();
        a.state_words(wa);
        state_words(b, wb);
        if wa.len() != wb.len() {
            return Err(format!("state size {} vs {}", wa.len(), wb.len()));
        }
        if let Some(i) = wa.iter().zip(wb.iter()).position(|(x, y)| x != y) {
            return Err(format!("internal state word {i} of {}: {:#x} vs {:#x}", wa.len(), wa[i], wb[i]));
        }
        // The optimised module's own extra state: the cached minimum is the
        // fold the reference does per bin, whenever it is in use.
        for (i, s) in b.core.ch.iter().enumerate() {
            if s.finalized as usize == TRACK_SLOTS {
                for k in 0..b.core.bins {
                    let hist = &s.min_hist[k * TRACK_SLOTS..(k + 1) * TRACK_SLOTS];
                    let want = hist.iter().copied().fold(f32::INFINITY, f32::min);
                    if s.min_cache[k].to_bits() != want.to_bits() {
                        return Err(format!("cached minimum ch {i} bin {k}"));
                    }
                }
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct Tally {
    cases: usize,
    samples: u64,
    events: u64,
    state_checks: u64,
    failures: Vec<String>,
    /// Fingerprints of the reference's output: its bits, and its values with every NaN as one pattern.
    ref_bits: u64,
    ref_values: u64,
}

const BLOCKS: [usize; 12] = [1, 2, 3, 7, 64, 97, 128, 480, 512, 1024, 2048, 4096];

fn rand_params(r: &mut Rng, lsa_only: bool) -> RepairParams {
    let nan = f32::NAN;
    let rule = if lsa_only {
        r.pick(&[GainRule::LogSpectralAmplitude, GainRule::OmLsa])
    } else {
        r.pick(&[
            GainRule::SpectralSubtraction,
            GainRule::Wiener,
            GainRule::MmseStsa,
            GainRule::LogSpectralAmplitude,
            GainRule::OmLsa,
        ])
    };
    RepairParams {
        enabled: r.f() < 0.9,
        mode: if !lsa_only && r.f() < 0.2 { RepairMode::Gate } else { RepairMode::Reduce },
        amount_db: r.pick(&[0.0, 3.0, 18.0, 40.0, 96.0, 200.0, -5.0, nan, f32::INFINITY]),
        listen_removed: r.f() < 0.2,
        threshold_db: r.pick(&[-30.0, -20.0, 0.0, 6.0, 60.0, nan]),
        rule,
        over_subtraction: r.pick(&[0.05, 0.1, 1.0, 2.0, 10.0, 20.0, nan]),
        spectral_floor: r.pick(&[0.0, 1e-6, 0.001, 0.02, 0.1, 0.5, 1.0, 2.0, nan]),
        decision_directed: r.f() < 0.6,
        dd_alpha: r.pick(&[0.0, 0.5, 0.98, 0.999, 1.5, nan]),
        attack_ms: r.pick(&[0.0, 5.0, 100.0, 2000.0, 5000.0, nan]),
        release_ms: r.pick(&[0.0, 60.0, 300.0, 2000.0, nan]),
        freq_smooth_bins: r.pick(&[0, 1, 3, 32, 100]),
        noise_source: if r.f() < 0.5 { NoiseSource::Learned } else { NoiseSource::Tracked },
        track_window_ms: r.pick(&[50.0, 100.0, 700.0, 3000.0, 10_000.0, 20_000.0, nan]),
        track_limit_db: r.pick(&[0.0, 12.0, 30.0, 96.0, nan]),
        ..RepairParams::default()
    }
}

struct Run {
    seed: u64,
    sr: f32,
    ch: usize,
    frame: usize,
    hop: usize,
    first: RepairParams,
    learn_blocks: usize,
    blocks: usize,
    /// A fixed block size, or mixed sizes and call paths.
    block: Option<usize>,
    events: bool,
    lsa_only: bool,
    hostile: bool,
}

/// One scripted or random run of both modules, with `fault` injected into the
/// optimised one.
fn run(c: &Run, fault: u32, t: &mut Tally) {
    FAULT.with(|f| f.set(fault));
    run_inner(c, t);
    FAULT.with(|f| f.set(0));
}

fn run_inner(c: &Run, t: &mut Tally) {
    let &Run { seed, sr, ch, frame, hop, .. } = c;
    t.cases += 1;
    let mut rng = Rng::new(seed);
    let ra = r::SpectralRepair::new(r::RepairConfig { sample_rate: sr, channels: ch, frame, hop });
    let rb = SpectralRepair::new(RepairConfig { sample_rate: sr, channels: ch, frame, hop });
    let (mut a, mut b) = match (ra, rb) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(_), Err(_)) => return,
        _ => {
            t.failures.push(format!("seed {seed}: construction differs"));
            return;
        }
    };
    let fail = |t: &mut Tally, what: String| {
        t.failures.push(format!("seed {seed} sr {sr} ch {ch} frame {frame} hop {hop}: {what}"))
    };
    let (mut wa, mut wb) = (Vec::new(), Vec::new());
    if let Err(e) = compare_state(&a, &b, true, &mut wa, &mut wb) {
        return fail(t, e);
    }
    let mut sig = Sig::new(seed, if sr.is_finite() && sr > 0.0 { sr } else { 48_000.0 }, c.hostile);
    a.set_params(conv(c.first));
    b.set_params(c.first);
    if c.learn_blocks > 0 {
        a.start_learning();
        b.start_learning();
    }
    // Internal state is compared after an event, at the end, and whenever
    // this many samples have passed (every block would cost more than the run).
    let deep_every = frame.max(256) as u64;
    let mut since_deep = 0u64;
    for blk in 0..c.blocks {
        if c.learn_blocks > 0 && blk == c.learn_blocks && a.stop_learning() != b.stop_learning() {
            return fail(t, "stop_learning result".into());
        }
        let len = c.block.unwrap_or_else(|| {
            if rng.f() < 0.3 {
                rng.range(4096) + 1
            } else {
                rng.pick(&BLOCKS)
            }
        });
        // Half the scripted cases get 20 dB louder after the learn period, so
        // that bins well above the noise (large v) occur.
        if !c.events && seed % 2 == 1 && blk == c.learn_blocks.max(c.blocks / 4) {
            sig.gain = 10.0;
        }
        let x = sig.block(ch, len);
        let method = if c.block.is_some() { 0 } else { rng.range(3) };
        for (i, xc) in x.iter().enumerate() {
            // Now and then a channel past the end: both clamp it.
            let cc = if c.events && rng.f() < 0.02 { i + ch } else { i };
            let (ya, yb) = match method {
                0 => {
                    let (mut ya, mut yb) = (vec![0.0f32; len], vec![0.0f32; len]);
                    a.process(cc, xc, &mut ya);
                    b.process(cc, xc, &mut yb);
                    (ya, yb)
                }
                1 => {
                    let (mut ya, mut yb) = (xc.clone(), xc.clone());
                    a.process_in_place(cc, &mut ya);
                    b.process_in_place(cc, &mut yb);
                    (ya, yb)
                }
                _ => (
                    xc.iter().map(|&s| a.tick(cc, s)).collect::<Vec<_>>(),
                    xc.iter().map(|&s| b.tick(cc, s)).collect::<Vec<_>>(),
                ),
            };
            t.samples += len as u64;
            for y in &ya {
                t.ref_bits = mix(t.ref_bits, y.to_bits());
                t.ref_values = mix(t.ref_values, if y.is_nan() { 0x7fc0_0000 } else { y.to_bits() });
            }
            if let Some(j) = ya.iter().zip(&yb).position(|(p, q)| p.to_bits() != q.to_bits()) {
                return fail(t, format!("output block {blk} ch {i} sample {j}: {:e} vs {:e} ({:#x} vs {:#x})", ya[j], yb[j], ya[j].to_bits(), yb[j].to_bits()));
            }
        }
        since_deep += len as u64;
        let mut deep = since_deep >= deep_every;
        if c.events && rng.f() < 0.2 {
            t.events += 1;
            deep = true;
            match rng.range(9) {
                0 | 1 => {
                    let p = rand_params(&mut rng, c.lsa_only);
                    a.set_params(conv(p));
                    b.set_params(p);
                }
                2 => {
                    a.reset();
                    b.reset();
                }
                3 => {
                    a.start_learning();
                    b.start_learning();
                }
                4 => {
                    if a.stop_learning() != b.stop_learning() {
                        return fail(t, "stop_learning".into());
                    }
                }
                5 => {
                    // Save, then load a corrupted copy and the good bytes into both.
                    let bytes = a.save_profile();
                    if bytes != b.save_profile() {
                        return fail(t, "save bytes".into());
                    }
                    let mut bad = bytes.clone();
                    let at = rng.range(bad.len());
                    bad[at] ^= 1 << rng.range(8);
                    for bb in [&bad, &bytes] {
                        let ea = a.load_profile(bb).map_err(|e| format!("{e:?}"));
                        let eb = b.load_profile(bb).map_err(|e| format!("{e:?}"));
                        if ea != eb {
                            return fail(t, format!("load result {ea:?} vs {eb:?}"));
                        }
                    }
                }
                6 => {
                    // A profile over a wide range of powers, sometimes invalid.
                    let to = rng.range(ch + 1);
                    let n = if rng.f() < 0.9 { a.bins() } else { a.bins() - 1 };
                    let scale = rng.pick(&[1e-30, 1e-12, 1e-6, 1e-2, 1.0, 100.0, 1e20]);
                    let mut pw: Vec<f32> = (0..n).map(|_| rng.f() * scale).collect();
                    if rng.f() < 0.1 && !pw.is_empty() {
                        pw[0] = rng.pick(&[f32::NAN, -1.0, f32::INFINITY]);
                    }
                    if a.set_profile(to, &pw) != b.set_profile(to, &pw) {
                        return fail(t, "set_profile result".into());
                    }
                }
                7 => {
                    a.clear_profile();
                    b.clear_profile();
                }
                _ => {
                    // A profile of another frame size: both refuse it.
                    let other =
                        r::SpectralRepair::new(r::RepairConfig::new(sr, ch, frame * 2)).unwrap().save_profile();
                    let ea = a.load_profile(&other).map_err(|e| format!("{e:?}"));
                    let eb = b.load_profile(&other).map_err(|e| format!("{e:?}"));
                    if ea != eb {
                        return fail(t, "mismatch load result".into());
                    }
                }
            }
        }
        if deep {
            since_deep = 0;
            t.state_checks += 1;
        }
        if let Err(e) = compare_state(&a, &b, deep, &mut wa, &mut wb) {
            return fail(t, format!("block {blk}: {e}"));
        }
    }
    t.state_checks += 1;
    if let Err(e) = compare_state(&a, &b, true, &mut wa, &mut wb) {
        fail(t, format!("at the end: {e}"))
    }
}

fn golden_params(lsa_only: bool) -> Vec<RepairParams> {
    let mut v = Vec::new();
    for source in [NoiseSource::Learned, NoiseSource::Tracked] {
        for listen in [false, true] {
            let base = RepairParams { noise_source: source, listen_removed: listen, ..RepairParams::default() };
            if !lsa_only {
                v.push(RepairParams { mode: RepairMode::Gate, ..base });
            }
            for rule in [
                GainRule::SpectralSubtraction,
                GainRule::Wiener,
                GainRule::MmseStsa,
                GainRule::LogSpectralAmplitude,
                GainRule::OmLsa,
            ] {
                if lsa_only && !matches!(rule, GainRule::LogSpectralAmplitude | GainRule::OmLsa) {
                    continue;
                }
                for dd in [false, true] {
                    v.push(RepairParams { rule, decision_directed: dd, ..base });
                }
            }
        }
    }
    v
}

/// (rate, channels, frame, hop, block).
const CONFIGS: [(f32, usize, usize, usize, usize); 6] = [
    (48_000.0, 2, 2048, 512, 512),
    (44_100.0, 1, 1024, 256, 97),
    (96_000.0, 2, 4096, 1024, 4096),
    (192_000.0, 1, 4096, 512, 1),
    (48_000.0, 2, 256, 128, 64),
    (88_200.0, 6, 512, 128, 480),
];

/// Deterministic cases: every mode, rule, a-priori estimate, noise source and
/// listen setting on six layouts, `secs` of signal each; every `stride`-th
/// case only.
fn golden(secs: f32, lsa_only: bool, stride: usize, fault: u32, t: &mut Tally) {
    for (i, p) in golden_params(lsa_only).into_iter().enumerate() {
        for (j, &(sr, ch, frame, hop, block)) in CONFIGS.iter().enumerate() {
            if (i * CONFIGS.len() + j) % stride != 0 {
                continue;
            }
            let secs = if block == 1 { secs / 5.0 } else { secs };
            let blocks = ((secs * sr) as usize / block).max(8 * frame / block).max(8);
            let learn = if p.noise_source == NoiseSource::Learned { blocks / 4 } else { 0 };
            let c = Run {
                seed: 1000 + (i * 10 + j) as u64,
                sr,
                ch,
                frame,
                hop,
                first: p,
                learn_blocks: learn,
                blocks,
                block: Some(block),
                events: false,
                lsa_only,
                hostile: false,
            };
            run(&c, fault, t);
        }
    }
}

/// Random rates, layouts, frames, hops, blocks, call paths, parameter changes,
/// resets, learn periods, profile round trips and hostile input.
fn fuzz(cases: usize, lsa_only: bool, fault: u32, t: &mut Tally) {
    for s in 0..cases as u64 {
        let mut r = Rng::new(77 + s + if lsa_only { 1 << 20 } else { 0 });
        let sr = r.pick(&[8_000.0, 22_050.0, 44_100.0, 48_000.0, 96_000.0, 192_000.0, 384_000.0, 0.0, f32::NAN]);
        let ch = r.pick(&[1, 1, 2, 2, 3, 6]);
        let frame = r.pick(&[4, 16, 64, 256, 512, 1024, 2048, 4096, 100]);
        let hop = match r.range(4) {
            0 => frame / 4,
            1 => frame / 2,
            2 => frame / 8,
            _ => r.range(frame + 1),
        };
        let first = rand_params(&mut r, lsa_only);
        let blocks = 20 + r.range(60);
        let learn = if r.f() < 0.5 { r.range(blocks) } else { 0 };
        let c = Run {
            seed: 5000 + s + if lsa_only { 1 << 20 } else { 0 },
            sr,
            ch,
            frame,
            hop,
            first,
            learn_blocks: learn,
            blocks,
            block: None,
            events: true,
            lsa_only,
            hostile: r.f() < 0.5,
        };
        run(&c, fault, t);
    }
}

/// Long streams at 48 kHz stereo: the tracker's windows wrap many times, and
/// the last two also take events and hostile input all the way.
fn long(secs: f32, fault: u32, t: &mut Tally) {
    let tracked = NoiseSource::Tracked;
    let d = RepairParams::default();
    let cases = [
        (RepairParams { rule: GainRule::OmLsa, decision_directed: true, noise_source: tracked, ..d }, false),
        (RepairParams { rule: GainRule::LogSpectralAmplitude, decision_directed: true, ..d }, false),
        (
            RepairParams {
                rule: GainRule::MmseStsa,
                decision_directed: true,
                noise_source: tracked,
                track_window_ms: 700.0,
                ..d
            },
            false,
        ),
        (RepairParams { rule: GainRule::OmLsa, decision_directed: true, ..d }, true),
        (RepairParams { rule: GainRule::LogSpectralAmplitude, noise_source: tracked, ..d }, true),
    ];
    for (k, (p, events)) in cases.into_iter().enumerate() {
        let blocks = (secs * 48_000.0) as usize / 512;
        let c = Run {
            seed: 9000 + k as u64,
            sr: 48_000.0,
            ch: 2,
            frame: 2048,
            hop: 512,
            first: p,
            learn_blocks: if p.noise_source == NoiseSource::Learned { 100 } else { 0 },
            blocks,
            block: if events { None } else { Some(512) },
            events,
            lsa_only: events,
            hostile: events,
        };
        run(&c, fault, t);
    }
}

fn report(name: &str, t: &Tally) {
    println!(
        "{name}: cases {} samples {} events {} internal-state checks {} failures {}",
        t.cases,
        t.samples,
        t.events,
        t.state_checks,
        t.failures.len()
    );
    for f in t.failures.iter().take(8) {
        println!("  FAIL {f}");
    }
    println!("  reference output {:016x}, with every NaN as one pattern {:016x}", t.ref_bits, t.ref_values);
}

/// The quick matrix, part of every `cargo test`.
#[test]
fn exact_matrix_quick() {
    take_counts();
    let mut t = Tally::default();
    if DEBUG {
        golden(0.05, true, 5, 0, &mut t);
        golden(0.05, false, 11, 0, &mut t);
        fuzz(3, false, 0, &mut t);
        fuzz(3, true, 0, &mut t);
        long(0.25, 0, &mut t);
    } else {
        golden(0.25, false, 1, 0, &mut t);
        fuzz(24, false, 0, &mut t);
        fuzz(24, true, 0, &mut t);
        long(4.0, 0, &mut t);
    }
    report("quick matrix", &t);
    let n = take_counts();
    println!("paths: {n:?}");
    assert!(t.failures.is_empty(), "{:?}", &t.failures[..t.failures.len().min(8)]);
    // Every path of the LSA rules ran.
    assert!(n.every_path_ran(), "{n:?}");
}

/// The full matrix. Release build; several minutes.
#[test]
#[ignore = "long; run with --release -- --ignored --nocapture"]
fn exact_matrix_full() {
    take_counts();
    let mut t = Tally::default();
    golden(2.5, false, 1, 0, &mut t);
    report("golden", &t);
    fuzz(300, false, 0, &mut t);
    report("+ fuzz", &t);
    fuzz(300, true, 0, &mut t);
    report("+ LSA fuzz", &t);
    long(120.0, 0, &mut t);
    report("+ long", &t);
    let n = take_counts();
    println!("paths: {n:?}");
    assert!(t.failures.is_empty(), "{} failures", t.failures.len());
    assert!(n.every_path_ran(), "{n:?}");
}

/// Runs the LSA golden cases with a fault and returns the tally.
fn control(fault: u32, secs: f32, stride: usize, fuzz_cases: usize) -> Tally {
    let mut t = Tally::default();
    golden(secs, true, stride, fault, &mut t);
    fuzz(fuzz_cases, true, fault, &mut t);
    t
}

/// Negative controls: each fault must fail cases, or the matrix sees nothing.
#[test]
fn negative_controls_quick() {
    let (secs, stride, cases) = if DEBUG { (0.05, 7, 1) } else { (0.25, 1, 8) };
    let clean = control(0, secs, stride, cases);
    report("control, no fault", &clean);
    assert!(clean.failures.is_empty());
    for (name, fault) in [
        ("one gain bit flipped", FAULT_GAIN_BIT),
        ("floor skip with a bound four times too low", FAULT_UNSOUND_SKIP),
        ("two-step fraction, not checked", FAULT_SHALLOW),
        ("series cut to four terms, trusted as before", FAULT_SHORT_SERIES),
    ] {
        let t = control(fault, secs, stride, cases);
        report(name, &t);
        assert!(!t.failures.is_empty(), "the matrix did not see: {name}");
    }
    // Not asserted, because the matrix cannot see it: at the table's depths the
    // unchecked fraction is far below the gain's f32 rounding (see
    // `kernel_tests_see_the_faults`).
    let t = control(FAULT_UNCHECKED, secs, stride, cases);
    report("fraction at the table's depth, not checked (not visible to this matrix)", &t);
}

/// The negative controls on the full-length golden cases.
#[test]
#[ignore = "long; run with --release -- --ignored --nocapture"]
fn negative_controls_full() {
    for (name, fault, must_fail) in [
        ("one gain bit flipped", FAULT_GAIN_BIT, true),
        ("floor skip with a bound four times too low", FAULT_UNSOUND_SKIP, true),
        ("two-step fraction, not checked", FAULT_SHALLOW, true),
        ("series cut to four terms, trusted as before", FAULT_SHORT_SERIES, true),
        ("fraction at the table's depth, not checked", FAULT_UNCHECKED, false),
    ] {
        let t = control(fault, 2.5, 1, 40);
        report(name, &t);
        assert!(!must_fail || !t.failures.is_empty(), "the matrix did not see: {name}");
    }
}

/// A value of `v` for the kernel tests: every branch and every table edge.
fn v_target(rng: &mut Rng, i: usize) -> f64 {
    match i % 12 {
        0 => rng.log(1e-300, 1e-6),
        1..=3 => rng.log(1e-6, 1.0),
        4 => 1.0 - rng.log(1e-12, 0.5),
        5 | 6 => rng.log(1.0, 4.0),
        7..=9 => rng.log(4.0, 1000.0),
        10 => rng.log(1000.0, 1e30),
        _ => rng.pick(&[1.0, 4.0, 8.0, 16.0, 50.0, 300.0, 746.0]) * (1.0 + (rng.d() - 0.5) * 1e-6),
    }
}

/// A bin from a random a-priori SNR with `v` near `target`: (xi, gamma, ratio,
/// v), the last two as the bin loop computes them.
fn bin_at(rng: &mut Rng, target: f64) -> (f32, f32, f32, f64) {
    let xi = (rng.log(XI_MIN as f64, XI_MAX as f64) as f32).clamp(XI_MIN, XI_MAX);
    let ratio = xi / (1.0 + xi);
    let gamma = (target / ratio as f64) as f32;
    (xi, gamma, ratio, (ratio as f64 * gamma as f64).max(1e-300))
}

/// Runs `n` random bins through the two kernels of the LSA gain (below one,
/// and the parked fractions) with `fault`, and returns how many f32 gains
/// differ from the reference's `lsa_gain`.
fn kernel_differences(n: usize, seed: u64, fault: u32, target: impl Fn(&mut Rng, usize) -> f64) -> usize {
    let mut rng = Rng::new(seed);
    let mut parked = vec![Parked::default(); 4096];
    let mut inputs = vec![(0.0f32, 0.0f32); 4096];
    let (mut i, mut differ) = (0, 0);
    while i < n {
        let mut held = 0;
        while held < parked.len() && i < n {
            let goal = target(&mut rng, i);
            let (xi, gamma, ratio, v) = bin_at(&mut rng, goal);
            i += 1;
            if v < 1.0 {
                let want = r::reference_lsa_gain(xi, gamma);
                differ += usize::from(lsa_below_one(ratio, v, fault).to_bits() != want.to_bits());
            } else {
                parked[held] = Parked { v, ratio, ..Parked::default() };
                inputs[held] = (xi, gamma);
                held += 1;
            }
        }
        fractions(&mut parked[..held], fault);
        for (q, &(xi, gamma)) in parked[..held].iter().zip(&inputs) {
            differ += usize::from(q.lsa.to_bits() != r::reference_lsa_gain(xi, gamma).to_bits());
        }
    }
    differ
}

/// The LSA gain of the optimised kernels has the bits of the reference's
/// `lsa_gain`, over every branch: the series polynomial and its fallback, all
/// 128 steps side by side, and the bracketed fractions with their three ends.
#[test]
fn kernel_gains_have_the_reference_bits() {
    take_counts();
    let n = if DEBUG { 80_000 } else { 16_000_000 };
    let differ = kernel_differences(n, 4242, 0, v_target);
    let c = take_counts();
    println!("kernel gains: {n} bins, {differ} differ; {c:?}");
    assert_eq!(differ, 0);
    assert!(c.series_fell_back > 0 && c.same > 0 && c.close > 0 && c.fell_back > 0, "{c:?}");

    // Forced: at one step no bracket is narrow, every bin runs all the steps.
    let mut rng = Rng::new(5);
    let bins: Vec<_> = (0..4_000)
        .map(|_| {
            let goal = rng.log(4.0, 50.0);
            bin_at(&mut rng, goal)
        })
        .collect();
    let mut parked: Vec<Parked> =
        bins.iter().map(|&(_, _, ratio, v)| Parked { v, ratio, ..Parked::default() }).collect();
    for chunk in 0..parked.len() / 4 {
        fractions_bracketed(&mut parked, &[chunk * 4, chunk * 4 + 1, chunk * 4 + 2, chunk * 4 + 3], 1, 0);
    }
    for (q, &(xi, gamma, ..)) in parked.iter().zip(&bins) {
        assert_eq!(q.lsa.to_bits(), r::reference_lsa_gain(xi, gamma).to_bits(), "v = {:e}", q.v);
    }
    let c = take_counts();
    println!("forced: {c:?}");
    assert!(c.fell_back == parked.len() as u64, "{c:?}");
}

/// The controls of the kernel test: each fault changes f32 gains, and the
/// comparison above would have seen it.
#[test]
fn kernel_tests_see_the_faults() {
    let short = kernel_differences(if DEBUG { 20_000 } else { 400_000 }, 11, FAULT_SHORT_SERIES, |r, _| {
        r.log(1e-3, 1.0)
    });
    println!("series cut to four terms: {short} gains differ");
    assert!(short > 0);
    let shallow = kernel_differences(if DEBUG { 4_000 } else { 400_000 }, 12, FAULT_SHALLOW, |r, _| r.log(4.0, 300.0));
    println!("two-step fraction, not checked: {shallow} gains differ");
    assert!(shallow > 0);
    // Not asserted, because it is not seen: at the table's depths the m-step
    // fraction gives an E1 within 4e-15 of the full one (`close_values_are_close`
    // prints it), which moves about one f32 gain in 3 * 10^7. No test here can
    // tell the checked fraction from the unchecked one at these depths; that
    // the checks are right rests on the proofs at `fractions` and
    // `certified_lsa`, and on the f64 comparison in `close_values_are_close`.
    if !DEBUG {
        let n = 4_000_000;
        let unchecked = kernel_differences(n, 13, FAULT_UNCHECKED, |r, _| r.log(4.0, 300.0));
        println!("fraction at the table's depth, not checked: {unchecked} of {n} gains differ (none expected)");
    }
}

/// What the f32 comparison cannot see, compared as f64: the close values of
/// `E1` are within the 1e-11 that `certified_lsa` allows, and the fractions
/// that run all their steps side by side have the bits of the plain loop.
#[test]
fn close_values_are_close() {
    let mut rng = Rng::new(21);
    let (mut worst_series, mut worst_bracket) = (0.0f64, 0.0f64);
    for i in 0..if DEBUG { 20_000 } else { 2_000_000 } {
        let v = if i % 4 == 0 { rng.log(1e-300, 1.0) } else { rng.log(1e-4, 1.0) };
        let close = -0.577_215_664_901_532_9 - v.ln() - series_close(v, SERIES.len());
        worst_series = worst_series.max((close - r::reference_e1(v)).abs());

        let v = rng.log(4.0, 2_000.0);
        let m = BRACKETED.iter().find(|&&(from, _)| v >= from).unwrap().1;
        let (below, above) = (fraction(v, m), fraction(v, m + 1));
        let full = fraction(v, FRACTION_STEPS);
        assert!(below.min(above) <= full && full <= below.max(above), "bracket at v = {v:e}");
        if (above - below).abs() <= BRACKET * v {
            worst_bracket = worst_bracket.max((e1_from_fraction(v, below) - r::reference_e1(v)).abs());
        }
        // All steps, eight at a time.
        let lanes = [v, v * 1.01, v * 0.99, v + 1.0, v + 2.5, v * 3.0, v * 0.5 + 2.0, v * 7.0];
        let mut f = [0.0; LANES];
        fraction_lanes(&lanes, &mut f, FRACTION_STEPS);
        for (v, f) in lanes.iter().zip(f) {
            assert_eq!(f.to_bits(), fraction(*v, FRACTION_STEPS).to_bits(), "v = {v:e}");
            assert_eq!(e1_from_fraction(*v, f).to_bits(), r::reference_e1(*v).to_bits(), "E1({v:e})");
        }
    }
    println!("close E1: series within {worst_series:e}, bracketed fraction within {worst_bracket:e}");
    assert!(worst_series < 2.5e-13 && worst_bracket < 2.5e-12);
}

/// Wherever the floor skip fires, the reference's gain is at or below the
/// floor, so the skipped bin has the reference's bits. Random bins, most of
/// them placed close to the boundary. Prints the smallest distance seen.
#[test]
fn floor_skip_is_sound() {
    let n = if DEBUG { 200_000 } else { 20_000_000 };
    let mut rng = Rng::new(99);
    let (mut skipped, mut below, mut least) = (0u64, 0u64, f64::INFINITY);
    let mut unsound = 0u64;
    for i in 0..n {
        let xi = (rng.log(XI_MIN as f64, XI_MAX as f64) as f32).clamp(XI_MIN, XI_MAX);
        let gamma = match i % 8 {
            0 => rng.log(1e-30, 1e30) as f32,
            1 => rng.log(1e-3, 1.0) as f32 / xi,
            _ => rng.log(1e-4, 1e4) as f32,
        };
        let om = i % 2 == 1;
        let g_floor = if om { rng.log(1e-5, 1.0) as f32 } else { 1.0 };
        let presence = rng.f();
        let gain = if om {
            r::reference_om_lsa_gain(xi, gamma, presence, g_floor)
        } else {
            r::reference_lsa_gain(xi, gamma)
        };
        // A floor near the gain: within 1e-7 to 1 of it, either side.
        let floor = gain * (1.0 + (rng.log(1e-7, 1.0) as f32) * if rng.f() < 0.7 { 1.0 } else { -1.0 });
        let ratio = xi / (1.0 + xi);
        let v = (ratio as f64 * gamma as f64).max(1e-300);
        let om_bound = if om { (g_floor as f64).clamp(1e-12, 1.0) } else { 0.0 };
        below += u64::from(gain < floor);
        if lsa_below_floor(ratio, v, om_bound, floor, SKIP_MARGIN) {
            skipped += 1;
            assert_eq!(
                gain.max(floor).to_bits(),
                floor.to_bits(),
                "xi {xi:e} gamma {gamma:e} presence {presence} g_floor {g_floor:e}: gain {gain:e} floor {floor:e}"
            );
            least = least.min((floor as f64 - gain as f64) / floor as f64);
        }
        // The control: a bound four times too low skips bins it must not.
        if lsa_below_floor(ratio, v, om_bound, floor, SKIP_MARGIN / 16.0) && gain.max(floor).to_bits() != floor.to_bits()
        {
            unsound += 1;
        }
    }
    println!(
        "floor skip: {n} bins, {below} below their floor, {skipped} skipped, least (floor - gain) / floor {least:e}; \
         the control skipped {unsound} it must not"
    );
    assert!(skipped > n / 20);
    assert!(unsound > 0);
}

/// `e^x` without the maths library: `e^n` by multiplication, the rest by its
/// series. Good to about 1e-13 for `|x| <= 700`.
fn exp_by_series(x: f64) -> f64 {
    let n = x.round();
    let f = x - n;
    let (mut term, mut sum) = (1.0f64, 1.0f64);
    for k in 1..30 {
        term *= f / k as f64;
        sum += term;
    }
    // Two factors, so that neither overflows where the product does not.
    let half = (n / 2.0).trunc() as i32;
    let e = std::f64::consts::E;
    e.powi(half) * e.powi(n as i32 - half) * sum
}

/// The module's assumption on the platform's `exp` and `ln` (within 1e-11,
/// relative), tested here at 1e-12 over the ranges the rules use.
#[test]
fn maths_library_is_as_accurate_as_assumed() {
    let mut rng = Rng::new(7);
    let mut worst = (0.0f64, 0.0f64);
    for i in 0..200_000 {
        let x = if i % 2 == 0 { -700.0 + 1400.0 * rng.d() } else { -30.0 + 60.0 * rng.d() };
        let want = exp_by_series(x);
        let err = (x.exp() - want).abs() / want;
        worst.0 = worst.0.max(err);
        assert!(err < 1e-12, "exp({x}) = {:e}, series {want:e}", x.exp());
        // ln: its absolute error is the relative error of e^(ln v) against v.
        let v = rng.log(1e-300, 1e40);
        let err = (exp_by_series(v.ln()) - v).abs() / v;
        worst.1 = worst.1.max(err);
        assert!(err < 1e-12, "ln({v:e}) = {}", v.ln());
    }
    // Stratified samples in the two ranges the certificate and the series use:
    // the narrow close-value range and the wide E1 range.
    for i in 0..20_000 {
        let x = 0.002 * i as f64 / 20_000.0;
        let want = exp_by_series(x);
        let err = (x.exp() - want).abs() / want;
        worst.0 = worst.0.max(err);
        assert!(err < 1e-12, "exp({x:e}) = {:e}, series {want:e}", x.exp());
        let x = 0.1 + (55.0 - 0.1) * i as f64 / 20_000.0;
        let want = exp_by_series(x);
        let err = (x.exp() - want).abs() / want;
        worst.0 = worst.0.max(err);
        assert!(err < 1e-12, "exp({x:e}) = {:e}, series {want:e}", x.exp());
        // ln on the same values; the first sample is shifted off zero.
        let v = (0.002 * (i + 1) as f64 / 20_000.0).max(1e-300);
        let err = (exp_by_series(v.ln()) - v).abs() / v;
        worst.1 = worst.1.max(err);
        assert!(err < 1e-12, "ln({v:e}) = {}", v.ln());
    }
    // Far below zero the exponential only has to vanish.
    for v in [746.0f64, 800.0, 1e4, 1e300, f64::INFINITY] {
        assert!((-v).exp() < 1e-300);
    }
    println!("exp: worst relative difference {:e}; ln: worst absolute difference {:e}", worst.0, worst.1);
}

// ---- benchmark ----

/// Left, right and the sample rate.
type Audio = (Vec<f32>, Vec<f32>, f32);

/// A 32-bit float or 16-bit WAV file.
fn read_wav(path: &str) -> Option<Audio> {
    let b = std::fs::read(path).ok()?;
    let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as usize;
    let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]) as usize;
    if b.len() < 12 || &b[..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return None;
    }
    let (mut at, mut fmt, mut data) = (12, None, None);
    while at + 8 <= b.len() {
        let len = u32_at(at + 4);
        match &b[at..at + 4] {
            b"fmt " => {
                // The extensible form keeps the sample format in its sub-format.
                let tag = u16_at(at + 8);
                let format = if tag == 0xFFFE && len >= 26 { u16_at(at + 32) } else { tag };
                fmt = Some((format, u16_at(at + 10), u32_at(at + 12), u16_at(at + 22)));
            }
            b"data" => data = Some(&b[at + 8..(at + 8 + len).min(b.len())]),
            _ => {}
        }
        at += 8 + len + (len & 1);
    }
    let ((format, channels, rate, bits), data) = (fmt?, data?);
    let samples: Vec<f32> = match (format, bits) {
        (3, 32) => data.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect(),
        (1, 16) => data.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32_768.0).collect(),
        _ => return None,
    };
    let left = samples.iter().step_by(channels).copied().collect();
    let right = samples.iter().skip(usize::from(channels > 1)).step_by(channels).copied().collect();
    Some((left, right, rate as f32))
}

/// Generated material when no files are named: partials with envelopes under
/// white noise at `snr_db`, 48 kHz stereo.
fn generated(seconds: f32, snr_db: f32, seed: u64) -> Audio {
    let sr = 48_000.0f32;
    let n = (seconds * sr) as usize;
    let mut rng = Rng::new(seed);
    let noise = 0.1 * 10f32.powf(-snr_db / 20.0);
    let tau = std::f32::consts::TAU;
    let mut out = [Vec::with_capacity(n), Vec::with_capacity(n)];
    for i in 0..n {
        let t = i as f32 / sr;
        for (c, o) in out.iter_mut().enumerate() {
            let mut x = 0.0;
            for h in 1..12 {
                let f = 110.0 * h as f32 * (1.0 + 0.5 * c as f32);
                let env = (0.5 + 0.5 * (tau * (0.3 + 0.07 * h as f32) * t).sin()).powi(4);
                x += 0.1 / h as f32 * env * (tau * f * t).sin();
            }
            o.push(x + noise * 1.732 * rng.gauss());
        }
    }
    let [l, r] = out;
    (l, r, sr)
}

fn job_params(mode: RepairMode, rule: GainRule, dd: bool, source: NoiseSource) -> RepairParams {
    RepairParams { mode, rule, decision_directed: dd, noise_source: source, ..RepairParams::default() }
}

/// (name, frame, parameters): the jobs of the earlier audits.
fn jobs() -> Vec<(&'static str, usize, RepairParams)> {
    use GainRule::*;
    use NoiseSource::*;
    use RepairMode::*;
    let off = RepairParams { enabled: false, ..RepairParams::default() };
    vec![
        ("lsa_dd", 2048, job_params(Reduce, LogSpectralAmplitude, true, Learned)),
        ("omlsa_dd", 2048, job_params(Reduce, OmLsa, true, Learned)),
        ("trk_lsa_dd", 2048, job_params(Reduce, LogSpectralAmplitude, true, Tracked)),
        ("trk_omlsa_dd", 2048, job_params(Reduce, OmLsa, true, Tracked)),
        ("lsa", 2048, job_params(Reduce, LogSpectralAmplitude, false, Learned)),
        ("omlsa_dd_1024", 1024, job_params(Reduce, OmLsa, true, Learned)),
        ("omlsa_dd_4096", 4096, job_params(Reduce, OmLsa, true, Learned)),
        ("off", 2048, off),
        ("gate", 2048, job_params(Gate, SpectralSubtraction, false, Learned)),
        ("ss", 2048, job_params(Reduce, SpectralSubtraction, false, Learned)),
        ("wiener_dd", 2048, job_params(Reduce, Wiener, true, Learned)),
        ("mmse_dd", 2048, job_params(Reduce, MmseStsa, true, Learned)),
        ("trk_ss", 2048, job_params(Reduce, SpectralSubtraction, false, Tracked)),
        ("trk_wiener_dd", 2048, job_params(Reduce, Wiener, true, Tracked)),
    ]
}

/// The two modules behind one set of calls, for the benchmark.
trait Module {
    fn start_learning(&mut self);
    fn stop_learning(&mut self) -> bool;
    fn reset(&mut self);
    fn process(&mut self, channel: usize, input: &[f32], output: &mut [f32]);
}

impl Module for SpectralRepair {
    fn start_learning(&mut self) {
        SpectralRepair::start_learning(self)
    }
    fn stop_learning(&mut self) -> bool {
        SpectralRepair::stop_learning(self)
    }
    fn reset(&mut self) {
        SpectralRepair::reset(self)
    }
    fn process(&mut self, channel: usize, input: &[f32], output: &mut [f32]) {
        SpectralRepair::process(self, channel, input, output)
    }
}

impl Module for r::SpectralRepair {
    fn start_learning(&mut self) {
        r::SpectralRepair::start_learning(self)
    }
    fn stop_learning(&mut self) -> bool {
        r::SpectralRepair::stop_learning(self)
    }
    fn reset(&mut self) {
        r::SpectralRepair::reset(self)
    }
    fn process(&mut self, channel: usize, input: &[f32], output: &mut [f32]) {
        r::SpectralRepair::process(self, channel, input, output)
    }
}

/// Learns from the first second when the job uses a learned profile, resets,
/// then times the whole file in blocks of 512. Returns the seconds taken.
fn timed<M: Module>(m: &mut M, learned: bool, set: impl FnOnce(&mut M), l: &[f32], r: &[f32], sr: f32, out: &mut [Vec<f32>; 2]) -> f64 {
    if learned {
        let n = (sr as usize).min(l.len());
        m.start_learning();
        m.process(0, &l[..n], &mut out[0][..n]);
        m.process(1, &r[..n], &mut out[1][..n]);
        m.stop_learning();
        m.reset();
    }
    set(m);
    let [ol, or] = out;
    let start = Instant::now();
    let mut i = 0;
    while i < l.len() {
        let e = (i + 512).min(l.len());
        m.process(0, &l[i..e], &mut ol[i..e]);
        m.process(1, &r[i..e], &mut or[i..e]);
        i = e;
    }
    start.elapsed().as_secs_f64()
}

fn load_average() -> String {
    std::process::Command::new("sysctl")
        .args(["-n", "vm.loadavg"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "n/a".into())
}

/// Whole-module benchmark: reference and optimised module in interleaved pairs
/// on the same file, the order swapped every pair. Prints, per job and file,
/// the median and the smallest of the per-pair ratios, the best times, and
/// whether the outputs have the same bits (they must).
///
/// `OPENPLUGIN_SR_BENCH_FILES`: WAV paths separated by `:`.
/// `OPENPLUGIN_SR_BENCH_PAIRS`: pairs per job and file (default 5).
/// `OPENPLUGIN_SR_BENCH_JOBS`: only jobs whose name contains this.
#[test]
#[ignore = "timing; run with --release -- --ignored --nocapture"]
fn bench_interleaved_pairs() {
    let pairs: usize = std::env::var("OPENPLUGIN_SR_BENCH_PAIRS").ok().and_then(|v| v.parse().ok()).unwrap_or(5);
    let only = std::env::var("OPENPLUGIN_SR_BENCH_JOBS").unwrap_or_default();
    let mut files: Vec<(String, Audio)> = Vec::new();
    if let Ok(list) = std::env::var("OPENPLUGIN_SR_BENCH_FILES") {
        for path in list.split(':').filter(|p| !p.is_empty()) {
            let name = path.rsplit('/').take(2).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("/");
            files.push((name, read_wav(path).unwrap_or_else(|| panic!("cannot read {path}"))));
        }
    } else {
        files.push(("generated/partials_10db".into(), generated(20.0, 10.0, 1)));
        files.push(("generated/partials_30db".into(), generated(20.0, 30.0, 2)));
    }
    println!("# pairs {pairs}; block 512; stereo; debug build: {}", cfg!(debug_assertions));
    println!("# job\tfile\tmedian ratio\tmin ratio\tmax ratio\tref best ns/stereo-sample\tnew best ns/stereo-sample\tsame bits\tskipped\tseries\tseries fell back\tparked\tbracket same\tbracket close\tbracket fell back\tload before\tload after");
    for (name, frame, p) in jobs().into_iter().filter(|j| j.0.contains(&only)) {
        for (file, (l, rr, sr)) in &files {
            let learned = p.noise_source == NoiseSource::Learned;
            let before = load_average();
            let mut ratios = Vec::new();
            let (mut best_ref, mut best_new) = (f64::INFINITY, f64::INFINITY);
            let mut same_bits = true;
            let mut counts = Counts::ZERO;
            for pair in 0..pairs {
                let mut oa = [vec![0.0f32; l.len()], vec![0.0f32; l.len()]];
                let mut ob = [vec![0.0f32; l.len()], vec![0.0f32; l.len()]];
                let mut a = r::SpectralRepair::new(r::RepairConfig::new(*sr, 2, frame)).unwrap();
                let mut b = SpectralRepair::new(RepairConfig::new(*sr, 2, frame)).unwrap();
                let run_ref = |a: &mut r::SpectralRepair, oa: &mut [Vec<f32>; 2]| {
                    timed(a, learned, |m| m.set_params(conv(p)), l, rr, *sr, oa)
                };
                let run_new = |b: &mut SpectralRepair, ob: &mut [Vec<f32>; 2]| {
                    timed(b, learned, |m| m.set_params(p), l, rr, *sr, ob)
                };
                take_counts();
                let (ta, tb) = if pair % 2 == 0 {
                    let ta = run_ref(&mut a, &mut oa);
                    (ta, run_new(&mut b, &mut ob))
                } else {
                    let tb = run_new(&mut b, &mut ob);
                    (run_ref(&mut a, &mut oa), tb)
                };
                counts = take_counts();
                same_bits &= same(&oa[0], &ob[0]) && same(&oa[1], &ob[1]);
                ratios.push(ta / tb);
                best_ref = best_ref.min(ta);
                best_new = best_new.min(tb);
            }
            ratios.sort_by(|x, y| x.partial_cmp(y).unwrap());
            let per = 1e9 / l.len() as f64;
            println!(
                "{name}\t{file}\t{:.3}\t{:.3}\t{:.3}\t{:.1}\t{:.1}\t{same_bits}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{before}\t{}",
                ratios[ratios.len() / 2],
                ratios[0],
                ratios[ratios.len() - 1],
                best_ref * per,
                best_new * per,
                counts.skipped,
                counts.series,
                counts.series_fell_back,
                counts.parked,
                counts.same,
                counts.close,
                counts.fell_back,
                load_average()
            );
            assert!(same_bits, "{name} on {file}: the outputs differ");
        }
    }
}
