//! Blind reverb-time (T60) estimate from the free decays of a signal, per band.
//!
//! # Method
//!
//! R. Ratnam, D. L. Jones, B. C. Wheeler, W. D. O'Brien Jr., C. R. Lansing and
//! A. S. Feng, "Blind estimation of reverberation time", J. Acoust. Soc. Am.
//! 114(5):2877-2892, 2003, model a free decay as noise under an exponential
//! envelope and fit its decay rate by maximum likelihood. H. W. Loellmann,
//! E. Yilmaz, M. Jeub and P. Vary, "An improved algorithm for blind
//! reverberation time estimation", Proc. IWAENC 2010, fit only the segments
//! whose energy falls from one sub-block to the next (a pre-selection of
//! free decays) and take a statistic of the many estimates.
//!
//! Here the fit runs on STFT band powers rather than on samples. Frame powers
//! `p_t` of a band in a decay have mean `s r^t`, with `r = exp(-2 d hop/fs)`
//! and `d = 3 ln 10 / T60`, and are taken as exponentially distributed about
//! it (a sum of bins is Gamma distributed, which has the same maximum). The
//! log-likelihood with `s` at its maximum is
//! `L(r) = -N ln(mean_t(p_t r^-t)) - ln(r) N (N - 1) / 2`,
//! maximised over a grid of T60 values. A segment is fitted only if its energy
//! falls through all of its sub-blocks and it starts well above the band's
//! floor (its 10th percentile frame power). Estimates at the edges of the
//! grid are dropped.
//!
//! The decay seen in a signal is never faster than the room's but often
//! slower (notes that fade by themselves), so the statistic is a low
//! percentile of the estimates, not their mode; [`ReverbTimeConfig::percentile`].
//!
//! Offline: allocates.

use crate::stft::{Complex, Stft, StftConfig};

/// Estimator settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReverbTimeConfig {
    /// Length of a fitted segment, seconds.
    pub segment: f32,
    /// Step between segments, seconds.
    pub step: f32,
    /// Sub-blocks whose energies must fall one after the other.
    pub sub_blocks: usize,
    /// A segment must start this many dB above the band's floor.
    pub min_level_db: f32,
    /// Percentile `0..=1` of the estimates that is reported.
    pub percentile: f32,
}

impl Default for ReverbTimeConfig {
    fn default() -> Self {
        Self {
            segment: 0.2,
            step: 0.02,
            sub_blocks: 3,
            min_level_db: 6.0,
            percentile: 0.1,
        }
    }
}

/// One band's result.
#[derive(Clone, Debug, PartialEq)]
pub struct BandReverbTime {
    /// Band edges, Hz.
    pub low_hz: f32,
    /// Band edges, Hz.
    pub high_hz: f32,
    /// The reported T60, seconds; `None` with no free decay found.
    pub t60: Option<f32>,
    /// Every accepted segment's estimate, seconds, sorted.
    pub estimates: Vec<f32>,
}

const GRID: usize = 240;
const T_MIN: f64 = 0.05;
const T_MAX: f64 = 20.0;

/// Estimate the T60 of `channels` (summed in power) in the bands between
/// consecutive `edges_hz` (ascending; two edges give one band).
pub fn estimate_reverb_time(
    channels: &[&[f32]],
    sample_rate: f32,
    edges_hz: &[f32],
    config: &ReverbTimeConfig,
) -> Vec<BandReverbTime> {
    let fs = sample_rate as f64;
    if channels.is_empty() || fs.is_nan() || fs <= 0.0 || edges_hz.len() < 2 {
        return Vec::new();
    }
    // About 21 ms frames, a quarter hop.
    let frame = ((0.021 * fs) as usize).next_power_of_two().max(64);
    let hop = frame / 4;
    let Ok(mut stft) = Stft::new(channels.len(), StftConfig::hann(frame)) else {
        return Vec::new();
    };
    let bins = stft.bins();
    let nb = edges_hz.len() - 1;
    let band_of: Vec<Option<usize>> = (0..bins)
        .map(|k| {
            let f = k as f64 * fs / frame as f64;
            (0..nb).find(|&b| (edges_hz[b] as f64..edges_hz[b + 1] as f64).contains(&f))
        })
        .collect();
    let mut power: Vec<Vec<f64>> = vec![Vec::new(); nb];
    let mut frame_index = vec![0usize; channels.len()];
    for (ch, input) in channels.iter().enumerate() {
        let mut take = |_: usize, b: &mut [Complex<f32>]| {
            let t = frame_index[ch];
            frame_index[ch] += 1;
            for (k, v) in b.iter().enumerate() {
                if let Some(band) = band_of[k] {
                    if power[band].len() <= t {
                        power[band].resize(t + 1, 0.0);
                    }
                    power[band][t] += v.norm_sqr() as f64;
                }
            }
        };
        let mut out = vec![0.0f32; input.len()];
        stft.process(ch, input, &mut out, &mut take);
    }

    let n = ((config.segment as f64 * fs / hop as f64) as usize).max(8);
    let step = ((config.step as f64 * fs / hop as f64) as usize).max(1);
    let sub = config.sub_blocks.clamp(2, n / 2);
    let grid: Vec<(f64, f64)> = (0..GRID)
        .map(|i| {
            let t60 = T_MIN * (T_MAX / T_MIN).powf(i as f64 / (GRID - 1) as f64);
            let ln_r = -2.0 * 3.0 * std::f64::consts::LN_10 / t60 * hop as f64 / fs;
            (t60, ln_r)
        })
        .collect();
    let level = 10f64.powf(config.min_level_db as f64 / 10.0);

    (0..nb)
        .map(|b| {
            let p = &power[b];
            let mut sorted = p.clone();
            sorted.sort_by(|a, c| a.total_cmp(c));
            let floor = sorted
                .get(sorted.len() / 10)
                .copied()
                .unwrap_or(0.0)
                .max(1e-30);
            let mut estimates = Vec::new();
            let mut start = 0;
            while start + n <= p.len() {
                let seg = &p[start..start + n];
                start += step;
                let blocks: Vec<f64> = seg
                    .chunks(n / sub)
                    .take(sub)
                    .map(|c| c.iter().sum())
                    .collect();
                if blocks.windows(2).any(|w| w[1] >= w[0]) || seg[0] < floor * level {
                    continue;
                }
                if let Some(t60) = fit(seg, &grid) {
                    estimates.push(t60 as f32);
                }
            }
            estimates.sort_by(|a, c| a.total_cmp(c));
            let t60 = (!estimates.is_empty()).then(|| {
                let i = (config.percentile.clamp(0.0, 1.0) * (estimates.len() - 1) as f32).round();
                estimates[i as usize]
            });
            BandReverbTime {
                low_hz: edges_hz[b],
                high_hz: edges_hz[b + 1],
                t60,
                estimates,
            }
        })
        .collect()
}

/// Maximum-likelihood T60 of one segment on the grid; `None` at a grid edge.
fn fit(seg: &[f64], grid: &[(f64, f64)]) -> Option<f64> {
    let n = seg.len() as f64;
    let mut best = (f64::NEG_INFINITY, 0usize);
    for (i, &(_, ln_r)) in grid.iter().enumerate() {
        let mean = seg
            .iter()
            .enumerate()
            .map(|(t, p)| p * (-ln_r * t as f64).exp())
            .sum::<f64>()
            / n;
        let l = -n * mean.ln() - ln_r * n * (n - 1.0) / 2.0;
        if l > best.0 {
            best = (l, i);
        }
    }
    (best.1 > 0 && best.1 < grid.len() - 1).then(|| grid[best.1].0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_decay_of_gated_noise_through_an_exponential_tail() {
        let fs = 16_000.0f32;
        let mut s = 7u64;
        let mut noise = || {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((s >> 33) as f32 / (1u64 << 31) as f32) - 0.5
        };
        for t60 in [0.5f32, 1.0] {
            // Noise bursts that stop dead, each followed by a free decay of `t60`.
            let len = 12 * 16_000;
            let mut x = vec![0.0f32; len];
            let mut env = 0.0f32;
            let decay = (-6.9078 / (t60 * fs)).exp();
            for (n, v) in x.iter_mut().enumerate() {
                env = if (n / 8_000) % 4 == 0 {
                    1.0
                } else {
                    env * decay
                };
                *v = env * noise();
            }
            let bands =
                estimate_reverb_time(&[&x], fs, &[100.0, 7_000.0], &ReverbTimeConfig::default());
            let got = bands[0].t60.unwrap();
            assert!((got / t60 - 1.0).abs() < 0.15, "T60 {t60}: got {got}");
        }
    }

    #[test]
    fn silence_and_bad_input_give_nothing() {
        let z = vec![0.0f32; 20_000];
        let b = estimate_reverb_time(
            &[&z],
            48_000.0,
            &[100.0, 1_000.0],
            &ReverbTimeConfig::default(),
        );
        assert_eq!(b[0].t60, None);
        assert!(
            estimate_reverb_time(&[], 48_000.0, &[1.0, 2.0], &ReverbTimeConfig::default())
                .is_empty()
        );
        assert!(
            estimate_reverb_time(&[&z], f32::NAN, &[1.0, 2.0], &ReverbTimeConfig::default())
                .is_empty()
        );
    }
}
