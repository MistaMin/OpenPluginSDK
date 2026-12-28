//! FLAC (RFC 9639) to planar `f32`. Section numbers in this file are those of the RFC.
//!
//! Nothing is allocated for a length a header claims: scratch space covers one
//! block (at most 65535 samples per channel), the output grows by decoded blocks.

use super::{be_u16, be_u32, SampleError, Samples};

/// What STREAMINFO says about the whole file (8.2).
struct Info {
    sample_rate: u32,
    channels: usize,
    bits: u32,
    /// Samples per channel, 0 when unknown.
    total: u64,
}

/// The parts of a frame header (9.1) the decoder needs.
struct FrameHeader {
    /// Header length in bytes, with its CRC-8.
    len: usize,
    block: usize,
    /// Channel bits: below 8 independent channels, 8 left-side, 9 side-right, 10 mid-side.
    layout: u8,
}

/// Decodes a FLAC file that starts with `fLaC` or an ID3v2 tag.
pub(super) fn decode_flac(bytes: &[u8]) -> Result<Samples, SampleError> {
    let bytes = &bytes[id3v2_len(bytes)?..];
    if !bytes.starts_with(b"fLaC") {
        return Err(SampleError::UnknownFormat);
    }
    let (info, mut pos) = metadata(bytes)?;
    let mut out = vec![Vec::new(); info.channels];
    let mut scratch = vec![Vec::new(); info.channels];
    let mut done = 0u64;
    while info.total == 0 || done < info.total {
        let rest = &bytes[pos..];
        if rest.is_empty() {
            if info.total == 0 {
                break;
            }
            return Err(SampleError::Truncated);
        }
        let header = frame_header(rest, &info)?;
        done += header.block as u64;
        if info.total != 0 && done > info.total {
            return Err(SampleError::DamagedHeader);
        }
        pos += frame(rest, &header, &info, &mut scratch)?;
        append(&scratch, info.bits, &mut out)?;
    }
    // Other bytes may follow the last sample, but another frame means the sample count is wrong.
    if frame_header(&bytes[pos..], &info).is_ok() {
        return Err(SampleError::DamagedHeader);
    }
    Ok(Samples { sample_rate: f64::from(info.sample_rate), channels: out })
}

/// Length of an ID3v2 tag in front of the stream, 0 without one.
fn id3v2_len(bytes: &[u8]) -> Result<usize, SampleError> {
    if !bytes.starts_with(b"ID3") {
        return Ok(0);
    }
    let head = bytes.get(..10).ok_or(SampleError::Truncated)?;
    if head[6..].iter().any(|&b| b >= 0x80) {
        return Err(SampleError::UnknownFormat);
    }
    let size = head[6..].iter().fold(0usize, |size, &b| (size << 7) | usize::from(b));
    let footer = if head[5] & 0x10 != 0 { 10 } else { 0 };
    let len = 10 + size + footer;
    if len > bytes.len() { Err(SampleError::Truncated) } else { Ok(len) }
}

/// Reads STREAMINFO and skips the other metadata blocks (8). Returns where the frames start.
fn metadata(bytes: &[u8]) -> Result<(Info, usize), SampleError> {
    let mut pos = 4usize;
    let mut info = None;
    loop {
        let head = be_u32(bytes, pos).ok_or(SampleError::Truncated)?;
        let kind = (head >> 24) & 0x7F;
        let start = pos + 4;
        let end = start.checked_add((head & 0x00FF_FFFF) as usize).ok_or(SampleError::Truncated)?;
        if kind == 127 || (info.is_none() && (kind != 0 || end - start != 34)) {
            return Err(SampleError::DamagedHeader);
        }
        let body = bytes.get(start..end).ok_or(SampleError::Truncated)?;
        if info.is_none() {
            info = Some(stream_info(body)?);
        }
        pos = end;
        if head >> 31 == 1 {
            return Ok((info.ok_or(SampleError::DamagedHeader)?, pos));
        }
    }
}

fn stream_info(body: &[u8]) -> Result<Info, SampleError> {
    // 20 bits of rate, 3 of channels, 5 of depth, 36 of sample count.
    let packed = body.get(10..18).ok_or(SampleError::DamagedHeader)?.iter().fold(0u64, |v, &b| (v << 8) | u64::from(b));
    let info = Info {
        sample_rate: (packed >> 44) as u32,
        channels: ((packed >> 41) & 7) as usize + 1,
        bits: ((packed >> 36) & 31) as u32 + 1,
        total: packed & 0xF_FFFF_FFFF,
    };
    if info.sample_rate == 0 || info.bits < 4 { Err(SampleError::DamagedHeader) } else { Ok(info) }
}

/// Reads one frame header (9.1). Rate, depth and channels must be those of STREAMINFO:
/// [`Samples`] has one of each.
fn frame_header(bytes: &[u8], info: &Info) -> Result<FrameHeader, SampleError> {
    const RATES: [u32; 12] = [0, 88_200, 176_400, 192_000, 8_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 96_000];
    let damaged = SampleError::DamagedHeader;
    let head = be_u32(bytes, 0).ok_or(SampleError::Truncated)?;
    // 15 bits of sync code; the 16th is the blocking strategy, which changes only the coded number.
    if head >> 17 != 0x7FFC || head & 1 != 0 {
        return Err(damaged);
    }
    let block_code = (head >> 12) & 15;
    let rate_code = (head >> 8) & 15;
    let layout = ((head >> 4) & 15) as u8;
    let channels = match layout {
        0..=7 => usize::from(layout) + 1,
        8..=10 => 2,
        _ => return Err(damaged),
    };
    let bits = match (head >> 1) & 7 {
        0 => info.bits,
        1 => 8,
        2 => 12,
        4 => 16,
        5 => 20,
        6 => 24,
        7 => 32,
        _ => return Err(damaged),
    };

    // The coded number, of 1 to 7 bytes, is only needed for seeking.
    let coded = *bytes.get(4).ok_or(SampleError::Truncated)?;
    let mut pos = match coded.leading_ones() {
        0 => 5,
        ones @ 2..=7 => 4 + ones as usize,
        _ => return Err(damaged),
    };
    let mut field = |len: usize| {
        let at = pos;
        pos += len;
        let value = if len == 1 { bytes.get(at).map(|&b| u16::from(b)) } else { be_u16(bytes, at) };
        value.map(u32::from).ok_or(SampleError::Truncated)
    };
    let block = match block_code {
        0 => return Err(damaged),
        1 => 192,
        2..=5 => 144 << block_code,
        6 => field(1)? + 1,
        7 => field(2)? + 1,
        _ => 1 << block_code,
    };
    let rate = match rate_code {
        0 => info.sample_rate,
        12 => field(1)? * 1000,
        13 => field(2)?,
        14 => field(2)? * 10,
        15 => return Err(damaged),
        _ => RATES[rate_code as usize],
    };
    let crc = *bytes.get(pos).ok_or(SampleError::Truncated)?;
    if crc8(&bytes[..pos]) != crc || block > 65_535 || channels != info.channels || bits != info.bits || rate != info.sample_rate {
        return Err(damaged);
    }
    Ok(FrameHeader { len: pos + 1, block: block as usize, layout })
}

/// Decodes the frame at the start of `bytes` into `out` and returns its length.
fn frame(bytes: &[u8], header: &FrameHeader, info: &Info, out: &mut [Vec<i64>]) -> Result<usize, SampleError> {
    let mut bits = Bits { bytes, pos: header.len, cache: 0, left: 0 };
    for (channel, samples) in out.iter_mut().enumerate() {
        let side = matches!((header.layout, channel), (8, 1) | (9, 0) | (10, 1));
        samples.clear();
        samples.resize(header.block, 0);
        subframe(&mut bits, info.bits + u32::from(side), samples)?;
    }
    // Zero bits fill the last byte. The cache holds whole bytes beyond it.
    let end = bits.pos - (bits.left / 8) as usize;
    let crc = be_u16(bytes, end).ok_or(SampleError::Truncated)?;
    if crc16(&bytes[..end]) != crc {
        return Err(SampleError::DamagedHeader);
    }
    if let [first, second] = out {
        for (a, b) in first.iter_mut().zip(second) {
            match header.layout {
                8 => *b = *a - *b,
                9 => *a += *b,
                10 => {
                    // Mid lost its lowest bit, which is that of side (4.2).
                    let mid = (*a << 1) | (*b & 1);
                    (*a, *b) = ((mid + *b) >> 1, (mid - *b) >> 1);
                }
                _ => {}
            }
        }
    }
    Ok(end + 2)
}

/// Appends one block to the output, at a full scale of `bits`.
fn append(block: &[Vec<i64>], bits: u32, out: &mut [Vec<f32>]) -> Result<(), SampleError> {
    let full_scale = 1i64 << (bits - 1);
    for (samples, out) in block.iter().zip(out) {
        // Undoing the stereo modes can leave the range in a damaged file.
        if samples.iter().any(|v| !(-full_scale..full_scale).contains(v)) {
            return Err(SampleError::DamagedHeader);
        }
        // More than this machine can address; `Vec` would panic or abort.
        out.try_reserve(samples.len()).map_err(|_| SampleError::Truncated)?;
        out.extend(samples.iter().map(|&v| v as f32 / full_scale as f32));
    }
    Ok(())
}

/// Decodes one subframe (9.2) of `depth` bits into `out`.
fn subframe(bits: &mut Bits, depth: u32, out: &mut [i64]) -> Result<(), SampleError> {
    let damaged = SampleError::DamagedHeader;
    let head = bits.read(8)?;
    let wasted = if head & 1 == 1 { bits.unary()? + 1 } else { 0 };
    if wasted >= u64::from(depth) {
        return Err(damaged);
    }
    let wasted = wasted as u32;
    let depth = depth - wasted;
    match (head >> 1) as usize {
        0 => out.fill(bits.signed(depth)?),
        1 => {
            for v in out.iter_mut() {
                *v = bits.signed(depth)?;
            }
        }
        kind @ 8..=12 => {
            // The fixed predictors (9.2.5) as coefficients, newest sample first.
            const FIXED: [&[i64]; 5] = [&[], &[1], &[2, -1], &[3, -3, 1], &[4, -6, 4, -1]];
            let order = kind - 8;
            warm_up(bits, depth, order, out)?;
            residual(bits, order, out)?;
            predict(FIXED[order], 0, depth, out)?;
        }
        kind @ 32..=63 => {
            let order = kind - 31;
            warm_up(bits, depth, order, out)?;
            let precision = bits.read(4)? as u32 + 1;
            let shift = bits.signed(5)?;
            if precision == 16 || shift < 0 {
                return Err(damaged);
            }
            let mut coefficients = [0i64; 32];
            for c in &mut coefficients[..order] {
                *c = bits.signed(precision)?;
            }
            residual(bits, order, out)?;
            predict(&coefficients[..order], shift as u32, depth, out)?;
        }
        // Reserved types, and 64 and up: the first bit of a subframe must be 0.
        _ => return Err(damaged),
    }
    if wasted > 0 {
        out.iter_mut().for_each(|v| *v <<= wasted);
    }
    Ok(())
}

fn warm_up(bits: &mut Bits, depth: u32, order: usize, out: &mut [i64]) -> Result<(), SampleError> {
    for v in out.get_mut(..order).ok_or(SampleError::DamagedHeader)? {
        *v = bits.signed(depth)?;
    }
    Ok(())
}

/// Reads the coded residual (9.2.7) into `out[order..]`.
fn residual(bits: &mut Bits, order: usize, out: &mut [i64]) -> Result<(), SampleError> {
    let damaged = SampleError::DamagedHeader;
    let parameter_bits = match bits.read(2)? {
        0 => 4,
        1 => 5,
        _ => return Err(damaged),
    };
    let partition_order = bits.read(4)? as u32;
    let partition = out.len() >> partition_order;
    if partition << partition_order != out.len() || partition < order {
        return Err(damaged);
    }
    let mut start = order;
    for index in 1..=1usize << partition_order {
        let samples = &mut out[start..index * partition];
        start = index * partition;
        let parameter = bits.read(parameter_bits)? as u32;
        if parameter == (1 << parameter_bits) - 1 {
            let width = bits.read(5)? as u32;
            for v in samples {
                *v = bits.signed(width)?;
            }
        } else {
            for v in samples {
                let high = bits.unary()?;
                // A residual has at most 32 bits (9.2.7.3).
                if high > u64::from(u32::MAX >> parameter) {
                    return Err(damaged);
                }
                let folded = (high << parameter) | bits.read(parameter)?;
                *v = (folded >> 1) as i64 ^ -((folded & 1) as i64);
            }
        }
    }
    Ok(())
}

/// Turns the residual after the warm-up samples into samples of `depth` bits.
///
/// Each sample is checked, so the sum stays below 32 * 2^14 * 2^32 = 2^51.
fn predict(coefficients: &[i64], shift: u32, depth: u32, out: &mut [i64]) -> Result<(), SampleError> {
    let limit = 1i64 << (depth - 1);
    let order = coefficients.len();
    for i in order..out.len() {
        let sum: i64 = out[i - order..i].iter().rev().zip(coefficients).map(|(s, c)| s * c).sum();
        let value = out[i] + (sum >> shift);
        if !(-limit..limit).contains(&value) {
            return Err(SampleError::DamagedHeader);
        }
        out[i] = value;
    }
    Ok(())
}

/// Reads bits, highest first. The end of the bytes is `Truncated`.
struct Bits<'a> {
    bytes: &'a [u8],
    /// The next byte to load.
    pos: usize,
    /// Loaded bits, the next one at the top; only the first `left` count.
    cache: u64,
    left: u32,
}

impl Bits<'_> {
    /// Loads until at least 56 bits are there or the bytes end.
    fn fill(&mut self) {
        while self.left < 56 {
            let Some(&byte) = self.bytes.get(self.pos) else { return };
            self.cache |= u64::from(byte) << (56 - self.left);
            self.pos += 1;
            self.left += 8;
        }
    }

    /// The next `n` bits, at most 56.
    fn read(&mut self, n: u32) -> Result<u64, SampleError> {
        if self.left < n {
            self.fill();
            if self.left < n {
                return Err(SampleError::Truncated);
            }
        }
        // Two shifts, because n can be 0.
        let value = self.cache >> 1 >> (63 - n);
        self.cache <<= n;
        self.left -= n;
        Ok(value)
    }

    /// The next `n` bits as two's complement.
    fn signed(&mut self, n: u32) -> Result<i64, SampleError> {
        let value = self.read(n)?;
        Ok(if n == 0 { 0 } else { (value << (64 - n)) as i64 >> (64 - n) })
    }

    /// The number of 0 bits before the next 1 bit, which is read too.
    fn unary(&mut self) -> Result<u64, SampleError> {
        let mut zeros = 0u64;
        loop {
            let run = self.cache.leading_zeros();
            if run < self.left {
                self.cache = self.cache << run << 1;
                self.left -= run + 1;
                return Ok(zeros + u64::from(run));
            }
            zeros += u64::from(self.left);
            (self.cache, self.left) = (0, 0);
            self.fill();
            if self.left == 0 {
                return Err(SampleError::Truncated);
            }
        }
    }
}

/// CRC-8 of a frame header (9.1.8), polynomial x^8 + x^2 + x + 1.
fn crc8(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |crc, &b| (0..8).fold(crc ^ b, |c, _| if c & 0x80 != 0 { (c << 1) ^ 0x07 } else { c << 1 }))
}

const CRC16: [u16; 256] = {
    let mut table = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = (i as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x8005 } else { crc << 1 };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

/// CRC-16 of a frame (9.3), polynomial x^16 + x^15 + x^2 + 1.
fn crc16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0, |crc, &b| (crc << 8) ^ CRC16[usize::from((crc >> 8) as u8 ^ b)])
}
