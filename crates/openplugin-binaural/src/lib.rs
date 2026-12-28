//! Module: openplugin-binaural
//! Purpose: Binaural headphone rendering of speaker layouts (mono through 9.1.6) and ambisonic layouts (orders 1 to 7, ACN/SN3D) with SADIE II KU100 and KEMAR responses.
//! Dependencies: openplugin-core, openplugin-dsp.
//! Entry: `Binaural`, `Head`, `Error`.
//! Audio thread: `process`, `set_head`, `set_lfe_db` and `reset` allocate nothing, lock nothing and do not panic; `new` allocates.
//!
//! A speaker bus is filtered per speaker with the measured left- and
//! right-ear response of that speaker's direction, then summed to two ears.
//! An ambisonic bus (`SpeakerLayout::Ambisonic(1..=7)`, ACN order and SN3D
//! scaling) runs `(order + 1)^2` filter pairs, one per ambisonic channel and
//! ear, whose taps are already decoded filters. Absent, discrete and
//! out-of-range ambisonic layouts (`Ambisonic(0)`, `Ambisonic(8)`) are refused
//! by [`Binaural::new`] with [`Error::UnsupportedLayout`].
//!
//! The responses are the SADIE II measurements of the Neumann KU100 (D1) and
//! KEMAR (D2) dummy heads, 48 kHz, 256 taps. One leading sample is cut from all
//! directions (at least 60 dB below every original response's peak), and one
//! gain per head matches white noise on FC to the same noise sent to both ears
//! at -3 dB, so both heads are equally loud from the front. Speaker responses
//! are not equalised: FC is within 0.4 dB of its 1 kHz level from 20 to 100 Hz,
//! and across all directions and ears that range spans -1.7 dB to +4.9 dB. See
//! `data/README.md` and the `NOTICE` file.
//!
//! Ambisonic filters are computed once, off the audio thread, by
//! `examples/build_data.rs` and stored in `data/ku100_hoa.bin` and
//! `data/kemar_hoa.bin` (`i16` taps with one `f32` scale per order and head;
//! under 300 kB per head). They use the measured responses at 114 virtual
//! speakers and magnitude least squares (C. Schörkhuber, M. Zaunschirm and
//! R. Höldrich, "Binaural Rendering of Ambisonic Signals via Magnitude Least
//! Squares", Proc. DAGA 2018, pp. 339–342): below 1.5 kHz the filters keep
//! level and phase, above 2.5 kHz the level only. One gain per order and head
//! makes a front source as loud (K-weighted) as FC in a speaker layout. See
//! `data/README.md` for the method and the measured errors.
//!
//! Rendering is a direct FIR per filter channel and ear with
//! [`openplugin_dsp::simd::Kernels::fir`], in fixed internal chunks so any
//! host block length (including 0 and 1) works without allocation. No
//! buffering latency is added, but the responses hold the sound back by about
//! 2 ms (the energy centre of FC is near sample 107 at 48 kHz), and the plugin
//! does not report this to the host. Other sample rates resample the filters in
//! [`Binaural::new`] with the SDK's `SincKernel`, keeping the level and the
//! interaural delay. The LFE is silent by default, as in the SDK's downmix;
//! [`Binaural::set_lfe_db`] glides its level over 20 ms and sends it unfiltered
//! and equally to both ears on speaker layouts (ambisonic buses have no LFE),
//! delayed by 76 samples at 48 kHz.
//!
//! # Example
//!
//! ```
//! use openplugin_binaural::{Binaural, Head};
//! use openplugin_core::SpeakerLayout;
//!
//! let mut b = Binaural::new(SpeakerLayout::Stereo, Head::Ku100, 48_000.0).unwrap();
//! let left_in = [1.0f32, 0.0, 0.0, 0.0];
//! let right_in = [0.0f32; 4];
//! let mut left = [0.0f32; 4];
//! let mut right = [0.0f32; 4];
//! b.process(&[&left_in, &right_in], &mut left, &mut right);
//! assert_ne!(left[0], 0.0);
//! b.set_head(Head::Kemar); // crossfades over 20 ms, no allocation
//! ```
#![deny(missing_docs)]

mod ambi_dirs;
mod data;
mod directions;

use std::fmt;

use openplugin_core::layout::{
    SpeakerLayout, SURROUND_BC, SURROUND_BL, SURROUND_BR, SURROUND_FC, SURROUND_FL, SURROUND_FLW, SURROUND_FR, SURROUND_FRW, SURROUND_LFE, SURROUND_SL, SURROUND_SR,
    SURROUND_TBL, SURROUND_TBR, SURROUND_TFL, SURROUND_TFR, SURROUND_TSL, SURROUND_TSR,
};
use openplugin_dsp::downmix::{ROLE_MONO, roles_of};
use openplugin_dsp::effective_rate;
use openplugin_dsp::resample::{MAX_RATIO, MIN_RATIO, Quality, SincKernel};
use openplugin_dsp::simd::Kernels;

/// Samples processed per internal chunk. Fixed so `process` needs no
/// allocation for any host block length.
const CHUNK: usize = 64;
/// Rate of the measured responses.
const SOURCE_RATE: f64 = 48_000.0;
/// Head-change crossfade and LFE level glide length.
const CROSSFADE_SECONDS: f32 = 0.020;
/// LFE delay at 48 kHz, matching the measured low-frequency group delay.
const LFE_DELAY_48K: f64 = 76.0;

/// Which dummy head's measured responses to use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Head {
    /// Neumann KU100 (SADIE II subject D1).
    Ku100,
    /// KEMAR (SADIE II subject D2).
    Kemar,
}

impl Head {
    fn index(self) -> usize {
        match self {
            Self::Ku100 => 0,
            Self::Kemar => 1,
        }
    }
}

/// Why [`Binaural::new`] refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The layout is absent, discrete or an ambisonic order outside 1..=7.
    UnsupportedLayout(SpeakerLayout),
    /// The compiled-in response data is damaged or has another layout.
    Data,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedLayout(layout) => write!(f, "binaural rendering does not support {}", layout.label()),
            Self::Data => f.write_str("binaural response data is damaged"),
        }
    }
}

impl std::error::Error for Error {}

fn role_direction(role: u8, has_sides: bool) -> Option<usize> {
    Some(match role {
        ROLE_MONO | SURROUND_FC => 0,
        SURROUND_FL => 1,
        SURROUND_FR => 2,
        SURROUND_FLW => 3,
        SURROUND_FRW => 4,
        SURROUND_SL => 5,
        SURROUND_SR => 6,
        SURROUND_BL if has_sides => 9,
        SURROUND_BL => 7,
        SURROUND_BR if has_sides => 10,
        SURROUND_BR => 8,
        SURROUND_BC => 11,
        SURROUND_TFL => 12,
        SURROUND_TFR => 13,
        SURROUND_TSL => 14,
        SURROUND_TSR => 15,
        SURROUND_TBL => 16,
        SURROUND_TBR => 17,
        _ => return None,
    })
}

fn db_to_gain(db: f32) -> f32 {
    if db.is_nan() || db <= -120.0 { 0.0 } else { 10f32.powf(db.min(24.0) / 20.0) }
}

/// Flush subnormals and replace non-finite samples with silence.
#[inline]
fn clean(s: f32) -> f32 {
    if s.is_finite() && s.abs() >= f32::MIN_POSITIVE { s } else { 0.0 }
}

/// A speaker or ambisonic layout rendered to two ears.
///
/// [`Binaural::new`] allocates and prepares both heads; [`Self::process`],
/// [`Self::set_head`], [`Self::set_lfe_db`] and [`Self::reset`] allocate
/// nothing, take no locks and do not panic on short, missing or non-finite
/// input. No buffering latency is added, but the measured responses hold the
/// sound back by about 2 ms (the energy centre of FC is near sample 107 at
/// 48 kHz), which is not reported to the host.
///
/// `process` writes `min(left.len(), right.len())` frames. Missing input
/// channels and samples past the end of an input slice read as silence, and
/// extra input channels are ignored.
pub struct Binaural {
    layout: SpeakerLayout,
    sample_rate: f32,
    head: Head,
    channels: usize,
    taps: usize,
    kernels: Kernels,
    /// Per head: `channels * 2 * taps`, reversed for `Kernels::fir`.
    taps_rev: [Vec<f32>; 2],
    /// `Some(key)` for filtered channels (`key` is the measured direction for
    /// speaker layouts and the channel index for ambisonics), `None` for the
    /// unfiltered LFE. `process` only tests `is_some()`.
    channel_dirs: [Option<usize>; 64],
    lfe_channel: Option<usize>,
    /// Per channel: `taps - 1` previous input samples. The LFE uses the
    /// first `lfe_delay` slots of its own slice as its delay ring.
    history: Vec<f32>,
    /// FIR input window: history then current chunk.
    x: Vec<f32>,
    weights: [f32; 2],
    fade_from: [f32; 2],
    fade_to: [f32; 2],
    fade_pos: usize,
    fade_len: usize,
    lfe_db: f32,
    lfe_gain: f32,
    lfe_from: f32,
    lfe_to: f32,
    lfe_pos: usize,
    lfe_write: usize,
    lfe_delay: usize,
}

impl Binaural {
    /// Prepare binaural rendering for `layout` at `sample_rate`.
    ///
    /// Allocates and resamples the responses for both heads, so call it off
    /// the audio thread. Rates are passed through
    /// [`openplugin_dsp::effective_rate`]. Accepts every speaker layout from
    /// mono to 9.1.6 and ambisonic layouts of orders 1 through 7 (ACN, SN3D);
    /// returns [`Error::UnsupportedLayout`] for absent, discrete and
    /// out-of-range ambisonic layouts such as `Ambisonic(0)` and `Ambisonic(8)`.
    pub fn new(layout: SpeakerLayout, head: Head, sample_rate: f32) -> Result<Self, Error> {
        let mut channel_dirs = [None; 64];
        let mut lfe_channel = None;
        let (hoa_order, channels) = match layout {
            SpeakerLayout::Ambisonic(order) => {
                if !(1..=7).contains(&order) {
                    return Err(Error::UnsupportedLayout(layout));
                }
                let channels = (usize::from(order) + 1).pow(2);
                for (ch, slot) in channel_dirs.iter_mut().take(channels).enumerate() {
                    *slot = Some(ch);
                }
                (Some(order), channels)
            }
            _ => {
                let roles = roles_of(layout).ok_or(Error::UnsupportedLayout(layout))?;
                let channels = roles.len();
                let has_sides = layout.index_of(SURROUND_SL).is_some() && layout.index_of(SURROUND_SR).is_some();
                for (ch, &role) in roles.iter().enumerate() {
                    if role == SURROUND_LFE {
                        lfe_channel = Some(ch);
                    } else {
                        channel_dirs[ch] = Some(role_direction(role, has_sides).ok_or(Error::UnsupportedLayout(layout))?);
                    }
                }
                (None, channels)
            }
        };
        if channels == 0 || channels > 64 {
            return Err(Error::UnsupportedLayout(layout));
        }

        let head_data = if hoa_order.is_some() { [data::KU100_HOA, data::KEMAR_HOA] } else { [data::KU100, data::KEMAR] };
        let mut stored_taps = 0usize;
        let mut hoa_scales = [0.0f32; 2];
        for (h, bytes) in head_data.iter().enumerate() {
            if let Some(order) = hoa_order {
                let taps = data::hoa_header(bytes).ok_or(Error::Data)?;
                let scale = data::hoa_scale(bytes, taps, order);
                if !scale.is_finite() || scale <= 0.0 {
                    return Err(Error::Data);
                }
                hoa_scales[h] = scale;
                if stored_taps != 0 && stored_taps != taps {
                    return Err(Error::Data);
                }
                stored_taps = taps;
            } else {
                let (taps, _) = data::header(bytes).ok_or(Error::Data)?;
                if stored_taps != 0 && stored_taps != taps {
                    return Err(Error::Data);
                }
                stored_taps = taps;
            }
        }

        let sr = effective_rate(sample_rate);
        let ratio = (SOURCE_RATE / f64::from(sr)).clamp(MIN_RATIO, MAX_RATIO);
        let resample = (ratio - 1.0).abs() > 1e-12;
        let taps = if resample { (stored_taps as f64 / ratio).ceil() as usize } else { stored_taps };
        if taps < 2 {
            return Err(Error::Data);
        }
        let sinc = resample.then(|| SincKernel::new(Quality::Best));

        let mut taps_rev = [vec![0.0f32; channels * 2 * taps], vec![0.0f32; channels * 2 * taps]];
        for (h, bytes) in head_data.iter().enumerate() {
            if let Some(order) = hoa_order {
                let scale = hoa_scales[h];
                fill_head_taps(&mut taps_rev[h], &channel_dirs, channels, TapPlan { taps, stored_taps, ratio }, sinc.as_ref(), |ch, ear, k| {
                    data::hoa_filter_sample(bytes, stored_taps, order, ch, ear, k, scale)
                });
            } else {
                fill_head_taps(&mut taps_rev[h], &channel_dirs, channels, TapPlan { taps, stored_taps, ratio }, sinc.as_ref(), |dir, ear, k| {
                    data::sample(bytes, stored_taps, dir, ear, k)
                });
            }
        }

        let history_len = taps - 1;
        let lfe_delay = ((LFE_DELAY_48K * f64::from(sr) / SOURCE_RATE).round() as usize).clamp(1, history_len);
        let head_index = head.index();
        let mut weights = [0.0f32; 2];
        weights[head_index] = 1.0;
        let fade_len = (sr * CROSSFADE_SECONDS).round().max(1.0) as usize;
        Ok(Self {
            layout,
            sample_rate: sr,
            head,
            channels,
            taps,
            kernels: Kernels::detect(),
            taps_rev,
            channel_dirs,
            lfe_channel,
            history: vec![0.0; channels * history_len],
            x: vec![0.0; history_len + CHUNK],
            weights,
            fade_from: weights,
            fade_to: weights,
            fade_pos: fade_len,
            fade_len,
            lfe_db: f32::NEG_INFINITY,
            lfe_gain: 0.0,
            lfe_from: 0.0,
            lfe_to: 0.0,
            lfe_pos: fade_len,
            lfe_write: 0,
            lfe_delay,
        })
    }

    /// The layout this renderer was made for.
    pub fn layout(&self) -> SpeakerLayout {
        self.layout
    }

    /// The head selected by the last [`Self::set_head`] (or `new`).
    pub fn head(&self) -> Head {
        self.head
    }

    /// The effective sample rate in Hz.
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// Number of input channels of the layout.
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Filter length in samples at the current sample rate.
    pub fn taps(&self) -> usize {
        self.taps
    }

    /// The current LFE level in dB, or `-inf` when silent.
    pub fn lfe_db(&self) -> f32 {
        self.lfe_db
    }

    /// Change the head while audio runs. Crossfades linearly over 20 ms
    /// without allocating. Setting the head already selected does nothing.
    pub fn set_head(&mut self, head: Head) {
        if self.head == head {
            return;
        }
        self.head = head;
        let target = head.index();
        self.fade_from = self.weights;
        self.fade_to = [0.0; 2];
        self.fade_to[target] = 1.0;
        if self.fade_from == self.fade_to {
            self.weights = self.fade_to;
            self.fade_pos = self.fade_len;
        } else {
            self.fade_pos = 0;
        }
    }

    /// Set the LFE level in dB. Levels at or below -120 dB (and NaN) are
    /// silent, and levels are clamped to +24 dB, as in the SDK's downmix.
    /// The default is silent; a non-silent LFE is sent unfiltered and equally
    /// to both ears, delayed by 76 samples at 48 kHz. The gain glides linearly
    /// over 20 ms without allocating.
    pub fn set_lfe_db(&mut self, db: f32) {
        self.lfe_db = db;
        let target = db_to_gain(db);
        if self.lfe_to == target && self.lfe_pos < self.fade_len {
            return;
        }
        if self.lfe_gain == target && self.lfe_pos >= self.fade_len {
            self.lfe_from = target;
            self.lfe_to = target;
            return;
        }
        self.lfe_from = self.lfe_gain;
        self.lfe_to = target;
        if self.lfe_from == self.lfe_to {
            self.lfe_gain = self.lfe_to;
            self.lfe_pos = self.fade_len;
        } else {
            self.lfe_pos = 0;
        }
    }

    /// Clear the filter history, finish any head crossfade and end any LFE
    /// level glide at once.
    pub fn reset(&mut self) {
        self.history.fill(0.0);
        self.lfe_write = 0;
        let mut weights = [0.0f32; 2];
        weights[self.head.index()] = 1.0;
        self.weights = weights;
        self.fade_from = weights;
        self.fade_to = weights;
        self.fade_pos = self.fade_len;
        self.lfe_gain = self.lfe_to;
        self.lfe_from = self.lfe_to;
        self.lfe_pos = self.fade_len;
    }

    /// Render `inputs` (one slice per layout channel, in the layout's channel
    /// order) to `left` and `right`. Any block length works, including 0 and
    /// 1. Allocation-free, lock-free and panic-free.
    pub fn process(&mut self, inputs: &[&[f32]], left: &mut [f32], right: &mut [f32]) {
        let frames = left.len().min(right.len());
        if frames == 0 {
            return;
        }
        let Self {
            channels,
            taps,
            kernels,
            taps_rev,
            channel_dirs,
            lfe_channel,
            history,
            x,
            weights,
            fade_from,
            fade_to,
            fade_pos,
            fade_len,
            lfe_gain,
            lfe_from,
            lfe_to,
            lfe_pos,
            lfe_write,
            lfe_delay,
            ..
        } = self;
        let history_len = taps.saturating_sub(1);
        let lfe_ch = *lfe_channel;
        let lfe_input = lfe_ch.and_then(|c| inputs.get(c).copied()).unwrap_or(&[]);
        let lfe_base = lfe_ch.map(|ch| ch * history_len);
        let mut start = 0;
        while start < frames {
            let n = CHUNK.min(frames - start);
            let mut acc = [[[0.0f32; CHUNK]; 2]; 2];
            let mut tmp = [0.0f32; CHUNK];
            for (ch, dir) in channel_dirs.iter().take(*channels).enumerate() {
                if dir.is_none() {
                    continue;
                }
                let hist_base = ch * history_len;
                {
                    let window = &mut x[..history_len + n];
                    window[..history_len].copy_from_slice(&history[hist_base..hist_base + history_len]);
                    let input = inputs.get(ch).copied().unwrap_or(&[]);
                    for (i, slot) in window[history_len..].iter_mut().enumerate() {
                        *slot = input.get(start + i).copied().map_or(0.0, clean);
                    }
                }
                for head in 0..2 {
                    let needed = weights[head] != 0.0 || (*fade_pos < *fade_len && (fade_to[head] != 0.0 || fade_from[head] != 0.0));
                    if !needed {
                        continue;
                    }
                    for (ear, ear_acc) in acc[head].iter_mut().enumerate() {
                        let tap_base = (ch * 2 + ear) * *taps;
                        let taps_slice = &taps_rev[head][tap_base..tap_base + *taps];
                        kernels.fir(&mut tmp[..n], &x[..history_len + n], taps_slice);
                        let dst = &mut ear_acc[..n];
                        for (d, &t) in dst.iter_mut().zip(&tmp[..n]) {
                            *d += t;
                        }
                    }
                }
                history[hist_base..hist_base + history_len].copy_from_slice(&x[n..n + history_len]);
            }
            for i in 0..n {
                let mut l = weights[0] * acc[0][0][i] + weights[1] * acc[1][0][i];
                let mut r = weights[0] * acc[0][1][i] + weights[1] * acc[1][1][i];
                if let Some(base) = lfe_base {
                    let s = lfe_input.get(start + i).copied().map_or(0.0, clean);
                    let idx = base + *lfe_write;
                    let delayed = history[idx];
                    history[idx] = s;
                    *lfe_write += 1;
                    if *lfe_write == *lfe_delay {
                        *lfe_write = 0;
                    }
                    let v = *lfe_gain * delayed;
                    l += v;
                    r += v;
                }
                left[start + i] = l;
                right[start + i] = r;
                if *fade_pos < *fade_len {
                    *fade_pos += 1;
                    let t = *fade_pos as f32 / *fade_len as f32;
                    for k in 0..2 {
                        weights[k] = fade_from[k] + (fade_to[k] - fade_from[k]) * t;
                    }
                    if *fade_pos == *fade_len {
                        *weights = *fade_to;
                    }
                }
                if *lfe_pos < *fade_len {
                    *lfe_pos += 1;
                    let t = *lfe_pos as f32 / *fade_len as f32;
                    *lfe_gain = *lfe_from + (*lfe_to - *lfe_from) * t;
                    if *lfe_pos == *fade_len {
                        *lfe_gain = *lfe_to;
                    }
                }
            }
            start += n;
        }
    }
}

struct TapPlan {
    taps: usize,
    stored_taps: usize,
    ratio: f64,
}

/// Fills one head's reversed FIR taps (`channels * 2 * taps`) from forward
/// source taps via `sample(key, ear, k)` for `Some(key)` entries of
/// `channel_dirs[..channels]`. Uses the same `SincKernel` resampling and
/// `ratio` scaling for speaker and ambisonic filters.
fn fill_head_taps(
    dst: &mut [f32],
    channel_dirs: &[Option<usize>; 64],
    channels: usize,
    plan: TapPlan,
    sinc: Option<&SincKernel>,
    mut sample: impl FnMut(usize, usize, usize) -> f32,
) {
    let TapPlan { taps, stored_taps, ratio } = plan;
    let mut src = Vec::new();
    let mut buf = Vec::new();
    if sinc.is_some() {
        src.resize(stored_taps, 0.0);
        buf.resize(taps, 0.0);
    }
    for (ch, dir) in channel_dirs.iter().take(channels).enumerate() {
        let Some(key) = *dir else { continue };
        for ear in 0..2 {
            let base = (ch * 2 + ear) * taps;
            if let Some(kernel) = sinc {
                for (k, slot) in src.iter_mut().enumerate() {
                    *slot = sample(key, ear, k);
                }
                buf.fill(0.0);
                kernel.resample(&src, ratio, &mut buf);
                let scale = ratio as f32;
                for (k, &v) in buf.iter().enumerate() {
                    dst[base + (taps - 1 - k)] = v * scale;
                }
            } else {
                for k in 0..taps {
                    dst[base + (taps - 1 - k)] = sample(key, ear, k);
                }
            }
        }
    }
}
