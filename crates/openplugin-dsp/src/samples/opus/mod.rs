//! Opus files (RFC 6716 with the corrections of RFC 8251, in Ogg as RFC 7845 says).

mod alloc;
mod bands;
mod celt;
mod decoder;
mod lsf;
mod math;
mod mdct;
mod packet;
mod range;
mod resampler;
mod silk;
mod tables;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod vectors;

use super::{SampleError, Samples};
use decoder::Decoder;
use packet::Packet;

/// For each count of channels, where each SDK channel is in the order of RFC 7845, section 5.1.1.2.
const ORDER: [&[usize]; 8] = [&[0], &[0, 1], &[0, 2, 1], &[0, 1, 2, 3], &[0, 2, 1, 3, 4], &[0, 2, 1, 5, 3, 4], &[0, 2, 1, 6, 3, 4, 5], &[0, 2, 1, 7, 3, 4, 5, 6]];

struct Head {
    pre_skip: usize,
    gain: f32,
    streams: usize,
    /// How many of the streams, from the first on, are stereo.
    coupled: usize,
    /// The decoded channel for each SDK channel; 255 is silence.
    mapping: Vec<u8>,
}

impl Head {
    fn read(data: &[u8]) -> Result<Self, SampleError> {
        let fixed = data.get(..19).ok_or(SampleError::DamagedHeader)?;
        // The upper half of the version is the part that breaks old readers.
        if fixed[8] > 15 {
            return Err(SampleError::UnsupportedCodec);
        }
        let channels = usize::from(fixed[9]);
        let (streams, coupled, table) = match (fixed[18], channels) {
            (0, 1 | 2) => (1, channels - 1, &[0, 1][..channels]),
            (1, 1..=8) => {
                let counts = data.get(19..21 + channels).ok_or(SampleError::DamagedHeader)?;
                (usize::from(counts[0]), usize::from(counts[1]), &counts[2..])
            }
            (0 | 1, _) => return Err(SampleError::DamagedHeader),
            _ => return Err(SampleError::UnsupportedCodec),
        };
        let decoded = streams + coupled;
        if streams == 0 || coupled > streams || decoded > 255 || table.iter().any(|&i| i != 255 && usize::from(i) >= decoded) {
            return Err(SampleError::DamagedHeader);
        }
        Ok(Self {
            pre_skip: usize::from(u16::from_le_bytes([fixed[10], fixed[11]])),
            gain: 10f32.powf(f32::from(i16::from_le_bytes([fixed[16], fixed[17]])) / 5120.0),
            streams,
            coupled,
            mapping: ORDER[channels - 1].iter().map(|&i| table[i]).collect(),
        })
    }
}

/// Decodes a stream from its packets, each with the granule position of the page it is the last to end on.
/// The last one cuts the stream's end.
pub(super) fn decode<'a>(mut packets: impl Iterator<Item = (&'a [u8], Option<i64>)>) -> Result<Samples, SampleError> {
    let damaged = SampleError::DamagedHeader;
    let head = Head::read(packets.next().ok_or(damaged)?.0)?;
    if !packets.next().is_some_and(|(tags, _)| tags.starts_with(b"OpusTags")) {
        return Err(damaged);
    }
    let mut decoders: Vec<_> = (0..head.streams).map(|i| Decoder::new(if i < head.coupled { 2 } else { 1 })).collect();
    let mut decoded = vec![Vec::new(); head.streams];
    let mut channels = vec![Vec::new(); head.mapping.len()];
    let (mut total, mut keep) = (0i128, 0i128);
    // Samples up to the last granule position, and that position.
    let mut known: Option<(i128, i128)> = None;
    let mut packets = packets.peekable();
    while let Some((mut data, granule)) = packets.next() {
        let mut len = None;
        for (i, (decoder, out)) in decoders.iter_mut().zip(&mut decoded).enumerate() {
            let packet = Packet::read(&mut data, i + 1 < head.streams).ok_or(damaged)?;
            // All streams must last equally long.
            let own = packet.frames.len() * packet.frame_len;
            if *len.get_or_insert(own) != own {
                return Err(damaged);
            }
            out.clear();
            decoder.decode(&packet, out).ok_or(damaged)?;
        }
        let len = len.unwrap_or(0);
        for (out, &index) in channels.iter_mut().zip(&head.mapping) {
            let index = usize::from(index);
            if index == 255 {
                out.resize(out.len() + len, 0.0);
            } else if index < 2 * head.coupled {
                out.extend(decoded[index / 2].iter().skip(index % 2).step_by(2).map(|x| x * head.gain));
            } else {
                out.extend(decoded[index - head.coupled].iter().map(|x| x * head.gain));
            }
        }
        total += len as i128;
        keep = total;
        if let Some(granule) = granule.map(i128::from) {
            let last = packets.peek().is_none();
            // The first page may start late, but only the last page may count fewer samples than it has.
            if known.is_none() && granule < total && !last {
                return Err(damaged);
            }
            if last {
                let (samples, before) = known.unwrap_or((0, 0));
                keep = total.min(samples + granule - before);
            }
            known = Some((total, granule));
        }
    }
    let keep = usize::try_from(keep).ok().filter(|&keep| keep >= head.pre_skip).ok_or(damaged)?;
    for channel in &mut channels {
        channel.truncate(keep);
        channel.drain(..head.pre_skip);
    }
    Ok(Samples { sample_rate: 48_000.0, channels })
}
