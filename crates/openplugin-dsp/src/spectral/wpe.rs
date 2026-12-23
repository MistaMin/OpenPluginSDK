//! Offline dereverberation by weighted prediction error (WPE).
//!
//! # Method
//!
//! T. Nakatani, T. Yoshioka, K. Kinoshita, M. Miyoshi and B.-H. Juang,
//! "Speech dereverberation based on variance-normalized delayed linear
//! prediction", IEEE Trans. Audio, Speech, Lang. Process. 18(7):1717-1731,
//! 2010, in the multichannel form of T. Yoshioka and T. Nakatani,
//! "Generalization of multi-channel linear prediction methods for blind MIMO
//! impulse response shortening", IEEE Trans. Audio, Speech, Lang. Process.
//! 20(10):2707-2720, 2012.
//!
//! The signal is taken to the STFT domain. In each frequency bin, the late
//! reverberation of frame `t` is predicted from the observed frames
//! `t - delay - j`, `j = 0..taps`, of every channel, and subtracted:
//!
//! `x_t = y_t - G^H y~_t`, with `y~_t` the stacked delayed frames (length
//! `channels * taps`) and `G` a `channels * taps` by `channels` matrix.
//!
//! `G` minimises `sum_t |x_t|^2 / lambda_t`, where `lambda_t` is the
//! time-varying variance of the desired signal (the mean power over channels
//! of the current estimate). Variance and filter are found in turn:
//! `R = sum_t w_t y~_t y~_t^H`, `P = sum_t w_t y~_t y_t^H`, `G = R^-1 P`
//! with `w_t = 1 / lambda_t`, then a new estimate, for `iterations` rounds.
//! The prediction delay keeps the direct sound and early reflections out of
//! the prediction, so they are not removed.
//!
//! Beyond the papers:
//!
//! * `min_gain`: the subtracted part is scaled down wherever the output
//!   magnitude would fall below `min_gain * |y_t|`: the loss in any
//!   time-frequency point is bounded. A sustained note is predictable from its
//!   own past, so without it WPE cancels held notes.
//! * `loading`: diagonal loading of `R`, relative to its mean diagonal.
//!
//! The filter is solved per bin by a complex Cholesky factorisation in `f64`.
//! The cost per bin and round is `frames * (channels * taps)^2` for `R` and
//! `(channels * taps)^3 / 3` for the factorisation. Bins are independent and
//! are shared among the cores.
//!
//! This is an offline function, for a render: it allocates, holds the whole
//! signal and starts threads. It is not for the audio thread.

// Per-bin loops index the parallel matrix arrays by row and column.
#![allow(clippy::needless_range_loop)]

use crate::stft::{Complex, Stft, StftConfig};
use crate::windows::WindowKind;

type C64 = Complex<f64>;

/// WPE settings. For music take [`WpeConfig::music`]; [`WpeConfig::default`]
/// is that at 48 kHz with the floor at 0.5. The papers' speech setting at
/// 16 kHz is a 512-sample frame, hop 128, delay 3, 10 taps, `min_gain` 0: on
/// music it cancels sustained notes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WpeConfig {
    /// STFT frame, a power of two.
    pub frame: usize,
    /// STFT hop; `frame / 4`. Hann analysis and synthesis.
    pub hop: usize,
    /// Prediction delay in frames: what lies closer than this is kept.
    pub delay: usize,
    /// Prediction taps (frames) per channel.
    pub taps: usize,
    /// Rounds of variance and filter estimation.
    pub iterations: usize,
    /// Smallest output-to-input magnitude per time-frequency point, `0..=1`; 0 is WPE.
    pub min_gain: f64,
    /// Diagonal loading relative to the mean diagonal of `R`.
    pub loading: f64,
}

impl WpeConfig {
    /// The setting measured best on music, at a sample rate: 85 ms frames (4096
    /// samples at 44.1 and 48 kHz), 43 ms prediction delay, 10 taps, 3 rounds.
    ///
    /// `floor` is the one amount control, the share of each time-frequency
    /// point that is always kept: 0.7 is light (at most 3 dB taken), 0.3 is
    /// strong (at most 10 dB). A note held for seconds loses all that the floor
    /// allows, so keep it at 0.5 (6 dB) or above for material with held notes.
    /// It is clamped to `0.3..=0.7`, and one that is not finite
    /// counts as 0.5. The rate is kept within 8 to 768 kHz; one that is not
    /// finite and positive counts as 48 kHz.
    ///
    /// ```
    /// use openplugin_dsp::WpeConfig;
    ///
    /// assert_eq!(WpeConfig::music(48_000.0, 0.5), WpeConfig::default());
    /// assert_eq!(WpeConfig::music(96_000.0, 1.0).frame, 8192);
    /// assert_eq!(WpeConfig::music(96_000.0, 0.0).min_gain, 0.3f32 as f64);
    /// ```
    pub fn music(sample_rate: f32, floor: f32) -> Self {
        let rate = if sample_rate.is_finite() && sample_rate > 0.0 {
            sample_rate.clamp(8_000.0, 768_000.0)
        } else {
            48_000.0
        };
        let frame = 1usize << (rate * (4096.0 / 48_000.0)).log2().round() as u32;
        let floor = if floor.is_finite() { floor.clamp(0.3, 0.7) } else { 0.5 };
        Self {
            frame,
            hop: frame / 4,
            delay: 2,
            taps: 10,
            iterations: 3,
            min_gain: floor as f64,
            loading: 1e-6,
        }
    }
}

impl Default for WpeConfig {
    fn default() -> Self {
        Self::music(48_000.0, 0.5)
    }
}

/// Why [`wpe`] refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum WpeError {
    /// No channels, or channels of different lengths.
    Channels,
    /// Frame, hop, delay or taps out of range, or a non-finite option.
    Config,
}

/// Dereverberate `channels` (equal lengths) offline. Returns the processed
/// channels, the same length and time-aligned with the input (no latency).
///
/// For a render or a worker thread, never `process`: it allocates, holds the
/// spectra of the whole signal (about 400 MB for four minutes of stereo at
/// 48 kHz) and runs on every core.
pub fn wpe(channels: &[&[f32]], config: &WpeConfig) -> Result<Vec<Vec<f32>>, WpeError> {
    let d = channels.len();
    let len = channels.first().map_or(0, |c| c.len());
    if d == 0 || channels.iter().any(|c| c.len() != len) {
        return Err(WpeError::Channels);
    }
    let c = config;
    if !c.min_gain.is_finite()
        || !c.loading.is_finite()
        || c.delay == 0
        || c.taps == 0
        || c.iterations == 0
        || c.loading < 0.0
    {
        return Err(WpeError::Config);
    }
    let stft_config = StftConfig {
        frame: c.frame,
        hop: c.hop,
        analysis: WindowKind::Hann,
        synthesis: WindowKind::Hann,
    };
    let mut stft = Stft::new(d, stft_config).map_err(|_| WpeError::Config)?;
    let bins = stft.bins();
    let latency = stft.latency();
    let padded = len + latency + c.frame;
    let frames = padded / c.hop;

    // Analysis. A bin's `frames * d` points lie together, so that bins can be
    // solved apart: spec[(k * frames + t) * d + ch].
    let mut spec = vec![Complex::<f32>::default(); bins * frames * d];
    let mut scratch = vec![0.0f32; padded];
    let mut out = vec![0.0f32; padded];
    for (ch, input) in channels.iter().enumerate() {
        scratch[..len].copy_from_slice(input);
        let mut t = 0;
        let mut take = |_: usize, b: &mut [Complex<f32>]| {
            if t < frames {
                for (k, v) in b.iter().enumerate() {
                    spec[(k * frames + t) * d + ch] = *v;
                }
            }
            t += 1;
        };
        stft.process(ch, &scratch, &mut out, &mut take);
    }
    // Frames past the end of the signal are padding: their zeros are not
    // predictable from the tail before them, and with a weight of 1 / eps they
    // would pull the filter to zero. The filter is fitted on the signal only.
    let fit_frames = (len / c.hop).min(frames);
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    std::thread::scope(|scope| {
        for part in spec.chunks_mut(bins.div_ceil(cores) * frames * d) {
            scope.spawn(move || solve_bins(part, d, frames, fit_frames, c));
        }
    });

    // Synthesis: the same STFT, its spectra replaced frame by frame.
    stft.reset();
    let mut result = Vec::with_capacity(d);
    for (ch, input) in channels.iter().enumerate() {
        scratch[..len].copy_from_slice(input);
        let mut t = 0;
        let mut put = |_: usize, b: &mut [Complex<f32>]| {
            if t < frames {
                for (k, v) in b.iter_mut().enumerate() {
                    *v = spec[(k * frames + t) * d + ch];
                }
            }
            t += 1;
        };
        stft.process(ch, &scratch, &mut out, &mut put);
        result.push(out[latency..latency + len].to_vec());
    }
    Ok(result)
}

/// Fits and subtracts the prediction in every bin of `part`, `frames * d` points each.
fn solve_bins(part: &mut [Complex<f32>], d: usize, frames: usize, fit_frames: usize, c: &WpeConfig) {
    let m = d * c.taps;
    let mut y = vec![C64::default(); frames * d];
    let mut x = vec![C64::default(); frames * d];
    let mut weight = vec![0.0f64; frames];
    let mut r = vec![C64::default(); m * m];
    let mut p = vec![C64::default(); m * d];
    let mut stack = vec![C64::default(); m];
    for bin in part.chunks_exact_mut(frames * d) {
        for (y, v) in y.iter_mut().zip(bin.iter()) {
            *y = C64::new(v.re as f64, v.im as f64);
        }
        x.copy_from_slice(&y);
        let mean_power = y.iter().map(|v| v.norm_sqr()).sum::<f64>() / (frames * d) as f64;
        if mean_power <= 0.0 {
            continue;
        }
        let eps = 1e-10 * mean_power;
        for _ in 0..c.iterations {
            for (w, frame) in weight.iter_mut().zip(x.chunks_exact(d)) {
                let power = frame.iter().map(|v| v.norm_sqr()).sum::<f64>() / d as f64;
                *w = 1.0 / power.max(eps);
            }
            r.fill(C64::default());
            p.fill(C64::default());
            for t in 0..fit_frames {
                if !fill_stack(&y, t, d, c.delay, c.taps, &mut stack) {
                    continue;
                }
                let w = weight[t];
                for i in 0..m {
                    let wi = stack[i] * w;
                    for j in 0..=i {
                        r[i * m + j] += wi * stack[j].conj();
                    }
                    for ch in 0..d {
                        p[i * d + ch] += wi * y[t * d + ch].conj();
                    }
                }
            }
            for i in 0..m {
                for j in 0..i {
                    r[j * m + i] = r[i * m + j].conj();
                }
            }
            let trace = (0..m).map(|i| r[i * m + i].re).sum::<f64>() / m as f64;
            for i in 0..m {
                r[i * m + i].re += c.loading * trace + 1e-300;
            }
            if !cholesky_solve(&mut r, &mut p, m, d) {
                break; // keep the last estimate of this bin
            }
            for t in 0..frames {
                let has = fill_stack(&y, t, d, c.delay, c.taps, &mut stack);
                for ch in 0..d {
                    let mut pred = C64::default();
                    if has {
                        for i in 0..m {
                            pred += p[i * d + ch].conj() * stack[i];
                        }
                    }
                    let obs = y[t * d + ch];
                    let mut out = obs - pred;
                    if c.min_gain > 0.0 && out.norm() < c.min_gain * obs.norm() {
                        out = limit(obs, pred, c.min_gain);
                    }
                    x[t * d + ch] = out;
                }
            }
        }
        for (v, x) in bin.iter_mut().zip(&x) {
            *v = Complex::new(x.re as f32, x.im as f32);
        }
    }
}

/// Stack frames `t - delay - j` of every channel; false when none exists yet.
fn fill_stack(y: &[C64], t: usize, d: usize, delay: usize, taps: usize, stack: &mut [C64]) -> bool {
    if t < delay {
        return false;
    }
    for j in 0..taps {
        let src = t as isize - delay as isize - j as isize;
        for ch in 0..d {
            stack[j * d + ch] = if src >= 0 {
                y[src as usize * d + ch]
            } else {
                C64::default()
            };
        }
    }
    true
}

/// `obs - a * pred` with the largest `a` in `[0, 1]` that keeps
/// `|obs - a * pred| >= g * |obs|`.
fn limit(obs: C64, pred: C64, g: f64) -> C64 {
    // |obs - a pred|^2 = |obs|^2 - 2a Re(obs conj pred) + a^2 |pred|^2 = g^2 |obs|^2
    let qa = pred.norm_sqr();
    let qb = -2.0 * (obs * pred.conj()).re;
    let qc = (1.0 - g * g) * obs.norm_sqr();
    let disc = qb * qb - 4.0 * qa * qc;
    if qa <= 0.0 || disc < 0.0 {
        return obs;
    }
    let a = ((-qb - disc.sqrt()) / (2.0 * qa)).clamp(0.0, 1.0);
    obs - pred * a
}

/// Solve `R G = P` in place (`R` Hermitian, `m` by `m`; `P` `m` by `n`); `G`
/// replaces `P`. False if `R` is not positive definite.
fn cholesky_solve(r: &mut [C64], p: &mut [C64], m: usize, n: usize) -> bool {
    // Lower factor L in the lower triangle of r: R = L L^H.
    for j in 0..m {
        let mut diag = r[j * m + j].re;
        for k in 0..j {
            diag -= r[j * m + k].norm_sqr();
        }
        if diag.is_nan() || diag <= 0.0 {
            return false;
        }
        let l = diag.sqrt();
        r[j * m + j] = C64::new(l, 0.0);
        for i in j + 1..m {
            let mut s = r[i * m + j];
            for k in 0..j {
                s -= r[i * m + k] * r[j * m + k].conj();
            }
            r[i * m + j] = s / l;
        }
    }
    for col in 0..n {
        for i in 0..m {
            let mut s = p[i * n + col];
            for k in 0..i {
                s -= r[i * m + k] * p[k * n + col];
            }
            p[i * n + col] = s / r[i * m + i].re;
        }
        for i in (0..m).rev() {
            let mut s = p[i * n + col];
            for k in i + 1..m {
                s -= r[k * m + i].conj() * p[k * n + col];
            }
            p[i * n + col] = s / r[i * m + i].re;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(len: usize, seed: u64) -> Vec<f32> {
        let mut s = seed;
        (0..len)
            .map(|_| {
                s = s
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                ((s >> 33) as f32 / (1u64 << 31) as f32) - 0.5
            })
            .collect()
    }

    #[test]
    fn cholesky_solves_a_hermitian_system() {
        let a = [
            C64::new(4.0, 0.0),
            C64::new(1.0, 1.0),
            C64::new(1.0, -1.0),
            C64::new(3.0, 0.0),
        ];
        let g = [C64::new(1.0, 2.0), C64::new(-0.5, 0.25)];
        let mut p = [a[0] * g[0] + a[1] * g[1], a[2] * g[0] + a[3] * g[1]];
        let mut r = a;
        assert!(cholesky_solve(&mut r, &mut p, 2, 1));
        for (got, want) in p.iter().zip(g) {
            assert!((got - want).norm() < 1e-12, "{got} {want}");
        }
    }

    #[test]
    fn limit_keeps_the_floor() {
        let obs = C64::new(1.0, 0.0);
        let out = limit(obs, C64::new(0.95, 0.1), 0.5);
        assert!((out.norm() - 0.5).abs() < 1e-9, "{out}");
    }

    #[test]
    fn refuses_bad_input() {
        let a = [0.0f32; 10];
        let b = [0.0f32; 11];
        assert_eq!(
            wpe(&[], &WpeConfig::default()).err(),
            Some(WpeError::Channels)
        );
        assert_eq!(
            wpe(&[&a, &b], &WpeConfig::default()).err(),
            Some(WpeError::Channels)
        );
        let bad = WpeConfig {
            taps: 0,
            ..WpeConfig::default()
        };
        assert_eq!(wpe(&[&a], &bad).err(), Some(WpeError::Config));
        let bad = WpeConfig {
            frame: 1000,
            ..WpeConfig::default()
        };
        assert_eq!(wpe(&[&a], &bad).err(), Some(WpeError::Config));
    }

    #[test]
    fn silence_stays_silent_and_length_is_kept() {
        let z = vec![0.0f32; 5000];
        let out = wpe(&[&z, &z], &WpeConfig::default()).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].len(), 5000);
        assert!(out.iter().flatten().all(|v| *v == 0.0));
    }

    #[test]
    fn shortens_an_exponential_tail() {
        // 16 kHz keeps the test convolution cheap: 2 s of noise bursts and gaps,
        // through a 0.25 s exponential tail, a different one in each channel. Two
        // channels predict a tail of about `taps` frames (Yoshioka and Nakatani 2012).
        let rate = 16_000.0f32;
        let len = 32_000;
        let gap = |n: usize| (n / 3_200) % 3 != 0;
        let dry: Vec<f32> = noise(len, 1)
            .iter()
            .enumerate()
            .map(|(n, v)| if gap(n) { 0.0 } else { *v })
            .collect();
        let wet: Vec<Vec<f32>> = (0..2)
            .map(|ch| {
                let tail: Vec<f32> = noise(8_000, 2 + ch)
                    .iter()
                    .enumerate()
                    .map(|(n, v)| {
                        if n < 80 {
                            0.0
                        } else {
                            0.2 * v * (-27.6 * n as f32 / rate).exp()
                        }
                    })
                    .collect();
                let mut w = dry.clone();
                for (n, d) in dry.iter().enumerate().filter(|(_, d)| **d != 0.0) {
                    for (j, h) in tail.iter().enumerate().skip(80) {
                        if n + j < len {
                            w[n + j] += d * h;
                        }
                    }
                }
                w
            })
            .collect();
        // Energy in the gaps, after the first 50 ms of each (the prediction delay keeps those).
        let gap_energy = |sig: &[f32]| -> f64 {
            sig.iter()
                .enumerate()
                .filter(|(n, _)| gap(*n) && gap(n.saturating_sub(800)))
                .map(|(_, v)| (*v as f64).powi(2))
                .sum()
        };
        let config = WpeConfig {
            frame: 512,
            hop: 128,
            delay: 2,
            taps: 20,
            min_gain: 0.0,
            ..WpeConfig::default()
        };
        let out = wpe(&[&wet[0], &wet[1]], &config).unwrap();
        let before = gap_energy(&wet[0]) + gap_energy(&wet[1]);
        let after = gap_energy(&out[0]) + gap_energy(&out[1]);
        let cut = 10.0 * (before / after).log10();
        assert!(cut > 3.0, "tail cut by only {cut:.1} dB");
    }
}
