//! The CELT layer (RFC 6716, section 4.3): one frame of 2.5 to 20 ms at 48 kHz.

use super::alloc::{allocate, caps, Allocation, PerBand, Request, BANDS, BITRES, MAX_FINE_BITS};
use super::bands::{decode_bands, next_random, renormalise, Shape};
use super::mdct::{Mdct, OVERLAP};
use super::range::RangeDecoder;
use super::tables::{EBANDS, E_MEANS, E_PROB_MODEL};

/// Longest frame, in samples.
pub(super) const MAX_FRAME: usize = 960;
/// Farthest look back of the postfilter: a period of 1022 and two taps.
const HISTORY: usize = 1024;
const SHORT: usize = 120;
/// Log energy of silence.
const SILENT: f32 = -28.0;

type Energies = [[f32; BANDS]; 2];

#[derive(Clone, Copy, Default)]
struct Postfilter {
    period: usize,
    gain: f32,
    tapset: usize,
}

struct Channel {
    /// The last `HISTORY` samples, the frame, and the overlap into the next one.
    signal: [f32; HISTORY + MAX_FRAME + OVERLAP],
    deemphasis: f32,
}

/// What does not survive a reset.
struct State {
    channels: [Channel; 2],
    energy: Energies,
    energy_1: Energies,
    energy_2: Energies,
    seed: u32,
    postfilter: Postfilter,
    postfilter_old: Postfilter,
    lost: u32,
}

impl State {
    fn new() -> Self {
        Self {
            channels: [0; 2].map(|_| Channel { signal: [0.0; HISTORY + MAX_FRAME + OVERLAP], deemphasis: 0.0 }),
            energy: [[0.0; BANDS]; 2],
            energy_1: [[SILENT; BANDS]; 2],
            energy_2: [[SILENT; BANDS]; 2],
            seed: 0,
            postfilter: Postfilter::default(),
            postfilter_old: Postfilter::default(),
            lost: 0,
        }
    }
}

pub(super) struct Celt {
    /// Channels put out; a packet may have another count.
    channels: usize,
    mdct: Mdct,
    state: Box<State>,
}

/// The parts of a frame that the packet, not the CELT data, decides.
#[derive(Clone, Copy)]
pub(super) struct Format {
    /// Channels in the packet.
    pub(super) channels: usize,
    /// First band: 17 in hybrid frames, else 0.
    pub(super) start: usize,
    pub(super) end: usize,
    /// The frame has `120 << lm` samples.
    pub(super) lm: usize,
}

impl Celt {
    pub(super) fn new(channels: usize) -> Self {
        Self { channels, mdct: Mdct::new(), state: Box::new(State::new()) }
    }

    /// The rising half of the window.
    pub(super) fn window(&self) -> [f32; OVERLAP] {
        self.mdct.window
    }

    pub(super) fn reset(&mut self) {
        *self.state = State::new();
    }

    /// Decodes a frame into interleaved `out`. `None` when it uses more bits than it has.
    pub(super) fn decode(&mut self, dec: &mut RangeDecoder, format: Format, out: &mut [f32]) -> Option<()> {
        let Format { channels, start, end, lm } = format;
        let state = &mut *self.state;
        let n = SHORT << lm;
        if channels == 1 {
            for band in 0..BANDS {
                state.energy[0][band] = state.energy[0][band].max(state.energy[1][band]);
            }
        }
        let len = dec.len_bits();
        let silence = dec.tell() >= len || (dec.tell() == 1 && dec.bit_logp(15));
        if silence {
            dec.use_up();
        }
        let mut postfilter = Postfilter::default();
        if start == 0 && dec.tell() + 16 <= len && dec.bit_logp(1) {
            let octave = dec.uint(6);
            postfilter.period = (16 << octave) + dec.bits(4 + octave) as usize - 1;
            postfilter.gain = 0.09375 * (dec.bits(3) + 1) as f32;
            if dec.tell() + 2 <= len {
                postfilter.tapset = dec.icdf(&[2, 1, 0], 2);
            }
        }
        let transient = lm > 0 && dec.tell() + 3 <= len && dec.bit_logp(3);
        let intra = dec.tell() + 3 <= len && dec.bit_logp(3);
        coarse_energy(dec, &mut state.energy, format, intra);
        let tf = time_resolution(dec, format, transient);
        let spread = if dec.tell() + 4 <= len { dec.icdf(&[25, 23, 2, 0], 5) } else { 2 };

        let cap = caps(lm, channels);
        let mut boost: PerBand = [0; BANDS];
        let mut total = len << BITRES;
        let mut logp = 6;
        for band in start..end {
            let width = (channels as i32 * i32::from(EBANDS[band + 1] - EBANDS[band])) << lm;
            let step = (width << BITRES).min(width.max(6 << BITRES));
            let mut loop_logp = logp;
            while dec.tell_frac() + (loop_logp << BITRES) < total && boost[band] < cap[band] && dec.bit_logp(loop_logp as u32) {
                boost[band] += step;
                total -= step;
                loop_logp = 1;
            }
            if boost[band] > 0 {
                logp = (logp - 1).max(2);
            }
        }
        let trim = if dec.tell_frac() + (6 << BITRES) <= total {
            dec.icdf(&[126, 124, 119, 109, 87, 41, 19, 9, 4, 2, 0], 7) as i32
        } else {
            5
        };
        let bits = (len << BITRES) - dec.tell_frac() - 1;
        let anti_collapse_bits = if transient && lm >= 2 && bits >= (lm as i32 + 2) << BITRES { 1 << BITRES } else { 0 };
        let request = Request { start, end, boost: &boost, cap: &cap, trim, total: bits - anti_collapse_bits, channels, lm };
        let allocation = allocate(dec, &request);
        for band in start..end {
            let fine = allocation.fine[band];
            for energy in state.energy.iter_mut().take(channels).filter(|_| fine > 0) {
                energy[band] += (dec.bits(fine as u32) as f32 + 0.5) / (1 << fine) as f32 - 0.5;
            }
        }

        let mut shapes = [[0.0; MAX_FRAME]; 2];
        let [left, right] = &mut shapes;
        let shape = Shape { start, end, lm, transient, spread, tf: &tf, allocation: &allocation, total: (len << BITRES) - anti_collapse_bits };
        let right = (channels == 2).then_some(&mut right[..n]);
        let masks = decode_bands(dec, &shape, &mut left[..n], right, &mut state.seed);
        let anti_collapse_on = anti_collapse_bits > 0 && dec.bits(1) == 1;
        last_energy_bits(dec, &mut state.energy, format, &allocation);
        if anti_collapse_on {
            anti_collapse(state, format, &masks, &allocation, &mut shapes);
        }
        if silence {
            state.energy[..channels].fill([SILENT; BANDS]);
            shapes = [[0.0; MAX_FRAME]; 2];
        }
        for (shape, energy) in shapes.iter_mut().zip(&state.energy).take(channels) {
            scale_bands(shape, energy, format);
        }
        if self.channels == 2 && channels == 1 {
            shapes[1] = shapes[0];
        } else if self.channels == 1 && channels == 2 {
            let [left, right] = &mut shapes;
            left.iter_mut().zip(right).for_each(|(l, r)| *l = 0.5 * (*l + *r));
        }
        for (channel, shape) in state.channels.iter_mut().zip(&shapes).take(self.channels) {
            synthesize(&mut self.mdct, channel, shape, lm, transient);
            let signal = &mut channel.signal;
            comb_filter(signal, 0..SHORT, state.postfilter_old, state.postfilter, &self.mdct.window);
            if lm > 0 {
                comb_filter(signal, SHORT..n, state.postfilter, postfilter, &self.mdct.window);
            }
        }
        state.postfilter_old = if lm > 0 { postfilter } else { state.postfilter };
        state.postfilter = postfilter;

        if channels == 1 {
            state.energy[1] = state.energy[0];
        }
        if transient {
            for (old, new) in state.energy_1.as_flattened_mut().iter_mut().zip(state.energy.as_flattened()) {
                *old = old.min(*new);
            }
        } else {
            state.energy_2 = state.energy_1;
            state.energy_1 = state.energy;
        }
        for c in 0..2 {
            for band in (0..start).chain(end..BANDS) {
                state.energy[c][band] = 0.0;
                state.energy_1[c][band] = SILENT;
                state.energy_2[c][band] = SILENT;
            }
        }
        state.seed = dec.range();
        state.lost = 0;
        self.finish(n, out);
        (dec.tell() <= len).then_some(())
    }

    /// Fills in for a frame that has no data: noise with the energies of the last frame, fading out.
    // shortcut: no pitch repetition, which only matters for packets lost on a network; add it when a stream reader needs it.
    pub(super) fn conceal(&mut self, format: Format, out: &mut [f32]) {
        let Format { start, end, lm, .. } = format;
        let state = &mut *self.state;
        let decay = if state.lost == 0 { 1.5 } else { 0.5 };
        for c in 0..self.channels {
            let mut shape = [0.0; MAX_FRAME];
            for band in start..end {
                state.energy[c][band] = (state.energy[c][band] - decay).max(SILENT);
                let bins = &mut shape[usize::from(EBANDS[band]) << lm..usize::from(EBANDS[band + 1]) << lm];
                for x in bins.iter_mut() {
                    state.seed = next_random(state.seed);
                    *x = (state.seed as i32 >> 20) as f32;
                }
                renormalise(bins, 1.0);
            }
            scale_bands(&mut shape, &state.energy[c], format);
            synthesize(&mut self.mdct, &mut state.channels[c], &shape, lm, false);
        }
        state.lost += 1;
        self.finish(SHORT << lm, out);
    }

    /// Undoes the encoder's pre-emphasis, writes the frame out and moves the history on.
    fn finish(&mut self, n: usize, out: &mut [f32]) {
        for (c, channel) in self.state.channels.iter_mut().enumerate().take(self.channels) {
            let mut m = channel.deemphasis;
            for (out, x) in out.iter_mut().skip(c).step_by(self.channels).zip(&channel.signal[HISTORY..HISTORY + n]) {
                // The tiny offset keeps silence out of the slow range of denormal numbers.
                let y = x + m + 1e-30;
                m = 0.850_006_1 * y;
                *out = y / 32768.0;
            }
            channel.deemphasis = m;
            channel.signal.copy_within(n..HISTORY + n + OVERLAP, 0);
        }
    }
}

/// Section 4.3.2.1.
fn coarse_energy(dec: &mut RangeDecoder, energy: &mut Energies, format: Format, intra: bool) {
    let Format { channels, start, end, lm } = format;
    let (coef, beta) = if intra {
        (0.0, 4915.0 / 32768.0)
    } else {
        ([29440.0, 26112.0, 21248.0, 16384.0][lm] / 32768.0, [30147.0, 22282.0, 12124.0, 6554.0][lm] / 32768.0)
    };
    let model = &E_PROB_MODEL[lm][usize::from(intra)];
    let mut previous = [0.0f32; 2];
    for band in start..end {
        for (energy, previous) in energy.iter_mut().zip(&mut previous).take(channels) {
            let left = dec.len_bits() - dec.tell();
            let q = if left >= 15 {
                let at = 2 * band.min(20);
                dec.laplace(u32::from(model[at]) << 7, u32::from(model[at + 1]) << 6)
            } else if left >= 2 {
                [0, -1, 1][dec.icdf(&[2, 1, 0], 2)]
            } else if left >= 1 {
                -i32::from(dec.bit_logp(1))
            } else {
                -1
            };
            let q = q as f32;
            energy[band] = coef * energy[band].max(-9.0) + *previous + q;
            *previous += q - beta * q;
        }
    }
}

/// How each band trades time for frequency resolution (section 4.3.1).
fn time_resolution(dec: &mut RangeDecoder, format: Format, transient: bool) -> PerBand {
    const SELECT: [[[[i32; 2]; 2]; 2]; 4] = [
        [[[0, -1], [0, -1]], [[0, -1], [0, -1]]],
        [[[0, -1], [0, -2]], [[1, 0], [1, -1]]],
        [[[0, -2], [0, -3]], [[2, 0], [1, -1]]],
        [[[0, -2], [0, -3]], [[3, 0], [1, -1]]],
    ];
    let mut logp = if transient { 2 } else { 4 };
    let mut budget = dec.len_bits();
    let select_bit = format.lm > 0 && dec.tell() + logp < budget;
    budget -= i32::from(select_bit);
    let mut now = false;
    let mut changed = false;
    let mut flags = [false; BANDS];
    for flag in &mut flags[format.start..format.end] {
        if dec.tell() + logp <= budget {
            now ^= dec.bit_logp(logp as u32);
            changed |= now;
        }
        *flag = now;
        logp = if transient { 4 } else { 5 };
    }
    let table = &SELECT[format.lm][usize::from(transient)];
    let select = select_bit && table[0][usize::from(changed)] != table[1][usize::from(changed)] && dec.bit_logp(1);
    flags.map(|flag| table[usize::from(select)][usize::from(flag)])
}

/// Spends bits that are left over on one more bit of energy (section 4.3.2.2).
fn last_energy_bits(dec: &mut RangeDecoder, energy: &mut Energies, format: Format, allocation: &Allocation) {
    let channels = format.channels as i32;
    let mut left = dec.len_bits() - dec.tell();
    for low_priority in [false, true] {
        for band in format.start..format.end {
            let fine = allocation.fine[band];
            if left < channels || fine >= MAX_FINE_BITS || allocation.low_priority[band] != low_priority {
                continue;
            }
            for energy in energy.iter_mut().take(format.channels) {
                energy[band] += (dec.bits(1) as f32 - 0.5) / (2 << fine) as f32;
            }
            left -= channels;
        }
    }
}

/// Puts noise into short blocks that got no pulses after a transient (section 4.3.5).
fn anti_collapse(state: &mut State, format: Format, masks: &[[u32; 2]; BANDS], allocation: &Allocation, shapes: &mut [[f32; MAX_FRAME]; 2]) {
    let Format { channels, start, end, lm } = format;
    for band in start..end {
        let bins = usize::from(EBANDS[band]) << lm..usize::from(EBANDS[band + 1]) << lm;
        let n = bins.len();
        let depth = (1 + allocation.pulses[band]) / n as i32;
        let limit = 0.5 * (-0.125 * depth as f32).exp2();
        for c in 0..channels {
            let mut before = [state.energy_1[c][band], state.energy_2[c][band]];
            if channels == 1 {
                before = [before[0].max(state.energy_1[1][band]), before[1].max(state.energy_2[1][band])];
            }
            let rise = (state.energy[c][band] - before[0].min(before[1])).max(0.0);
            let mut r = 2.0 * (-rise).exp2();
            if lm == 3 {
                r *= std::f32::consts::SQRT_2;
            }
            let r = r.min(limit) / (n as f32).sqrt();
            let shape = &mut shapes[c][bins.clone()];
            let empty = !masks[band][c] & ((1 << (1 << lm)) - 1);
            for block in (0..1 << lm).filter(|block| empty >> block & 1 == 1) {
                for x in shape[block..].iter_mut().step_by(1 << lm) {
                    state.seed = next_random(state.seed);
                    *x = if state.seed & 0x8000 != 0 { r } else { -r };
                }
            }
            if empty != 0 {
                renormalise(shape, 1.0);
            }
        }
    }
}

/// Gives the shapes their energy, and clears what is outside the bands.
fn scale_bands(shape: &mut [f32; MAX_FRAME], energy: &[f32; BANDS], format: Format) {
    for band in format.start..format.end {
        // The cap keeps damaged streams finite (RFC 8251, section 8).
        let gain = (energy[band] + E_MEANS[band]).min(32.0).exp2();
        shape[usize::from(EBANDS[band]) << format.lm..usize::from(EBANDS[band + 1]) << format.lm].iter_mut().for_each(|x| *x *= gain);
    }
}

fn synthesize(mdct: &mut Mdct, channel: &mut Channel, shape: &[f32], lm: usize, transient: bool) {
    let n = SHORT << lm;
    let out = &mut channel.signal[HISTORY..];
    out[OVERLAP..n + OVERLAP].fill(0.0);
    if transient {
        for block in 0..1 << lm {
            mdct.backward(shape, block, 1 << lm, 0, &mut out[block * SHORT..]);
        }
    } else {
        mdct.backward(shape, 0, 1, lm, out);
    }
}

/// The pitch postfilter (section 4.3.7.1), which fades from one setting to the next.
fn comb_filter(signal: &mut [f32], range: std::ops::Range<usize>, from: Postfilter, to: Postfilter, window: &[f32; OVERLAP]) {
    const TAPS: [[f32; 3]; 3] = [[0.306_640_62, 0.217_041_02, 0.129_638_67], [0.463_867_2, 0.268_066_4, 0.0], [0.799_804_7, 0.100_097_656, 0.0]];
    if from.gain == 0.0 && to.gain == 0.0 {
        return;
    }
    let setup = |f: Postfilter| (f.period.max(15), TAPS[f.tapset].map(|t| t * f.gain));
    let ((t0, g0), (t1, g1)) = (setup(from), setup(to));
    let taps = |signal: &[f32], at: usize, g: [f32; 3]| g[0] * signal[at] + g[1] * (signal[at - 1] + signal[at + 1]) + g[2] * (signal[at - 2] + signal[at + 2]);
    for i in range.clone() {
        let at = HISTORY + i;
        let fade = window.get(i - range.start).map_or(1.0, |w| w * w);
        let mut y = signal[at] + fade * taps(signal, at - t1, g1);
        if fade < 1.0 {
            y += (1.0 - fade) * taps(signal, at - t0, g0);
        }
        signal[at] = y;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absurd_energies_stay_finite() {
        let mut shape = [1.0; MAX_FRAME];
        scale_bands(&mut shape, &[1e6; BANDS], Format { channels: 1, start: 0, end: BANDS, lm: 3 });
        assert_eq!(shape[0], 32f32.exp2());
    }
}
