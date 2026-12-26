//! Linkwitz-Riley crossovers for 2, 3 or 4 bands with flat summed magnitude.
//!
//! A Linkwitz-Riley filter of order `2N` is a Butterworth filter of order `N`
//! applied twice (S. Linkwitz, "Active crossover networks for noncoincident
//! drivers", JAES 24(1), 1976; the derivation of the sum is textbook algebra).
//! Its low and high outputs are -6 dB at the crossover and add to an all-pass:
//!
//! - LR4 (`N = 2`) and LR8 (`N = 4`): `low + high` is the all-pass
//!   `B_N(-s) / B_N(s)` (second and fourth order), so the magnitude is flat
//!   and only the phase turns.
//! - LR2 (`N = 1`): `low + high` has a null at the crossover, but
//!   `low - high = (1 - s) / (1 + s)` is an all-pass. This module therefore
//!   **inverts the high output of an LR2** so the bands sum flat; the high band
//!   of an LR2 crossover is polarity-reversed relative to the input.
//!
//! The identities hold in the digital domain too, because every section is a
//! TPT/bilinear image of the analog one (see [`crate::Svf`]) and the identity is
//! algebraic in `s`; the tests measure the sum within 0.01 dB from 20 Hz to
//! 20 kHz.
//!
//! # Multiband
//!
//! [`Crossover`] splits the signal in a tree: band 0 is the low output of
//! split 1, split 2 divides the high output of split 1, and so on. A band that
//! sits below a later split must pass the all-pass the later splits impose on
//! the bands above it, or the sum would no longer be flat. The compensation
//! filter for split `j` is that split's own `low + high` (an all-pass), run on
//! the earlier bands. The band sum is then `AP_n ... AP_1 x`: flat in
//! magnitude. For four bands that costs 3 splits and 3 compensators.
//!
//! No allocation, `f64` state, non-finite input treated as `0.0`, NaN or
//! infinite frequencies ignored; see [`crate::filters`] for the shared rules.
//! Crossover frequencies are clamped to 1 Hz..0.499 fs and forced ascending.

use crate::filters::{Butterworth, ButterworthKind};
use crate::svf::{lane_step, lane_step_pole, Lane, LaneV};

/// Linkwitz-Riley order: slope per band edge is 12, 24 or 48 dB/octave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LrOrder {
    /// Second order, 12 dB/octave. The high band is polarity-inverted (see the
    /// module documentation).
    Lr2,
    /// Fourth order, 24 dB/octave.
    Lr4,
    /// Eighth order, 48 dB/octave.
    Lr8,
}

impl LrOrder {
    fn butterworth_order(self) -> usize {
        match self {
            LrOrder::Lr2 => 1,
            LrOrder::Lr4 => 2,
            LrOrder::Lr8 => 4,
        }
    }
}

/// The low and high chains of one LR4 or LR8 split, one lane each. LR8 has
/// two coefficient sets (its two Butterworth Q sections, alternating) and
/// four state rows; LR4 uses one coefficient set and two state rows.
#[derive(Debug, Clone)]
struct LaneSplit {
    a1: [[f64; 2]; 2],
    a2: [[f64; 2]; 2],
    a3: [[f64; 2]; 2],
    m0: [[f64; 2]; 2],
    m1: [[f64; 2]; 2],
    m2: [[f64; 2]; 2],
    /// State of the sections in series, one row per section.
    ic1: [[f64; 2]; 4],
    ic2: [[f64; 2]; 4],
    /// False while the state is known to be all zero.
    active: bool,
}

impl LaneSplit {
    fn new() -> Self {
        Self {
            a1: [[1.0; 2]; 2],
            a2: [[0.0; 2]; 2],
            a3: [[0.0; 2]; 2],
            m0: [[1.0; 2]; 2],
            m1: [[0.0; 2]; 2],
            m2: [[0.0; 2]; 2],
            ic1: [[0.0; 2]; 4],
            ic2: [[0.0; 2]; 4],
            active: false,
        }
    }

    fn reset(&mut self) {
        self.ic1 = [[0.0; 2]; 4];
        self.ic2 = [[0.0; 2]; 4];
        self.active = false;
    }

    fn put(&mut self, lane: usize, set: usize, c: [f64; 6]) {
        self.a1[set][lane] = c[0];
        self.a2[set][lane] = c[1];
        self.a3[set][lane] = c[2];
        self.m0[set][lane] = c[3];
        self.m1[set][lane] = c[4];
        self.m2[set][lane] = c[5];
    }

    #[inline(always)]
    fn prepare(&mut self, x: f32) -> Option<f32> {
        let x = if x.is_finite() { x } else { 0.0 };
        if x == 0.0 {
            if !self.active || (self.ic1 == [[0.0; 2]; 4] && self.ic2 == [[0.0; 2]; 4]) {
                self.active = false;
                return None;
            }
        } else if !self.active {
            self.active = true;
        }
        Some(x)
    }

    #[inline(always)]
    fn process_lr4(&mut self, x: f32) -> (f32, f32) {
        let Some(x) = self.prepare(x) else { return (0.0, 0.0); };
        let input = [x, x];
        let mut out = [0.0f32; 2];
        let a1 = LaneV::load(&self.a1[0], 0);
        let a2 = LaneV::load(&self.a2[0], 0);
        let a3 = LaneV::load(&self.a3[0], 0);
        let m0 = LaneV::load(&self.m0[0], 0);
        let m1 = LaneV::load(&self.m1[0], 0);
        let m2 = LaneV::load(&self.m2[0], 0);
        let mut ic1 = LaneV::load(&self.ic1[0], 0);
        let mut ic2 = LaneV::load(&self.ic2[0], 0);
        let y = lane_step(
            LaneV::load_f32(&input, 0),
            a1, a2, a3, m0, m1, m2,
            &mut ic1, &mut ic2,
        );
        LaneV::store(ic1, &mut self.ic1[0], 0);
        LaneV::store(ic2, &mut self.ic2[0], 0);
        let mut ic1 = LaneV::load(&self.ic1[1], 0);
        let mut ic2 = LaneV::load(&self.ic2[1], 0);
        let y = lane_step(
            LaneV::from_f32(y),
            a1, a2, a3, m0, m1, m2,
            &mut ic1, &mut ic2,
        );
        LaneV::store(ic1, &mut self.ic1[1], 0);
        LaneV::store(ic2, &mut self.ic2[1], 0);
        LaneV::store_f32(y, &mut out, 0);
        (out[0], out[1])
    }

    #[inline(always)]
    fn process_lr8(&mut self, x: f32) -> (f32, f32) {
        let Some(x) = self.prepare(x) else { return (0.0, 0.0); };
        let input = [x, x];
        let mut out = [0.0f32; 2];
        let a1 = [LaneV::load(&self.a1[0], 0), LaneV::load(&self.a1[1], 0)];
        let a2 = [LaneV::load(&self.a2[0], 0), LaneV::load(&self.a2[1], 0)];
        let a3 = [LaneV::load(&self.a3[0], 0), LaneV::load(&self.a3[1], 0)];
        let m0 = [LaneV::load(&self.m0[0], 0), LaneV::load(&self.m0[1], 0)];
        let m1 = [LaneV::load(&self.m1[0], 0), LaneV::load(&self.m1[1], 0)];
        let m2 = [LaneV::load(&self.m2[0], 0), LaneV::load(&self.m2[1], 0)];
        let mut y = LaneV::load_f32(&input, 0);
        let mut last = y.to_f32();
        for (row, (ic1_row, ic2_row)) in self.ic1.iter_mut().zip(self.ic2.iter_mut()).enumerate() {
            let set = row & 1;
            let mut ic1 = LaneV::load(ic1_row, 0);
            let mut ic2 = LaneV::load(ic2_row, 0);
            last = lane_step(
                y,
                a1[set], a2[set], a3[set], m0[set], m1[set], m2[set],
                &mut ic1, &mut ic2,
            );
            LaneV::store(ic1, ic1_row, 0);
            LaneV::store(ic2, ic2_row, 0);
            y = LaneV::from_f32(last);
        }
        LaneV::store_f32(last, &mut out, 0);
        (out[0], out[1])
    }
}

/// The low and high chains of one LR2 split: two first-order sections each,
/// one lane each, with the low-pass/high-pass selection in the second lane.
#[derive(Debug, Clone)]
struct LaneSplit2 {
    big_g: [f64; 2],
    s: [[f64; 2]; 2],
    active: bool,
}

impl LaneSplit2 {
    fn new() -> Self {
        Self {
            big_g: [1.0; 2],
            s: [[0.0; 2]; 2],
            active: false,
        }
    }

    fn reset(&mut self) {
        self.s = [[0.0; 2]; 2];
        self.active = false;
    }

    fn put(&mut self, lane: usize, big_g: f64) {
        self.big_g[lane] = big_g;
    }

    #[inline(always)]
    fn process(&mut self, x: f32) -> (f32, f32) {
        let x = if x.is_finite() { x } else { 0.0 };
        if x == 0.0 {
            if !self.active || self.s == [[0.0; 2]; 2] {
                self.active = false;
                return (0.0, 0.0);
            }
        } else if !self.active {
            self.active = true;
        }
        let input = [x, x];
        let mut out = [0.0f32; 2];
        let g = LaneV::load(&self.big_g, 0);
        let low_mask = LaneV::two(f64::from_bits(u64::MAX), 0.0);
        let mut s = LaneV::load(&self.s[0], 0);
        let y = lane_step_pole(LaneV::load_f32(&input, 0), g, &mut s, low_mask);
        LaneV::store(s, &mut self.s[0], 0);
        let mut s = LaneV::load(&self.s[1], 0);
        let y = lane_step_pole(LaneV::from_f32(y), g, &mut s, low_mask);
        LaneV::store(s, &mut self.s[1], 0);
        LaneV::store_f32(y, &mut out, 0);
        (out[0], out[1])
    }
}

/// One two-band Linkwitz-Riley split. [`LinkwitzRiley::process_sample`] returns
/// `(low, high)`; for LR2 `high` is polarity-inverted (see the module docs).
#[derive(Debug, Clone)]
///
/// # Example
///
/// ```
/// use openplugin_dsp::{LinkwitzRiley, LrOrder};
///
/// let mut split = LinkwitzRiley::new(LrOrder::Lr4);
/// split.set(48_000.0, 1_000.0);
/// let (low, high) = split.process_sample(1.0);
/// assert!(low.is_finite() && high.is_finite());
/// ```
pub struct LinkwitzRiley {
    order: LrOrder,
    low: [Butterworth; 2],
    high: [Butterworth; 2],
    lanes: LaneSplit,
    lanes2: LaneSplit2,
}

impl LinkwitzRiley {
    /// A split of the given order. It passes nothing useful until
    /// [`set`](Self::set) gives it a frequency. Does not allocate.
    pub fn new(order: LrOrder) -> Self {
        Self {
            order,
            low: [Butterworth::new(), Butterworth::new()],
            high: [Butterworth::new(), Butterworth::new()],
            lanes: LaneSplit::new(),
            lanes2: LaneSplit2::new(),
        }
    }

    /// The order chosen at construction.
    pub fn order(&self) -> LrOrder {
        self.order
    }

    /// Clears the filter state and keeps the crossover frequency.
    pub fn reset(&mut self) {
        for f in self.low.iter_mut().chain(self.high.iter_mut()) {
            f.reset();
        }
        self.lanes.reset();
        self.lanes2.reset();
    }

    /// Sets the crossover frequency `freq` in Hz for `sample_rate` in Hz. Safe
    /// to call every sample; non-finite values are ignored (see
    /// [`Butterworth::set`]).
    pub fn set(&mut self, sample_rate: f32, freq: f32) {
        self.set_coeffs(sample_rate, freq, true);
    }

    fn set_coeffs(&mut self, sample_rate: f32, freq: f32, lanes: bool) {
        let n = self.order.butterworth_order();
        for f in &mut self.low {
            f.set(ButterworthKind::LowPass, n, sample_rate, freq);
        }
        for f in &mut self.high {
            f.set(ButterworthKind::HighPass, n, sample_rate, freq);
        }
        if lanes {
            match self.order {
                LrOrder::Lr4 => {
                    self.lanes.put(0, 0, self.low[0].lane_svf(0).lane_coeffs());
                    self.lanes.put(1, 0, self.high[0].lane_svf(0).lane_coeffs());
                }
                LrOrder::Lr8 => {
                    self.lanes.put(0, 0, self.low[0].lane_svf(0).lane_coeffs());
                    self.lanes.put(0, 1, self.low[0].lane_svf(1).lane_coeffs());
                    self.lanes.put(1, 0, self.high[0].lane_svf(0).lane_coeffs());
                    self.lanes.put(1, 1, self.high[0].lane_svf(1).lane_coeffs());
                }
                LrOrder::Lr2 => {
                    if self.low[0].order() == 1 {
                        self.lanes2.put(0, self.low[0].pole_lane().0);
                        self.lanes2.put(1, self.high[0].pole_lane().0);
                    }
                }
            }
        }
    }

    #[inline]
    fn process_scalar<const NEG: bool>(&mut self, x: f32) -> (f32, f32) {
        let lo0 = self.low[0].process_sample(x);
        let lo = self.low[1].process_sample(lo0);
        let hi0 = self.high[0].process_sample(x);
        let hi = self.high[1].process_sample(hi0);
        if NEG {
            (lo, -hi)
        } else {
            (lo, hi)
        }
    }

    /// `(low, high)`.
    #[inline(always)]
    pub fn process_sample(&mut self, x: f32) -> (f32, f32) {
        match self.order {
            LrOrder::Lr4 => self.lanes.process_lr4(x),
            LrOrder::Lr8 => self.lanes.process_lr8(x),
            LrOrder::Lr2 => {
                if self.low[0].order() != 1 {
                    return self.process_scalar::<true>(x);
                }
                let (lo, hi) = self.lanes2.process(x);
                (lo, -hi)
            }
        }
    }

    /// `low + high`: the magnitude-flat all-pass (same sample as the split).
    #[inline]
    pub fn process_allpass(&mut self, x: f32) -> f32 {
        let (lo, hi) = self.process_sample(x);
        lo + hi
    }
}

/// Maximum number of bands.
pub const MAX_BANDS: usize = 4;

/// The twelve LR4 chains of a four-band crossover: split 0 low/high, split 1
/// low/high and compensator 0 low/high, split 2 low/high and compensators 1
/// and 2 low/high. Lanes are ordered so the two lanes of every pair have the
/// same mode where possible, and each lane holds its own state and coefficients.
const LANES: usize = 12;

#[derive(Debug, Clone)]
struct LaneCrossover {
    a1: [f64; LANES],
    a2: [f64; LANES],
    a3: [f64; LANES],
    m0: [f64; LANES],
    m1: [f64; LANES],
    m2: [f64; LANES],
    /// State of the two sections in series, one row per section.
    ic1: [[f64; LANES]; 2],
    ic2: [[f64; LANES]; 2],
    /// False while the state is known to be all zero.
    active: bool,
}

impl LaneCrossover {
    fn new() -> Self {
        Self {
            a1: [1.0; LANES],
            a2: [0.0; LANES],
            a3: [0.0; LANES],
            m0: [1.0; LANES],
            m1: [0.0; LANES],
            m2: [0.0; LANES],
            ic1: [[0.0; LANES]; 2],
            ic2: [[0.0; LANES]; 2],
            active: false,
        }
    }

    fn reset(&mut self) {
        self.ic1 = [[0.0; LANES]; 2];
        self.ic2 = [[0.0; LANES]; 2];
        self.active = false;
    }

    fn put(&mut self, lane: usize, c: [f64; 6]) {
        self.a1[lane] = c[0];
        self.a2[lane] = c[1];
        self.a3[lane] = c[2];
        self.m0[lane] = c[3];
        self.m1[lane] = c[4];
        self.m2[lane] = c[5];
    }

    /// Both Butterworths of one LR4 chain are configured identically, so the
    /// first section's coefficients serve both stages. Only the lanes the band
    /// count uses are copied.
    fn copy_from(&mut self, bands: usize, splits: &[LinkwitzRiley; 3], comp: &[LinkwitzRiley; 3]) {
        self.put(0, splits[0].low[0].lane_svf(0).lane_coeffs());
        self.put(1, splits[0].high[0].lane_svf(0).lane_coeffs());
        if bands >= 3 {
            self.put(2, splits[1].low[0].lane_svf(0).lane_coeffs());
            self.put(3, comp[0].low[0].lane_svf(0).lane_coeffs());
            self.put(4, splits[1].high[0].lane_svf(0).lane_coeffs());
            self.put(5, comp[0].high[0].lane_svf(0).lane_coeffs());
        }
        if bands >= 4 {
            self.put(6, splits[2].low[0].lane_svf(0).lane_coeffs());
            self.put(7, comp[1].low[0].lane_svf(0).lane_coeffs());
            self.put(8, splits[2].high[0].lane_svf(0).lane_coeffs());
            self.put(9, comp[1].high[0].lane_svf(0).lane_coeffs());
            self.put(10, comp[2].low[0].lane_svf(0).lane_coeffs());
            self.put(11, comp[2].high[0].lane_svf(0).lane_coeffs());
        }
    }

    /// Runs the two sections of the two lanes at `p` and `p + 1`.
    #[inline(always)]
    fn pair(&mut self, p: usize, input: &[f32; LANES], out: &mut [f32; LANES]) {
        let a1 = LaneV::load(&self.a1, p);
        let a2 = LaneV::load(&self.a2, p);
        let a3 = LaneV::load(&self.a3, p);
        let m0 = LaneV::load(&self.m0, p);
        let m1 = LaneV::load(&self.m1, p);
        let m2 = LaneV::load(&self.m2, p);
        let mut ic1 = LaneV::load(&self.ic1[0], p);
        let mut ic2 = LaneV::load(&self.ic2[0], p);
        let y = lane_step(
            LaneV::load_f32(input, p),
            a1, a2, a3, m0, m1, m2,
            &mut ic1, &mut ic2,
        );
        LaneV::store(ic1, &mut self.ic1[0], p);
        LaneV::store(ic2, &mut self.ic2[0], p);
        let mut ic1 = LaneV::load(&self.ic1[1], p);
        let mut ic2 = LaneV::load(&self.ic2[1], p);
        let y = lane_step(
            LaneV::from_f32(y),
            a1, a2, a3, m0, m1, m2,
            &mut ic1, &mut ic2,
        );
        LaneV::store(ic1, &mut self.ic1[1], p);
        LaneV::store(ic2, &mut self.ic2[1], p);
        LaneV::store_f32(y, out, p);
    }

    #[inline(always)]
    fn process(&mut self, x: f32, bands: usize) -> [f32; MAX_BANDS] {
        let x = if x.is_finite() { x } else { 0.0 };
        if x == 0.0 {
            if !self.active
                || (self.ic1 == [[0.0; LANES]; 2] && self.ic2 == [[0.0; LANES]; 2])
            {
                self.active = false;
                return [0.0; MAX_BANDS];
            }
        } else if !self.active {
            self.active = true;
        }
        let mut input = [0.0f32; LANES];
        let mut out = [0.0f32; LANES];
        input[0] = x;
        input[1] = x;
        self.pair(0, &input, &mut out);
        let mut res = [0.0f32; MAX_BANDS];
        if bands == 2 {
            res[0] = out[0];
            res[1] = out[1];
            return res;
        }
        // Split 1 and compensator 0 both read split 0's outputs.
        input[2] = out[1];
        input[3] = out[0];
        input[4] = out[1];
        input[5] = out[0];
        self.pair(2, &input, &mut out);
        self.pair(4, &input, &mut out);
        if bands == 3 {
            res[0] = out[3] + out[5];
            res[1] = out[2];
            res[2] = out[4];
            return res;
        }
        let a0 = out[3] + out[5];
        let a0 = if a0.is_finite() { a0 } else { 0.0 };
        input[6] = out[4];
        input[7] = a0;
        input[8] = out[4];
        input[9] = a0;
        input[10] = out[2];
        input[11] = out[2];
        self.pair(6, &input, &mut out);
        self.pair(8, &input, &mut out);
        self.pair(10, &input, &mut out);
        res[0] = out[7] + out[9];
        res[1] = out[10] + out[11];
        res[2] = out[6];
        res[3] = out[8];
        res
    }
}

/// 2-, 3- or 4-band crossover whose bands sum to an all-pass of the input.
#[derive(Debug, Clone)]
///
/// # Example
///
/// ```
/// use openplugin_dsp::{Crossover, LrOrder};
///
/// let mut crossover = Crossover::new(LrOrder::Lr4, 3, 48_000.0, &[200.0, 2_000.0]);
/// let bands = crossover.process_sample(1.0);
/// // Only the first `bands()` entries are used; they sum to an all-pass of the input.
/// let sum: f32 = bands[..crossover.bands()].iter().sum();
/// assert!(sum.is_finite());
/// ```
pub struct Crossover {
    bands: usize,
    splits: [LinkwitzRiley; 3],
    /// Compensators: `[0]` = split 2 on band 0, `[1]` = split 3 on band 0,
    /// `[2]` = split 3 on band 1 (the unused ones stay idle).
    comp: [LinkwitzRiley; 3],
    lanes: LaneCrossover,
}

impl Crossover {
    /// `bands` is clamped to 2..=4. `freqs` holds `bands - 1` crossover
    /// frequencies in Hz (missing entries repeat the last given, or 1 kHz).
    pub fn new(order: LrOrder, bands: usize, sample_rate: f32, freqs: &[f32]) -> Self {
        let mut c = Self {
            bands: bands.clamp(2, MAX_BANDS),
            splits: [
                LinkwitzRiley::new(order),
                LinkwitzRiley::new(order),
                LinkwitzRiley::new(order),
            ],
            comp: [
                LinkwitzRiley::new(order),
                LinkwitzRiley::new(order),
                LinkwitzRiley::new(order),
            ],
            lanes: LaneCrossover::new(),
        };
        c.set_frequencies(sample_rate, freqs);
        c
    }

    /// Number of bands, 2..=4.
    pub fn bands(&self) -> usize {
        self.bands
    }

    /// Clears the filter state and keeps the crossover frequencies.
    pub fn reset(&mut self) {
        for f in self.splits.iter_mut().chain(self.comp.iter_mut()) {
            f.reset();
        }
        self.lanes.reset();
    }

    /// Sets the crossover frequencies (safe to call every sample). Non-finite
    /// entries keep the previous value; a frequency below its predecessor is
    /// raised to it.
    pub fn set_frequencies(&mut self, sample_rate: f32, freqs: &[f32]) {
        let n = self.bands - 1;
        let copy_lanes = self.splits[0].order != LrOrder::Lr4;
        let mut prev = 1.0_f32;
        for i in 0..n {
            let f = match freqs.get(i).copied() {
                Some(f) if f.is_finite() => f,
                Some(_) => continue,
                None => freqs.last().copied().filter(|v| v.is_finite()).unwrap_or(1000.0),
            };
            let f = f.max(prev);
            prev = f;
            self.splits[i].set_coeffs(sample_rate, f, copy_lanes);
            match (n, i) {
                (3, 1) => self.comp[0].set_coeffs(sample_rate, f, copy_lanes),
                (3, 2) => {
                    self.comp[1].set_coeffs(sample_rate, f, copy_lanes);
                    self.comp[2].set_coeffs(sample_rate, f, copy_lanes);
                }
                (2, 1) => self.comp[0].set_coeffs(sample_rate, f, copy_lanes),
                _ => {}
            }
        }
        if self.splits[0].order == LrOrder::Lr4 {
            let bands = self.bands;
            self.lanes.copy_from(bands, &self.splits, &self.comp);
        }
    }

    /// Splits one sample. Returns the bands low to high; entries at and above
    /// [`Crossover::bands`] are `0.0`.
    #[inline]
    pub fn process_sample(&mut self, x: f32) -> [f32; MAX_BANDS] {
        if self.splits[0].order == LrOrder::Lr4 {
            let bands = self.bands;
            return self.lanes.process(x, bands);
        }
        let mut out = [0.0; MAX_BANDS];
        let (l1, h1) = self.splits[0].process_sample(x);
        match self.bands {
            2 => {
                out[0] = l1;
                out[1] = h1;
            }
            3 => {
                let (l2, h2) = self.splits[1].process_sample(h1);
                out[0] = self.comp[0].process_allpass(l1);
                out[1] = l2;
                out[2] = h2;
            }
            _ => {
                let (l2, h2) = self.splits[1].process_sample(h1);
                let (l3, h3) = self.splits[2].process_sample(h2);
                let a0 = self.comp[0].process_allpass(l1);
                out[0] = self.comp[1].process_allpass(a0);
                out[1] = self.comp[2].process_allpass(l2);
                out[2] = l3;
                out[3] = h3;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filters::ButterworthKind;

    #[derive(Clone)]
    struct PlainSplit {
        order: LrOrder,
        low: [Butterworth; 2],
        high: [Butterworth; 2],
    }

    impl PlainSplit {
        fn new(order: LrOrder) -> Self {
            Self {
                order,
                low: [Butterworth::new(), Butterworth::new()],
                high: [Butterworth::new(), Butterworth::new()],
            }
        }
        fn set(&mut self, fs: f32, f: f32) {
            let n = self.order.butterworth_order();
            for b in &mut self.low {
                b.set(ButterworthKind::LowPass, n, fs, f);
            }
            for b in &mut self.high {
                b.set(ButterworthKind::HighPass, n, fs, f);
            }
        }
        fn reset(&mut self) {
            for b in self.low.iter_mut().chain(self.high.iter_mut()) {
                b.reset();
            }
        }
        fn process(&mut self, x: f32) -> (f32, f32) {
            let lo0 = self.low[0].process_sample(x);
            let lo = self.low[1].process_sample(lo0);
            let hi0 = self.high[0].process_sample(x);
            let hi = self.high[1].process_sample(hi0);
            if self.order == LrOrder::Lr2 {
                (lo, -hi)
            } else {
                (lo, hi)
            }
        }
        fn allpass(&mut self, x: f32) -> f32 {
            let (lo, hi) = self.process(x);
            lo + hi
        }
    }

    struct PlainXo {
        bands: usize,
        splits: [PlainSplit; 3],
        comp: [PlainSplit; 3],
    }

    impl PlainXo {
        fn new(order: LrOrder, bands: usize, fs: f32, freqs: &[f32]) -> Self {
            let mut c = Self {
                bands,
                splits: [PlainSplit::new(order), PlainSplit::new(order), PlainSplit::new(order)],
                comp: [PlainSplit::new(order), PlainSplit::new(order), PlainSplit::new(order)],
            };
            c.set_frequencies(fs, freqs);
            c
        }
        fn set_frequencies(&mut self, fs: f32, freqs: &[f32]) {
            let n = self.bands - 1;
            let mut prev = 1.0f32;
            for i in 0..n {
                let f = match freqs.get(i).copied() {
                    Some(f) if f.is_finite() => f,
                    Some(_) => continue,
                    None => freqs.last().copied().filter(|v| v.is_finite()).unwrap_or(1000.0),
                };
                let f = f.max(prev);
                prev = f;
                self.splits[i].set(fs, f);
                match (n, i) {
                    (3, 1) => self.comp[0].set(fs, f),
                    (3, 2) => {
                        self.comp[1].set(fs, f);
                        self.comp[2].set(fs, f);
                    }
                    (2, 1) => self.comp[0].set(fs, f),
                    _ => {}
                }
            }
        }
        fn reset(&mut self) {
            for f in self.splits.iter_mut().chain(self.comp.iter_mut()) {
                f.reset();
            }
        }
        fn process_sample(&mut self, x: f32) -> [f32; MAX_BANDS] {
            let mut out = [0.0; MAX_BANDS];
            let (l1, h1) = self.splits[0].process(x);
            match self.bands {
                2 => {
                    out[0] = l1;
                    out[1] = h1;
                }
                3 => {
                    let (l2, h2) = self.splits[1].process(h1);
                    out[0] = self.comp[0].allpass(l1);
                    out[1] = l2;
                    out[2] = h2;
                }
                _ => {
                    let (l2, h2) = self.splits[1].process(h1);
                    let (l3, h3) = self.splits[2].process(h2);
                    let a0 = self.comp[0].allpass(l1);
                    out[0] = self.comp[1].allpass(a0);
                    out[1] = self.comp[2].allpass(l2);
                    out[2] = l3;
                    out[3] = h3;
                }
            }
            out
        }
    }

    fn check(
        a: &mut Crossover,
        b: &mut PlainXo,
        x: f32,
        order: LrOrder,
        bands: usize,
        fs: f32,
        i: usize,
    ) {
        let (u, v) = (a.process_sample(x), b.process_sample(x));
        for (k, (ua, vb)) in u.iter().zip(v.iter()).enumerate() {
            assert_eq!(
                ua.to_bits(),
                vb.to_bits(),
                "{order:?} {bands} bands fs {fs} i {i} band {k} x {x}"
            );
        }
    }

    #[test]
    fn lanes_match_the_scalar_cascade_for_all_orders() {
        let mut rng = 0x1234_5678_9abc_def1u64;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng >> 40) as f32 / 16_777_216.0 - 1.0
        };
        for order in [LrOrder::Lr2, LrOrder::Lr4, LrOrder::Lr8] {
            for bands in 2..=4 {
                for fs in [44_100.0f32, 48_000.0, 96_000.0] {
                    let mut a = Crossover::new(order, bands, fs, &[150.0, 1000.0, 5000.0]);
                    let mut b = PlainXo::new(order, bands, fs, &[150.0, 1000.0, 5000.0]);
                    for i in 0..1200 {
                        let x = match i {
                            0..=31 => if i % 2 == 0 { 0.0 } else { -0.0 },
                            300 => f32::NAN,
                            301 => f32::INFINITY,
                            302 => f32::NEG_INFINITY,
                            303 => 1e-40,
                            304 => f32::MAX,
                            305 => -f32::MAX,
                            600 => 0.0,
                            601 => -0.0,
                            _ => next(),
                        };
                        if (1000..1100).contains(&i) {
                            let freqs = [100.0 + i as f32, 1000.0 + i as f32, 5000.0 + i as f32];
                            a.set_frequencies(fs, &freqs);
                            b.set_frequencies(fs, &freqs);
                        }
                        check(&mut a, &mut b, x, order, bands, fs, i);
                        if i == 700 {
                            let freqs = [80.0, 900.0, 3000.0];
                            a.set_frequencies(fs, &freqs);
                            b.set_frequencies(fs, &freqs);
                        }
                        if i == 850 {
                            let freqs = [f32::NAN, 700.0, f32::INFINITY];
                            a.set_frequencies(fs, &freqs);
                            b.set_frequencies(fs, &freqs);
                        }
                        if i == 950 {
                            a.reset();
                            b.reset();
                        }
                    }
                    for i in 0..2500 {
                        let x = if i % 2 == 0 { 0.0 } else { -0.0 };
                        check(&mut a, &mut b, x, order, bands, fs, 2000 + i);
                    }
                    a.reset();
                    b.reset();
                    for i in 0..16 {
                        let x = if i % 2 == 0 { 0.0 } else { -0.0 };
                        check(&mut a, &mut b, x, order, bands, fs, 5000 + i);
                    }
                }
            }
        }
    }

    #[test]
    fn split_lanes_match_scalar_for_all_orders() {
        let mut rng = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng >> 40) as f32 / 16_777_216.0 - 1.0
        };
        let check_split = |a: &mut LinkwitzRiley, b: &mut PlainSplit, x: f32, order: LrOrder, i: usize| {
            let (la, ha) = a.process_sample(x);
            let (lb, hb) = b.process(x);
            assert_eq!(
                (la.to_bits(), ha.to_bits()),
                (lb.to_bits(), hb.to_bits()),
                "{order:?} i {i} x {x}"
            );
        };
        for order in [LrOrder::Lr2, LrOrder::Lr4, LrOrder::Lr8] {
            for fs in [48_000.0f32, 96_000.0] {
                let mut a = LinkwitzRiley::new(order);
                let mut b = PlainSplit::new(order);
                for (i, x) in [1.0, -1.0, 0.0, -0.0, f32::NAN, f32::INFINITY, 1e-40, f32::MAX, 0.25]
                    .into_iter()
                    .enumerate()
                {
                    check_split(&mut a, &mut b, x, order, i);
                }
                a.reset();
                b.reset();
                a.set(fs, 800.0);
                b.set(fs, 800.0);
                for i in 0..3000 {
                    let x = match i {
                        0..=15 => if i % 2 == 0 { 0.0 } else { -0.0 },
                        500 => f32::NAN,
                        501 => f32::INFINITY,
                        502 => f32::NEG_INFINITY,
                        503 => 1e-40,
                        504 => f32::MAX,
                        505 => -f32::MAX,
                        _ => next(),
                    };
                    if (1000..1100).contains(&i) {
                        a.set(fs, 100.0 + i as f32);
                        b.set(fs, 100.0 + i as f32);
                    }
                    check_split(&mut a, &mut b, x, order, i);
                    if i == 700 {
                        a.reset();
                        b.reset();
                    }
                    if i == 800 {
                        a.set(fs, 300.0);
                        b.set(fs, 300.0);
                    }
                }
                for i in 0..2500 {
                    let x = if i % 2 == 0 { 0.0 } else { -0.0 };
                    check_split(&mut a, &mut b, x, order, 4000 + i);
                }
                assert_eq!(a.process_allpass(0.5).to_bits(), b.allpass(0.5).to_bits());
            }
        }
    }
}
