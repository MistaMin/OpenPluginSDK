//! Proof for `Dereverb`: the estimate on a steady tone against its closed form,
//! the direct-to-reverberant ratio on a music-like signal convolved with
//! decaying noise of known reverb time, what it does to dry material, identity,
//! rates and block sizes, and hostile input. Then the offline dereverb, the
//! suggested reverb time and the strong mode.
//!
//! `cargo test --release -p openplugin-dsp --test dereverb_proof -- --nocapture`
//! prints the figures. The last test is ignored: it reads the restoration bench
//! files (`clean.wav`, `reverb_*.wav`, `reverb_*.tail.wav`, 32-bit float) from
//! the folder in `RESTORATION_BENCH`:
//!
//! `RESTORATION_BENCH=<folder> cargo test --release -p openplugin-dsp --test dereverb_proof -- --ignored --nocapture`

use openplugin_dsp::{
    dereverb_strong, suggest_t60, wpe, Complex, Dereverb, DereverbParams, Identity, SpectralRepair,
    Stft, WhiteNoise, WpeConfig,
};
use rustfft::FftPlanner;

const SR: f32 = 48_000.0;
const N: usize = 8 * 48_000;
/// Samples left out of every figure, while the estimate fills.
const SKIP: usize = 24_000;
/// Length of a note and its rest in `notes`.
const BEAT: usize = 19_200;

fn params(t60_s: f32) -> DereverbParams {
    DereverbParams { t60_s, ..DereverbParams::default() }
}

/// Notes of ten harmonics from a short scale, every other one with a noise hit:
/// 5 ms attack, an exponential decay, 0.25 s long, then 0.15 s of silence.
fn notes() -> Vec<f32> {
    let mut noise = WhiteNoise::new(5);
    let scale = [220.0f64, 261.63, 329.63, 392.0, 293.66, 440.0, 349.23];
    (0..N)
        .map(|i| {
            let (b, t) = (i / BEAT, (i % BEAT) as f64 / SR as f64);
            let hit = noise.next() as f64;
            if t >= 0.25 {
                return 0.0;
            }
            let f = scale[(b * 3) % scale.len()];
            let env = (t / 0.005).min(1.0) * (-t / 0.15).exp() * ((0.25 - t) / 0.01).min(1.0);
            let tone: f64 = (1..=10)
                .map(|k| (std::f64::consts::TAU * f * k as f64 * t).sin() / k as f64)
                .sum();
            let hit = if b % 2 == 0 { hit * (-t / 0.02).exp() } else { 0.0 };
            ((0.2 * tone + 0.2 * hit) * env) as f32
        })
        .collect()
}

/// Held chords, 2 s each: the material this method suits least.
fn chords() -> Vec<f32> {
    let chords = [[220.0f64, 277.18, 329.63], [196.0, 246.94, 293.66]];
    (0..N)
        .map(|i| {
            let t = i as f64 / SR as f64;
            let env = ((t % 2.0) / 0.05).min(1.0) * ((2.0 - t % 2.0) / 0.05).min(1.0);
            let s: f64 = chords[(t / 2.0) as usize % 2]
                .iter()
                .flat_map(|f| (1..=6).map(move |k| (std::f64::consts::TAU * f * k as f64 * t).sin() / k as f64))
                .sum();
            (0.1 * s * env) as f32
        })
        .collect()
}

/// A direct sound of 1, then Gaussian noise decaying 60 dB in `t60`, with as
/// much energy in the tail as in the direct sound (0 dB).
fn response(t60: f32) -> Vec<f32> {
    response_from(t60, 17)
}

fn response_from(t60: f32, seed: u64) -> Vec<f32> {
    let mut g = WhiteNoise::new(seed);
    let mut h: Vec<f32> = (0..(1.2 * t60 * SR) as usize)
        .map(|n| {
            // Box-Muller.
            let (u, v) = (g.next().abs().max(1e-7), g.next());
            let gauss = (-2.0 * u.ln()).sqrt() * (std::f32::consts::PI * v).cos();
            gauss * 10f32.powf(-3.0 * n as f32 / (t60 * SR))
        })
        .collect();
    h[0] = 0.0;
    let scale = (1.0 / energy(&h)).sqrt() as f32;
    h.iter_mut().for_each(|v| *v *= scale);
    h[0] = 1.0;
    h
}

fn convolve(x: &[f32], h: &[f32]) -> Vec<f32> {
    let n = (x.len() + h.len()).next_power_of_two();
    let mut planner = FftPlanner::<f32>::new();
    let mut spectrum = |v: &[f32]| {
        let mut a: Vec<Complex<f32>> = v.iter().map(|&s| Complex::new(s, 0.0)).collect();
        a.resize(n, Complex::default());
        planner.plan_fft_forward(n).process(&mut a);
        a
    };
    let (mut a, b) = (spectrum(x), spectrum(h));
    a.iter_mut().zip(&b).for_each(|(a, b)| *a *= *b);
    planner.plan_fft_inverse(n).process(&mut a);
    a[..x.len()].iter().map(|v| v.re / n as f32).collect()
}

/// The output aligned with the input.
fn run(p: DereverbParams, x: &[f32]) -> Vec<f32> {
    let mut d = Dereverb::new(SR, 1).unwrap();
    d.set_params(p);
    let mut y = x.to_vec();
    y.resize(x.len() + d.latency(), 0.0);
    for block in y.chunks_mut(256) {
        d.process_in_place(0, block);
    }
    y.split_off(d.latency())
}

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|v| (*v as f64).powi(2)).sum()
}

fn db(num: f64, den: f64) -> f64 {
    10.0 * (num.max(1e-30) / den.max(1e-30)).log10()
}

fn minus(a: &[f32], b: &[f32]) -> Vec<f32> {
    a.iter().zip(b).map(|(a, b)| a - b).collect()
}

/// `target` against everything in `y` that is not `target`.
fn ratio(target: &[f32], y: &[f32]) -> f64 {
    db(energy(&target[SKIP..]), energy(&minus(&y[SKIP..], &target[SKIP..])))
}

fn spectra(x: &[f32]) -> Vec<Vec<Complex<f32>>> {
    let mut stft = Stft::new(1, SpectralRepair::stft_config(2048, 512)).unwrap();
    let mut out = Vec::new();
    let mut x = x[SKIP..].to_vec();
    stft.process_in_place(0, &mut x, &mut |_: usize, b: &mut [Complex<f32>]| out.push(b.to_vec()));
    out
}

/// Direct-to-reverberant ratio of `y`, made from `direct + tail`: in each 3 by 3
/// patch of frames and bins `y` is fitted as a real gain on the direct sound
/// plus one on the tail, and the two energies are added up.
fn drr(direct: &[f32], tail: &[f32], y: &[f32]) -> f64 {
    let (s, r, y) = (spectra(direct), spectra(tail), spectra(y));
    let (frames, bins) = (s.len(), s[0].len());
    let (mut of_direct, mut of_tail) = (0.0f64, 0.0f64);
    for t in 0..frames {
        for k in 0..bins {
            let mut m = [0.0f64; 5];
            for u in t.saturating_sub(1)..(t + 2).min(frames) {
                for j in k.saturating_sub(1)..(k + 2).min(bins) {
                    let (a, b, c) = (s[u][j], r[u][j], y[u][j]);
                    m[0] += a.norm_sqr() as f64;
                    m[1] += b.norm_sqr() as f64;
                    m[2] += (a * b.conj()).re as f64;
                    m[3] += (c * a.conj()).re as f64;
                    m[4] += (c * b.conj()).re as f64;
                }
            }
            let [ss, rr, sr, ys, yr] = m;
            let ridge = 1e-4 * (ss + rr) + 1e-30;
            let (ss, rr) = (ss + ridge, rr + ridge);
            let det = ss * rr - sr * sr;
            let a = ((rr * ys - sr * yr) / det).clamp(0.0, 1.0);
            let b = ((ss * yr - sr * ys) / det).clamp(0.0, 1.0);
            of_direct += a * a * s[t][k].norm_sqr() as f64;
            of_tail += b * b * r[t][k].norm_sqr() as f64;
        }
    }
    db(of_direct, of_tail)
}

/// Energy in the rests of `notes`, from 50 ms after each note stops.
fn rests(x: &[f32]) -> f64 {
    x.chunks_exact(BEAT).skip(2).map(|c| energy(&c[14_400..])).sum()
}

/// A steady tone on bin 40 gives every frame the same powers, so the estimate
/// settles at `L / P = 10^(-6 (T - R) / T60) q kappa / (1 - q (1 - kappa))` with
/// `q = 10^(-6 R / T60)`, and the gain at `sqrt(1 - amount L / P)`.
#[test]
fn a_steady_tone_gets_the_gain_of_the_model() {
    let x: Vec<f32> = (0..N)
        .map(|i| 0.3 * (std::f64::consts::TAU * 40.0 * (i % 2048) as f64 / 2048.0).sin() as f32)
        .collect();
    let (hop, frames, kappa) = (512.0 / SR as f64, 5.0, 0.25);
    for (t60, amount) in [(0.5, 1.0), (1.0, 1.0), (2.0, 1.0), (1.0, 2.0), (5.0, 2.0)] {
        let q = 10f64.powf(-6.0 * hop / t60);
        let late = 10f64.powf(-6.0 * (frames - 1.0) * hop / t60) * q * kappa / (1.0 - q * (1.0 - kappa));
        // The last case asks for more than the whole tone: the floor answers.
        let want = (1.0 - amount * late).max(0.0).sqrt().max(10f64.powf(-18.0 / 20.0));
        let p = DereverbParams { amount: amount as f32, ..params(t60 as f32) };
        let y = run(p, &x);
        let tail = N - 48_000..N - 4096;
        let got = (energy(&y[tail.clone()]) / energy(&x[tail])).sqrt();
        println!("tone, T60 {t60} amount {amount}: {:.3} dB, model {:.3} dB", 20.0 * got.log10(), 20.0 * want.log10());
        assert!((20.0 * (got / want).log10()).abs() < 0.05, "T60 {t60} amount {amount}: {got} vs {want}");
    }
}

#[test]
fn raises_the_direct_to_reverberant_ratio() {
    let dry = notes();
    println!("T60 set     | DRR before after | dry/rest before after | tail drop");
    for t60 in [0.5f32, 1.0, 2.0] {
        let wet = convolve(&dry, &response(t60));
        let tail = minus(&wet, &dry);
        let before = (drr(&dry, &tail, &wet), ratio(&dry, &wet));
        for set in [t60, 2.0 * t60] {
            let y = run(params(set), &wet);
            let after = (drr(&dry, &tail, &y), ratio(&dry, &y));
            let drop = db(rests(&wet), rests(&y));
            println!(
                "{t60:>3} {set:>3} s   | {:+6.1} {:+6.1}     | {:+6.1} {:+6.1}         | {drop:5.1} dB",
                before.0, after.0, before.1, after.1
            );
            assert!(after.0 > before.0 + 0.5, "DRR {} -> {}", before.0, after.0);
            assert!(after.1 > before.1 + 1.0, "dry/rest {} -> {}", before.1, after.1);
            assert!(drop > 3.0, "tail only {drop} dB down");
        }
    }
}

/// What it costs on material with no reverberation at all.
#[test]
fn dry_material_changes_by_this_much() {
    let sets = [("notes", notes()), ("chords", chords())];
    for (name, x) in &sets {
        for t60 in [0.5f32, 1.0, 2.0] {
            let y = run(params(t60), x);
            let snr = ratio(x, &y);
            let level = db(energy(&y[SKIP..]), energy(&x[SKIP..]));
            println!("dry {name}, T60 {t60}: {snr:.1} dB under the signal, level {level:+.1} dB");
            let least = if *name == "notes" { 4.0 } else { 7.0 };
            assert!(snr > least + if t60 < 1.0 { 6.0 } else { 0.0 }, "{name} {t60}: {snr}");
        }
    }
}

#[test]
fn zero_amount_or_floor_is_the_plain_stft() {
    let x = convolve(&notes()[..48_000], &response(0.5));
    let mut stft = Stft::new(1, SpectralRepair::stft_config(2048, 512)).unwrap();
    let mut want = x.clone();
    stft.process_in_place(0, &mut want, &mut Identity);
    for p in [
        DereverbParams { amount: 0.0, ..params(1.0) },
        DereverbParams { floor_db: 0.0, ..params(1.0) },
    ] {
        let mut d = Dereverb::new(SR, 1).unwrap();
        d.set_params(p);
        let mut y = x.clone();
        d.process_in_place(0, &mut y);
        assert!(y == want, "{p:?}");
    }
}

#[test]
fn latency_follows_the_rate_and_blocks_do_not_matter() {
    let x: Vec<f32> = notes()[..40_000].to_vec();
    for (rate, frame) in [
        (22_050.0, 1024),
        (44_100.0, 2048),
        (48_000.0, 2048),
        (88_200.0, 4096),
        (96_000.0, 4096),
        (176_400.0, 8192),
        (192_000.0, 8192),
        (384_000.0, 16_384),
        (f32::NAN, 2048),
        (0.0, 2048),
        (1e12, 32_768),
    ] {
        let mut d = Dereverb::new(rate, 1).unwrap();
        assert_eq!(d.latency(), frame, "{rate}");
        // A click comes out after the latency: nothing before it to count as its tail.
        let mut click = vec![0.0f32; 2 * frame];
        click[10] = 1.0;
        d.process_in_place(0, &mut click);
        assert!((click[10 + frame] - 1.0).abs() < 1e-3, "{rate}: {}", click[10 + frame]);
    }
    let mut want = x.clone();
    Dereverb::new(SR, 1).unwrap().process_in_place(0, &mut want);
    for size in [1, 7, 511, 4096] {
        let mut d = Dereverb::new(SR, 1).unwrap();
        let mut got = vec![0.0f32; x.len()];
        for (i, o) in x.chunks(size).zip(got.chunks_mut(size)) {
            d.process(0, i, o);
        }
        assert!(got == want, "blocks of {size}");
    }
}

#[test]
fn parameters_are_clamped_and_bad_ones_ignored() {
    let mut d = Dereverb::new(SR, 0).unwrap();
    assert_eq!(d.channels(), 1);
    d.set_params(DereverbParams { t60_s: 100.0, amount: -1.0, floor_db: -200.0 });
    assert_eq!(d.params(), DereverbParams { t60_s: 5.0, amount: 0.0, floor_db: -60.0 });
    d.set_params(DereverbParams { t60_s: f32::NAN, amount: f32::INFINITY, floor_db: f32::NAN });
    assert_eq!(d.params(), DereverbParams { t60_s: 5.0, amount: 0.0, floor_db: -60.0 });
}

#[test]
fn hostile_input_does_not_stay_and_reset_clears_everything() {
    let x = convolve(&notes()[..96_000], &response(1.0));
    let mut fresh = x.clone();
    Dereverb::new(SR, 1).unwrap().process_in_place(0, &mut fresh);

    let mut d = Dereverb::new(SR, 1).unwrap();
    let mut bad: Vec<f32> = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX, 1e30, -1e30]
        .iter()
        // Whole frames, so the next signal lands on the same frame grid as in a new instance.
        .flat_map(|&v| [v; 3072])
        .collect();
    d.process_in_place(0, &mut bad);
    // Without a reset: finite at once after the frames that held the burst.
    let mut after = x.clone();
    d.process_in_place(0, &mut after);
    assert!(after[4096..].iter().all(|v| v.is_finite() && v.abs() < 8.0));
    // The burst has decayed out of the estimate: the same output as a new one.
    assert!(ratio(&fresh[48_000..], &after[48_000..]) > 20.0);

    d.reset();
    let mut again = x.clone();
    d.process_in_place(0, &mut again);
    assert!(again == fresh, "reset");
}

/// Two channels of `dry`, each through its own response of `t60`.
fn stereo(dry: &[f32], t60: f32) -> [Vec<f32>; 2] {
    [17, 18].map(|seed| convolve(dry, &response_from(t60, seed)))
}

fn offline(floor: f32, wet: &[Vec<f32>; 2]) -> Vec<Vec<f32>> {
    wpe(&[&wet[0], &wet[1]], &WpeConfig::music(SR, floor)).unwrap()
}

#[test]
fn offline_wpe_raises_the_drr_and_its_floor_sets_how_much() {
    let dry = notes()[..4 * 48_000].to_vec();
    let wet = stereo(&dry, 1.0);
    let tail = minus(&wet[0], &dry);
    let before = drr(&dry, &tail, &wet[0]);
    let after = [0.7f32, 0.5, 0.3].map(|floor| {
        let y = offline(floor, &wet);
        let after = drr(&dry, &tail, &y[0]);
        println!(
            "WPE floor {floor}: DRR {before:+.1} -> {after:+.1} dB, tail drop {:.1} dB",
            db(rests(&wet[0]), rests(&y[0]))
        );
        after
    });
    assert!(after[0] < after[1] && after[1] < after[2], "{after:?}");
    assert!(after[1] > before + 1.0, "{before} -> {}", after[1]);

    // A held note is predictable from its own past, so WPE takes from it: the
    // floor is the bound on how much.
    let dry = chords()[..4 * 48_000].to_vec();
    let held = 48_000..96_000;
    for (name, x) in [("reverberant", stereo(&dry, 1.0)), ("dry", [dry.clone(), dry.clone()])] {
        for floor in [0.7f32, 0.5] {
            let y = offline(floor, &x);
            let change = db(energy(&y[0][held.clone()]), energy(&x[0][held.clone()]));
            println!("held chord, {name}, floor {floor}: {change:+.1} dB");
            assert!(change > 20.0 * (floor as f64).log10() - 0.5, "{name} {floor}: {change}");
        }
    }
}

/// The suggestion comes from the reverberant signal alone. Up to 1 s it is close
/// and the suppressor loses at most 0.5 dB against the true value. At 2 s it
/// reads low on these notes, whose rests are only 0.15 s long, and the
/// suppressor then does less than it could.
#[test]
fn the_suggested_reverb_time_is_close_up_to_a_second() {
    let dry = notes();
    println!("room | suggested | DRR true, suggested | dry/rest true, suggested");
    for t60 in [0.5f32, 1.0, 2.0] {
        let wet = stereo(&dry, t60);
        let tail = minus(&wet[0], &dry);
        let suggested = suggest_t60(&[&wet[0], &wet[1]], SR).expect("notes stop, so there are decays");
        let before = drr(&dry, &tail, &wet[0]);
        let [known, auto] = [t60, suggested].map(|t| {
            let y = run(params(t), &wet[0]);
            (drr(&dry, &tail, &y), ratio(&dry, &y))
        });
        println!(
            "{t60:>4} | {suggested:9.2} | {:+8.1} {:+8.1} | {:+9.1} {:+9.1}",
            known.0, auto.0, known.1, auto.1
        );
        if t60 <= 1.0 {
            assert!((suggested / t60 - 1.0).abs() < 0.2, "room {t60}: suggested {suggested}");
            assert!(auto.0 > known.0 - 0.5, "room {t60}: DRR {} against {}", auto.0, known.0);
            assert!(auto.1 > known.1 - 0.5, "room {t60}: dry/rest {} against {}", auto.1, known.1);
        } else {
            assert!(suggested > 0.9 && suggested < t60, "reads low: {suggested}");
            assert!(auto.0 > before + 1.0, "still helps: {before} -> {}", auto.0);
        }
    }
    let silence = vec![0.0f32; 48_000];
    assert_eq!(suggest_t60(&[&silence], SR), None);
    assert_eq!(suggest_t60(&[], SR), None);
    assert_eq!(suggest_t60(&[&dry], f32::NAN), None);
    assert_eq!(suggest_t60(&[&dry], 1e12), None);
}

#[test]
fn the_strong_mode_cuts_more_than_wpe_alone() {
    let dry = notes()[..4 * 48_000].to_vec();
    let wet = stereo(&dry, 1.0);
    let tail = minus(&wet[0], &dry);
    let alone = offline(0.5, &wet);
    let strong = dereverb_strong(&[&wet[0], &wet[1]], SR, 0.5, 1.0).unwrap();
    assert_eq!((strong.len(), strong[0].len()), (2, dry.len()));
    let [a, b] = [&alone[0], &strong[0]].map(|y| (drr(&dry, &tail, y), db(rests(&wet[0]), rests(y))));
    println!("DRR / tail drop: WPE {:+.1} / {:.1} dB, strong {:+.1} / {:.1} dB", a.0, a.1, b.0, b.1);
    assert!(b.0 > a.0 + 0.3, "DRR {} against {}", b.0, a.0);
    assert!(b.1 > a.1 + 1.0, "tail drop {} against {}", b.1, a.1);
}

/// 32-bit float stereo.
fn read_wav(path: &std::path::Path) -> [Vec<f32>; 2] {
    let b = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut i = 12;
    while &b[i..i + 4] != b"data" {
        let n = u32::from_le_bytes(b[i + 4..i + 8].try_into().unwrap()) as usize;
        i += 8 + n + (n & 1);
    }
    let mut out = [Vec::new(), Vec::new()];
    for frame in b[i + 8..].chunks_exact(8) {
        out[0].push(f32::from_le_bytes(frame[..4].try_into().unwrap()));
        out[1].push(f32::from_le_bytes(frame[4..].try_into().unwrap()));
    }
    out
}

#[test]
#[ignore = "needs the restoration bench files: set RESTORATION_BENCH"]
fn on_the_bench_files() {
    let folder = std::path::PathBuf::from(std::env::var("RESTORATION_BENCH").expect("RESTORATION_BENCH"));
    let clean = read_wav(&folder.join("clean.wav"));
    let names = ["500ms", "500ms_early", "1000ms", "1000ms_early", "2000ms", "2000ms_early"];
    let modes = ["damaged", "wpe 0.7", "wpe 0.5", "wpe 0.3", "rt true", "rt suggested", "strong"];
    // Mean of DRR and SNR (against clean) over the files, per mode.
    let mut sum = [[0.0f64; 2]; 7];
    for name in names {
        let wet = read_wav(&folder.join(format!("reverb_{name}.wav")));
        let tail = read_wav(&folder.join(format!("reverb_{name}.tail.wav")));
        let t60: f32 = name.split("ms").next().unwrap().parse::<f32>().unwrap() / 1000.0;
        let suggested = suggest_t60(&[&wet[0], &wet[1]], SR).unwrap_or(params(1.0).t60_s);
        println!("reverb_{name}: suggested {suggested:.2} s");
        let outputs: [Vec<Vec<f32>>; 7] = [
            wet.to_vec(),
            offline(0.7, &wet),
            offline(0.5, &wet),
            offline(0.3, &wet),
            wet.iter().map(|c| run(params(t60), c)).collect(),
            wet.iter().map(|c| run(params(suggested), c)).collect(),
            dereverb_strong(&[&wet[0], &wet[1]], SR, 0.5, suggested).unwrap(),
        ];
        for (sum, y) in sum.iter_mut().zip(&outputs) {
            for ch in 0..2 {
                sum[0] += drr(&clean[ch], &tail[ch], &y[ch]) / 12.0;
                sum[1] += ratio(&clean[ch], &y[ch]) / 12.0;
            }
        }
    }
    for (mode, s) in modes.iter().zip(sum) {
        println!("{mode:<13} DRR {:+.2} dB, SNR {:+.2} dB", s[0], s[1]);
    }
    let [damaged, light, middle, deep, known, auto, strong] = sum.map(|s| (s[0], s[1]));
    assert!(damaged.0 < light.0 && light.0 < middle.0 && middle.0 < deep.0, "the floor sets the amount");
    assert!(middle.0 > damaged.0 + 1.0 && middle.1 > damaged.1 + 1.0, "WPE");
    assert!(auto.0 > known.0 - 0.05 && auto.1 > known.1 - 0.05, "suggested against true");
    assert!(strong.0 > middle.0 + 0.3, "strong against WPE");
}
