//! Mains hum and buzz removal: a tracked fundamental and a bank of narrow
//! notch filters at its harmonics.
//!
//! The notch bank is one of the structures compared by M. Brandt and J. Bitzer,
//! "Hum removal filters: overview and analysis", AES 132nd Convention, paper
//! 8638, 2012. Each notch has its zeros on the unit circle and its poles just
//! inside at the same angle, the constrained form of A. Nehorai, "A minimal
//! parameter adaptive notch filter with constrained poles and zeros", Proc.
//! IEEE ICASSP, 1985, with `alpha = tan(pi * width / sample_rate)` so the
//! `-3 dB` width stays exact up near Nyquist. Every notch has the same width in
//! hertz, and its depth is the share of the notch in the section's output, so
//! away from the notches the signal is left as it was. Notches move, appear
//! and go with a 30 ms glide; settled sections skip coefficient smoothing and
//! only active harmonics run.
//!
//! The tracker shifts harmonics 1 to 4 of 50 or 60 Hz down to baseband, applies
//! a multi-harmonic coherent spectral bank to separate mains hum from bass and
//! kick-drum modulation, and switches to a fast 1-harmonic FLL when the
//! fundamental is clean so steps settle without overshoot and 1 Hz/s drift stays
//! tight. All channels share one tracker decision so the stereo image cannot
//! skew. Automatic mode locks without requiring an exposed hum lead-in and
//! releases when a steady tone stops.
//!
//! Processing is f32 at the interface and f64 inside. There is no look-ahead,
//! so latency is zero. Construction allocates; processing, parameter changes
//! and reset do not. Non-finite input is treated as silence and output
//! subnormals are flushed to zero.
//!
//! The block calls and [`Dehum::tick`] give the same output, bit for bit. A
//! block runs one control segment at a time: first the tracker, sample by
//! sample, then the notches section by section, four neighbouring sections
//! together, each one sample behind the one before it. Every section still
//! sees its inputs in order and does the same arithmetic; only the schedule
//! differs, which breaks the long dependency chain of one sample through all
//! sections.

use std::f64::consts::TAU;

#[cfg(test)]
mod exact;
#[cfg(test)]
mod reference;

/// Greatest number of notch sections per channel, including the fundamental.
pub const MAX_HUM_HARMONICS: usize = 48;
/// Smallest notch width, in hertz.
pub const MIN_HUM_WIDTH_HZ: f32 = 0.25;
/// Largest notch width, in hertz.
pub const MAX_HUM_WIDTH_HZ: f32 = 20.0;
/// Greatest depth of the notches, in decibels.
pub const MAX_HUM_DEPTH_DB: f32 = 60.0;

/// A notch asked to move further than this from its fundamental (a change of
/// mains, not tracking) fades out and starts again instead of sweeping.
const MAX_GLIDE_HZ: f64 = 5.0;
/// Control period of the notch targets, in samples.
const CONTROL_INTERVAL: usize = 32;
/// Time constant of the coefficient and depth glide.
const GLIDE_SECONDS: f64 = 0.03;
/// Frequency measurement period of the tracker.
const BLOCK_SECONDS: f64 = 0.02;
/// Corner of the two-pole bank demodulator low-passes.
const BANK_LP_HZ: f64 = 4.5;
/// Corner of the four-pole fast fundamental demodulator low-pass.
const FAST_LP_HZ: f64 = 9.0;
/// Time constant of the coherent bank filters.
const BANK_TAU_SECONDS: f64 = 0.30;
/// Time constant of the fast FLL amplitude ripple monitor.
const RIPPLE_TAU_SECONDS: f64 = 0.10;
/// Time constant of the fast FLL frequency smoother.
const FAST_EMA_SECONDS: f64 = 0.022;
/// Time constant of the drift-rate estimator for ramp lag compensation.
const VEL_TAU_SECONDS: f64 = 0.30;
/// Quietest fundamental taken for clean 1-harmonic hum (-80 dB).
const FLOOR: f64 = 1e-4;
/// Floor on background sideband level in the multi-harmonic bank (-86 dB).
const BG_FLOOR: f64 = 5e-5;
/// Fundamental-leakage floor ratio for harmonics 2..4 so strong out-of-band
/// notes (e.g. 49 Hz) do not trigger false aliases at 100..200 Hz.
const HARMONIC_LEAK_FLOOR: f64 = 0.015;
/// Fixed-mode tracking range around nominal (excludes G1 = 49.00 Hz while
/// keeping 49.5..50.5 Hz and 0.6 Hz steps inside).
const TRACK_RANGE_HZ: f64 = 0.75;
/// Auto-mode detection range around 50 or 60 Hz.
const DETECT_RANGE_HZ: f64 = 0.54;
/// Consecutive blocks required for automatic mode to engage (0.90 s).
const DETECT_ON_BLOCKS: usize = 45;
/// Consecutive blocks without hum before automatic mode releases (1.80 s).
const DETECT_OFF_BLOCKS: usize = 90;
/// Period over which `bank_time` wraps with exact integer cycles at 0.01 Hz.
const BANK_WRAP_SECONDS: f64 = 100.0;

/// Tracked frequency offsets (all exact multiples of 0.01 Hz):
/// indices 0..2 are low out-of-band guards (-1.25, -0.96),
/// indices 2..27 are the 25 fine tracking bins (-0.72..+0.72 step 0.06 Hz),
/// indices 27..29 are high out-of-band guards (+0.96, +1.25).
const FINE_START: usize = 2;
const FINE_LEN: usize = 25;
const FINE_END: usize = FINE_START + FINE_LEN;
/// Interior Auto bins: indices 5..22 cover -0.54..+0.54 Hz.
const AUTO_START: usize = 5;
const AUTO_END: usize = 22;
const FINE_STEP_HZ: f64 = 0.06;

const DFS_ALL: [f64; 29] = [
    -1.25, -0.96, -0.72, -0.66, -0.60, -0.54, -0.48, -0.42, -0.36, -0.30, -0.24, -0.18, -0.12,
    -0.06, 0.00, 0.06, 0.12, 0.18, 0.24, 0.30, 0.36, 0.42, 0.48, 0.54, 0.60, 0.66, 0.72, 0.96,
    1.25,
];

/// Sideband offsets around each harmonic so 2 Hz periodic kick/beat lines
/// raise the background floor instead of triggering false detections.
const BG_DFS: [f64; 8] = [-3.0, -2.5, -2.0, -1.5, 1.5, 2.0, 2.5, 3.0];

/// Mains fundamental setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Mains {
    /// Wait for a hum at 50 or 60 Hz, follow it, and release if a tone stops.
    Auto,
    /// 50 Hz nominal, tracking 49.25 to 50.75 Hz.
    Hz50,
    /// 60 Hz nominal, tracking 59.25 to 60.75 Hz.
    Hz60,
}

/// Settings for [`Dehum`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DehumParams {
    /// 50 Hz, 60 Hz, or automatic detection.
    pub mains: Mains,
    /// Number of notches including the fundamental, `1..=48`.
    pub harmonics: usize,
    /// -3 dB width of every notch in hertz, `0.25..=20`, at full depth.
    pub width_hz: f32,
    /// Reduction at each notch centre in decibels, `0..=60`.
    pub depth_db: f32,
}

impl Default for DehumParams {
    fn default() -> Self {
        Self {
            mains: Mains::Auto,
            harmonics: 16,
            width_hz: 1.0,
            depth_db: 48.0,
        }
    }
}

/// A notch with zeros on the unit circle: `b0 (1 + z^-2) + c z^-1` over
/// `1 + c z^-1 + r z^-2`.
#[derive(Clone, Copy, PartialEq)]
struct Coeff {
    b0: f64,
    c: f64,
    r: f64,
}

impl Coeff {
    fn notch(freq: f64, width: f64, sample_rate: f64) -> Self {
        let w = TAU * freq / sample_rate;
        let alpha = (0.5 * TAU * width / sample_rate).tan();
        let inv = 1.0 / (1.0 + alpha);
        Self {
            b0: inv,
            c: -2.0 * w.cos() * inv,
            r: (1.0 - alpha) * inv,
        }
    }
}

/// One notch and its share of the signal: `x + mix (notch(x) - x)`, which is
/// a cut of `1 - mix` at the centre and nothing at all at `mix == 0`.
#[derive(Clone, Copy)]
struct Section {
    coeff: Coeff,
    target: Coeff,
    mix: f64,
    mix_target: f64,
    /// Fundamental the notch is placed for.
    fundamental: f64,
    ramping: bool,
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

impl Section {
    const IDLE: Self = {
        let zero = Coeff {
            b0: 0.0,
            c: 0.0,
            r: 0.0,
        };
        Self {
            coeff: zero,
            target: zero,
            mix: 0.0,
            mix_target: 0.0,
            fundamental: 0.0,
            ramping: false,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    };

    /// Moves the notch, or switches it off with `None`. A notch that was off
    /// starts at its place with empty state and fades in. `false`: it has to
    /// fade out before it can go there, so ask again.
    fn aim(&mut self, fundamental: f64, notch: Option<Coeff>, mix: f64) -> bool {
        let Some(target) = notch else {
            self.mix_target = 0.0;
            self.ramping = self.mix != 0.0;
            return true;
        };
        if self.mix == 0.0 {
            *self = Self {
                coeff: target,
                target,
                mix: 0.0,
                mix_target: mix,
                fundamental,
                ramping: mix != 0.0,
                ..Self::IDLE
            };
            return true;
        }
        if (fundamental - self.fundamental).abs() > MAX_GLIDE_HZ {
            self.mix_target = 0.0;
            self.ramping = true;
            return false;
        }
        self.fundamental = fundamental;
        if self.target != target || self.mix_target != mix {
            self.target = target;
            self.mix_target = mix;
            self.ramping = true;
        }
        true
    }

    #[inline]
    fn tick(&mut self, x: f64, glide: f64) -> f64 {
        if self.mix == 0.0 && !self.ramping {
            return x;
        }
        if self.ramping {
            let c = &mut self.coeff;
            c.b0 += glide * (self.target.b0 - c.b0);
            c.c += glide * (self.target.c - c.c);
            c.r += glide * (self.target.r - c.r);
            self.mix += glide * (self.mix_target - self.mix);
            if (self.mix - self.mix_target).abs() < 1e-5 {
                self.mix = self.mix_target;
            }
            if self.mix == self.mix_target
                && (c.b0 - self.target.b0).abs() < 1e-11
                && (c.c - self.target.c).abs() < 1e-11
                && (c.r - self.target.r).abs() < 1e-11
            {
                *c = self.target;
                self.ramping = false;
            }
        }
        let c = self.coeff;
        let y = c.b0 * (x + self.x2) + c.c * (self.x1 - self.y1) - c.r * self.y2;
        if !y.is_finite() {
            *self = Self::IDLE;
            return x;
        }
        self.x2 = self.x1;
        self.x1 = flush(x);
        self.y2 = self.y1;
        self.y1 = flush(y);
        x + self.mix * (y - x)
    }
}

#[inline]
fn flush(x: f64) -> f64 {
    if x.abs() < 1e-30 { 0.0 } else { x }
}

#[derive(Clone, Copy)]
struct Cpx {
    re: f64,
    im: f64,
}

impl Cpx {
    const ZERO: Self = Self { re: 0.0, im: 0.0 };
}

#[derive(Clone, Copy)]
struct ToneReading {
    freq_hz: f64,
    notch_hz: f64,
    snr: f64,
    auto_on: bool,
    auto_keep: bool,
}

#[derive(Clone, Copy)]
struct Harm {
    p1: Cpx,
    p2: Cpx,
    c1: [Cpx; 29],
    c2: [Cpx; 29],
    bg1: [Cpx; 8],
    bg2: [Cpx; 8],
}

impl Harm {
    const ZERO: Self = Self {
        p1: Cpx::ZERO,
        p2: Cpx::ZERO,
        c1: [Cpx::ZERO; 29],
        c2: [Cpx::ZERO; 29],
        bg1: [Cpx::ZERO; 8],
        bg2: [Cpx::ZERO; 8],
    };
}

/// Quadrature demodulator for harmonics 1..=4 of a nominal mains frequency (50 or
/// 60 Hz), combining a multi-harmonic coherent bank and a fast 1-harmonic FLL.
struct Tone {
    nominal_hz: f64,
    lp_bank: f64,
    lp_fast: f64,
    g_bank: f64,
    g_ripple: f64,
    g_ema: f64,
    g_vel: f64,
    lead_out: f64,
    lead_notch: f64,
    block_len: usize,
    block_left: usize,
    dt: f64,
    bank_time: f64,
    phase: f64,
    osc_cos: f64,
    osc_sin: f64,
    step_cos: f64,
    step_sin: f64,
    // 4-pole fast LPF states for k=1
    fast: [Cpx; 4],
    prev_fast: Cpx,
    mean1: f64,
    dev1: f64,
    df_fast: f64,
    vel_hz_s: f64,
    held_df: f64,
    held_vel: f64,
    harm: [Harm; 4],
}

impl Tone {
    fn new(nominal_hz: f64, sample_rate: f64) -> Self {
        let block_len = (BLOCK_SECONDS * sample_rate).round().max(1.0) as usize;
        let dt = block_len as f64 / sample_rate;
        let (step_sin, step_cos) = (TAU * nominal_hz / sample_rate).sin_cos();
        let lead_out = 4.0 / (TAU * FAST_LP_HZ) + FAST_EMA_SECONDS + 0.5 * dt;
        Self {
            nominal_hz,
            lp_bank: 1.0 - (-TAU * BANK_LP_HZ / sample_rate).exp(),
            lp_fast: 1.0 - (-TAU * FAST_LP_HZ / sample_rate).exp(),
            g_bank: 1.0 - (-dt / BANK_TAU_SECONDS).exp(),
            g_ripple: 1.0 - (-dt / RIPPLE_TAU_SECONDS).exp(),
            g_ema: 1.0 - (-dt / FAST_EMA_SECONDS).exp(),
            g_vel: 1.0 - (-dt / VEL_TAU_SECONDS).exp(),
            lead_out,
            lead_notch: lead_out + GLIDE_SECONDS,
            block_len,
            block_left: block_len,
            dt,
            bank_time: 0.0,
            phase: 0.0,
            osc_cos: 1.0,
            osc_sin: 0.0,
            step_cos,
            step_sin,
            fast: [Cpx::ZERO; 4],
            prev_fast: Cpx::ZERO,
            mean1: 0.0,
            dev1: 0.0,
            df_fast: 0.0,
            vel_hz_s: 0.0,
            held_df: 0.0,
            held_vel: 0.0,
            harm: [Harm::ZERO; 4],
        }
    }

    #[inline]
    fn tick(&mut self, x: f64) -> Option<ToneReading> {
        let c1 = self.osc_cos;
        let s1 = self.osc_sin;

        // 4-pole fast demodulator on fundamental k=1
        let mut in_re = x * c1;
        let mut in_im = -x * s1;
        for stage in &mut self.fast {
            stage.re += self.lp_fast * (in_re - stage.re);
            stage.im += self.lp_fast * (in_im - stage.im);
            in_re = stage.re;
            in_im = stage.im;
        }

        // 2-pole bank demodulators on harmonics k=1..=4 via angle recurrence
        let mut ck = c1;
        let mut sk = s1;
        for h in &mut self.harm {
            h.p1.re += self.lp_bank * (x * ck - h.p1.re);
            h.p1.im += self.lp_bank * (-x * sk - h.p1.im);
            h.p2.re += self.lp_bank * (h.p1.re - h.p2.re);
            h.p2.im += self.lp_bank * (h.p1.im - h.p2.im);
            let next_c = ck * c1 - sk * s1;
            let next_s = sk * c1 + ck * s1;
            ck = next_c;
            sk = next_s;
        }

        // Advance oscillator by recurrence; resync from phase once per block
        let next_cos = c1 * self.step_cos - s1 * self.step_sin;
        let next_sin = s1 * self.step_cos + c1 * self.step_sin;
        self.osc_cos = next_cos;
        self.osc_sin = next_sin;

        self.block_left -= 1;
        if self.block_left > 0 {
            return None;
        }
        self.block_left = self.block_len;
        self.phase = (self.phase + TAU * self.nominal_hz * self.dt).rem_euclid(TAU);
        (self.osc_sin, self.osc_cos) = self.phase.sin_cos();

        self.bank_time += self.dt;
        if self.bank_time >= BANK_WRAP_SECONDS {
            self.bank_time -= BANK_WRAP_SECONDS;
        }
        Some(self.finish_block())
    }

    fn finish_block(&mut self) -> ToneReading {
        for stage in &mut self.fast {
            stage.re = flush(stage.re);
            stage.im = flush(stage.im);
        }

        let fi = 2.0 * self.fast[3].re;
        let fq = 2.0 * self.fast[3].im;
        let amp1 = fi.hypot(fq);
        self.mean1 = flush(self.mean1 + self.g_ripple * (amp1 - self.mean1));
        self.dev1 = flush(self.dev1 + self.g_ripple * ((amp1 - self.mean1).abs() - self.dev1));
        let rip1 = if amp1 > FLOOR && self.mean1 > 0.0 {
            self.dev1 / self.mean1
        } else {
            f64::INFINITY
        };

        let dot = self.prev_fast.re * fi + self.prev_fast.im * fq;
        let cross = self.prev_fast.re * fq - self.prev_fast.im * fi;
        self.prev_fast = Cpx { re: fi, im: fq };
        let inst1 = if dot * dot + cross * cross > 1e-20 {
            cross.atan2(dot) / (TAU * self.dt)
        } else {
            99.0
        };

        let mut raw_scores = [0.0_f64; 29];
        let mut cap_scores = [0.0_f64; 29];
        let mut h_snrs = [[0.0_f64; 29]; 4];
        let mut bg1 = BG_FLOOR;

        for (idx, (harm, row)) in self.harm.iter_mut().zip(&mut h_snrs).enumerate() {
            harm.p1.re = flush(harm.p1.re);
            harm.p1.im = flush(harm.p1.im);
            harm.p2.re = flush(harm.p2.re);
            harm.p2.im = flush(harm.p2.im);

            let k = (idx + 1) as f64;
            let zr = 2.0 * harm.p2.re;
            let zi = 2.0 * harm.p2.im;

            for ((&df, e1), e2) in DFS_ALL.iter().zip(&mut harm.c1).zip(&mut harm.c2) {
                let (sa, ca) = (TAU * k * df * self.bank_time).sin_cos();
                let r = zr * ca + zi * sa;
                let im = zi * ca - zr * sa;
                e1.re = flush(e1.re + self.g_bank * (r - e1.re));
                e1.im = flush(e1.im + self.g_bank * (im - e1.im));
                e2.re = flush(e2.re + self.g_bank * (e1.re - e2.re));
                e2.im = flush(e2.im + self.g_bank * (e1.im - e2.im));
            }

            let mut bg_sq = 0.0_f64;
            for ((&df, e1), e2) in BG_DFS.iter().zip(&mut harm.bg1).zip(&mut harm.bg2) {
                let (sa, ca) = (TAU * k * df * self.bank_time).sin_cos();
                let r = zr * ca + zi * sa;
                let im = zi * ca - zr * sa;
                e1.re = flush(e1.re + self.g_bank * (r - e1.re));
                e1.im = flush(e1.im + self.g_bank * (im - e1.im));
                e2.re = flush(e2.re + self.g_bank * (e1.re - e2.re));
                e2.im = flush(e2.im + self.g_bank * (e1.im - e2.im));
                bg_sq += e2.re * e2.re + e2.im * e2.im;
            }
            let base_bg = (bg_sq / BG_DFS.len() as f64).sqrt().max(BG_FLOOR);
            let bg = if idx > 0 {
                base_bg.max(HARMONIC_LEAK_FLOOR * amp1)
            } else {
                bg1 = base_bg;
                base_bg
            };

            for ((c, sv_slot), (raw, cap)) in harm
                .c2
                .iter()
                .zip(row.iter_mut())
                .zip(raw_scores.iter_mut().zip(&mut cap_scores))
            {
                let sv = c.re.hypot(c.im) / bg;
                *sv_slot = sv;
                *raw += sv * sv;
                let capped = sv.min(25.0);
                *cap += capped * capped;
            }
        }

        // Locate spectral peaks from uncapped SNR^2 so strong tones never flatten.
        let best_all = argmax(&raw_scores);
        let best_fine = FINE_START + argmax(&raw_scores[FINE_START..FINE_END]);
        let best_auto = AUTO_START + argmax(&raw_scores[AUTO_START..AUTO_END]);

        // Only consider fine tracking if peak across the wider band stays in range.
        let out_of_range = !(FINE_START..FINE_END).contains(&best_all);
        let m1_best = self.harm[0].c2[best_fine]
            .re
            .hypot(self.harm[0].c2[best_fine].im);
        let fast_clean = !out_of_range
            && rip1 < 0.02
            && inst1.abs() <= TRACK_RANGE_HZ + 0.03
            && amp1 > FLOOR
            && m1_best > 3.5 * bg1;

        if inst1.abs() <= TRACK_RANGE_HZ + 0.05 && rip1 < 0.15 && amp1 > FLOOR {
            let prev_df = self.df_fast;
            self.df_fast += self.g_ema * (inst1 - self.df_fast);
            let diff = (inst1 - self.df_fast).abs();
            if diff > 0.12 {
                self.vel_hz_s = 0.0;
            } else if diff < 0.035 {
                let iv = ((self.df_fast - prev_df) / self.dt).clamp(-1.5, 1.5);
                self.vel_hz_s += self.g_vel * (iv - self.vel_hz_s);
            }
        }

        let mut f_bank = DFS_ALL[best_fine];
        if best_fine > FINE_START && best_fine + 1 < FINE_END {
            let ym = raw_scores[best_fine - 1].sqrt();
            let y0 = raw_scores[best_fine].sqrt();
            let yp = raw_scores[best_fine + 1].sqrt();
            let den = ym - 2.0 * y0 + yp;
            if den.abs() > 1e-12 {
                f_bank += 0.5 * (ym - yp) / den * FINE_STEP_HZ;
            }
        }
        f_bank = f_bank.clamp(-TRACK_RANGE_HZ, TRACK_RANGE_HZ);

        if fast_clean {
            self.held_df = self.df_fast.clamp(-TRACK_RANGE_HZ, TRACK_RANGE_HZ);
            self.held_vel = self.vel_hz_s;
        } else if !out_of_range && cap_scores[best_fine].sqrt() >= 10.0 {
            self.held_df = f_bank;
            self.held_vel = 0.0;
        }

        let auto_in_band = (AUTO_START..AUTO_END).contains(&best_all)
            && f_bank.abs() <= DETECT_RANGE_HZ + 0.02;
        let mut comb_cnt = 0_usize;
        for row in &h_snrs {
            if row[best_auto] >= 2.2 {
                comb_cnt += 1;
            }
        }
        let tot_snr = cap_scores[best_auto].sqrt();
        let snr1 = h_snrs[0][best_auto];
        let pure_1h = snr1 >= 8.0 && rip1 < 0.12 && amp1 > FLOOR;
        let auto_on = auto_in_band && ((comb_cnt >= 2 && tot_snr >= 9.5) || pure_1h);
        let auto_keep =
            auto_in_band && (tot_snr >= 7.0 || (snr1 >= 5.0 && rip1 < 0.15 && amp1 > FLOOR));

        let out_df = (self.held_df + self.lead_out * self.held_vel).clamp(-TRACK_RANGE_HZ, TRACK_RANGE_HZ);
        let notch_df = (self.held_df + self.lead_notch * self.held_vel).clamp(-TRACK_RANGE_HZ, TRACK_RANGE_HZ);

        ToneReading {
            freq_hz: self.nominal_hz + out_df,
            notch_hz: self.nominal_hz + notch_df,
            snr: tot_snr,
            auto_on,
            auto_keep,
        }
    }
}

fn argmax(xs: &[f64]) -> usize {
    let mut best_i = 0;
    let mut best_v = f64::NEG_INFINITY;
    for (i, &v) in xs.iter().enumerate() {
        if v > best_v {
            best_v = v;
            best_i = i;
        }
    }
    best_i
}

#[derive(Clone, Copy)]
struct ChannelVote {
    seen: bool,
    r50: ToneReading,
    r60: ToneReading,
}

impl Default for ChannelVote {
    fn default() -> Self {
        Self {
            seen: false,
            r50: ToneReading {
                freq_hz: 50.0,
                notch_hz: 50.0,
                snr: 0.0,
                auto_on: false,
                auto_keep: false,
            },
            r60: ToneReading {
                freq_hz: 60.0,
                notch_hz: 60.0,
                snr: 0.0,
                auto_on: false,
                auto_keep: false,
            },
        }
    }
}

/// Shared mains selection across all channels so stereo images stay locked together.
struct SharedTracker {
    mode: Mains,
    selected: Option<usize>,
    on_cnt: [usize; 2],
    off_cnt: usize,
    block_idx: u64,
    freq_hz: [f64; 2],
    notch_hz: [f64; 2],
}

impl SharedTracker {
    fn new(mode: Mains) -> Self {
        let mut s = Self {
            mode,
            selected: None,
            on_cnt: [0; 2],
            off_cnt: 0,
            block_idx: 0,
            freq_hz: [50.0, 60.0],
            notch_hz: [50.0, 60.0],
        };
        s.configure(mode);
        s
    }

    fn configure(&mut self, mode: Mains) {
        self.mode = mode;
        self.on_cnt = [0; 2];
        self.off_cnt = 0;
        self.block_idx = 0;
        self.freq_hz = [50.0, 60.0];
        self.notch_hz = [50.0, 60.0];
        self.selected = match mode {
            Mains::Hz50 => Some(0),
            Mains::Hz60 => Some(1),
            Mains::Auto => None,
        };
    }

    fn update(&mut self, votes: &[ChannelVote], ch_block_idx: u64) {
        // Combine per-channel tracker evidence across all active channels
        let mut snr = [0.0_f64; 2];
        let mut on = [false; 2];
        let mut keep = [false; 2];
        let mut best_snr = [-1.0_f64; 2];

        for v in votes.iter().filter(|v| v.seen) {
            for (m, r) in [v.r50, v.r60].into_iter().enumerate() {
                if r.snr > snr[m] {
                    snr[m] = r.snr;
                }
                if r.auto_on {
                    on[m] = true;
                }
                if r.auto_keep {
                    keep[m] = true;
                }
                if r.snr > best_snr[m] {
                    best_snr[m] = r.snr;
                    self.freq_hz[m] = r.freq_hz;
                    self.notch_hz[m] = r.notch_hz;
                }
            }
        }

        if self.mode != Mains::Auto || ch_block_idx <= self.block_idx {
            return;
        }
        self.block_idx = ch_block_idx;

        if let Some(i) = self.selected {
            if keep[i] {
                self.off_cnt = 0;
            } else {
                self.off_cnt += 1;
                if self.off_cnt >= DETECT_OFF_BLOCKS {
                    self.selected = None;
                    self.on_cnt = [0; 2];
                    self.off_cnt = 0;
                }
            }
        } else {
            let p0 = on[0] && snr[0] > 1.3 * snr[1];
            let p1 = on[1] && snr[1] > 1.3 * snr[0];
            self.on_cnt[0] = if p0 { self.on_cnt[0] + 1 } else { 0 };
            self.on_cnt[1] = if p1 { self.on_cnt[1] + 1 } else { 0 };
            if self.on_cnt[0] >= DETECT_ON_BLOCKS {
                self.selected = Some(0);
                self.off_cnt = 0;
            } else if self.on_cnt[1] >= DETECT_ON_BLOCKS {
                self.selected = Some(1);
                self.off_cnt = 0;
            }
        }
    }

    fn output_hz(&self) -> Option<f64> {
        self.selected.map(|i| self.freq_hz[i])
    }

    fn notch_hz(&self) -> f64 {
        self.selected.map_or(0.0, |i| self.notch_hz[i])
    }

    fn detected(&self) -> Option<Mains> {
        self.selected
            .map(|i| if i == 0 { Mains::Hz50 } else { Mains::Hz60 })
    }
}

struct Channel {
    tones: [Tone; 2],
    vote: ChannelVote,
    block_idx: u64,
    sections: Vec<Section>,
    sample_rate: f64,
    glide: f64,
    control_left: usize,
    active_until: usize,
    /// Fundamental the notch targets were computed for; NaN forces them anew.
    aimed_hz: f64,
    /// Fault switches of the exact-bit tests' negative controls.
    #[cfg(test)]
    fault: u8,
}

impl Channel {
    fn new(sample_rate: f64) -> Self {
        Self {
            tones: [Tone::new(50.0, sample_rate), Tone::new(60.0, sample_rate)],
            vote: ChannelVote::default(),
            block_idx: 0,
            sections: vec![Section::IDLE; MAX_HUM_HARMONICS],
            sample_rate,
            glide: 1.0 - (-1.0 / (GLIDE_SECONDS * sample_rate)).exp(),
            control_left: 0,
            active_until: 0,
            aimed_hz: f64::NAN,
            #[cfg(test)]
            fault: 0,
        }
    }

    fn reset_tones(&mut self) {
        self.tones = [
            Tone::new(50.0, self.sample_rate),
            Tone::new(60.0, self.sample_rate),
        ];
        self.vote = ChannelVote::default();
        self.block_idx = 0;
    }

    fn retune(&mut self) {
        self.control_left = 0;
        self.aimed_hz = f64::NAN;
    }

    fn aim(&mut self, fundamental: f64, params: DehumParams) {
        let mut any_fading = false;
        let mut active_end = 0_usize;
        if fundamental != self.aimed_hz {
            self.aimed_hz = fundamental;
            let mix = 1.0 - 10.0_f64.powf(-f64::from(params.depth_db) / 20.0);
            let width = f64::from(params.width_hz);
            for (k, section) in self.sections.iter_mut().enumerate() {
                let freq = fundamental * (k + 1) as f64;
                let on = k < params.harmonics && freq > 0.0 && freq < 0.45 * self.sample_rate;
                let notch = on.then(|| Coeff::notch(freq, width, self.sample_rate));
                if !section.aim(fundamental, notch, mix) {
                    self.aimed_hz = f64::NAN;
                }
                if section.mix != 0.0 || section.ramping {
                    active_end = k + 1;
                    if section.mix_target == 0.0 && section.ramping {
                        any_fading = true;
                    }
                }
            }
            if any_fading {
                self.aimed_hz = f64::NAN;
            }
            self.active_until = active_end;
        }
    }

    fn reset(&mut self) {
        self.reset_tones();
        self.sections.fill(Section::IDLE);
        self.active_until = 0;
        self.retune();
    }

    /// One sample through the cascade, section after section: the schedule
    /// that defines the output.
    #[inline]
    fn tick_sections(&mut self, dry: f64) -> f32 {
        let mut y = dry;
        let active = self.active_until.min(self.sections.len());
        let glide = self.glide;
        for section in &mut self.sections[..active] {
            y = section.tick(y, glide);
        }
        let out = flush(y) as f32;
        if out.is_finite() {
            out
        } else {
            self.sections.fill(Section::IDLE);
            self.active_until = 0;
            self.aimed_hz = f64::NAN;
            0.0
        }
    }

    /// Runs one control segment (no retargeting inside, at most
    /// `CONTROL_INTERVAL` samples) through the cascade, section-major: four
    /// neighbouring sections advance together, each one sample behind the one
    /// before it. An output that is not finite resets every section in the
    /// middle of a segment, which this schedule cannot follow, so that segment
    /// is taken back and run again sample by sample.
    fn run_segment(&mut self, dry: &[f64], out: &mut [f32]) {
        let len = dry.len().min(out.len()).min(CONTROL_INTERVAL);
        let active = self.active_until.min(self.sections.len());
        let glide = self.glide;
        let mut saved = [Section::IDLE; MAX_HUM_HARMONICS];
        saved[..active].copy_from_slice(&self.sections[..active]);
        let mut y = [0.0_f64; CONTROL_INTERVAL];
        y[..len].copy_from_slice(&dry[..len]);

        let mut quads = self.sections[..active].chunks_exact_mut(4);
        for quad in &mut quads {
            if let [a, b, c, d] = quad {
                let (mut ab, mut bc, mut cd) = (0.0, 0.0, 0.0);
                for n in 0..len + 3 {
                    if n >= 3 {
                        y[n - 3] = d.tick(cd, glide);
                    }
                    if (2..len + 2).contains(&n) {
                        cd = c.tick(bc, glide);
                    }
                    if (1..len + 1).contains(&n) {
                        bc = b.tick(ab, glide);
                    }
                    if n < len {
                        ab = a.tick(y[n], glide);
                    }
                }
            }
        }
        for section in quads.into_remainder() {
            for v in &mut y[..len] {
                *v = section.tick(*v, glide);
            }
        }

        let mut finite = true;
        for (o, v) in out.iter_mut().zip(&y[..len]) {
            *o = flush(*v) as f32;
            finite &= o.is_finite();
        }
        #[cfg(test)]
        if self.fault & 1 != 0 && len > 5 {
            out[5] = f32::from_bits(out[5].to_bits() ^ 1);
        }
        #[cfg(test)]
        if self.fault & 2 != 0 {
            finite = true;
        }
        if !finite {
            self.sections[..active].copy_from_slice(&saved[..active]);
            for (o, d) in out.iter_mut().zip(&dry[..len]) {
                *o = self.tick_sections(*d);
            }
        }
    }
}

/// A zero-latency mains hum and buzz remover.
///
/// One instance handles any number of channels, with per-channel notch state
/// and a shared 50/60 Hz fundamental tracker decision. Use [`Dehum::process_all`]
/// for a multi-channel block, [`Dehum::process_in_place`] for one channel, or
/// [`Dehum::tick`] sample by sample.
///
/// # Example
///
/// ```
/// use openplugin_dsp::{Dehum, DehumParams, Mains};
///
/// let mut dehum = Dehum::new(48_000.0, 1);
/// dehum.set_params(DehumParams { mains: Mains::Hz60, harmonics: 12, ..DehumParams::default() });
/// let mut block = vec![0.0_f32; 96_000];
/// for (n, s) in block.iter_mut().enumerate() {
///     *s = (2.0 * std::f32::consts::PI * 60.0 * n as f32 / 48_000.0).sin();
/// }
/// dehum.process_in_place(0, &mut block);
/// let rms = (block[72_000..].iter().map(|x| x * x).sum::<f32>() / 24_000.0).sqrt();
/// assert!(rms < 0.01);
/// assert_eq!(dehum.latency(), 0);
/// ```
pub struct Dehum {
    params: DehumParams,
    tracker: SharedTracker,
    channels: Vec<Channel>,
    votes: Vec<ChannelVote>,
}

impl Dehum {
    /// Allocates a processor at `sample_rate` for `channels` (at least one).
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        let sample_rate = if sample_rate.is_finite() && sample_rate >= 1000.0 {
            f64::from(sample_rate)
        } else {
            48_000.0
        };
        let n_ch = channels.max(1);
        let params = DehumParams::default();
        Self {
            params,
            tracker: SharedTracker::new(params.mains),
            channels: (0..n_ch).map(|_| Channel::new(sample_rate)).collect(),
            votes: vec![ChannelVote::default(); n_ch],
        }
    }

    /// The settings in use, after clamping.
    pub fn params(&self) -> DehumParams {
        self.params
    }

    /// Changes settings. Non-finite width or depth is ignored; the others are
    /// clamped to their documented ranges. A change of `mains` restarts the
    /// tracker. Realtime-safe.
    pub fn set_params(&mut self, params: DehumParams) {
        let old = self.params;
        let finite = |value: f32, fallback: f32| if value.is_finite() { value } else { fallback };
        let params = DehumParams {
            mains: params.mains,
            harmonics: params.harmonics.clamp(1, MAX_HUM_HARMONICS),
            width_hz: finite(params.width_hz, old.width_hz)
                .clamp(MIN_HUM_WIDTH_HZ, MAX_HUM_WIDTH_HZ),
            depth_db: finite(params.depth_db, old.depth_db).clamp(0.0, MAX_HUM_DEPTH_DB),
        };
        if params == old {
            return;
        }
        self.params = params;
        if params.mains != old.mains {
            self.tracker.configure(params.mains);
            for ch in &mut self.channels {
                ch.reset_tones();
            }
            self.votes.fill(ChannelVote::default());
        }
        for channel in &mut self.channels {
            channel.retune();
        }
    }

    /// Clears filter and tracker state, keeps the settings. Realtime-safe.
    pub fn reset(&mut self) {
        self.tracker.configure(self.params.mains);
        for channel in &mut self.channels {
            channel.reset();
        }
        self.votes.fill(ChannelVote::default());
    }

    /// Latency in samples: zero, because there is no look-ahead.
    pub fn latency(&self) -> usize {
        0
    }

    /// Channel count.
    pub fn channels(&self) -> usize {
        self.channels.len()
    }

    /// The tracked fundamental in hertz, or zero while automatic mode is still
    /// searching. Returns zero for a channel that does not exist.
    pub fn tracked_hz(&self, channel: usize) -> f32 {
        if channel < self.channels.len() {
            self.tracker.output_hz().unwrap_or(0.0) as f32
        } else {
            0.0
        }
    }

    /// The mains setting in force on `channel`: `Some(Hz50)` or `Some(Hz60)`.
    /// In fixed mode this is the setting; in automatic mode it is `None` until
    /// a hum is found.
    pub fn detected_mains(&self, channel: usize) -> Option<Mains> {
        if channel < self.channels.len() {
            self.tracker.detected()
        } else {
            None
        }
    }

    /// Gives one sample of `channel` to its detector tones and a finished
    /// measurement block to the shared tracker. Reads no notch state, and no
    /// notch reads the tracker between two control points.
    #[inline]
    fn track(
        tracker: &mut SharedTracker,
        votes: &mut [ChannelVote],
        c: &mut Channel,
        channel: usize,
        dry: f64,
    ) {
        let (r50, r60) = match tracker.mode {
            Mains::Hz50 => (c.tones[0].tick(dry), None),
            Mains::Hz60 => (None, c.tones[1].tick(dry)),
            Mains::Auto => (c.tones[0].tick(dry), c.tones[1].tick(dry)),
        };
        if r50.is_some() || r60.is_some() {
            c.vote.seen = true;
            c.block_idx += 1;
            if let Some(v50) = r50 {
                c.vote.r50 = v50;
            }
            if let Some(v60) = r60 {
                c.vote.r60 = v60;
            }
            if let Some(slot) = votes.get_mut(channel) {
                *slot = c.vote;
            }
            tracker.update(votes, c.block_idx);
        }
    }

    #[inline]
    fn tick_channel(&mut self, channel: usize, x: f32) -> f32 {
        let Some(c) = self.channels.get_mut(channel) else {
            return x;
        };
        if c.control_left == 0 {
            c.aim(self.tracker.notch_hz(), self.params);
            c.control_left = CONTROL_INTERVAL;
        }
        c.control_left -= 1;

        let dry = if x.is_finite() { f64::from(x) } else { 0.0 };
        Self::track(&mut self.tracker, &mut self.votes, c, channel, dry);
        c.tick_sections(dry)
    }

    /// Processes one channel block in place. Out-of-range channels pass through
    /// untouched. No allocation.
    pub fn process_in_place(&mut self, channel: usize, buffer: &mut [f32]) {
        let Some(c) = self.channels.get_mut(channel) else {
            return;
        };
        let mut dry = [0.0_f64; CONTROL_INTERVAL];
        let mut done = 0;
        while done < buffer.len() {
            if c.control_left == 0 {
                c.aim(self.tracker.notch_hz(), self.params);
                c.control_left = CONTROL_INTERVAL;
            }
            let len = c.control_left.min(buffer.len() - done);
            c.control_left -= len;
            let segment = &mut buffer[done..done + len];
            for (d, x) in dry.iter_mut().zip(segment.iter()) {
                *d = if x.is_finite() { f64::from(*x) } else { 0.0 };
                Self::track(&mut self.tracker, &mut self.votes, c, channel, *d);
            }
            c.run_segment(&dry[..len], segment);
            done += len;
        }
    }

    /// Copies `input` to `output` and processes it in place. The shorter length
    /// is used; out-of-range channels copy input unchanged. No allocation.
    pub fn process(&mut self, channel: usize, input: &[f32], output: &mut [f32]) {
        let n = input.len().min(output.len());
        output[..n].copy_from_slice(&input[..n]);
        self.process_in_place(channel, &mut output[..n]);
    }

    /// Processes every channel of a planar block in place. All channels share one
    /// tracker decision while keeping independent notch state. No allocation.
    pub fn process_all(&mut self, io: &mut [&mut [f32]]) {
        for (channel, buffer) in io.iter_mut().enumerate().take(self.channels.len()) {
            self.process_in_place(channel, buffer);
        }
    }

    /// One sample in, one sample out. Out-of-range channels pass `x` through
    /// untouched. No allocation.
    pub fn tick(&mut self, channel: usize, x: f32) -> f32 {
        self.tick_channel(channel, x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameters_are_clamped_and_non_finite_values_keep_the_old_ones() {
        let mut d = Dehum::new(48_000.0, 1);
        d.set_params(DehumParams {
            mains: Mains::Hz50,
            harmonics: 999,
            width_hz: f32::NAN,
            depth_db: f32::INFINITY,
        });
        let p = d.params();
        assert_eq!(p.harmonics, MAX_HUM_HARMONICS);
        assert_eq!(p.width_hz, 1.0);
        assert_eq!(p.depth_db, 48.0);
        d.set_params(DehumParams {
            width_hz: 0.0,
            depth_db: -1.0,
            ..p
        });
        assert_eq!(d.params().width_hz, MIN_HUM_WIDTH_HZ);
        assert_eq!(d.params().depth_db, 0.0);
    }

    #[test]
    fn fixed_mode_finds_the_nominal_frequency() {
        let mut d = Dehum::new(48_000.0, 1);
        d.set_params(DehumParams {
            mains: Mains::Hz60,
            ..DehumParams::default()
        });
        assert_eq!(d.detected_mains(0), Some(Mains::Hz60));
        assert!((d.tracked_hz(0) - 60.0).abs() < 1e-6);
    }

    #[test]
    fn non_finite_input_does_not_poison_the_filter() {
        let mut d = Dehum::new(48_000.0, 1);
        d.set_params(DehumParams {
            mains: Mains::Hz50,
            ..DehumParams::default()
        });
        let mut block = [0.0_f32; 512];
        for (n, sample) in block.iter_mut().enumerate() {
            *sample = (2.0 * std::f32::consts::PI * 50.0 * n as f32 / 48_000.0).sin();
        }
        d.process_in_place(0, &mut block);
        block[10] = f32::NAN;
        block[11] = f32::INFINITY;
        d.process_in_place(0, &mut block);
        // A 1 Hz notch rings down by 27 dB a second.
        let mut tail = vec![0.0_f32; 240_000];
        d.process_in_place(0, &mut tail);
        assert!(tail.iter().all(|x| x.is_finite()));
        assert!(tail[239_999].abs() < 1e-6);
    }
}
