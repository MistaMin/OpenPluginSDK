//! The SILK layer (RFC 6716, section 4.2): speech at 8, 12 or 16 kHz, put out at 48 kHz.
//! It works on whole numbers and gives the same samples on every machine.

use super::lsf::{expand_bandwidth, filter, inverse_gain, smooth, Codebook, Indices, MAX_ORDER, NARROW, WIDE};
use super::math::{divide, inverse, log2lin, random, round, sat16, smlawb, smulwb, smulww};
use super::range::RangeDecoder;
use super::resampler::Resampler;
use super::tables::*;

/// Samples of 20 ms at 16 kHz.
const MAX_FRAME: usize = 320;
const MAX_SUBFRAME: usize = 80;
/// Samples of a 20 ms frame at 48 kHz.
const MAX_OUT: usize = 960;
const TAPS: usize = 5;

const UNIFORM_3: [u8; 3] = [171, 85, 0];
const UNIFORM_4: [u8; 4] = [192, 128, 64, 0];
const UNIFORM_5: [u8; 5] = [205, 154, 102, 51, 0];
const UNIFORM_6: [u8; 6] = [213, 171, 128, 85, 43, 0];
const UNIFORM_8: [u8; 8] = [224, 192, 160, 128, 96, 64, 32, 0];

#[derive(Clone, Copy, PartialEq)]
enum Signal {
    Inactive,
    Unvoiced,
    Voiced,
}

/// What a frame may take over from the one before it.
#[derive(Clone, Copy, PartialEq)]
enum Coding {
    Independent,
    /// Independent, but without a scale for the long-term filter.
    IndependentNoScale,
    Conditional,
}

/// The numbers read for one frame, before they mean anything (section 4.2.7).
struct Frame {
    signal: Signal,
    /// The excitation offset, Q10.
    offset: i32,
    gains: [i32; 4],
    lsf: Indices,
    /// How far the first half is between the last frame's envelope and this one's, in quarters.
    interpolation: i32,
    lags: [usize; 4],
    long_term: [[i8; TAPS]; 4],
    long_term_scale: i32,
    seed: i32,
    pulses: [i32; MAX_FRAME],
}

/// Comfort noise, learnt from inactive frames and played in frames without data.
#[derive(Clone)]
struct Noise {
    khz: usize,
    lsf: [i32; MAX_ORDER],
    gain: i32,
    excitation: [i32; MAX_FRAME],
    history: [i32; MAX_ORDER],
    seed: i32,
}

impl Noise {
    fn new(khz: usize, order: usize) -> Self {
        let step = 32767 / (order as i32 + 1);
        Self {
            khz,
            lsf: std::array::from_fn(|i| step * (i as i32 + 1)),
            gain: 0,
            excitation: [0; MAX_FRAME],
            history: [0; MAX_ORDER],
            seed: 3_176_576,
        }
    }
}

/// One channel: mid or side.
struct Channel {
    khz: usize,
    subframes: usize,
    codebook: &'static Codebook,
    first_after_reset: bool,
    lost: u32,
    // What later frames are coded against.
    gain_index: i32,
    lag_index: i32,
    read_voiced: bool,
    signal: Signal,
    lsf: [i32; MAX_ORDER],
    // The synthesis filters' memories.
    gain: i32,
    short_term: [i32; MAX_ORDER],
    /// The last 20 ms put out.
    history: [i16; MAX_FRAME],
    excitation: [i32; MAX_FRAME],
    filter: [i16; MAX_ORDER],
    noise_scale: i32,
    noise_seed: i32,
    noise: Noise,
    resampler: Resampler,
}

/// `history[i]` is the sample `i + 1` ago, counted from the end.
fn predict(before: &[i32], filter: &[i16]) -> i32 {
    let sum = filter.len() as i32 / 2;
    before.iter().rev().zip(filter).fold(sum, |sum, (&x, &a)| smlawb(sum, x, a.into()))
}

impl Channel {
    fn new() -> Self {
        Self {
            khz: 0,
            subframes: 0,
            codebook: &NARROW,
            first_after_reset: true,
            lost: 0,
            gain_index: 0,
            lag_index: 0,
            read_voiced: false,
            signal: Signal::Inactive,
            lsf: [0; MAX_ORDER],
            gain: 65536,
            short_term: [0; MAX_ORDER],
            history: [0; MAX_FRAME],
            excitation: [0; MAX_FRAME],
            filter: [0; MAX_ORDER],
            noise_scale: 0,
            noise_seed: 0,
            noise: Noise::new(0, 10),
            resampler: Resampler::new(8),
        }
    }

    fn subframe(&self) -> usize {
        5 * self.khz
    }

    fn frame(&self) -> usize {
        self.subframes * self.subframe()
    }

    fn set_rate(&mut self, khz: usize, subframes: usize) {
        self.subframes = subframes;
        if self.khz != khz {
            self.khz = khz;
            self.codebook = if khz == 16 { &WIDE } else { &NARROW };
            self.resampler = Resampler::new(khz);
            self.forget();
        }
    }

    /// Starts the filters and the predictions anew.
    fn forget(&mut self) {
        self.first_after_reset = true;
        self.gain_index = 10;
        self.signal = Signal::Inactive;
        self.history = [0; MAX_FRAME];
        self.short_term = [0; MAX_ORDER];
    }

    fn read(&mut self, dec: &mut RangeDecoder, active: bool, coding: Coding) -> Frame {
        let kind = if active { dec.icdf(&TYPE_OFFSET_VAD_ICDF, 8) + 2 } else { dec.icdf(&TYPE_OFFSET_NO_VAD_ICDF, 8) };
        let signal = [Signal::Inactive, Signal::Unvoiced, Signal::Voiced][kind / 2];
        let voiced = signal == Signal::Voiced;
        let mut gains = [0; 4];
        for (i, gain) in gains.iter_mut().enumerate().take(self.subframes) {
            *gain = if i > 0 || coding == Coding::Conditional {
                dec.icdf(&DELTA_GAIN_ICDF, 8)
            } else {
                8 * dec.icdf(&GAIN_ICDF[kind / 2], 8) + dec.icdf(&UNIFORM_8, 8)
            } as i32;
        }
        let lsf = self.codebook.read(dec, voiced);
        let interpolation = if self.subframes == 4 { dec.icdf(&NLSF_INTERPOLATION_ICDF, 8) as i32 } else { 4 };
        let mut lags = [0; 4];
        let mut long_term = [[0; TAPS]; 4];
        let mut long_term_scale = 0;
        if voiced {
            let delta = if coding == Coding::Conditional && self.read_voiced {
                dec.icdf(&PITCH_DELTA_ICDF, 8) as i32
            } else {
                0
            };
            if delta > 0 {
                self.lag_index += delta - 9;
            } else {
                let low: &[u8] = match self.khz {
                    8 => &UNIFORM_4,
                    12 => &UNIFORM_6,
                    _ => &UNIFORM_8,
                };
                self.lag_index = (dec.icdf(&PITCH_LAG_ICDF, 8) * self.khz / 2 + dec.icdf(low, 8)) as i32;
            }
            let icdf: &[u8] = match (self.khz, self.subframes) {
                (8, 4) => &PITCH_CONTOUR_NB_ICDF,
                (8, _) => &PITCH_CONTOUR_10_MS_NB_ICDF,
                (_, 4) => &PITCH_CONTOUR_ICDF,
                _ => &PITCH_CONTOUR_10_MS_ICDF,
            };
            let contour = dec.icdf(icdf, 8);
            let (min, max) = (2 * self.khz as i32, 18 * self.khz as i32);
            for (k, lag) in lags.iter_mut().enumerate().take(self.subframes) {
                let offset = match (self.khz, self.subframes) {
                    (8, 4) => CB_LAGS_NB[k][contour],
                    (8, _) => CB_LAGS_10_MS_NB[k][contour],
                    (_, 4) => CB_LAGS[k][contour],
                    _ => CB_LAGS_10_MS[k][contour],
                };
                *lag = (min + self.lag_index + i32::from(offset)).clamp(min, max) as usize;
            }
            let book = dec.icdf(&LTP_PER_INDEX_ICDF, 8);
            for taps in long_term.iter_mut().take(self.subframes) {
                *taps = match book {
                    0 => LTP_GAIN_VQ_0[dec.icdf(&LTP_GAIN_ICDF_0, 8)],
                    1 => LTP_GAIN_VQ_1[dec.icdf(&LTP_GAIN_ICDF_1, 8)],
                    _ => LTP_GAIN_VQ_2[dec.icdf(&LTP_GAIN_ICDF_2, 8)],
                };
            }
            long_term_scale = [15565, 12288, 8192][if coding == Coding::Independent { dec.icdf(&[128, 64, 0], 8) } else { 0 }];
        }
        self.read_voiced = voiced;
        let seed = dec.icdf(&UNIFORM_4, 8) as i32;
        let pulses = read_pulses(dec, self.frame(), kind);
        let offset = QUANTIZATION_OFFSETS[usize::from(voiced)][kind % 2];
        Frame { signal, offset, gains, lsf, interpolation, lags, long_term, long_term_scale, seed, pulses }
    }

    /// Section 4.2.7.4.
    fn gains(&mut self, read: &[i32; 4], coding: Coding) -> [i32; 4] {
        let mut gains = [0; 4];
        for (k, gain) in gains.iter_mut().enumerate().take(self.subframes) {
            self.gain_index = if k == 0 && coding != Coding::Conditional {
                read[0].max(self.gain_index - 16)
            } else {
                let delta = read[k] - 4;
                let threshold = 8 + self.gain_index;
                self.gain_index + if delta > threshold { 2 * delta - threshold } else { delta }
            }
            .clamp(0, 63);
            *gain = log2lin((smulwb(1_907_825, self.gain_index) + 2090).min(3967));
        }
        gains
    }

    /// Turns the numbers of a frame into sound (sections 4.2.7.8.6 and 4.2.7.9).
    fn synthesize(&mut self, frame: &Frame, coding: Coding, out: &mut [i16]) -> [i32; 4] {
        let gains = self.gains(&frame.gains, coding);
        let order = self.codebook.order;
        let lsf = self.codebook.decode(&frame.lsf);
        let mut filters = [filter(&lsf[..order]); 2];
        let interpolated = frame.interpolation < 4 && !self.first_after_reset;
        if interpolated {
            let mixed: [i32; MAX_ORDER] = std::array::from_fn(|i| self.lsf[i] + ((frame.interpolation * (lsf[i] - self.lsf[i])) >> 2));
            filters[0] = filter(&mixed[..order]);
        }
        self.lsf = lsf;
        self.filter = filters[1];
        if self.lost > 0 {
            filters.iter_mut().for_each(|a| expand_bandwidth(&mut a[..order], 63570));
        }

        let mut seed = frame.seed;
        for (e, &pulse) in self.excitation.iter_mut().zip(&frame.pulses).take(out.len()) {
            seed = random(seed);
            let x = (pulse << 14) - (80 << 4) * pulse.signum() + (frame.offset << 4);
            *e = if seed < 0 { -x } else { x };
            seed = seed.wrapping_add(pulse);
        }

        let n = self.subframe();
        // 20 ms before the frame and the frame, whitened, Q15.
        let start = 20 * self.khz;
        let mut residual = [0i32; 2 * MAX_FRAME];
        for k in 0..self.subframes {
            let a = &filters[k / 2][..order];
            let gain = gains[k];
            let mut change = 65536;
            if gain != self.gain {
                change = divide(self.gain, gain, 16);
                self.short_term.iter_mut().for_each(|x| *x = smulww(change, *x));
            }
            self.gain = gain;
            let now = k * n;
            if frame.signal == Signal::Voiced {
                let lag = frame.lags[k];
                let reach = start + now - lag - TAPS / 2..start + now;
                if k == 0 || (k == 2 && interpolated) {
                    // The filter changed: whiten what was put out so far again.
                    let mut scale = inverse(gain, 47);
                    if k == 0 {
                        scale = smulwb(scale, frame.long_term_scale) << 2;
                    }
                    let mut before = [0i16; MAX_FRAME + 2 * MAX_SUBFRAME];
                    before[..start].copy_from_slice(&self.history[..start]);
                    before[start..start + now].copy_from_slice(&out[..now]);
                    for i in reach {
                        let predicted = before[i - order..i].iter().rev().zip(a).fold(0i32, |sum, (&x, &a)| sum.wrapping_add(i32::from(x) * i32::from(a)));
                        let white = sat16(round((i32::from(before[i]) << 12).wrapping_sub(predicted), 12));
                        residual[i] = smulwb(scale, white.into());
                    }
                } else if change != 65536 {
                    residual[reach].iter_mut().for_each(|x| *x = smulww(change, *x));
                }
            }
            let mut signal = [0i32; MAX_ORDER + MAX_SUBFRAME];
            signal[..MAX_ORDER].copy_from_slice(&self.short_term);
            for i in 0..n {
                let mut x = self.excitation[now + i];
                if frame.signal == Signal::Voiced {
                    let at = start + now + i;
                    let newest = at - frame.lags[k] + TAPS / 2;
                    let sum = (0..TAPS).fold(2, |sum, t| smlawb(sum, residual[newest - t], i32::from(frame.long_term[k][t]) << 7));
                    x = x.wrapping_add(sum << 1);
                    residual[at] = x << 1;
                }
                x = x.wrapping_add(predict(&signal[MAX_ORDER + i - order..MAX_ORDER + i], a) << 4);
                signal[MAX_ORDER + i] = x;
                out[now + i] = sat16(round(smulww(x, gain >> 6), 8));
            }
            self.short_term.copy_from_slice(&signal[n..n + MAX_ORDER]);
        }
        gains
    }

    /// Fills in for a frame without data: the last frame's excitation in random order, fading out.
    // shortcut: the pitch is not carried on, which only matters for packets lost on a network; add it when a stream reader needs it.
    fn conceal(&mut self, out: &mut [i16]) {
        let order = self.codebook.order;
        let filter = &mut self.filter[..order];
        if self.first_after_reset {
            filter.fill(0);
        }
        expand_bandwidth(filter, 64881);
        if self.lost == 0 {
            // The higher the filter's gain, the more noise would stand out.
            self.noise_scale = (inverse_gain(filter).clamp(1 << 22, 1 << 27) << 3) >> 16;
        }
        let fade = if self.lost == 0 { 32440 } else { 29491 };
        let mut signal = [0i32; MAX_ORDER + MAX_FRAME];
        signal[..MAX_ORDER].copy_from_slice(&self.short_term);
        let last = out.len().saturating_sub(128);
        for (i, out) in out.iter_mut().enumerate() {
            if i > 0 && i % (5 * self.khz) == 0 {
                self.noise_scale = (self.noise_scale * fade) >> 15;
            }
            self.noise_seed = random(self.noise_seed);
            let x = self.excitation[last + (self.noise_seed >> 25 & 127) as usize];
            let x = (smulwb(x, self.noise_scale) << 2).wrapping_add(predict(&signal[MAX_ORDER + i - order..MAX_ORDER + i], filter) << 4);
            signal[MAX_ORDER + i] = x;
            *out = sat16(round(smulww(x, self.gain >> 6), 8));
        }
        self.short_term.copy_from_slice(&signal[out.len()..out.len() + MAX_ORDER]);
    }

    /// Learns the background noise from an inactive frame.
    fn learn_noise(&mut self, gains: &[i32]) {
        for (slow, &new) in self.noise.lsf.iter_mut().zip(&self.lsf).take(self.codebook.order) {
            smooth(slow, new, 16348);
        }
        let n = self.subframe();
        let loudest = (0..gains.len()).rev().max_by_key(|&k| gains[k]).unwrap_or(0);
        self.noise.excitation.copy_within(..(gains.len() - 1) * n, n);
        self.noise.excitation[..n].copy_from_slice(&self.excitation[loudest * n..][..n]);
        gains.iter().for_each(|&gain| smooth(&mut self.noise.gain, gain, 4634));
    }

    fn add_noise(&mut self, out: &mut [i16]) {
        let order = self.codebook.order;
        let noise = &mut self.noise;
        let filter = filter(&noise.lsf[..order]);
        let mask = if out.len() < 127 {
            63
        } else if out.len() < 255 {
            127
        } else {
            255
        };
        let mut signal = [0i32; MAX_ORDER + MAX_FRAME];
        signal[..MAX_ORDER].copy_from_slice(&noise.history);
        for (i, out) in out.iter_mut().enumerate() {
            noise.seed = random(noise.seed);
            let x = noise.excitation[(noise.seed >> 24 & mask) as usize];
            let x = i32::from(sat16(smulww(x, noise.gain >> 4)));
            let sum = predict(&signal[MAX_ORDER + i - order..MAX_ORDER + i], &filter[..order]);
            signal[MAX_ORDER + i] = x.wrapping_add(sum << 4);
            *out = out.saturating_add(round(sum, 6) as i16);
        }
        noise.history.copy_from_slice(&signal[out.len()..out.len() + MAX_ORDER]);
    }

    /// Decodes one frame, or fills in for it without a range decoder.
    fn decode(&mut self, dec: Option<&mut RangeDecoder>, active: bool, coding: Coding, out: &mut [i16]) {
        if self.noise.khz != self.khz {
            self.noise = Noise::new(self.khz, self.codebook.order);
        }
        if let Some(dec) = dec {
            let frame = self.read(dec, active, coding);
            let gains = self.synthesize(&frame, coding, out);
            self.lost = 0;
            self.signal = frame.signal;
            self.first_after_reset = false;
            self.noise.history = [0; MAX_ORDER];
            self.remember(out);
            if frame.signal == Signal::Inactive {
                self.learn_noise(&gains[..self.subframes]);
            }
        } else {
            self.conceal(out);
            self.lost += 1;
            self.remember(out);
            self.add_noise(out);
        }
    }

    fn remember(&mut self, out: &[i16]) {
        let len = 20 * self.khz;
        self.history.copy_within(out.len()..len, 0);
        self.history[len - out.len()..len].copy_from_slice(out);
    }
}

/// Section 4.2.7.8.
fn read_pulses(dec: &mut RangeDecoder, len: usize, kind: usize) -> [i32; MAX_FRAME] {
    let mut pulses = [0; MAX_FRAME];
    let blocks = len.div_ceil(16);
    let level = dec.icdf(&RATE_LEVELS_ICDF[kind / 4], 8);
    // Pulses and extra low bits of each block.
    let mut sums = [(0, 0); MAX_FRAME / 16];
    for (sum, shifts) in &mut sums[..blocks] {
        *sum = dec.icdf(&PULSES_PER_BLOCK_ICDF[level], 8);
        while *sum == 17 {
            *shifts += 1;
            *sum = dec.icdf(&PULSES_PER_BLOCK_ICDF[9][usize::from(*shifts == 10)..], 8);
        }
    }
    for (block, &(sum, _)) in pulses.chunks_exact_mut(16).zip(&sums[..blocks]) {
        split_pulses(dec, block, sum);
    }
    for (block, &(_, shifts)) in pulses.chunks_exact_mut(16).zip(&sums[..blocks]) {
        for x in block.iter_mut().filter(|_| shifts > 0) {
            for _ in 0..shifts {
                *x = 2 * *x + dec.icdf(&[120, 0], 8) as i32;
            }
        }
    }
    for (block, &(sum, _)) in pulses.chunks_exact_mut(16).zip(&sums[..blocks]) {
        let sign = [SIGN_ICDF[kind][sum.min(6)], 0];
        for x in block.iter_mut().filter(|x| **x > 0) {
            if dec.icdf(&sign, 8) == 0 {
                *x = -*x;
            }
        }
    }
    pulses
}

/// Shares `sum` pulses out between both halves of a block, and so on down to single samples.
fn split_pulses(dec: &mut RangeDecoder, block: &mut [i32], sum: usize) {
    if sum == 0 {
        return;
    }
    if let [x] = block {
        *x = sum as i32;
        return;
    }
    let table = match block.len() {
        2 => &SHELL_CODE_0,
        4 => &SHELL_CODE_1,
        8 => &SHELL_CODE_2,
        _ => &SHELL_CODE_3,
    };
    let left = dec.icdf(&table[usize::from(SHELL_CODE_OFFSETS[sum])..], 8);
    let (a, b) = block.split_at_mut(block.len() / 2);
    split_pulses(dec, a, left);
    split_pulses(dec, b, sum - left);
}

/// The parts of a frame that the packet, not the SILK data, decides.
#[derive(Clone, Copy)]
pub(super) struct Format {
    pub(super) channels: usize,
    /// 8, 12 or 16.
    pub(super) khz: usize,
}

pub(super) struct Silk {
    /// Channels put out; a packet may have another count.
    channels: usize,
    last: Format,
    channel: [Channel; 2],
    /// The stereo predictors of the last frame, Q13.
    predictors: [i32; 2],
    /// The last two samples of mid and side.
    held: [[i16; 2]; 2],
    side_was_skipped: bool,
    turned_mono: bool,
}

impl Silk {
    pub(super) fn new(channels: usize) -> Self {
        Self {
            channels,
            last: Format { channels: 0, khz: 16 },
            channel: [Channel::new(), Channel::new()],
            predictors: [0; 2],
            held: [[0; 2]; 2],
            side_was_skipped: false,
            turned_mono: false,
        }
    }

    pub(super) fn reset(&mut self) {
        let last = self.last;
        *self = Self::new(self.channels);
        self.last = last;
    }

    /// Decodes the 10, 20, 40 or 60 ms of one Opus frame into interleaved `out`.
    pub(super) fn decode(&mut self, dec: &mut RangeDecoder, format: Format, ms: usize, out: &mut [i16]) {
        self.set_format(format, ms);
        let frames = ms.div_ceil(20);
        let channels = format.channels;
        let mut active = [[false; 3]; 2];
        let mut redundant = [[false; 3]; 2];
        for c in 0..channels {
            active[c][..frames].fill_with(|| dec.bit_logp(1));
            redundant[c][0] = dec.bit_logp(1);
        }
        for flags in redundant.iter_mut().take(channels).filter(|flags| flags[0] && frames > 1) {
            let bits = 1 + if frames == 2 { dec.icdf(&LBRR_FLAGS_2_ICDF, 8) } else { dec.icdf(&LBRR_FLAGS_3_ICDF, 8) };
            *flags = [0, 1, 2].map(|i| bits >> i & 1 == 1);
        }
        // Copies of frames of the last packet: read over them.
        for i in 0..frames {
            for c in 0..channels {
                if !redundant[c][i] {
                    continue;
                }
                if channels == 2 && c == 0 {
                    read_predictors(dec);
                    if !redundant[1][i] {
                        dec.icdf(&[64, 0], 8);
                    }
                }
                let coding = if i > 0 && redundant[c][i - 1] { Coding::Conditional } else { Coding::Independent };
                self.channel[c].read(dec, true, coding);
            }
        }
        for (i, out) in out.chunks_mut(MAX_OUT * self.channels).enumerate().take(frames) {
            let mut predictors = [0; 2];
            let mut skip_side = false;
            if channels == 2 {
                predictors = read_predictors(dec);
                skip_side = !active[1][i] && dec.icdf(&[64, 0], 8) == 1;
            }
            self.frame(Some((dec, [active[0][i], active[1][i]], i)), predictors, skip_side, out);
            self.side_was_skipped = skip_side;
        }
    }

    /// Fills in for `ms` without data.
    pub(super) fn conceal(&mut self, ms: usize, out: &mut [i16]) {
        self.set_format(self.last, ms);
        for out in out.chunks_mut(MAX_OUT * self.channels).take(ms.div_ceil(20)) {
            self.frame(None, self.predictors, false, out);
            self.channel.iter_mut().for_each(|c| c.gain_index = 10);
        }
    }

    fn set_format(&mut self, format: Format, ms: usize) {
        let more = format.channels > self.last.channels;
        if more {
            self.channel[1] = Channel::new();
        }
        for channel in self.channel.iter_mut().take(format.channels) {
            channel.set_rate(format.khz, if ms <= 10 { 2 } else { 4 });
        }
        if more && self.channels == 2 && format.channels == 2 {
            self.predictors = [0; 2];
            self.held[1] = [0; 2];
            self.channel[1].resampler = self.channel[0].resampler.clone();
        }
        self.turned_mono = format.channels < self.last.channels && self.channel[1].khz == format.khz;
        self.last = format;
    }

    /// Decodes one frame of all channels; `data` is the decoder, which channels are active and the frame's place in the packet.
    fn frame(&mut self, data: Option<(&mut RangeDecoder, [bool; 2], usize)>, predictors: [i32; 2], skip_side: bool, out: &mut [i16]) {
        let channels = self.last.channels;
        if channels == 2 && !skip_side && self.side_was_skipped {
            self.channel[1].forget();
        }
        let len = self.channel[0].frame();
        // Each channel after the last two samples of its frame before.
        let mut sound = [[0i16; MAX_FRAME + 2]; 2];
        let (mut dec, active, index) = match data {
            Some((dec, active, index)) => (Some(dec), active, index),
            None => (None, [false; 2], 0),
        };
        let has_side = if dec.is_some() { !skip_side } else { !self.side_was_skipped };
        for c in 0..channels {
            if c == 0 || has_side {
                let coding = if index == 0 {
                    Coding::Independent
                } else if c == 1 && self.side_was_skipped {
                    Coding::IndependentNoScale
                } else {
                    Coding::Conditional
                };
                self.channel[c].decode(dec.as_deref_mut(), active[c], coding, &mut sound[c][2..len + 2]);
            }
            sound[c][..2].copy_from_slice(&self.held[c]);
            self.held[c].copy_from_slice(&sound[c][len..len + 2]);
        }
        if channels == 2 && self.channels == 2 {
            self.unmix(&mut sound, predictors, len);
        }
        let outputs = self.channels;
        // In the first mono packet after stereo, the right channel's filter plays out what it holds.
        let sources = if channels == 1 && !self.turned_mono { 1 } else { outputs };
        for c in 0..sources {
            let sound = &sound[c.min(channels - 1)][1..=len];
            self.channel[c].resampler.process(sound, out.iter_mut().skip(c).step_by(outputs));
        }
        if sources < outputs {
            out.chunks_exact_mut(2).for_each(|x| x[1] = x[0]);
        }
    }

    /// Makes left and right from mid and side (section 4.2.8).
    fn unmix(&mut self, sound: &mut [[i16; MAX_FRAME + 2]; 2], predictors: [i32; 2], len: usize) {
        let [mid, side] = sound;
        let ramp = 8 * self.last.khz;
        let step = [0, 1].map(|i| round(i32::from((predictors[i] - self.predictors[i]) as i16) * (65536 / ramp as i32), 16));
        let mut now = self.predictors;
        for n in 0..len {
            if n < ramp {
                now = [now[0] + step[0], now[1] + step[1]];
            } else {
                now = predictors;
            }
            let [before, here, after] = [mid[n], mid[n + 1], mid[n + 2]].map(i32::from);
            let sum = smlawb(i32::from(side[n + 1]) << 8, (before + after + 2 * here) << 9, now[0]);
            let sum = smlawb(sum, here << 11, now[1]);
            side[n + 1] = sat16(round(sum, 8));
        }
        self.predictors = predictors;
        for (l, r) in mid[1..=len].iter_mut().zip(&mut side[1..=len]) {
            (*l, *r) = (l.saturating_add(*r), l.saturating_sub(*r));
        }
    }
}

/// Section 4.2.7.1.
fn read_predictors(dec: &mut RangeDecoder) -> [i32; 2] {
    let joint = dec.icdf(&STEREO_PRED_JOINT_ICDF, 8);
    let [first, second] = [joint / 5, joint % 5].map(|high| {
        let low = 3 * high + dec.icdf(&UNIFORM_3, 8);
        let fine = dec.icdf(&UNIFORM_5, 8) as i32;
        let step = smulwb(STEREO_PRED_QUANT[low + 1] - STEREO_PRED_QUANT[low], 6554);
        STEREO_PRED_QUANT[low] + step * (2 * fine + 1)
    });
    [first - second, second]
}
