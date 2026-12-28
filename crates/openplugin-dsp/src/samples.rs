//! Reading WAV, RF64, AIFF, AIFF-C, FLAC, Ogg Vorbis and Opus files into planar `f32` samples.
//!
//! [`decode`] takes the whole file as bytes and returns the sample rate and
//! one `Vec<f32>` per channel. The format is recognised from the bytes, not a
//! file name. The module does no file access and allocates, so call it off the
//! audio thread.
//!
//! Supported formats:
//! - WAV: PCM 8-bit unsigned, 16, 24 and 32-bit integer, 32 and 64-bit IEEE
//!   float, plain and `WAVE_FORMAT_EXTENSIBLE`, and RF64 with a `ds64` chunk.
//!   Chunks may appear in any order, unknown chunks are skipped and odd chunk
//!   sizes are padded.
//! - AIFF and AIFF-C: 8-bit signed, 16, 24 and 32-bit big-endian PCM (`NONE`,
//!   `twos`), little-endian PCM (`sowt`), and 32/64-bit big-endian float
//!   (`fl32`/`FL32`, `fl64`/`FL64`). The sample rate is an 80-bit float.
//! - FLAC (RFC 9639), also after an ID3v2 tag: 4 to 32 bits, 1 to 8 channels,
//!   fixed and variable block size, inside and outside the streamable subset.
//!   The checksums of every frame are checked: one damaged frame refuses the
//!   file, and so does a rate, depth or channel count that changes in it. If
//!   the sample count is unknown (0), frames must fill the file to its end.
//! - Ogg Vorbis: Vorbis I with 1 to 8 channels, in the channel order of
//!   `openplugin_core::SpeakerLayout`, cut to the exact number of frames that
//!   was encoded. A file with several streams, at once or one after the other,
//!   is an unsupported codec, and a wrong page checksum a damaged header.
//! - Opus in Ogg (RFC 6716, 8251 and 7845), always at 48 kHz: 1 to 8 channels
//!   (mapping families 0 and 1) in the order of `SpeakerLayout`, with the
//!   header's gain and exactly the number of frames that was encoded. Samples
//!   may lie outside [-1, 1]. A frame without data (silence that the encoder
//!   did not send) is filled in with noise that fades out.
//!
//! Integer samples use the full scale of [`crate::pcm`]: the half-open range
//! [-1, 1), so `-32768` is `-1.0` for 16-bit PCM and `-2048` for 12-bit FLAC.
//! Float samples that are not finite read as `0.0`, and a finite 64-bit sample
//! beyond the `f32` range saturates to the largest finite `f32`. A file is refused with
//! [`SampleError`] when it is not a known format, its header chunk or sound
//! data runs past the end of the bytes given, a codec is not supported, or
//! the header is damaged or inconsistent. Bytes after the header chunk and
//! sound data have both been read completely are ignored.

#[path = "samples/flac.rs"]
mod flac;

use crate::finite_f32;
use crate::pcm::{i16_to_f32, i24_to_f32, i32_to_f32};

#[path = "samples/ogg.rs"]
mod ogg;
#[path = "samples/vorbis.rs"]
mod vorbis;
#[path = "samples/opus/mod.rs"]
mod opus;

/// Why [`decode`] refused a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SampleError {
    /// The bytes are not a WAV, RF64, AIFF, AIFF-C, FLAC, Ogg Vorbis or Opus file.
    UnknownFormat,
    /// The header chunk or the sound data runs past the end of the bytes given.
    Truncated,
    /// The file is well formed but uses a codec this reader does not decode.
    UnsupportedCodec,
    /// The header is malformed or inconsistent with the format, or a FLAC frame,
    /// an Ogg page or an Opus packet is damaged.
    DamagedHeader,
}

impl std::fmt::Display for SampleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::UnknownFormat => "not a WAV, RF64, AIFF, AIFF-C, FLAC, Ogg Vorbis or Opus file",
            Self::Truncated => "audio file is truncated",
            Self::UnsupportedCodec => "unsupported audio codec",
            Self::DamagedHeader => "damaged audio file",
        })
    }
}

impl std::error::Error for SampleError {}

/// Decoded audio: planar `f32` channels and the file's sample rate.
#[derive(Clone, Debug, PartialEq)]
pub struct Samples {
    /// Sample rate in Hz, with the fraction an AIFF 80-bit rate carries.
    pub sample_rate: f64,
    /// One buffer per channel, all holding the same number of frames.
    pub channels: Vec<Vec<f32>>,
}

/// Decodes WAV, RF64, AIFF, AIFF-C, FLAC, Ogg Vorbis or Opus bytes into planar `f32` channels.
///
/// The format is recognised from the bytes, not a file name. A file whose
/// header chunk or sound data is cut off, and a damaged header, are errors;
/// bytes after the header chunk and sound data have been read completely are
/// ignored. Memory is allocated for audio that is present, never for a length a
/// header claims: in proportion to the audio bytes of an unpacked format, and
/// to the decoded audio of a packed one, which can be far larger than the file:
/// a FLAC frame of 30 bytes can hold 65535 samples of silence for each of 8
/// channels, an Ogg Vorbis packet of 2 bytes 4096, and an Opus packet of 2 bytes
/// 5760. Call off the audio thread.
///
/// # Example
///
/// ```
/// use openplugin_dsp::samples::{decode, SampleError};
///
/// // A 44-byte WAV header (8 kHz, mono, 8-bit) and two samples.
/// let mut bytes = b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0data\x02\0\0\0".to_vec();
/// bytes.extend_from_slice(&[0, 128]);
/// let audio = decode(&bytes).unwrap();
/// assert_eq!(audio.sample_rate, 8_000.0);
/// assert_eq!(audio.channels, vec![vec![-1.0, 0.0]]);
/// assert_eq!(decode(&[]), Err(SampleError::UnknownFormat));
/// ```
pub fn decode(bytes: &[u8]) -> Result<Samples, SampleError> {
    match bytes.get(..4) {
        Some(b"RIFF") | Some(b"RF64") => decode_wav(bytes),
        Some(b"FORM") => decode_aiff(bytes),
        Some(b"fLaC") | Some([b'I', b'D', b'3', _]) => flac::decode_flac(bytes),
        Some(b"OggS") => ogg::decode(bytes),
        _ => Err(SampleError::UnknownFormat),
    }
}

#[derive(Clone, Copy)]
enum Codec {
    U8,
    I8,
    I16Le,
    I16Be,
    I24Le,
    I24Be,
    I32Le,
    I32Be,
    F32Le,
    F32Be,
    F64Le,
    F64Be,
}

impl Codec {
    fn bytes(self) -> usize {
        match self {
            Self::U8 | Self::I8 => 1,
            Self::I16Le | Self::I16Be => 2,
            Self::I24Le | Self::I24Be => 3,
            Self::I32Le | Self::I32Be | Self::F32Le | Self::F32Be => 4,
            Self::F64Le | Self::F64Be => 8,
        }
    }

    fn to_f32(self, b: &[u8]) -> f32 {
        match self {
            Self::U8 => (i16::from(b[0]) - 128) as f32 / 128.0,
            Self::I8 => f32::from(b[0] as i8) / 128.0,
            Self::I16Le => i16_to_f32(i16::from_le_bytes([b[0], b[1]])),
            Self::I16Be => i16_to_f32(i16::from_be_bytes([b[0], b[1]])),
            Self::I24Le => i24_to_f32(sign_extend_24([b[0], b[1], b[2]], false)),
            Self::I24Be => i24_to_f32(sign_extend_24([b[0], b[1], b[2]], true)),
            Self::I32Le => i32_to_f32(i32::from_le_bytes([b[0], b[1], b[2], b[3]])),
            Self::I32Be => i32_to_f32(i32::from_be_bytes([b[0], b[1], b[2], b[3]])),
            Self::F32Le => finite_sample(f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
            Self::F32Be => finite_sample(f32::from_be_bytes([b[0], b[1], b[2], b[3]])),
            Self::F64Le => float64_sample(f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])),
            Self::F64Be => float64_sample(f64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])),
        }
    }
}

fn finite_sample(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

fn float64_sample(value: f64) -> f32 {
    if value.is_finite() { finite_f32(value) } else { 0.0 }
}

fn sign_extend_24(b: [u8; 3], big_endian: bool) -> i32 {
    let (high, mid, low) = if big_endian { (b[0], b[1], b[2]) } else { (b[2], b[1], b[0]) };
    let value = (i32::from(high) << 16) | (i32::from(mid) << 8) | i32::from(low);
    if high & 0x80 != 0 { value - 0x0100_0000 } else { value }
}

fn le_u16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn le_u32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn le_u64(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

fn be_u16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn be_u32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn decode_wav(bytes: &[u8]) -> Result<Samples, SampleError> {
    if bytes.len() < 12 {
        return Err(SampleError::Truncated);
    }
    let rf64 = match &bytes[0..4] {
        b"RIFF" => false,
        b"RF64" => true,
        _ => return Err(SampleError::UnknownFormat),
    };
    if &bytes[8..12] != b"WAVE" {
        return Err(SampleError::UnknownFormat);
    }

    struct WavFmt {
        tag: u16,
        channels: u16,
        sample_rate: u32,
        block_align: u16,
        bits: u16,
    }

    let mut fmt: Option<WavFmt> = None;
    let mut ds64_data_size: Option<u64> = None;
    let mut data: Option<(usize, usize)> = None;
    let mut pos = 12usize;
    while pos < bytes.len() {
        if bytes.len() - pos < 8 {
            return Err(SampleError::Truncated);
        }
        let id = &bytes[pos..pos + 4];
        let size = u64::from(u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().expect("4 bytes")));
        let payload = pos + 8;

        // RF64 keeps the real length of a data chunk larger than 4 GiB in ds64.
        if id == b"data" && rf64 && size == u64::from(u32::MAX) {
            let len = ds64_data_size.ok_or(SampleError::DamagedHeader)?;
            let len = usize::try_from(len).map_err(|_| SampleError::Truncated)?;
            let end = payload.checked_add(len).ok_or(SampleError::Truncated)?;
            if end > bytes.len() {
                return Err(SampleError::Truncated);
            }
            data = Some((payload, len));
            if fmt.is_some() {
                break;
            }
            let next = end.checked_add(len & 1).unwrap_or(end);
            if next > bytes.len() {
                break;
            }
            pos = next;
            continue;
        }

        let size = usize::try_from(size).map_err(|_| SampleError::Truncated)?;
        let end = payload.checked_add(size).ok_or(SampleError::Truncated)?;
        if end > bytes.len() {
            return Err(SampleError::Truncated);
        }
        match id {
            b"fmt " => {
                if size < 16 {
                    return Err(SampleError::DamagedHeader);
                }
                let chunk = &bytes[payload..end];
                let tag = le_u16(chunk, 0).ok_or(SampleError::DamagedHeader)?;
                let channels = le_u16(chunk, 2).ok_or(SampleError::DamagedHeader)?;
                let sample_rate = le_u32(chunk, 4).ok_or(SampleError::DamagedHeader)?;
                let block_align = le_u16(chunk, 12).ok_or(SampleError::DamagedHeader)?;
                let bits = le_u16(chunk, 14).ok_or(SampleError::DamagedHeader)?;
                if channels == 0 || sample_rate == 0 {
                    return Err(SampleError::DamagedHeader);
                }
                let tag = if tag == 0xFFFE {
                    let cb_size = usize::from(le_u16(chunk, 16).ok_or(SampleError::DamagedHeader)?);
                    if cb_size < 22 || size < 18 + cb_size {
                        return Err(SampleError::DamagedHeader);
                    }
                    let valid_bits = le_u16(chunk, 18).ok_or(SampleError::DamagedHeader)?;
                    if valid_bits > bits {
                        return Err(SampleError::DamagedHeader);
                    }
                    const GUID_TAIL: [u8; 14] = [0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71];
                    let guid = &chunk[24..40];
                    if guid[2..] != GUID_TAIL[..] {
                        return Err(SampleError::DamagedHeader);
                    }
                    let tag = match le_u16(chunk, 24).ok_or(SampleError::DamagedHeader)? {
                        1 => 1,
                        3 => 3,
                        _ => return Err(SampleError::UnsupportedCodec),
                    };
                    if tag == 3 && valid_bits != 0 && valid_bits != bits {
                        return Err(SampleError::UnsupportedCodec);
                    }
                    tag
                } else {
                    tag
                };
                fmt = Some(WavFmt { tag, channels, sample_rate, block_align, bits });
            }
            b"ds64" => {
                if size < 24 {
                    return Err(SampleError::DamagedHeader);
                }
                let chunk = &bytes[payload..end];
                let data_size = le_u64(chunk, 8).ok_or(SampleError::DamagedHeader)?;
                ds64_data_size = Some(data_size);
            }
            b"data" => data = Some((payload, size)),
            _ => {}
        }
        if fmt.is_some() && data.is_some() {
            break;
        }
        let next = end.checked_add(size & 1).unwrap_or(end);
        if next > bytes.len() {
            break;
        }
        pos = next;
    }

    if rf64 && ds64_data_size.is_none() {
        return Err(SampleError::DamagedHeader);
    }
    let fmt = fmt.ok_or(SampleError::DamagedHeader)?;
    let (data_offset, data_len) = data.ok_or(SampleError::DamagedHeader)?;
    let codec = wav_codec(fmt.tag, fmt.bits)?;
    let frame_bytes = usize::from(fmt.channels).checked_mul(codec.bytes()).ok_or(SampleError::DamagedHeader)?;
    if usize::from(fmt.block_align) != frame_bytes || data_len % frame_bytes != 0 {
        return Err(SampleError::DamagedHeader);
    }
    let frames = data_len / frame_bytes;
    let data = &bytes[data_offset..data_offset + data_len];
    decode_frames(data, usize::from(fmt.channels), frames, codec, f64::from(fmt.sample_rate))
}

fn wav_codec(tag: u16, bits: u16) -> Result<Codec, SampleError> {
    match (tag, bits) {
        (1, 8) => Ok(Codec::U8),
        (1, 16) => Ok(Codec::I16Le),
        (1, 24) => Ok(Codec::I24Le),
        (1, 32) => Ok(Codec::I32Le),
        (3, 32) => Ok(Codec::F32Le),
        (3, 64) => Ok(Codec::F64Le),
        _ => Err(SampleError::UnsupportedCodec),
    }
}

struct Comm {
    channels: u16,
    frames: u32,
    bits: u16,
    sample_rate: f64,
    compression: Option<[u8; 4]>,
}

struct Ssnd {
    data_start: usize,
    data_len: usize,
    block_size: u32,
}

fn decode_aiff(bytes: &[u8]) -> Result<Samples, SampleError> {
    if bytes.len() < 12 {
        return Err(SampleError::Truncated);
    }
    if &bytes[0..4] != b"FORM" {
        return Err(SampleError::UnknownFormat);
    }
    let aifc = match &bytes[8..12] {
        b"AIFF" => false,
        b"AIFC" => true,
        _ => return Err(SampleError::UnknownFormat),
    };

    let mut comm: Option<Comm> = None;
    let mut ssnd: Option<Ssnd> = None;
    let mut pos = 12usize;
    while pos < bytes.len() {
        if bytes.len() - pos < 8 {
            return Err(SampleError::Truncated);
        }
        let id = &bytes[pos..pos + 4];
        let size = u32::from_be_bytes(bytes[pos + 4..pos + 8].try_into().expect("4 bytes")) as usize;
        let payload = pos + 8;
        let end = payload.checked_add(size).ok_or(SampleError::Truncated)?;
        if end > bytes.len() {
            return Err(SampleError::Truncated);
        }
        let chunk = &bytes[payload..end];
        match id {
            b"COMM" => comm = Some(parse_comm(chunk, aifc)?),
            b"SSND" => ssnd = Some(parse_ssnd(chunk, payload)?),
            _ => {}
        }
        if comm.is_some() && ssnd.is_some() {
            break;
        }
        let next = end.checked_add(size & 1).unwrap_or(end);
        if next > bytes.len() {
            break;
        }
        pos = next;
    }

    let comm = comm.ok_or(SampleError::DamagedHeader)?;
    let ssnd = ssnd.ok_or(SampleError::DamagedHeader)?;
    let codec = aiff_codec(comm.bits, comm.compression)?;
    let frame_bytes = usize::from(comm.channels).checked_mul(codec.bytes()).ok_or(SampleError::DamagedHeader)?;
    if ssnd.block_size != 0 && (ssnd.block_size as usize) % frame_bytes != 0 {
        return Err(SampleError::DamagedHeader);
    }
    let needed = u64::from(comm.frames).checked_mul(frame_bytes as u64).ok_or(SampleError::Truncated)?;
    let data_len = ssnd.data_len as u64;
    if needed > data_len {
        return Err(SampleError::Truncated);
    }
    if needed < data_len {
        return Err(SampleError::DamagedHeader);
    }
    let frames = usize::try_from(comm.frames).map_err(|_| SampleError::Truncated)?;
    let data = &bytes[ssnd.data_start..ssnd.data_start + ssnd.data_len];
    decode_frames(data, usize::from(comm.channels), frames, codec, comm.sample_rate)
}

fn parse_comm(chunk: &[u8], aifc: bool) -> Result<Comm, SampleError> {
    if chunk.len() < 18 {
        return Err(SampleError::DamagedHeader);
    }
    let channels = be_u16(chunk, 0).ok_or(SampleError::DamagedHeader)?;
    let frames = be_u32(chunk, 2).ok_or(SampleError::DamagedHeader)?;
    let bits = be_u16(chunk, 6).ok_or(SampleError::DamagedHeader)?;
    let rate_bytes: [u8; 10] = chunk[8..18].try_into().expect("10 bytes");
    let sample_rate = parse_extended(&rate_bytes).ok_or(SampleError::DamagedHeader)?;
    if channels == 0 || !sample_rate.is_finite() || sample_rate <= 0.0 {
        return Err(SampleError::DamagedHeader);
    }
    let compression = if aifc {
        if chunk.len() < 23 {
            return Err(SampleError::DamagedHeader);
        }
        let code: [u8; 4] = chunk[18..22].try_into().expect("4 bytes");
        let name_len = usize::from(chunk[22]);
        if 23 + name_len > chunk.len() {
            return Err(SampleError::DamagedHeader);
        }
        Some(code)
    } else {
        None
    };
    Ok(Comm { channels, frames, bits, sample_rate, compression })
}

fn parse_ssnd(chunk: &[u8], payload: usize) -> Result<Ssnd, SampleError> {
    if chunk.len() < 8 {
        return Err(SampleError::DamagedHeader);
    }
    let offset = be_u32(chunk, 0).ok_or(SampleError::DamagedHeader)? as usize;
    let block_size = be_u32(chunk, 4).ok_or(SampleError::DamagedHeader)?;
    let available = chunk.len() - 8;
    if offset > available {
        return Err(SampleError::DamagedHeader);
    }
    let data_start = payload.checked_add(8).and_then(|v| v.checked_add(offset)).ok_or(SampleError::Truncated)?;
    Ok(Ssnd { data_start, data_len: available - offset, block_size })
}

fn parse_extended(bytes: &[u8; 10]) -> Option<f64> {
    let sign = bytes[0] & 0x80 != 0;
    let exponent = (u16::from(bytes[0] & 0x7F) << 8) | u16::from(bytes[1]);
    let mantissa = u64::from_be_bytes([bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7], bytes[8], bytes[9]]);
    if exponent == 0 && mantissa == 0 {
        return Some(0.0);
    }
    if exponent == 0x7FFF {
        return None;
    }
    let value = (mantissa as f64) * 2f64.powi(i32::from(exponent) - 16383 - 63);
    Some(if sign { -value } else { value })
}

fn aiff_codec(bits: u16, compression: Option<[u8; 4]>) -> Result<Codec, SampleError> {
    match compression {
        None => pcm_codec(bits, false),
        Some(code) => match &code {
            b"NONE" | b"none" | b"twos" | b"TWOS" => pcm_codec(bits, false),
            b"sowt" | b"SOWT" => pcm_codec(bits, true),
            b"fl32" | b"FL32" => {
                if bits != 32 {
                    return Err(SampleError::DamagedHeader);
                }
                Ok(Codec::F32Be)
            }
            b"fl64" | b"FL64" => {
                if bits != 64 {
                    return Err(SampleError::DamagedHeader);
                }
                Ok(Codec::F64Be)
            }
            _ => Err(SampleError::UnsupportedCodec),
        },
    }
}

fn pcm_codec(bits: u16, little_endian: bool) -> Result<Codec, SampleError> {
    match (bits, little_endian) {
        (8, _) => Ok(Codec::I8),
        (16, false) => Ok(Codec::I16Be),
        (16, true) => Ok(Codec::I16Le),
        (24, false) => Ok(Codec::I24Be),
        (24, true) => Ok(Codec::I24Le),
        (32, false) => Ok(Codec::I32Be),
        (32, true) => Ok(Codec::I32Le),
        _ => Err(SampleError::UnsupportedCodec),
    }
}

fn decode_frames(data: &[u8], channels: usize, frames: usize, codec: Codec, sample_rate: f64) -> Result<Samples, SampleError> {
    let sample_bytes = codec.bytes();
    let frame_bytes = channels.checked_mul(sample_bytes).ok_or(SampleError::DamagedHeader)?;
    let mut out: Vec<Vec<f32>> = (0..channels).map(|_| Vec::with_capacity(frames)).collect();
    for frame in data.chunks_exact(frame_bytes).take(frames) {
        for (channel, buf) in out.iter_mut().enumerate() {
            let start = channel * sample_bytes;
            buf.push(codec.to_f32(&frame[start..start + sample_bytes]));
        }
    }
    Ok(Samples { sample_rate, channels: out })
}
