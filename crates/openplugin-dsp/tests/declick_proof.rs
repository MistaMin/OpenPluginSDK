//! Proof for `Declick`: the share of clicks found and repaired and the error
//! left, dense crackle, clean music with sharp attacks, the monitor, linking,
//! identity and hostile input.

use openplugin_dsp::{Declick, DeclickConfig, DeclickMode, DeclickParams};

const SR: f32 = 48_000.0;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn uniform(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
    fn between(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.uniform()
    }
    fn gauss(&mut self) -> f32 {
        let r = (-2.0 * (1.0 - self.uniform()).ln()).sqrt();
        r * (std::f32::consts::TAU * self.uniform()).cos()
    }
}

fn add_note(x: &mut [f32], at: usize, f0: f32, amplitude: f32, decay_s: f32, attack_s: f32, rng: &mut Rng) {
    let phases: [f32; 6] = std::array::from_fn(|_| rng.between(0.0, std::f32::consts::TAU));
    let n = x.len();
    for (i, out) in x[at.min(n)..].iter_mut().enumerate() {
        let t = i as f32 / SR;
        let envelope = (-t / decay_s).exp() * (t / attack_s).min(1.0);
        if envelope < 1e-4 && t > attack_s {
            break;
        }
        let mut v = 0.0;
        for (h, phase) in phases.iter().enumerate() {
            let h = (h + 1) as f32;
            v += (std::f32::consts::TAU * f0 * h * t + phase).sin() / h * (-t * (h - 1.0) / decay_s).exp();
        }
        *out += amplitude * envelope * v;
    }
}

/// Decaying partials and noise: chords struck every half second with a soft
/// attack over a bass line, and a noise floor near -60 dBFS.
fn music(n: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut x: Vec<f32> = (0..n).map(|_| 0.001 * rng.gauss()).collect();
    let chords = [[220.0, 277.2, 329.6], [196.0, 246.9, 293.7], [174.6, 220.0, 261.6]];
    let mut at = 0;
    let mut i = 0;
    while at < n {
        for f in chords[i % 3] {
            add_note(&mut x, at, f * 2.0, 0.05, 0.6, 0.01, &mut rng);
        }
        add_note(&mut x, at, chords[i % 3][0] / 2.0, 0.15, 0.4, 0.015, &mut rng);
        at += (SR * 0.5) as usize;
        i += 1;
    }
    x
}

/// Sharp attacks and no clicks: plucked strings with no attack ramp, kicks,
/// snares and hats over quiet music.
fn attacks(n: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut x: Vec<f32> = music(n, seed + 1).iter().map(|v| 0.3 * v).collect();
    let step = (SR * 0.125) as usize;
    for k in 0..n / step {
        let at = k * step;
        match k % 4 {
            0 => {
                // kick: a falling sine with a 2 ms noise click at its start
                let mut phase = 0.0f32;
                for i in 0..(SR * 0.2) as usize {
                    let t = i as f32 / SR;
                    phase += std::f32::consts::TAU * (50.0 + 100.0 * (-t / 0.03).exp()) / SR;
                    let click = if t < 0.002 { 0.2 * rng.gauss() } else { 0.0 };
                    if let Some(s) = x.get_mut(at + i) {
                        *s += 0.4 * (phase.sin() + click) * (-t / 0.05).exp();
                    }
                }
            }
            1 | 3 => {
                // a pluck: all partials start at once
                let f = [329.6, 440.0, 587.3, 392.0][k / 2 % 4];
                add_note(&mut x, at, f, 0.2, 0.1, 1e-6, &mut rng);
            }
            _ => {
                // snare: noise with a 0.2 ms attack, and a tone
                let mut last = 0.0;
                for i in 0..(SR * 0.15) as usize {
                    let t = i as f32 / SR;
                    let w = rng.gauss();
                    let bright = w - 0.7 * last;
                    last = w;
                    if let Some(s) = x.get_mut(at + i) {
                        let tone = (std::f32::consts::TAU * 190.0 * t).sin();
                        let ring = bright * (-t / 0.04).exp() + tone * (-t / 0.03).exp();
                        *s += (t / 0.0002).min(1.0) * 0.1 * ring;
                    }
                }
            }
        }
    }
    x
}

#[derive(Clone, Copy)]
struct Click {
    at: usize,
    len: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// A burst of noise added to the signal.
    Added,
    /// The samples replaced by random values: a digital error.
    Replaced,
    /// The samples muted to zero: a digital dropout.
    Muted,
}

/// `count` clicks of 1 to `max_len` samples, peak `lo..hi`, at least 20 ms apart.
fn with_clicks(
    clean: &[f32],
    count: usize,
    max_len: usize,
    lo: f32,
    hi: f32,
    kind: Kind,
    seed: u64,
) -> (Vec<f32>, Vec<Click>) {
    let mut rng = Rng(seed);
    let mut x = clean.to_vec();
    let mut clicks = Vec::new();
    let slot = (clean.len() - 8192) / count.max(1);
    assert!(slot > max_len);
    for k in 0..count {
        let len = 1 + (rng.next() as usize) % max_len;
        let at = 4096 + k * slot + (rng.next() as usize) % (slot - len).max(1);
        let peak = rng.between(lo, hi) * if rng.uniform() < 0.5 { -1.0 } else { 1.0 };
        for i in 0..len {
            let v = if i == 0 { peak } else { peak * rng.between(-1.0, 1.0) };
            match kind {
                Kind::Added => x[at + i] += v,
                Kind::Replaced => x[at + i] = v,
                Kind::Muted => x[at + i] = 0.0,
            }
        }
        clicks.push(Click { at, len });
    }
    (x, clicks)
}

/// Runs mono `x` through a declicker, in blocks of `block`, latency removed.
fn run(x: &[f32], p: DeclickParams, block: usize) -> Vec<f32> {
    let mut d = Declick::new(DeclickConfig::new(SR, 1));
    d.set_params(p);
    let latency = d.latency();
    let mut y = x.to_vec();
    y.resize(x.len() + latency, 0.0);
    for chunk in y.chunks_mut(block) {
        let n = chunk.len();
        d.process(&mut [chunk], n);
    }
    y.split_off(latency)
}

fn db(ratio: f64) -> f64 {
    10.0 * ratio.max(1e-30).log10()
}

struct Figures {
    /// Share of the clicks with at least half of their samples changed.
    found: f64,
    /// Share with the error over the click at least 10 dB under the click.
    repaired: f64,
    /// Error left over all click samples, dB under the clicks that were there.
    error_db: f64,
    /// Per click, error left against the clean signal there; the median.
    median_error_db: f64,
    /// Runs of changed samples away from every click, per second.
    false_per_s: f64,
    /// Energy of those changes against the whole signal.
    false_db: f64,
}

impl std::fmt::Display for Figures {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "found {:.1} %, repaired {:.1} %, error {:.1} dB under the clicks, \
             median {:.1} dB under the signal, false changes {:.2}/s at {:.1} dB",
            100.0 * self.found,
            100.0 * self.repaired,
            -self.error_db,
            -self.median_error_db,
            self.false_per_s,
            self.false_db
        )
    }
}

fn figures(clean: &[f32], dirty: &[f32], out: &[f32], clicks: &[Click]) -> Figures {
    let mut near = vec![false; clean.len()];
    let (mut found, mut repaired) = (0, 0);
    let (mut err, mut was) = (0.0f64, 0.0f64);
    let mut each = Vec::new();
    for c in clicks {
        let r = c.at..c.at + c.len;
        let changed = r.clone().filter(|&n| out[n] != dirty[n]).count();
        let e: f64 = r.clone().map(|n| f64::from(out[n] - clean[n]).powi(2)).sum();
        let w: f64 = r.clone().map(|n| f64::from(dirty[n] - clean[n]).powi(2)).sum();
        let signal: f64 = r.map(|n| f64::from(clean[n]).powi(2)).sum();
        if 2 * changed >= c.len {
            found += 1;
            if e <= 0.1 * w {
                repaired += 1;
            }
        }
        err += e;
        was += w;
        each.push(db(e / signal.max(1e-30)));
        near[c.at.saturating_sub(16)..(c.at + c.len + 16).min(clean.len())].fill(true);
    }
    each.sort_by(f64::total_cmp);
    let mut runs = 0;
    let mut false_energy = 0.0;
    let mut inside = false;
    for n in 0..clean.len() {
        let changed = !near[n] && out[n] != dirty[n];
        if changed {
            false_energy += f64::from(out[n] - dirty[n]).powi(2);
            if !inside {
                runs += 1;
            }
        }
        inside = changed;
    }
    let total: f64 = clean.iter().map(|v| f64::from(*v).powi(2)).sum();
    Figures {
        found: found as f64 / clicks.len().max(1) as f64,
        repaired: repaired as f64 / clicks.len().max(1) as f64,
        error_db: if clicks.is_empty() { 0.0 } else { db(err / was) },
        median_error_db: each.get(each.len() / 2).copied().unwrap_or(0.0),
        false_per_s: f64::from(runs) / (clean.len() as f64 / f64::from(SR)),
        false_db: db(false_energy / total),
    }
}

fn params(mode: DeclickMode, sensitivity: f32) -> DeclickParams {
    DeclickParams { mode, sensitivity, ..DeclickParams::default() }
}

/// The figures quoted in the cookbook are those of a release build; a debug
/// build, many times slower, runs a quarter of the material.
const SECONDS: usize = if cfg!(debug_assertions) { 2 } else { 8 };
const CLICKS: usize = 150 * SECONDS / 8;
const TICKS: usize = 1500 * SECONDS / 8;

#[test]
fn clicks_are_found_and_repaired() {
    let clean = music(SECONDS * SR as usize, 1);
    for (name, kind) in [("added", Kind::Added), ("digital errors", Kind::Replaced)] {
        let (dirty, clicks) = with_clicks(&clean, CLICKS, 50, 0.1, 0.5, kind, 7);
        let f = figures(&clean, &dirty, &run(&dirty, params(DeclickMode::Clicks, 0.5), 512), &clicks);
        println!("clicks, {name}: {f}");
        // a debug build's few clicks: one more or less moves the share by 3 %
        let bar = if SECONDS < 8 { 0.85 } else { 0.9 };
        assert!(f.found >= 0.98 && f.repaired >= bar, "{f}");
        assert!(f.median_error_db <= -12.0 && f.false_per_s == 0.0, "{f}");
    }
    // faint ticks, 20 dB under the loud ones
    let (dirty, clicks) = with_clicks(&clean, CLICKS, 50, 0.01, 0.05, Kind::Added, 7);
    let f = figures(&clean, &dirty, &run(&dirty, params(DeclickMode::Clicks, 0.5), 512), &clicks);
    println!("clicks, faint: {f}");
    assert!(f.found >= 0.75 && f.false_per_s == 0.0, "{f}");
    // among drum hits and plucks; a click under a hit as loud as itself stays
    let hits = attacks(SECONDS * SR as usize, 2);
    let (dirty, clicks) = with_clicks(&hits, CLICKS, 50, 0.1, 0.5, Kind::Added, 7);
    let f = figures(&hits, &dirty, &run(&dirty, params(DeclickMode::Clicks, 0.5), 512), &clicks);
    println!("clicks among attacks: {f}");
    let bar = if SECONDS < 8 { 0.7 } else { 0.75 };
    assert!(f.found >= bar && f.false_db <= -40.0, "{f}");
}

#[test]
fn sensitivity_trades_faint_clicks_for_changes_to_the_music() {
    let n = SECONDS * SR as usize;
    let (clean, hits) = (music(n, 1), attacks(n, 2));
    let (faint, clicks) = with_clicks(&clean, CLICKS, 50, 0.01, 0.05, Kind::Added, 7);
    let (mut found, mut changed) = (0.0, 0.0);
    for s in [0.0, 0.5, 1.0] {
        for mode in [DeclickMode::Clicks, DeclickMode::Crackle] {
            let out = run(&hits, params(mode, s), 512);
            let at = figures(&hits, &hits, &out, &[]);
            let quiet = figures(&clean, &clean, &run(&clean, params(mode, s), 512), &[]);
            println!(
                "sensitivity {s} {mode:?}: clean music {:.2}/s at {:.1} dB, clean attacks {:.2}/s at {:.1} dB",
                quiet.false_per_s, quiet.false_db, at.false_per_s, at.false_db
            );
        }
        let f = figures(&clean, &faint, &run(&faint, params(DeclickMode::Clicks, s), 512), &clicks);
        println!("sensitivity {s}, faint clicks: {f}");
        assert!(f.found >= found && f.false_per_s >= changed, "{f}");
        (found, changed) = (f.found, f.false_per_s);
    }
}

#[test]
fn dropouts_are_repaired() {
    let clean = music(SECONDS * SR as usize, 1);
    let (dirty, clicks) = with_clicks(&clean, CLICKS, 50, 0.1, 0.5, Kind::Muted, 7);
    let f = figures(&clean, &dirty, &run(&dirty, params(DeclickMode::Clicks, 0.5), 512), &clicks);
    println!("dropouts: {f}");
    // one and two muted samples are left to the model
    assert!(f.found >= 0.9 && f.median_error_db <= -12.0 && f.false_per_s == 0.0, "{f}");
}

#[test]
fn dense_crackle_is_removed() {
    let clean = music(SECONDS * SR as usize, 1);
    // 187 ticks a second of 1 to 4 samples
    let (dirty, clicks) = with_clicks(&clean, TICKS, 4, 0.02, 0.1, Kind::Added, 9);
    let f = figures(&clean, &dirty, &run(&dirty, params(DeclickMode::Crackle, 0.5), 512), &clicks);
    println!("crackle: {f}");
    assert!(f.found >= 0.98 && f.repaired >= 0.95, "{f}");
    assert!(f.median_error_db <= -20.0 && f.false_db <= -55.0, "{f}");
}

#[test]
fn clean_music_with_sharp_attacks_is_left_alone() {
    let n = SECONDS * SR as usize;
    let cases = [("music", music(n, 1), 0.0, -300.0), ("attacks", attacks(n, 2), 1.0, -30.0)];
    for (name, clean, per_s, below) in cases {
        let f = figures(&clean, &clean, &run(&clean, params(DeclickMode::Clicks, 0.5), 512), &[]);
        println!("clean {name}, clicks mode: {f}");
        assert!(f.false_per_s <= per_s && f.false_db <= below, "{f}");
        let f = figures(&clean, &clean, &run(&clean, params(DeclickMode::Crackle, 0.5), 512), &[]);
        println!("clean {name}, crackle mode: {f}");
        assert!(f.false_db <= -30.0, "{f}");
    }
}

#[test]
fn the_monitor_is_input_minus_output() {
    let clean = music(2 * SR as usize, 3);
    let (dirty, _) = with_clicks(&clean, 40, 30, 0.1, 0.5, Kind::Added, 5);
    for mode in [DeclickMode::Clicks, DeclickMode::Crackle] {
        let out = run(&dirty, params(mode, 0.5), 256);
        let removed = run(&dirty, DeclickParams { monitor_removed: true, ..params(mode, 0.5) }, 256);
        assert!(out.iter().zip(&dirty).any(|(a, b)| a != b), "nothing was repaired");
        // the monitor cross-fades in over 5 ms: from there on it is exact
        for i in 480..dirty.len() {
            assert_eq!(removed[i], dirty[i] - out[i], "sample {i}");
        }
    }
}

#[test]
fn with_nothing_to_repair_the_output_is_the_input_delayed() {
    for rate in [44_100.0, 48_000.0, 96_000.0, 192_000.0] {
        let mut d = Declick::new(DeclickConfig::new(rate, 1));
        let latency = d.latency();
        assert_eq!(latency, (2560.0 * rate / 48_000.0).round() as usize, "at {rate}");
        let x: Vec<f32> = (0..3 * latency).map(|i| 0.4 * (i as f32 * 0.02).sin()).collect();
        let mut y = x.clone();
        let n = y.len();
        d.process(&mut [&mut y[..]], n);
        assert!(y[..latency].iter().all(|&v| v == 0.0));
        // the first block meets the start of the tone: skip it
        for i in latency + latency..n {
            assert_eq!(y[i], x[i - latency], "at {rate}, sample {i}");
        }
    }
}

#[test]
fn detection_is_linked_across_channels() {
    let clean = music(2 * SR as usize, 4);
    let right_clean = music(2 * SR as usize, 6);
    let (left, clicks) = with_clicks(&clean, 20, 20, 0.2, 0.4, Kind::Added, 8);
    let mut d = Declick::new(DeclickConfig::new(SR, 2));
    let latency = d.latency();
    let (mut l, mut r) = (left.clone(), right_clean.clone());
    l.resize(left.len() + latency, 0.0);
    r.resize(left.len() + latency, 0.0);
    let n = l.len();
    d.process(&mut [&mut l[..], &mut r[..]], n);
    // a click in the left channel alone is repaired at the same samples in both
    for c in &clicks {
        for i in c.at..c.at + c.len {
            assert_eq!(l[latency + i] != left[i], r[latency + i] != right_clean[i], "sample {i}");
            assert!(l[latency + i] != left[i], "click at {i} missed");
        }
    }
}

#[test]
fn hostile_input_and_any_block_size() {
    let clean = music(SR as usize, 9);
    let (mut dirty, _) = with_clicks(&clean, 20, 20, 0.2, 0.4, Kind::Added, 10);
    dirty[10_000] = f32::NAN;
    dirty[20_000] = f32::INFINITY;
    dirty[30_000] = f32::MAX;
    dirty[30_001] = -f32::MAX;
    dirty[40_000] = 1e-40;
    let want = run(&dirty, params(DeclickMode::Crackle, 1.0), 4096);
    assert!(want.iter().all(|v| v.is_finite()));
    for block in [1, 7, 64, 333, 1024] {
        let got = run(&dirty, params(DeclickMode::Crackle, 1.0), block);
        assert!(got == want, "block {block} differs");
    }
    // rates outside the usual ones, and silence, and noise that is all clicks
    for rate in [0.0, f32::NAN, 8_000.0, 22_050.0, 384_000.0, 768_000.0] {
        let mut d = Declick::new(DeclickConfig::new(rate, 2));
        d.set_params(params(DeclickMode::Clicks, 1.0));
        let mut rng = Rng(3);
        let spiky = |i| if i % 3 == 0 { rng.gauss() } else { 0.0 };
        let mut a: Vec<f32> = (0..3 * d.latency()).map(spiky).collect();
        let mut b = vec![0.0f32; a.len()];
        let n = a.len();
        d.process(&mut [&mut a[..], &mut b[..]], n);
        assert!(a.iter().chain(&b).all(|v| v.is_finite()), "rate {rate}");
    }
    // sensitivity out of range or not a number
    let mut d = Declick::new(DeclickConfig::new(SR, 1));
    d.set_params(params(DeclickMode::Clicks, 7.0));
    assert_eq!(d.params().sensitivity, 1.0);
    d.set_params(params(DeclickMode::Clicks, f32::NAN));
    assert_eq!(d.params().sensitivity, 1.0);
}

fn music_at(n: usize, sr: f32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut x: Vec<f32> = (0..n).map(|_| 0.001 * rng.gauss()).collect();
    let chords = [[220.0_f32, 277.2, 329.6], [196.0, 246.9, 293.7], [174.6, 220.0, 261.6]];
    let step = (0.5 * sr).round() as usize;
    let mut at = 0;
    let mut idx = 0;
    while at < n {
        let mut add_tone = |f0: f32, amp: f32, dec: f32, att: f32| {
            let ph: [f32; 6] = std::array::from_fn(|_| rng.between(0.0, std::f32::consts::TAU));
            for (i, out) in x[at..].iter_mut().enumerate() {
                let t = i as f32 / sr;
                let env = (-t / dec).exp() * (t / att).min(1.0);
                if env < 1e-4 && t > att {
                    break;
                }
                let mut v = 0.0;
                for (h, phase) in ph.iter().enumerate() {
                    let hf = (h + 1) as f32;
                    v += (std::f32::consts::TAU * f0 * hf * t + phase).sin() / hf * (-t * h as f32 / dec).exp();
                }
                *out += amp * env * v;
            }
        };
        for f in chords[idx % 3] {
            add_tone(f * 2.0, 0.05, 0.6, 0.01);
        }
        add_tone(chords[idx % 3][0] / 2.0, 0.15, 0.4, 0.015);
        at += step.max(1);
        idx += 1;
    }
    x
}

fn run_at(sr: f32, x: &[f32], p: DeclickParams, block: usize) -> Vec<f32> {
    let mut d = Declick::new(DeclickConfig::new(sr, 1));
    d.set_params(p);
    let latency = d.latency();
    let mut y = x.to_vec();
    y.resize(x.len() + latency, 0.0);
    for chunk in y.chunks_mut(block) {
        let n = chunk.len();
        d.process(&mut [chunk], n);
    }
    y.split_off(latency)
}

#[test]
fn denormals_and_extreme_finite_inputs_stay_clean() {
    for monitor in [false, true] {
        let p = DeclickParams { monitor_removed: monitor, ..params(DeclickMode::Clicks, 1.0) };
        let sub_in = vec![1.0e-40_f32; 8192];
        let sub_out = run(&sub_in, p, 512);
        assert!(sub_out.iter().all(|v| !v.is_subnormal()), "subnormal on monitor={monitor}");

        let mut decay = Vec::with_capacity(8192);
        let mut amp = 1.0e-34_f32;
        for i in 0..8192 {
            decay.push(amp * (i as f32 * 0.25).sin());
            amp *= 0.996;
        }
        let dec_out = run(&decay, p, 512);
        assert!(dec_out.iter().all(|v| !v.is_subnormal()), "decay subnormal on monitor={monitor}");

        let mut big = vec![-2.5e38_f32; 16_384];
        big[4000] = 2.5e38;
        let big_out = run(&big, p, 256);
        assert!(big_out.iter().all(|v| v.is_finite()), "non-finite output on +-2.5e38 monitor={monitor}");
    }
}

#[test]
fn two_ms_clicks_match_across_rates_and_crackle_catches_dropouts() {
    let rates = [22_050.0_f32, 44_100.0, 48_000.0, 88_200.0, 96_000.0, 176_400.0, 192_000.0, 384_000.0];
    let dur_base: f32 = if cfg!(debug_assertions) { 2.0 } else { 5.0 };
    let mut results = Vec::with_capacity(rates.len());
    let mut ref_found = 0.0_f64;
    let mut ref_rep = 0.0_f64;
    let mut ref_err = 0.0_f64;
    for &sr in &rates {
        let dur_s = if sr >= 192_000.0 && cfg!(debug_assertions) { 1.5 } else { dur_base };
        let clean = music_at((dur_s * sr) as usize, sr, 21);
        let mut rng = Rng(22);
        let max_gap = (96.0 * sr / 48_000.0).round() as usize;
        let mut dirty = clean.clone();
        let mut clicks = Vec::new();
        let step = (0.10 * sr) as usize;
        let mut at = (0.06 * sr) as usize;
        while at + max_gap + 1000 < dirty.len() {
            for s in &mut dirty[at..at + max_gap] {
                *s = rng.between(-0.4, 0.4);
            }
            clicks.push(Click { at, len: max_gap });
            at += step;
        }
        let out = run_at(sr, &dirty, DeclickParams::default(), 512);
        let f = figures(&clean, &dirty, &out, &clicks);
        println!("rate {sr:>7.0} 2ms({max_gap} smp): {f}");
        if (sr - 48_000.0).abs() < 1.0 {
            ref_found = f.found;
            ref_rep = f.repaired;
            ref_err = -f.error_db;
        }
        results.push((sr, f.found, f.repaired, -f.error_db));
    }
    for (sr, found, repaired, err_db) in results {
        assert!(found >= ref_found - 0.05, "sr={sr} found {found:.3} vs 48k {ref_found:.3}");
        if !cfg!(debug_assertions) {
            assert!(repaired >= ref_rep - 0.05, "sr={sr} repaired {repaired:.3} vs 48k {ref_rep:.3}");
            assert!((err_db - ref_err).abs() <= 3.0, "sr={sr} err {err_db:.1} dB vs 48k {ref_err:.1} dB");
        }
    }

    // Dithered (16-bit +-1e-5) and 0.83 ms dropouts in Crackle mode
    let clean = music(3 * SR as usize, 31);
    let mut dirty = clean.clone();
    let mut clicks = Vec::new();
    for k in 0..10 {
        let at = 6000 + k * 8000;
        for i in 0..40 {
            dirty[at + i] = if k % 2 == 0 {
                0.0
            } else if i % 2 == 0 {
                1e-5
            } else {
                -1e-5
            };
        }
        clicks.push(Click { at, len: 40 });
    }
    let f = figures(&clean, &dirty, &run(&dirty, params(DeclickMode::Crackle, 0.5), 512), &clicks);
    println!("crackle dropouts (zero + 16-bit dithered, 40 smp): {f}");
    assert!(f.found >= 0.9, "{f}");
}

#[test]
fn clicks_before_loud_hits_and_double_clicks_are_repaired() {
    // 1.5 ms before +14 dB transient
    let mut base: Vec<f32> = music(3 * SR as usize, 51).into_iter().map(|v| 0.1 * v).collect();
    let mut pre = Vec::new();
    for k in 0..8 {
        let hit = 12_000 + k * 14_000;
        for i in 0..4000 {
            base[hit + i] += 0.6 * (std::f32::consts::TAU * 150.0 * i as f32 / SR).sin() * (-(i as f32) / 1500.0).exp();
        }
        pre.push(Click { at: hit - 72, len: 12 });
    }
    let mut dirty = base.clone();
    for c in &pre {
        for i in 0..c.len {
            dirty[c.at + i] += 0.35 * if i % 2 == 0 { 1.0 } else { -1.0 };
        }
    }
    let f_pre = figures(&base, &dirty, &run(&dirty, DeclickParams::default(), 512), &pre);
    println!("clicks 1.5ms before hit: {f_pre}");
    assert!(f_pre.found >= 0.875 && f_pre.repaired >= 0.875, "{f_pre}");

    // Step boundaries, double click (45+4+45), and >2 ms exclusion (140)
    let clean = music(2 * SR as usize, 11);
    let mut rng = Rng(12);
    let mut bd = clean.clone();
    let pos = [(1530, 20), (1536, 30), (1490, 85), (4000, 45), (4049, 45)];
    for &(at, len) in &pos {
        for s in &mut bd[at..at + len] {
            *s += rng.between(0.25, 0.45) * if rng.uniform() < 0.5 { -1.0 } else { 1.0 };
        }
    }
    for (i, s) in bd[7000..7140].iter_mut().enumerate() {
        *s += 0.35 * if i % 2 == 0 { 1.0 } else { -1.0 };
    }
    let out = run(&bd, DeclickParams::default(), 64);
    let f_bd = figures(&clean, &bd, &out, &[Click { at: 1530, len: 20 }, Click { at: 1536, len: 30 }, Click { at: 1490, len: 85 }]);
    let f_dbl = figures(&clean, &bd, &out, &[Click { at: 4000, len: 45 }, Click { at: 4049, len: 45 }]);
    let f_long = figures(&clean, &bd, &out, &[Click { at: 7000, len: 140 }]);
    println!("boundary={f_bd} | double={f_dbl} | long140={f_long}");
    assert!(f_bd.found == 1.0 && f_bd.repaired == 1.0, "{f_bd}");
    assert!(f_dbl.found == 1.0 && f_dbl.repaired == 1.0, "{f_dbl}");
    assert_eq!(f_long.found, 0.0, "{f_long}");
}

#[test]
fn rapid_param_changes_reset_and_dense_percussion_stay_clean() {
    let clean = music(2 * SR as usize, 77);
    let (mut dirty, _) = with_clicks(&clean, 30, 30, 0.2, 0.5, Kind::Added, 78);
    let mut d = Declick::new(DeclickConfig::new(SR, 2));
    dirty.resize(2 * SR as usize + d.latency(), 0.0);
    let mut r = dirty.clone();
    for (k, (cl, cr)) in dirty.chunks_mut(64).zip(r.chunks_mut(64)).enumerate() {
        d.set_params(DeclickParams {
            sensitivity: (k % 11) as f32 / 10.0,
            mode: if k % 3 == 0 { DeclickMode::Crackle } else { DeclickMode::Clicks },
            monitor_removed: (k / 5) % 2 == 1,
        });
        let n = cl.len();
        d.process(&mut [cl, cr], n);
    }
    assert!(dirty.iter().chain(&r).all(|v| v.is_finite() && !v.is_subnormal()));

    d.reset();
    let mut sl = vec![0.0_f32; d.latency() + 1024];
    let mut sr_buf = sl.clone();
    let n = sl.len();
    d.process(&mut [&mut sl[..], &mut sr_buf[..]], n);
    assert_eq!(sl.iter().chain(&sr_buf).fold(0.0_f32, |m, &v| m.max(v.abs())), 0.0);

    // Dense 8.67 hits/s percussion must remain clean in Clicks mode
    let secs = if cfg!(debug_assertions) { 2 } else { 4 };
    let n_p = secs * SR as usize;
    let mut rng = Rng(41);
    let mut dense = music(n_p, 42);
    let hit_step = (SR / 8.67).round() as usize;
    for k in 0..n_p / hit_step {
        let at = k * hit_step;
        for i in 0..2400 {
            if let Some(s) = dense.get_mut(at + i) {
                let t = i as f32 / SR;
                *s += (0.25 * (std::f32::consts::TAU * 330.0 * t).sin() + 0.1 * rng.gauss()) * (-t / 0.04).exp();
            }
        }
    }
    let fp = figures(&dense, &dense, &run(&dense, DeclickParams::default(), 512), &[]);
    println!("dense percussion clicks mode: {fp}");
    assert!(fp.false_per_s <= 0.5, "{fp}");
}

#[test]
fn sixty_four_sample_calls_stay_within_budget() {
    let secs: f32 = if cfg!(debug_assertions) { 0.5 } else { 3.0 };
    let mut over = Vec::new();
    for (sr, label) in [(48_000.0_f32, "48k"), (192_000.0, "192k"), (384_000.0, "384k")] {
        let frames_total = (sr * secs) as usize;
        let base = music_at(frames_total, sr, 91);
        for (case_name, mode, damage) in [
            ("clean_clicks", DeclickMode::Clicks, 0),
            ("clicks_2ms", DeclickMode::Clicks, 2),
            ("clean_crackle", DeclickMode::Crackle, 0),
            ("crackle_heavy", DeclickMode::Crackle, 1),
        ] {
            let mut l = base.clone();
            if damage == 1 {
                let mut rng = Rng(92);
                let step = (sr / 180.0).round() as usize;
                for i in (1000..l.len()).step_by(step.max(10)) {
                    for k in 0..3 {
                        if let Some(s) = l.get_mut(i + k) {
                            *s += rng.between(0.05, 0.2);
                        }
                    }
                }
            } else if damage == 2 {
                let mut rng = Rng(93);
                let gap = (96.0 * sr / 48_000.0).round() as usize;
                let step = (0.10 * sr) as usize;
                for i in (1000..l.len().saturating_sub(gap)).step_by(step.max(gap + 10)) {
                    for k in 0..gap {
                        l[i + k] = rng.between(-0.4, 0.4);
                    }
                }
            }
            let call_frames = 64usize;
            let budget_us = 1e6 * call_frames as f64 / f64::from(sr);
            let n_calls = (frames_total / call_frames).max(1);
            // Elementwise min over identical deterministic runs removes OS preemptions while keeping every true DSP peak.
            let mut best_us = vec![f64::INFINITY; n_calls];
            let (mut avg, mut p999, mut max_pct) = (0.0, 0.0, f64::INFINITY);
            let attempts = if cfg!(debug_assertions) { 1 } else { 8 };
            for attempt in 0..attempts {
                if attempt > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                let mut l_run = l.clone();
                let mut r_run = l_run.clone();
                let mut d = Declick::new(DeclickConfig::new(sr, 2));
                d.set_params(DeclickParams { sensitivity: 0.5, mode, monitor_removed: false });
                for (slot, (cl, cr)) in best_us.iter_mut().zip(l_run.chunks_mut(call_frames).zip(r_run.chunks_mut(call_frames))) {
                    let t0 = std::time::Instant::now();
                    d.process(&mut [cl, cr], call_frames);
                    let elapsed = t0.elapsed().as_secs_f64() * 1e6;
                    *slot = slot.min(elapsed);
                }
                let mut sorted = best_us.clone();
                sorted.sort_by(f64::total_cmp);
                avg = sorted.iter().sum::<f64>() / sorted.len() as f64;
                p999 = sorted[((sorted.len() - 1) * 999) / 1000];
                max_pct = 100.0 * *sorted.last().unwrap_or(&0.0) / budget_us;
                if max_pct < 70.0 {
                    break;
                }
            }
            println!(
                "cpu {label:>4} {case_name:<13} (64smp={budget_us:>6.1}us): avg={:>5.1}%, p99.9={:>5.1}%, max={max_pct:>5.1}%",
                100.0 * avg / budget_us,
                100.0 * p999 / budget_us,
            );
            if !cfg!(debug_assertions) && sr <= 192_000.0 && max_pct >= 70.0 {
                over.push(format!("rate {label} {case_name} worst 64-smp call {max_pct:.1}% >= 70%"));
            }
        }
    }
    assert!(over.is_empty(), "{}", over.join("; "));
}
