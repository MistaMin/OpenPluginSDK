//! One Opus stream: which layers decode a frame, and how one mode turns into another (RFC 6716, sections 4.4 and 4.5).

use super::celt::{self, Celt};
use super::mdct::OVERLAP;
use super::packet::{Mode, Packet};
use super::range::RangeDecoder;
use super::silk::{self, Silk};

/// 5 ms: a redundant frame, or what is filled in where modes change without one.
const BRIDGE: usize = 240;

pub(super) struct Decoder {
    channels: usize,
    silk: Silk,
    celt: Celt,
    previous: Option<Mode>,
    /// The last frame ended with a redundant CELT frame, so CELT need not start anew.
    was_redundant: bool,
    /// The range decoder's last state, which the encoder's must equal.
    #[cfg(test)]
    pub(super) range: u32,
}

/// Fades from `out` to `new` over 2.5 ms, or back.
fn fade(out: &mut [f32], new: &[f32], window: &[f32; OVERLAP], channels: usize, back: bool) {
    for ((out, new), w) in out.chunks_exact_mut(channels).zip(new.chunks_exact(channels)).zip(window) {
        let w = if back { 1.0 - w * w } else { w * w };
        out.iter_mut().zip(new).for_each(|(out, new)| *out = w * new + (1.0 - w) * *out);
    }
}

fn lm(len: usize) -> usize {
    (len / 120).ilog2() as usize
}

impl Decoder {
    /// `channels` is 1 or 2; the packets may have either count.
    pub(super) fn new(channels: usize) -> Self {
        Self {
            channels,
            silk: Silk::new(channels),
            celt: Celt::new(channels),
            previous: None,
            was_redundant: false,
            #[cfg(test)]
            range: 0,
        }
    }

    /// Decodes a packet and appends its interleaved samples to `out`. `None` if a frame uses more bits than it has.
    pub(super) fn decode(&mut self, packet: &Packet, out: &mut Vec<f32>) -> Option<()> {
        for data in &packet.frames {
            let start = out.len();
            out.resize(start + packet.frame_len * self.channels, 0.0);
            self.frame(packet, data, &mut out[start..])?;
        }
        Some(())
    }

    /// Fills `out` in for a frame without data, in the mode of the last frame.
    fn conceal(&mut self, packet: &Packet, out: &mut [f32]) {
        self.was_redundant = false;
        let Some(mode) = self.previous else { return };
        if mode != Mode::Silk {
            let format = celt::Format { channels: packet.channels, start: if mode == Mode::Hybrid { 17 } else { 0 }, end: packet.end_band, lm: 0 };
            for out in out.chunks_mut(celt::MAX_FRAME * self.channels) {
                self.celt.conceal(celt::Format { lm: lm(out.len() / self.channels), ..format }, out);
            }
        }
        if mode != Mode::Celt {
            let len = out.len() / self.channels;
            let mut speech = vec![0; len.max(480) * self.channels];
            self.silk.conceal(len.max(480) / 48, &mut speech);
            out.iter_mut().zip(speech).for_each(|(out, x)| *out += f32::from(x) / 32768.0);
        }
    }

    fn frame(&mut self, packet: &Packet, data: &[u8], out: &mut [f32]) -> Option<()> {
        // A single byte cannot hold a frame either.
        if data.len() <= 1 {
            self.conceal(packet, out);
            return Some(());
        }
        let (mode, channels) = (packet.mode, self.channels);
        let len = out.len() / channels;
        let mut dec = RangeDecoder::new(data);
        let format = celt::Format { channels: packet.channels, start: 0, end: packet.end_band, lm: 1 };
        let mut bridge = [0.0; 2 * BRIDGE];
        let bridge = &mut bridge[..BRIDGE.min(len) * channels];
        let from_celt = self.previous == Some(Mode::Celt);
        let changes = self.previous.is_some() && from_celt != (mode == Mode::Celt);
        let mut bridged = changes && !self.was_redundant;
        if bridged && mode == Mode::Celt {
            self.conceal(packet, bridge);
        }

        let mut speech = Vec::new();
        // The redundant frame's data, and whether it belongs before this frame (else behind it).
        let mut redundant: Option<(&[u8], bool)> = None;
        if mode != Mode::Celt {
            if from_celt {
                self.silk.reset();
            }
            speech.resize(out.len(), 0);
            self.silk.decode(&mut dec, silk::Format { channels: packet.channels, khz: packet.khz }, len / 48, &mut speech);
            let hybrid = mode == Mode::Hybrid;
            if dec.tell() + if hybrid { 37 } else { 17 } <= dec.len_bits() && (!hybrid || dec.bit_logp(12)) {
                let before = dec.bit_logp(1);
                let used = |dec: &RangeDecoder| (dec.tell() + 7) as usize / 8;
                let bytes = if hybrid { dec.uint(256) as usize + 2 } else { data.len() - used(&dec) };
                if let Some(at) = data.len().checked_sub(bytes).filter(|&at| at >= used(&dec)) {
                    dec.shorten(bytes);
                    redundant = Some((&data[at..], before));
                }
            }
        }
        bridged &= redundant.is_none();
        if bridged && mode != Mode::Celt {
            self.conceal(packet, bridge);
        }
        let mut extra = [0.0; 2 * BRIDGE];
        let extra = &mut extra[..BRIDGE * channels];
        #[cfg(test)]
        let mut extra_range = 0;
        if let Some((data, true)) = redundant {
            let mut dec = RangeDecoder::new(data);
            self.celt.decode(&mut dec, format, extra)?;
            #[cfg(test)]
            (extra_range = dec.range());
        }

        if mode == Mode::Silk {
            // Let the overlap of a hybrid frame ring out.
            if self.previous == Some(Mode::Hybrid) && !(self.was_redundant && matches!(redundant, Some((_, true)))) {
                let silence = &mut RangeDecoder::new(&[0xff, 0xff]);
                self.celt.decode(silence, celt::Format { lm: 0, ..format }, &mut out[..120 * channels])?;
            }
        } else {
            if self.previous.is_some_and(|previous| previous != mode) && !self.was_redundant {
                self.celt.reset();
            }
            let format = celt::Format { start: if mode == Mode::Hybrid { 17 } else { 0 }, lm: lm(len), ..format };
            if dec.len_bits() <= 8 {
                self.celt.conceal(format, out);
            } else {
                self.celt.decode(&mut dec, format, out)?;
            }
        }
        out.iter_mut().zip(&speech).for_each(|(out, &x)| *out += f32::from(x) / 32768.0);

        let window = &self.celt.window();
        let half = OVERLAP * channels;
        match redundant {
            Some((_, true)) => {
                out[..half].copy_from_slice(&extra[..half]);
                fade(&mut out[half..], &extra[half..], window, channels, true);
            }
            Some((data, false)) => {
                self.celt.reset();
                let mut dec = RangeDecoder::new(data);
                self.celt.decode(&mut dec, format, extra)?;
                #[cfg(test)]
                (extra_range = dec.range());
                let at = out.len() - half;
                fade(&mut out[at..], &extra[half..], window, channels, false);
            }
            None if bridged && len >= BRIDGE => {
                out[..half].copy_from_slice(&bridge[..half]);
                fade(&mut out[half..], &bridge[half..], window, channels, true);
            }
            None if bridged => fade(out, bridge, window, channels, true),
            None => {}
        }
        #[cfg(test)]
        (self.range = dec.range() ^ extra_range);
        self.previous = Some(mode);
        self.was_redundant = matches!(redundant, Some((_, false)));
        Some(())
    }
}
