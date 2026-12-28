//! Rebuilds `data/ku100.bin`, `data/kemar.bin`, `data/ku100_hoa.bin` and
//! `data/kemar_hoa.bin` from the SADIE II WAV files.
//!
//! Usage: `cargo run --release -p openplugin-binaural --example build_data -- <SADIE2_ROOT>`
//! where `<SADIE2_ROOT>` holds `D1/` and `D2/` from SADIE II. Output is written
//! beside `Cargo.toml`. Without an argument it prints this usage and exits.
//!
//! Speaker file layout (little endian, unchanged): `OPB1` (4 bytes), `taps`
//! (u16), `directions` (u16 = 18), then for each direction in `DIRECTIONS`
//! order, left-ear taps then right-ear taps as `taps` `f32` values each.
//! The 18 directions keep their exact cut (1 sample) and head gains, so
//! `ku100.bin` and `kemar.bin` rebuild byte for byte.
//!
//! Ambisonic file layout (little endian): `OPA1` (4 bytes), `taps` (u16 = 255),
//! `ref_count` (u16 = 8), then for `order` 1..=7 in order one section: `scale`
//! (`f32`), then for `ch` in `0..(order+1)^2` and `ear` in `0..2` (left then
//! right) `taps` `i16` values (`sample = i16 as f32 * scale`). At the end come
//! `ref_count` measured reference HRIRs in `REF_DIRECTIONS` order (left ear
//! then right ear, `taps` `f32` values each), cut and gained exactly like the
//! speaker responses, stored for low-frequency tests. Each file is < 300 kB.
//!
//! Virtual speakers: the 114 measured directions of `VIRTUAL_MEASURED`
//! (`src/ambi_dirs.rs`; azimuth anticlockwise, 90 degrees left).
//!
//! Decoder: magnitude least squares (MagLS), C. Schörkhuber, M. Zaunschirm and
//! R. Höldrich, "Binaural Rendering of Ambisonic Signals via Magnitude Least
//! Squares", Proc. DAGA 2018, pp. 339–342, eq. (9)–(12). Encoding is ACN/SN3D
//! (`Y_0 = 1`, ACN 1 = left `y`, ACN 2 = up `z`, ACN 3 = front `x`, SN3D factor
//! `sqrt((2 - delta_m0) (n-|m|)!/(n+|m|)!)`, Zotter & Frank 2019). For each ear,
//! `w` holds the `C` complex filter values at frequency bin `k` and `h` the `Q`
//! measured HRTF values at the measured virtual speaker directions. The cost
//! is `lambda ||Y w - h||^2 + (1 - lambda) || |Y w| - |h| ||^2` with `lambda`
//! from eq. (12): exact complex least squares `w = Y^+ h` below cut-on and
//! magnitude least squares above it, minimised by alternating least squares
//! (`p_q = (Y w)_q / |(Y w)_q|`, then `w = Y^+ (|h| p)` blended with `h` by
//! `lambda`) for 30 synchronous outer iterations, warm-started from `Y^+ h`.
//!
//! Cut-on chosen: centre 2 kHz, with `lambda = 1` for `f <= 1500 Hz` and a
//! smoothstep (`t^2 (3 - 2 t)`) transition to `lambda = 0` at `f >= 2500 Hz`.
//! Frequency grid is a 2048-point FFT at 48 kHz; Hermitian spectrum inverse-
//! transformed to real filters, windowed to the first `taps` (255) samples
//! with a 24-sample raised-cosine fade at the tail, and given a per-bin global
//! phase aligned to `w_ls` at the same bin (leaves `|Y w|` unchanged). Per-bin
//! global phase is aligned to the LS phase so impulse responses stay compact
//! and do not accumulate group-delay drift across bins.
//!
//! Level: MagLS alone already puts orders 2..7 within about 0.46 dB of FC, but
//! order 1 measured -0.89 / -0.96 dB (outside the 0.5 dB rule). A single scalar
//! front K-weighted loudness normalisation is therefore applied to every
//! order and head (`sqrt(E_FC_K / E_front_K)` using `KWeighting`, i.e. reference
//! loudness normalisation as in T. McKenzie, D. T. Murphy and G. Kearney,
//! "Diffuse-Field Equalisation of Binaural Ambisonic Rendering", *Applied
//! Sciences* 8(10):1956, 2018, applied to the front direction against FC).
//! Filters are then quantised to `i16` with one scale per order and head.

include!("../src/directions.rs");
include!("../src/ambi_dirs.rs");
include!("../src/ambi_math.rs");

use std::env;
use std::f64::consts::PI;
use std::fs;
use std::path::{Path, PathBuf};

use openplugin_dsp::samples::decode;
use openplugin_dsp::KWeighting;

const SOURCE_RATE: f64 = 48_000.0;
const TAIL_SAMPLES: usize = 48_000;

const MAGLS_NFFT: usize = 2048;
const MAGLS_F_LO: f64 = 1_500.0;
const MAGLS_F_HI: f64 = 2_500.0;
const MAGLS_CUT_ON_HZ: f64 = 2_000.0;
const MAGLS_OUTER_ITERS: usize = 30;
const TAIL_FADE: usize = 24;
const LOSS_FREQS: [f64; 4] = [500.0, 2_000.0, 4_000.0, 8_000.0];

fn wav_path(root: &Path, subject: &str, azimuth: i32, elevation: i32) -> PathBuf {
    root.join(subject).join(format!("{subject}_HRIR_WAV")).join("48K_24bit").join(format!("azi_{azimuth},0_ele_{elevation},0.wav"))
}

fn k_energy(signal: &[f32]) -> f64 {
    let mut k = KWeighting::new(SOURCE_RATE as f32);
    let mut energy = 0.0;
    for &s in signal {
        let y = k.process(s);
        energy += y * y;
    }
    for _ in 0..TAIL_SAMPLES {
        let y = k.process(0.0);
        energy += y * y;
    }
    energy
}

fn magnitude_db(response: &[f32], hz: f64) -> f64 {
    let w = 2.0 * std::f64::consts::PI * hz / SOURCE_RATE;
    let (mut re, mut im) = (0.0, 0.0);
    for (n, &s) in response.iter().enumerate() {
        let phase = w * n as f64;
        re += f64::from(s) * phase.cos();
        im -= f64::from(s) * phase.sin();
    }
    20.0 * (re * re + im * im).sqrt().max(1e-30).log10()
}

#[derive(Clone, Copy, Debug, Default)]
struct C64 {
    re: f64,
    im: f64,
}

impl C64 {
    fn new(re: f64, im: f64) -> Self {
        Self { re, im }
    }
    fn abs(self) -> f64 {
        self.re.hypot(self.im)
    }
    fn arg(self) -> f64 {
        self.im.atan2(self.re)
    }
    fn conj(self) -> Self {
        Self::new(self.re, -self.im)
    }
    fn exp_i(phi: f64) -> Self {
        Self::new(phi.cos(), phi.sin())
    }
    fn scale(self, s: f64) -> Self {
        Self::new(self.re * s, self.im * s)
    }
}

impl std::ops::Add for C64 {
    type Output = Self;
    fn add(self, o: Self) -> Self {
        Self::new(self.re + o.re, self.im + o.im)
    }
}

impl std::ops::Sub for C64 {
    type Output = Self;
    fn sub(self, o: Self) -> Self {
        Self::new(self.re - o.re, self.im - o.im)
    }
}

impl std::ops::Mul for C64 {
    type Output = Self;
    fn mul(self, o: Self) -> Self {
        Self::new(self.re * o.re - self.im * o.im, self.re * o.im + self.im * o.re)
    }
}

impl std::ops::Mul<C64> for f64 {
    type Output = C64;
    fn mul(self, o: C64) -> C64 {
        o.scale(self)
    }
}

impl std::ops::AddAssign for C64 {
    fn add_assign(&mut self, o: Self) {
        self.re += o.re;
        self.im += o.im;
    }
}

impl std::ops::MulAssign for C64 {
    fn mul_assign(&mut self, o: Self) {
        *self = *self * o;
    }
}

fn fft(a: &mut [C64], inv: bool) {
    let n = a.len();
    assert!(n.is_power_of_two());
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            a.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let ang = if inv { 2.0 * PI / len as f64 } else { -2.0 * PI / len as f64 };
        let wl = C64::exp_i(ang);
        for chunk in a.chunks_exact_mut(len) {
            let mut w = C64::new(1.0, 0.0);
            for k in 0..len / 2 {
                let u = chunk[k];
                let v = chunk[k + len / 2] * w;
                chunk[k] = u + v;
                chunk[k + len / 2] = u - v;
                w *= wl;
            }
        }
        len <<= 1;
    }
    if inv {
        for x in a.iter_mut() {
            *x = x.scale(1.0 / n as f64);
        }
    }
}

fn cholesky(a: &[f64], n: usize) -> Vec<f64> {
    let mut l = vec![0.0f64; n * n];
    for i in 0..n {
        for j in 0..=i {
            let mut s = a[i * n + j];
            for k in 0..j {
                s -= l[i * n + k] * l[j * n + k];
            }
            if i == j {
                assert!(s > 0.0, "normal matrix is not SPD at {i}: {s}");
                l[i * n + j] = s.sqrt();
            } else {
                l[i * n + j] = s / l[j * n + j];
            }
        }
    }
    l
}

fn cho_solve_real(l: &[f64], n: usize, b: &[f64]) -> Vec<f64> {
    let mut y = vec![0.0f64; n];
    for i in 0..n {
        let mut s = b[i];
        for k in 0..i {
            s -= l[i * n + k] * y[k];
        }
        y[i] = s / l[i * n + i];
    }
    let mut x = vec![0.0f64; n];
    for i in (0..n).rev() {
        let mut s = y[i];
        for k in (i + 1)..n {
            s -= l[k * n + i] * x[k];
        }
        x[i] = s / l[i * n + i];
    }
    x
}

struct DecoderBasis {
    ch: usize,
    y: Vec<f64>,
    pinv: Vec<f64>,
    q: usize,
}

impl DecoderBasis {
    fn new(y: Vec<f64>, q: usize, ch: usize) -> Self {
        assert_eq!(y.len(), q * ch);
        let mut a = vec![0.0f64; ch * ch];
        for p in 0..q {
            for i in 0..ch {
                for j in i..ch {
                    a[i * ch + j] += y[p * ch + i] * y[p * ch + j];
                }
            }
        }
        for i in 0..ch {
            for j in 0..i {
                a[i * ch + j] = a[j * ch + i];
            }
        }
        let l = cholesky(&a, ch);
        let mut ainv = vec![0.0f64; ch * ch];
        for col in 0..ch {
            let mut e = vec![0.0f64; ch];
            e[col] = 1.0;
            let x = cho_solve_real(&l, ch, &e);
            for row in 0..ch {
                ainv[row * ch + col] = x[row];
            }
        }
        let mut pinv = vec![0.0f64; ch * q];
        for c in 0..ch {
            for p in 0..q {
                let mut acc = 0.0;
                for k in 0..ch {
                    acc += ainv[c * ch + k] * y[p * ch + k];
                }
                pinv[c * q + p] = acc;
            }
        }
        Self { ch, y, pinv, q }
    }

    fn pinv_times(&self, v: &[C64]) -> Vec<C64> {
        let mut out = vec![C64::default(); self.ch];
        for (c, slot) in out.iter_mut().enumerate() {
            let row = &self.pinv[c * self.q..(c + 1) * self.q];
            for (&w, &vp) in row.iter().zip(v.iter()) {
                *slot += w * vp;
            }
        }
        out
    }

    fn apply(&self, w: &[C64]) -> Vec<C64> {
        let mut out = vec![C64::default(); self.q];
        for (p, slot) in out.iter_mut().enumerate() {
            let row = &self.y[p * self.ch..(p + 1) * self.ch];
            for (&y, &wc) in row.iter().zip(w.iter()) {
                *slot += y * wc;
            }
        }
        out
    }

    fn identity_errors(&self) -> (f64, f64) {
        let mut max_diag = 0.0f64;
        let mut max_off = 0.0f64;
        for i in 0..self.ch {
            for j in 0..self.ch {
                let mut s = 0.0;
                for p in 0..self.q {
                    s += self.pinv[i * self.q + p] * self.y[p * self.ch + j];
                }
                if i == j {
                    max_diag = max_diag.max((s - 1.0).abs());
                } else {
                    max_off = max_off.max(s.abs());
                }
            }
        }
        (max_diag, max_off)
    }
}

fn lambda_at(f: f64) -> f64 {
    if f <= MAGLS_F_LO {
        1.0
    } else if f >= MAGLS_F_HI {
        0.0
    } else {
        let t = (f - MAGLS_F_LO) / (MAGLS_F_HI - MAGLS_F_LO);
        1.0 - t * t * (3.0 - 2.0 * t)
    }
}

/// MagLS per-channel-ear FIR taps at 48 kHz (`ch` filters of `taps` samples).
fn magls_ear_taps(basis: &DecoderBasis, h_time: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let q = basis.q;
    let ch = basis.ch;
    assert_eq!(h_time.len(), q);
    let taps = h_time[0].len();
    let nbins = MAGLS_NFFT / 2 + 1;
    let mut h_spec = vec![vec![C64::default(); nbins]; q];
    for (p, hr) in h_time.iter().enumerate() {
        let mut buf = vec![C64::default(); MAGLS_NFFT];
        for (i, &v) in hr.iter().enumerate() {
            buf[i] = C64::new(v, 0.0);
        }
        fft(&mut buf, false);
        h_spec[p] = buf[..nbins].to_vec();
    }

    let mut w_ls_all = vec![vec![C64::default(); ch]; nbins];
    for (k, row) in w_ls_all.iter_mut().enumerate() {
        let h_k: Vec<C64> = h_spec.iter().map(|h| h[k]).collect();
        *row = basis.pinv_times(&h_k);
    }
    let mut w_bins = w_ls_all.clone();

    for _ in 0..MAGLS_OUTER_ITERS {
        let mut next_w = w_bins.clone();
        for k in 0..nbins {
            let f = k as f64 * SOURCE_RATE / MAGLS_NFFT as f64;
            let lam = lambda_at(f);
            if lam >= 1.0 - 1e-12 {
                continue;
            }
            let r = basis.apply(&w_bins[k]);
            let mut target = vec![C64::default(); q];
            for p in 0..q {
                let rabs = r[p].abs();
                let unit = if rabs > 1e-20 { r[p].scale(1.0 / rabs) } else { C64::new(1.0, 0.0) };
                let mag_target = unit.scale(h_spec[p][k].abs());
                target[p] = h_spec[p][k].scale(lam) + mag_target.scale(1.0 - lam);
            }
            next_w[k] = basis.pinv_times(&target);
        }
        w_bins = next_w;
    }

    // Per-bin global phase aligned to LS phase at the same bin: leaves |Y w| unchanged.
    for k in 0..nbins {
        let mut inner = C64::default();
        for c in 0..ch {
            inner += w_bins[k][c].conj() * w_ls_all[k][c];
        }
        let rot = C64::exp_i(inner.arg());
        for c in w_bins[k].iter_mut() {
            *c *= rot;
        }
    }

    let mut out = Vec::with_capacity(ch);
    for c in 0..ch {
        let mut spec: Vec<C64> = w_bins.iter().map(|row| row[c]).collect();
        spec.resize(MAGLS_NFFT, C64::default());
        for k in 1..MAGLS_NFFT / 2 {
            spec[MAGLS_NFFT - k] = spec[k].conj();
        }
        spec[0].im = 0.0;
        spec[MAGLS_NFFT / 2].im = 0.0;
        fft(&mut spec, true);
        let mut t = vec![0.0f64; taps];
        for (k, slot) in t.iter_mut().enumerate() {
            let mut w = 1.0;
            if k >= taps - TAIL_FADE {
                let j = k - (taps - TAIL_FADE);
                w = 0.5 + 0.5 * (PI * (j + 1) as f64 / (TAIL_FADE + 1) as f64).cos();
            }
            *slot = spec[k].re * w;
        }
        out.push(t);
    }
    out
}

fn dft_abs(taps: &[f64], hz: f64) -> f64 {
    let w = 2.0 * PI * hz / SOURCE_RATE;
    let (mut re, mut im) = (0.0, 0.0);
    for (n, &s) in taps.iter().enumerate() {
        re += s * (w * n as f64).cos();
        im -= s * (w * n as f64).sin();
    }
    (re * re + im * im).sqrt()
}

fn combined_ear(filters: &[[Vec<f32>; 2]], ch: usize, ear: usize, b: &[f64], taps: usize) -> Vec<f64> {
    let mut g = vec![0.0f64; taps];
    for (c, row) in filters.iter().enumerate().take(ch) {
        for (k, slot) in g.iter_mut().enumerate() {
            *slot += b[c] * f64::from(row[ear][k]);
        }
    }
    g
}

fn mean_ear_loss_db(filters: &[[Vec<f32>; 2]], order: usize, losses_h: &[[Vec<f64>; 2]], loss_dirs: &[(i32, i32)]) -> [f64; 4] {
    let ch = (order + 1) * (order + 1);
    let taps = filters[0][0].len();
    let mut sum_db = [0.0f64; 4];
    for (di, &(az_d, el_d)) in loss_dirs.iter().enumerate() {
        let mut b = vec![0.0f64; ch];
        encode_direction(order as u8, f64::from(az_d), f64::from(el_d), &mut b);
        for (fi, &hz) in LOSS_FREQS.iter().enumerate() {
            for (ear, href_ear) in losses_h[di].iter().enumerate() {
                let g = combined_ear(filters, ch, ear, &b, taps);
                let mg = dft_abs(&g, hz);
                let mh = dft_abs(href_ear, hz);
                sum_db[fi] += 20.0 * (mg / mh.max(1e-30)).log10();
            }
        }
    }
    for s in &mut sum_db {
        *s /= (2 * loss_dirs.len()) as f64;
    }
    sum_db
}

fn front_k_diff_db(filters: &[[Vec<f32>; 2]], order: usize, fc_k: f64) -> f64 {
    let ch = (order + 1) * (order + 1);
    let taps = filters[0][0].len();
    let mut b = vec![0.0f64; ch];
    encode_direction(order as u8, 0.0, 0.0, &mut b);
    let mut ek = 0.0;
    for ear in 0..2 {
        let g64 = combined_ear(filters, ch, ear, &b, taps);
        let g32: Vec<f32> = g64.iter().map(|&v| v as f32).collect();
        ek += k_energy(&g32);
    }
    10.0 * (ek / fc_k).log10()
}

fn main() {
    let Some(root) = env::args().nth(1) else {
        eprintln!("usage: cargo run -p openplugin-binaural --example build_data -- <SADIE2_ROOT>");
        eprintln!("  <SADIE2_ROOT> holds D1/ and D2/ from SADIE II");
        std::process::exit(2);
    };
    let root = PathBuf::from(root);
    let subjects = ["D1", "D2"];
    let mut responses: Vec<Vec<[Vec<f32>; 2]>> = Vec::new();
    let mut stored_taps = 0usize;
    for subject in subjects {
        let mut per_direction = Vec::new();
        for &(azimuth, elevation) in DIRECTIONS.iter() {
            let path = wav_path(&root, subject, azimuth, elevation);
            let bytes = fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            let audio = decode(&bytes).unwrap_or_else(|e| panic!("decode {}: {e}", path.display()));
            assert_eq!(audio.sample_rate, SOURCE_RATE, "{}", path.display());
            assert_eq!(audio.channels.len(), 2, "{}", path.display());
            assert_eq!(audio.channels[0].len(), audio.channels[1].len(), "{}", path.display());
            if stored_taps == 0 {
                stored_taps = audio.channels[0].len();
            }
            assert_eq!(audio.channels[0].len(), stored_taps, "{}", path.display());
            per_direction.push([audio.channels[0].clone(), audio.channels[1].clone()]);
        }
        responses.push(per_direction);
    }

    // The largest common cut whose every removed sample is at least 60 dB
    // below the peak of its response.
    let mut cut = stored_taps;
    for per_direction in &responses {
        for ears in per_direction {
            for ear in ears {
                let peak = ear.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
                let threshold = peak * 0.001;
                let first = ear.iter().position(|&v| v.abs() > threshold).unwrap_or(ear.len());
                cut = cut.min(first);
            }
        }
    }
    let taps = stored_taps - cut;
    for per_direction in &responses {
        for ears in per_direction {
            for ear in ears {
                let peak = ear.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
                for &v in &ear[..cut] {
                    assert!(v.abs() <= peak * 0.001 + f32::EPSILON, "cut sample is not 60 dB below peak");
                }
            }
        }
    }

    // One gain per head: FC white noise to the same noise on both ears at -3 dB.
    let reference = k_energy(&[1.0]);
    let mut gains = [0.0f64; 2];
    for (h, per_direction) in responses.iter().enumerate() {
        let fc = &per_direction[0];
        let total = k_energy(&fc[0][cut..]) + k_energy(&fc[1][cut..]);
        gains[h] = (reference / total).sqrt();
    }

    let data_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("data");
    let names = ["ku100.bin", "kemar.bin"];
    for (h, per_direction) in responses.iter().enumerate() {
        let mut bytes = Vec::with_capacity(8 + DIRECTIONS.len() * 2 * taps * 4);
        bytes.extend_from_slice(b"OPB1");
        bytes.extend_from_slice(&(taps as u16).to_le_bytes());
        bytes.extend_from_slice(&(DIRECTIONS.len() as u16).to_le_bytes());
        for ears in per_direction {
            for ear in ears {
                for &v in &ear[cut..] {
                    let scaled = (f64::from(v) * gains[h]) as f32;
                    bytes.extend_from_slice(&scaled.to_le_bytes());
                }
            }
        }
        let path = data_dir.join(names[h]);
        fs::write(&path, &bytes).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
        println!("{}: {} bytes, gain {:.9} ({:.4} dB)", names[h], bytes.len(), gains[h], 20.0 * gains[h].log10());
    }
    println!("source: {} taps, cut {} sample(s) at 48 kHz, stored {} taps, {} directions", stored_taps, cut, taps, DIRECTIONS.len());
    for (h, subject) in subjects.iter().enumerate() {
        let fc = &responses[h][0];
        let scaled: Vec<Vec<f32>> = (0..2).map(|ear| fc[ear][cut..].iter().map(|&v| (f64::from(v) * gains[h]) as f32).collect()).collect();
        let at_1k = 0.5 * (magnitude_db(&scaled[0], 1000.0) + magnitude_db(&scaled[1], 1000.0));
        let low: Vec<String> = [20.0, 50.0, 100.0]
            .iter()
            .map(|&hz| {
                let db = 0.5 * (magnitude_db(&scaled[0], hz) + magnitude_db(&scaled[1], hz)) - at_1k;
                format!("{hz:.0} Hz {db:+.1} dB")
            })
            .collect();
        println!("{subject} FC relative to 1 kHz: {}", low.join(", "));
    }

    // ---- Ambisonic filters ----
    let q = VIRTUAL_COUNT;

    // Measured HRTF sets at the virtual speakers, same cut and per-head gain.
    let mut h_measured: Vec<Vec<Vec<Vec<f64>>>> = Vec::new(); // [head][ear][v][k]
    let mut max_cut_ratio = 0.0f64;
    for (h, subject) in subjects.iter().enumerate() {
        let mut per_ear: Vec<Vec<Vec<f64>>> = vec![Vec::new(), Vec::new()];
        for &(az, el) in &VIRTUAL_MEASURED {
            let path = wav_path(&root, subject, az, el);
            let bytes = fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            let audio = decode(&bytes).unwrap_or_else(|e| panic!("decode {}: {e}", path.display()));
            for (ear, ear_vec) in per_ear.iter_mut().enumerate() {
                let ear_raw = &audio.channels[ear];
                let peak = ear_raw.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
                max_cut_ratio = max_cut_ratio.max(f64::from(ear_raw[0].abs() / peak));
                ear_vec.push(ear_raw[cut..].iter().map(|&v| f64::from(v) * gains[h]).collect());
            }
        }
        h_measured.push(per_ear);
    }
    println!("first cut sample on virtual measured dirs max |s0|/peak: {max_cut_ratio:.5} ({:.2} dB); same 1-sample cut and gains applied", 20.0 * max_cut_ratio.log10());

    // Loss measurement directions and reference HRIRs (scaled, per head).
    let mut loss_dirs: Vec<(i32, i32)> = Vec::new();
    for el in [-30, 0, 30, 45] {
        for az in (0..360).step_by(20) {
            loss_dirs.push((az, el));
        }
    }
    loss_dirs.extend([(0, 0), (90, 0), (180, 0), (270, 0)]);
    let mut losses_h = Vec::new(); // [head][dir][ear][k]
    for (h, subject) in subjects.iter().enumerate() {
        let mut per_dir = Vec::new();
        for &(az, el) in &loss_dirs {
            let path = wav_path(&root, subject, az, el);
            let bytes = fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            let audio = decode(&bytes).unwrap_or_else(|e| panic!("decode {}: {e}", path.display()));
            per_dir.push([
                audio.channels[0][cut..].iter().map(|&v| f64::from(v) * gains[h]).collect::<Vec<f64>>(),
                audio.channels[1][cut..].iter().map(|&v| f64::from(v) * gains[h]).collect::<Vec<f64>>(),
            ]);
        }
        losses_h.push(per_dir);
    }

    let fc_k: Vec<f64> = (0..2)
        .map(|h| {
            let l: Vec<f32> = responses[h][0][0][cut..].iter().map(|&v| (f64::from(v) * gains[h]) as f32).collect();
            let r: Vec<f32> = responses[h][0][1][cut..].iter().map(|&v| (f64::from(v) * gains[h]) as f32).collect();
            k_energy(&l) + k_energy(&r)
        })
        .collect();

    // Store shipped MagLS filters per head for binary serialisation and summary.
    let mut shipped_arr: [Vec<Vec<[Vec<f32>; 2]>>; 2] = [Vec::new(), Vec::new()];
    type Section = (f32, Vec<[Vec<i16>; 2]>);
    let mut sections: [Vec<Section>; 2] = [Vec::new(), Vec::new()];

    for order in 1..=7u8 {
        let ch = (usize::from(order) + 1).pow(2);

        // MagLS: basis Y at measured integer directions of the 114 rows.
        let mut y_meas = vec![0.0f64; q * ch];
        for (v, &(az, el)) in VIRTUAL_MEASURED.iter().enumerate() {
            for c in 0..ch {
                y_meas[v * ch + c] = sh_acn(c, f64::from(az).to_radians(), f64::from(el).to_radians());
            }
        }
        let basis = DecoderBasis::new(y_meas, q, ch);
        let (diag_err, off_err) = basis.identity_errors();
        assert!(diag_err < 1e-10 && off_err < 1e-10, "order {order} pinv*Y errors {diag_err}, {off_err}");
        println!("order {order} LS pinv*Y identity check: max diag err {diag_err:.3e}, max off-diag {off_err:.3e}");

        for h in 0..2 {
            let mut it_l = magls_ear_taps(&basis, &h_measured[h][0]).into_iter();
            let mut it_r = magls_ear_taps(&basis, &h_measured[h][1]).into_iter();
            let mut mag_f: Vec<[Vec<f64>; 2]> = Vec::with_capacity(ch);
            for _ in 0..ch {
                mag_f.push([it_l.next().unwrap(), it_r.next().unwrap()]);
            }
            // Front K-weighted loudness normalisation to FC (reference loudness normalisation at front).
            let mut front_f: Vec<[Vec<f32>; 2]> = Vec::with_capacity(ch);
            let mut b_front = vec![0.0f64; ch];
            encode_direction(order, 0.0, 0.0, &mut b_front);
            let mut ek = [0.0f64; 2];
            for ear in 0..2 {
                let mut g32 = vec![0.0f32; taps];
                for c in 0..ch {
                    for k in 0..taps {
                        g32[k] += (b_front[c] * mag_f[c][ear][k]) as f32;
                    }
                }
                ek[ear] = k_energy(&g32);
            }
            let norm = (fc_k[h] / (ek[0] + ek[1])).sqrt();
            for ears in &mag_f {
                front_f.push([ears[0].iter().map(|&v| (v * norm) as f32).collect(), ears[1].iter().map(|&v| (v * norm) as f32).collect()]);
            }
            // Quantise to i16 with one scale per order and head, then dequantise via f32 scale as stored.
            let mut max_abs = 0.0f32;
            for ears in &front_f {
                for ear in ears {
                    for &v in ear {
                        max_abs = max_abs.max(v.abs());
                    }
                }
            }
            let scale32 = max_abs / 32767.0;
            assert!(scale32.is_finite() && scale32 > 0.0);
            let mut q_ch: Vec<[Vec<f32>; 2]> = Vec::with_capacity(ch);
            let mut q_i16: Vec<[Vec<i16>; 2]> = Vec::with_capacity(ch);
            let mut sig_e = 0.0f64;
            let mut err_e = 0.0f64;
            for ears in &front_f {
                let mut qc = [Vec::new(), Vec::new()];
                let mut qi = [Vec::new(), Vec::new()];
                for ear in 0..2 {
                    for &v in &ears[ear] {
                        let iv = (v / scale32).round().clamp(-32767.0, 32767.0) as i16;
                        let dv = f32::from(iv) * scale32;
                        qc[ear].push(dv);
                        qi[ear].push(iv);
                        sig_e += f64::from(dv) * f64::from(dv);
                        err_e += f64::from(dv - v) * f64::from(dv - v);
                    }
                }
                q_ch.push(qc);
                q_i16.push(qi);
            }
            println!("order {order} head {h} i16 SNR {:.2} dB", 10.0 * (sig_e / err_e.max(1e-30)).log10());
            // Stash i16 rows in bytes per order section built later: store alongside in a side table
            sections[h].push((scale32, q_i16));
            shipped_arr[h].push(q_ch);
        }
    }

    for h in 0..2 {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"OPA1");
        bytes.extend_from_slice(&(taps as u16).to_le_bytes());
        bytes.extend_from_slice(&(REF_DIRECTIONS.len() as u16).to_le_bytes());
        for (scale32, qi) in &sections[h] {
            bytes.extend_from_slice(&scale32.to_le_bytes());
            for ears in qi.iter() {
                for ear in ears {
                    for &iv in ear {
                        bytes.extend_from_slice(&iv.to_le_bytes());
                    }
                }
            }
        }
        for &(az, el) in &REF_DIRECTIONS {
            let path = wav_path(&root, subjects[h], az, el);
            let raw = fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            let audio = decode(&raw).unwrap();
            for ear in &audio.channels[..2] {
                for &v in &ear[cut..] {
                    let scaled = (f64::from(v) * gains[h]) as f32;
                    bytes.extend_from_slice(&scaled.to_le_bytes());
                }
            }
        }
        assert!(bytes.len() < 300_000, "ambisonic data per head {} exceeds 300,000 bytes", bytes.len());
        let fname = if h == 0 { "ku100_hoa.bin" } else { "kemar_hoa.bin" };
        fs::write(data_dir.join(fname), &bytes).unwrap();
        println!("{fname}: {} bytes ({:.3} kB, {:.2} KiB), limit 300 kB", bytes.len(), bytes.len() as f64 / 1000.0, bytes.len() as f64 / 1024.0);
    }

    println!(
        "\nCut-on: centre {MAGLS_CUT_ON_HZ:.0} Hz (lambda=1 below {MAGLS_F_LO:.0} Hz, smoothstep to lambda=0 at {MAGLS_F_HI:.0} Hz), MagLS NFFT {MAGLS_NFFT} outer {MAGLS_OUTER_ITERS}"
    );
    println!("Loss averaged over {} directions, mean per-ear dB (KU100, KEMAR):", loss_dirs.len());
    for order in 1..=7usize {
        let ship_loss = [
            mean_ear_loss_db(&shipped_arr[0][order - 1], order, &losses_h[0], &loss_dirs),
            mean_ear_loss_db(&shipped_arr[1][order - 1], order, &losses_h[1], &loss_dirs),
        ];
        let ship_front = [front_k_diff_db(&shipped_arr[0][order - 1], order, fc_k[0]), front_k_diff_db(&shipped_arr[1][order - 1], order, fc_k[1])];
        println!("order {order} front K dB: [{:+.4}, {:+.4}]", ship_front[0], ship_front[1]);
        for (fi, hz) in LOSS_FREQS.iter().enumerate() {
            println!("  {hz:>5.0} Hz loss dB: [{:+.2}, {:+.2}]", ship_loss[0][fi], ship_loss[1][fi]);
        }
    }
}
