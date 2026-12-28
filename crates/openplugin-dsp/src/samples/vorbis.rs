//! Vorbis I decoding, written from the Xiph.Org "Vorbis I specification".
//! Section numbers in the comments are those of that document.

use std::f64::consts::PI;
use std::sync::Arc;

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

use super::ogg::Packet;
use super::{finite_sample, SampleError, Samples};

use SampleError::DamagedHeader;

/// For each channel count, the Vorbis channel (4.3.9) of each SDK channel:
/// `MAP_LCR`, `MAP_QUAD` and so on in `openplugin_core::layout`.
const CHANNEL_ORDER: [&[usize]; 8] = [&[0], &[0, 1], &[0, 2, 1], &[0, 1, 2, 3], &[0, 2, 1, 3, 4], &[0, 2, 1, 5, 3, 4], &[0, 2, 1, 6, 3, 4, 5], &[0, 2, 1, 7, 3, 4, 5, 6]];

pub(super) fn decode(packets: &[Packet]) -> Result<Samples, SampleError> {
    let [identification, comment, setup, audio @ ..] = packets else {
        return Err(DamagedHeader);
    };
    let id = Identification::read(&identification.data)?;
    header(&comment.data, 3)?;
    let mut decoder = Decoder::new(&id, &setup.data)?;

    // The position of the first decoded frame, known from the first audio page (A.2).
    let mut start = None;
    let mut end = None;
    for packet in audio {
        decoder.packet(&packet.data)?;
        if let Some(granule) = packet.granule {
            if start.is_none() {
                let first = granule.saturating_sub(decoder.out[0].len() as i64);
                // Too few frames on the only page cut the end, not the start.
                start = Some(if packet.last { first.max(0) } else { first });
            }
            if packet.last {
                end = Some(granule);
            }
        }
    }

    let start = start.unwrap_or(0);
    let cut = usize::try_from(start.saturating_neg()).unwrap_or(0);
    let frames = end.map_or(usize::MAX, |end| usize::try_from(end.saturating_sub(start.max(0))).unwrap_or(0));
    let channels = CHANNEL_ORDER[id.channels - 1].iter().map(|&from| {
        let mut channel = std::mem::take(&mut decoder.out[from]);
        channel.drain(..cut.min(channel.len()));
        channel.truncate(frames);
        channel
    });
    Ok(Samples { sample_rate: f64::from(id.sample_rate), channels: channels.collect() })
}

/// Reads fields of a packet, lowest bit first (2.1). `None` is end of packet.
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    /// At least 57 bits from the current position, zeros after the end.
    fn peek(&self) -> u64 {
        let rest = &self.data[(self.pos / 8).min(self.data.len())..];
        let word = match rest.first_chunk::<8>() {
            Some(bytes) => u64::from_le_bytes(*bytes),
            None => rest.iter().rev().fold(0, |word, &b| word << 8 | u64::from(b)),
        };
        word >> (self.pos % 8)
    }

    fn skip(&mut self, count: u32) -> Option<()> {
        let end = self.data.len() * 8;
        let next = self.pos + count as usize;
        self.pos = next.min(end);
        (next <= end).then_some(())
    }

    /// Up to 32 bits.
    fn read(&mut self, count: u32) -> Option<u32> {
        let value = self.peek() & ((1 << count) - 1);
        self.skip(count).map(|()| value as u32)
    }

    fn flag(&mut self) -> Option<bool> {
        self.read(1).map(|bit| bit != 0)
    }

    /// A field of a header, where the end of the packet is an error.
    fn field(&mut self, count: u32) -> Result<u32, SampleError> {
        self.read(count).ok_or(DamagedHeader)
    }

    /// A header field that numbers one of `count` things.
    fn index(&mut self, bits: u32, count: usize) -> Result<usize, SampleError> {
        let index = self.field(bits)? as usize;
        if index < count { Ok(index) } else { Err(DamagedHeader) }
    }

    fn expect(&mut self, count: u32, value: u32) -> Result<(), SampleError> {
        if self.field(count)? == value { Ok(()) } else { Err(DamagedHeader) }
    }
}

/// The number of bits `value` needs (9.2.1).
fn ilog(value: u32) -> u32 {
    32 - value.leading_zeros()
}

/// `base` to the power `exponent` if it is at most `limit`.
fn power_within(base: u32, exponent: u32, limit: u32) -> bool {
    u64::from(base).checked_pow(exponent).is_some_and(|power| power <= u64::from(limit))
}

/// The common start of the three headers (4.2.1).
fn header(data: &[u8], kind: u8) -> Result<Bits<'_>, SampleError> {
    match data.split_first_chunk::<7>() {
        Some((start, rest)) if start[0] == kind && &start[1..] == b"vorbis" => Ok(Bits { data: rest, pos: 0 }),
        _ => Err(DamagedHeader),
    }
}

struct Identification {
    channels: usize,
    sample_rate: u32,
    blocks: [usize; 2],
}

impl Identification {
    fn read(data: &[u8]) -> Result<Self, SampleError> {
        let mut bits = header(data, 1)?;
        if bits.field(32)? != 0 {
            return Err(SampleError::UnsupportedCodec);
        }
        let channels = bits.field(8)? as usize;
        let sample_rate = bits.field(32)?;
        for _bitrate in 0..3 {
            bits.field(32)?;
        }
        let blocks = [1 << bits.field(4)?, 1 << bits.field(4)?];
        bits.expect(1, 1)?;
        if channels == 0 || sample_rate == 0 || blocks[0] < 64 || blocks[0] > blocks[1] || blocks[1] > 8192 {
            return Err(DamagedHeader);
        }
        // The specification names no speakers for more channels.
        if channels > CHANNEL_ORDER.len() {
            return Err(SampleError::UnsupportedCodec);
        }
        Ok(Self { channels, sample_rate, blocks })
    }
}

/// Entries that follow each other and have codewords of one length that
/// follow each other. An ordered codebook of millions of entries takes a few
/// bytes in the file, so it must not be spread out.
struct Run {
    /// The first codeword, its first bit highest.
    code: u32,
    entry: u32,
    /// How many entries follow the first.
    more: u32,
    len: u32,
}

/// How entries become vectors (3.2.1, 3.3).
struct Values {
    /// With the minimum and the delta applied.
    scalars: Vec<f32>,
    /// For lookup type 1, the number of scalars; 0 for lookup type 2.
    lattice: u32,
    cumulative: bool,
}

struct Codebook {
    dimensions: u32,
    entries: u32,
    /// Sorted by codeword; together they cover all codewords.
    runs: Vec<Run>,
    /// The run of the lowest codeword with each first byte, and the last run.
    first: Vec<u32>,
    values: Option<Values>,
}

impl Codebook {
    fn read(bits: &mut Bits) -> Result<Self, SampleError> {
        bits.expect(24, 0x56_4342)?;
        let dimensions = bits.field(16)?;
        let entries = bits.field(24)?;
        if dimensions == 0 {
            return Err(DamagedHeader);
        }
        let runs = if bits.field(1)? != 0 { Self::ordered(bits, entries)? } else { Self::unordered(bits, entries)? };

        let kind = bits.field(4)?;
        let values = if kind == 0 {
            None
        } else {
            let minimum = float32(bits.field(32)?);
            let delta = float32(bits.field(32)?);
            let width = bits.field(4)? + 1;
            let cumulative = bits.field(1)? != 0;
            let (count, lattice) = match kind {
                1 if dimensions == 1 => (u64::from(entries), entries),
                1 => {
                    // lookup1_values (9.2.3): the largest root that fits; at most 4096.
                    let root = (1..).take_while(|&r| power_within(r, dimensions, entries)).last().unwrap_or(0);
                    (u64::from(root), root)
                }
                2 => (u64::from(entries) * u64::from(dimensions), 0),
                _ => return Err(DamagedHeader),
            };
            // Each scalar is read before it takes memory: the count is only a claim.
            let mut scalars = Vec::new();
            for _ in 0..count {
                scalars.push(bits.field(width)? as f32 * delta + minimum);
            }
            Some(Values { scalars, lattice, cumulative })
        };

        let mut first = Vec::new();
        if !runs.is_empty() {
            first = (0..256u32).map(|byte| runs.partition_point(|run| run.code <= byte << 24) as u32 - 1).collect();
            first.push(runs.len() as u32 - 1);
        }
        Ok(Self { dimensions, entries, runs, first, values })
    }

    /// Codeword lengths in ascending order, given as counts.
    fn ordered(bits: &mut Bits, entries: u32) -> Result<Vec<Run>, SampleError> {
        const ALL: u64 = 1 << 32;
        let mut runs = Vec::new();
        let mut len = bits.field(5)? + 1;
        let mut entry = 0;
        let mut code = 0u64;
        while entry < entries {
            let count = bits.field(ilog(entries - entry))?;
            if len > 32 || count > entries - entry {
                return Err(DamagedHeader);
            }
            if count > 0 {
                let after = code + (u64::from(count) << (32 - len));
                if after > ALL {
                    return Err(DamagedHeader);
                }
                runs.push(Run { code: code as u32, entry, more: count - 1, len });
                code = after;
                entry += count;
            }
            len += 1;
        }
        let single = entries == 1 && runs[0].len == 1;
        if code == ALL || entries == 0 || single { Ok(runs) } else { Err(DamagedHeader) }
    }

    /// One length for each entry; a sparse codebook marks entries that have none.
    fn unordered(bits: &mut Bits, entries: u32) -> Result<Vec<Run>, SampleError> {
        let sparse = bits.field(1)? != 0;
        let mut runs = Vec::new();
        // Each entry takes the lowest codeword still free (3.2.1). There is
        // never more than one free branch of each length.
        let mut free = [None; 33];
        free[0] = Some(0u32);
        for entry in 0..entries {
            if sparse && bits.field(1)? == 0 {
                continue;
            }
            let len = bits.field(5)? + 1;
            let branch = (0..=len as usize).rev().find(|&l| free[l].is_some()).ok_or(DamagedHeader)?;
            let code = free[branch].take().expect("just found");
            for (longer, free) in free.iter_mut().enumerate().take(len as usize + 1).skip(branch + 1) {
                *free = Some(code + (1 << (32 - longer)));
            }
            runs.push(Run { code, entry, more: 0, len });
        }
        // Codewords left over are an error, except for the bit 1 of a codebook
        // with one entry, and for a codebook that marks no entry used.
        let single = runs.len() == 1 && runs[0].len == 1;
        if free.iter().any(Option::is_some) && !single && !runs.is_empty() {
            return Err(DamagedHeader);
        }
        runs.sort_unstable_by_key(|run| run.code);
        Ok(runs)
    }

    /// Reads one codeword and returns its entry.
    #[inline]
    fn scalar(&self, bits: &mut Bits) -> Option<u32> {
        let code = (bits.peek() as u32).reverse_bits();
        let byte = (code >> 24) as usize;
        let (low, high) = (*self.first.get(byte)? as usize, self.first[byte + 1] as usize);
        let run = &self.runs[low + self.runs[low + 1..=high].partition_point(|run| run.code <= code)];
        bits.skip(run.len)?;
        Some(run.entry + ((code - run.code) >> (32 - run.len)).min(run.more))
    }

    /// Reads one codeword and gives the first `limit` numbers of its vector to `put`.
    #[inline]
    fn vector(&self, values: &Values, bits: &mut Bits, limit: usize, mut put: impl FnMut(usize, f32)) -> Option<()> {
        let mut entry = self.scalar(bits)?;
        let mut last = 0.0;
        for at in 0..limit.min(self.dimensions as usize) {
            let scalar = if values.lattice > 0 {
                let digit = entry % values.lattice;
                entry /= values.lattice;
                values.scalars[digit as usize]
            } else {
                values.scalars[entry as usize * self.dimensions as usize + at]
            };
            let value = scalar + last;
            if values.cumulative {
                last = value;
            }
            put(at, value);
        }
        Some(())
    }
}

/// The packed floating-point number of codebooks (9.2.2).
fn float32(packed: u32) -> f32 {
    let mantissa = f64::from(packed & 0x1F_FFFF);
    let exponent = (packed >> 21 & 0x3FF) as i32 - 788;
    let value = mantissa * 2f64.powi(exponent);
    (if packed >> 31 != 0 { -value } else { value }) as f32
}

enum Floor {
    Zero(Floor0),
    One(Floor1),
}

/// A line spectral pair filter (section 6).
struct Floor0 {
    order: usize,
    amplitude_bits: u32,
    amplitude_offset: f64,
    books: Vec<usize>,
    /// For both block sizes, the cosine of the bark-scale frequency of each line.
    cosines: [Vec<f64>; 2],
}

impl Floor0 {
    fn read(bits: &mut Bits, books: &[Codebook], blocks: [usize; 2]) -> Result<Self, SampleError> {
        let order = bits.field(8)? as usize;
        let rate = f64::from(bits.field(16)?);
        let map_size = f64::from(bits.field(16)?);
        let amplitude_bits = bits.field(6)?;
        let amplitude_offset = f64::from(bits.field(8)?);
        let count = bits.field(4)? + 1;
        let numbers = (0..count).map(|_| bits.index(8, books.len())).collect::<Result<Vec<_>, _>>()?;
        let valued = numbers.iter().all(|&book| books[book].values.is_some());
        if order == 0 || rate == 0.0 || map_size == 0.0 || !valued {
            return Err(DamagedHeader);
        }
        let bark = |x: f64| 13.1 * (0.00074 * x).atan() + 2.24 * (0.000_000_018_5 * x * x).atan() + 0.0001 * x;
        let cosines = blocks.map(|block| {
            let step = |i: usize| (bark(rate * i as f64 / block as f64) * map_size / bark(0.5 * rate)).floor().min(map_size - 1.0);
            (0..block / 2).map(|i| (PI * step(i) / map_size).cos()).collect()
        });
        Ok(Self { order, amplitude_bits, amplitude_offset, books: numbers, cosines })
    }

    /// The amplitude and the coefficients of the packet (6.2.2); `None` is an unused floor.
    fn values(&self, books: &[Codebook], bits: &mut Bits) -> Option<(u64, Vec<f32>)> {
        let low = self.amplitude_bits.min(32);
        let amplitude = u64::from(bits.read(low)?) | u64::from(bits.read(self.amplitude_bits - low)?) << 32;
        if amplitude == 0 {
            return None;
        }
        // Numbers past the list are reserved; libvorbis, too, takes them for an unused floor.
        let number = bits.read(ilog(self.books.len() as u32))? as usize;
        let book = &books[*self.books.get(number)?];
        let values = book.values.as_ref()?;
        let mut coefficients: Vec<f32> = Vec::with_capacity(self.order);
        while coefficients.len() < self.order {
            let last = coefficients.last().copied().unwrap_or(0.0);
            let limit = self.order - coefficients.len();
            book.vector(values, bits, limit, |_, value| coefficients.push(value + last))?;
        }
        Some((amplitude, coefficients))
    }

    /// The curve is written to `out`; `false` leaves it untouched for an unused floor.
    fn decode(&self, books: &[Codebook], bits: &mut Bits, long: bool, out: &mut [f32]) -> bool {
        let Some((amplitude, coefficients)) = self.values(books, bits) else {
            return false;
        };
        let coefficients: Vec<f64> = coefficients.iter().map(|&c| f64::from(c).cos()).collect();
        let scale = amplitude as f64 * self.amplitude_offset / ((1u64 << self.amplitude_bits) - 1) as f64;
        let mut previous = (f64::NAN, 0.0);
        for (out, &w) in out.iter_mut().zip(&self.cosines[usize::from(long)]) {
            if w != previous.0 {
                let (mut p, mut q) = if self.order % 2 == 1 { (1.0 - w * w, 0.25) } else { ((1.0 - w) / 2.0, (1.0 + w) / 2.0) };
                for pair in coefficients.chunks(2) {
                    q *= 4.0 * (pair[0] - w).powi(2);
                    if let Some(odd) = pair.get(1) {
                        p *= 4.0 * (odd - w).powi(2);
                    }
                }
                previous = (w, (0.115_129_25 * (scale / (p + q).sqrt() - self.amplitude_offset)).exp() as f32);
            }
            *out = previous.1;
        }
        true
    }
}

struct Class {
    dimensions: usize,
    subclass_bits: u32,
    master: usize,
    books: Vec<Option<usize>>,
}

/// A curve of straight lines in decibels (section 7).
struct Floor1 {
    /// The class of each partition.
    partitions: Vec<usize>,
    classes: Vec<Class>,
    multiplier: i32,
    x: Vec<i32>,
    /// The points in ascending order of `x`.
    order: Vec<usize>,
    /// For each point from the third on, the nearest earlier points on both sides.
    neighbours: Vec<(usize, usize)>,
}

impl Floor1 {
    fn read(bits: &mut Bits, books: usize) -> Result<Self, SampleError> {
        let count = bits.field(5)?;
        let partitions = (0..count).map(|_| bits.field(4).map(|class| class as usize)).collect::<Result<Vec<_>, _>>()?;
        let mut classes = Vec::new();
        for _ in 0..partitions.iter().max().map_or(0, |&class| class + 1) {
            let dimensions = bits.field(3)? as usize + 1;
            let subclass_bits = bits.field(2)?;
            let master = if subclass_bits > 0 { bits.index(8, books)? } else { 0 };
            let books = (0..1 << subclass_bits).map(|_| Ok(bits.index(8, books + 1)?.checked_sub(1)));
            classes.push(Class { dimensions, subclass_bits, master, books: books.collect::<Result<_, _>>()? });
        }
        let multiplier = bits.field(2)? as i32 + 1;
        let range_bits = bits.field(4)?;
        let mut x = vec![0, 1 << range_bits];
        for &class in &partitions {
            for _ in 0..classes[class].dimensions {
                x.push(bits.field(range_bits)? as i32);
            }
        }
        let mut order: Vec<usize> = (0..x.len()).collect();
        order.sort_by_key(|&point| x[point]);
        if x.len() > 65 || order.windows(2).any(|pair| x[pair[0]] == x[pair[1]]) {
            return Err(DamagedHeader);
        }
        // `x[0]` and `x[1]` are the lowest and the highest, so both sides exist.
        let nearest = |point: usize| {
            let low = (0..point).filter(|&other| x[other] < x[point]).max_by_key(|&other| x[other]);
            let high = (0..point).filter(|&other| x[other] > x[point]).min_by_key(|&other| x[other]);
            low.zip(high).ok_or(DamagedHeader)
        };
        let neighbours = (2..x.len()).map(nearest).collect::<Result<_, _>>()?;
        Ok(Self { partitions, classes, multiplier, x, order, neighbours })
    }

    /// The numbers of the packet (7.2.3); `None` is an unused floor.
    fn values(&self, books: &[Codebook], bits: &mut Bits, range: i32) -> Option<Vec<i32>> {
        if !bits.flag()? {
            return None;
        }
        let width = ilog(range as u32 - 1);
        let mut y = vec![bits.read(width)? as i32, bits.read(width)? as i32];
        for &class in &self.partitions {
            let class = &self.classes[class];
            let mut choice = if class.subclass_bits > 0 { books[class.master].scalar(bits)? } else { 0 };
            for _ in 0..class.dimensions {
                let book = class.books[choice as usize & (class.books.len() - 1)];
                choice >>= class.subclass_bits;
                y.push(match book {
                    Some(book) => books[book].scalar(bits)? as i32,
                    None => 0,
                });
            }
        }
        Some(y)
    }

    /// The curve is written to `out`; `false` leaves it untouched for an unused floor.
    fn decode(&self, books: &[Codebook], bits: &mut Bits, table: &[f32; 256], out: &mut [f32]) -> bool {
        let range = [256, 128, 86, 64][self.multiplier as usize - 1];
        let Some(mut y) = self.values(books, bits, range) else {
            return false;
        };

        // Step 1 of 7.2.4: differences from the line between the neighbours.
        // Only a broken stream leaves the range; the clamp keeps it harmless.
        let mut used = vec![true; y.len()];
        y[0] = y[0].min(range - 1);
        y[1] = y[1].min(range - 1);
        for (at, &(low, high)) in self.neighbours.iter().enumerate() {
            let point = at + 2;
            let rise = y[high] - y[low];
            let predicted = y[low] + rise * (self.x[point] - self.x[low]) / (self.x[high] - self.x[low]);
            let value = y[point];
            used[point] = value != 0;
            if value == 0 {
                y[point] = predicted;
                continue;
            }
            (used[low], used[high]) = (true, true);
            let (high_room, low_room) = (range - predicted, predicted);
            let final_y = if value >= 2 * high_room.min(low_room) {
                if high_room > low_room { value } else { range - 1 - value }
            } else if value % 2 == 1 {
                predicted - (value + 1) / 2
            } else {
                predicted + value / 2
            };
            y[point] = final_y.clamp(0, range - 1);
        }

        // Step 2: lines between the used points, then level to the end.
        let (mut x0, mut y0) = (0, y[0] * self.multiplier);
        for &point in self.order[1..].iter().filter(|&&point| used[point]) {
            let (x1, y1) = (self.x[point], y[point] * self.multiplier);
            line(x0 as usize, y0, x1 as usize, y1, table, out);
            (x0, y0) = (x1, y1);
        }
        line(x0 as usize, y0, out.len(), y0, table, out);
        true
    }
}

/// `render_line` (9.2.7) with the step from decibels included.
fn line(x0: usize, y0: i32, x1: usize, y1: i32, table: &[f32; 256], out: &mut [f32]) {
    let Some(out) = out.get_mut(x0..x1.min(out.len())) else {
        return;
    };
    let (rise, run) = (y1 - y0, (x1 - x0).max(1) as i32);
    let (base, rest) = (rise / run, rise.abs() % run);
    let (mut y, mut error) = (y0, 0);
    for out in out {
        *out = table[y as usize];
        error += rest;
        y += base;
        if error >= run {
            error -= run;
            y += rise.signum();
        }
    }
}

/// The spectrum below the floor (section 8).
struct Residue {
    kind: u32,
    begin: usize,
    end: usize,
    partition: usize,
    classbook: usize,
    /// For each class, the codebook of each pass.
    books: Vec<[Option<usize>; 8]>,
}

impl Residue {
    fn read(bits: &mut Bits, books: &[Codebook]) -> Result<Self, SampleError> {
        let kind = bits.field(16)?;
        if kind > 2 {
            return Err(DamagedHeader);
        }
        let begin = bits.field(24)? as usize;
        let end = bits.field(24)? as usize;
        let partition = bits.field(24)? as usize + 1;
        let classes = bits.field(6)? + 1;
        let classbook = bits.index(8, books.len())?;
        if !power_within(classes, books[classbook].dimensions, books[classbook].entries) {
            return Err(DamagedHeader);
        }
        let mut cascades = Vec::new();
        for _ in 0..classes {
            let low = bits.field(3)?;
            let high = if bits.field(1)? != 0 { bits.field(5)? } else { 0 };
            cascades.push(high << 3 | low);
        }
        let mut class_books = Vec::new();
        for cascade in cascades {
            let mut passes = [None; 8];
            for pass in (0..8).filter(|pass| cascade >> pass & 1 != 0) {
                let index = bits.index(8, books.len())?;
                if books[index].values.is_none() {
                    return Err(DamagedHeader);
                }
                passes[pass] = Some(index);
            }
            class_books.push(passes);
        }
        Ok(Self { kind, begin, end, partition, classbook, books: class_books })
    }

    /// Adds the residue of the channels in `bundle` to `out`. `None` is the end
    /// of the packet, which leaves the rest at zero.
    fn decode(&self, books: &[Codebook], bits: &mut Bits, bundle: &[usize], coded: &[bool], half: usize, out: &mut [Vec<f32>]) -> Option<()> {
        // Each vector to decode is a list of channels that take turns: all of
        // them for format 2, one for the other formats.
        let vectors: Vec<&[usize]> = if self.kind != 2 {
            bundle.chunks(1).filter(|channel| coded[channel[0]]).collect()
        } else if bundle.iter().any(|&channel| coded[channel]) {
            vec![bundle]
        } else {
            Vec::new()
        };
        let size = half * vectors.first()?.len();
        let begin = self.begin.min(size);
        let partitions = (self.end.min(size) - begin.min(self.end)) / self.partition;
        let classbook = &books[self.classbook];
        let group = classbook.dimensions as usize;
        let class_count = self.books.len() as u32;
        let mut classes = vec![0u8; partitions * vectors.len()];

        for pass in 0..8 {
            for first in (0..partitions).step_by(group) {
                let members = first..partitions.min(first.saturating_add(group));
                if pass == 0 {
                    for vector in 0..vectors.len() {
                        let mut code = classbook.scalar(bits)?;
                        // One class is always number 0, and only then can a group be huge.
                        if class_count > 1 {
                            for at in (first..first + group).rev() {
                                if at < partitions {
                                    classes[vector * partitions + at] = (code % class_count) as u8;
                                }
                                code /= class_count;
                            }
                        }
                    }
                }
                for partition in members {
                    for (vector, channels) in vectors.iter().enumerate() {
                        let class = classes[vector * partitions + partition];
                        if let Some(book) = self.books[usize::from(class)][pass] {
                            let start = begin + partition * self.partition;
                            self.partition(&books[book], bits, start, channels, out)?;
                        }
                    }
                }
            }
        }
        Some(())
    }

    fn partition(&self, book: &Codebook, bits: &mut Bits, start: usize, channels: &[usize], out: &mut [Vec<f32>]) -> Option<()> {
        let values = book.values.as_ref()?;
        let dimensions = book.dimensions as usize;
        if self.kind == 0 {
            let step = self.partition / dimensions;
            let out = &mut out[channels[0]];
            for i in 0..step {
                book.vector(values, bits, dimensions, |j, value| out[start + i + j * step] += value)?;
            }
        } else if let [channel] = channels {
            let out = &mut out[*channel][start..start + self.partition];
            for i in (0..self.partition).step_by(dimensions) {
                book.vector(values, bits, self.partition - i, |j, value| out[i + j] += value)?;
            }
        } else {
            for i in (0..self.partition).step_by(dimensions) {
                book.vector(values, bits, self.partition - i, |j, value| {
                    let at = start + i + j;
                    out[channels[at % channels.len()]][at / channels.len()] += value;
                })?;
            }
        }
        Some(())
    }
}

struct Mapping {
    /// Magnitude and angle channel of each coupling step.
    coupling: Vec<(usize, usize)>,
    /// The submap of each channel.
    mux: Vec<usize>,
    /// Floor and residue of each submap.
    submaps: Vec<(usize, usize)>,
}

impl Mapping {
    fn read(bits: &mut Bits, channels: usize, floors: usize, residues: usize) -> Result<Self, SampleError> {
        bits.expect(16, 0)?;
        let submaps = if bits.field(1)? != 0 { bits.field(4)? as usize + 1 } else { 1 };
        let mut coupling = Vec::new();
        if bits.field(1)? != 0 {
            let width = ilog(channels as u32 - 1);
            for _ in 0..=bits.field(8)? {
                let (magnitude, angle) = (bits.index(width, channels)?, bits.index(width, channels)?);
                if magnitude == angle {
                    return Err(DamagedHeader);
                }
                coupling.push((magnitude, angle));
            }
        }
        bits.expect(2, 0)?;
        let mux = (0..channels).map(|_| if submaps > 1 { bits.index(4, submaps) } else { Ok(0) }).collect::<Result<_, _>>()?;
        let mut pairs = Vec::new();
        for _ in 0..submaps {
            bits.field(8)?;
            pairs.push((bits.index(8, floors)?, bits.index(8, residues)?));
        }
        Ok(Self { coupling, mux, submaps: pairs })
    }
}

/// What depends on the block size.
struct Block {
    /// The rising half of the window (4.3.1); the falling half mirrors it.
    slope: Vec<f32>,
    fft: Arc<dyn Fft<f32>>,
    twiddles: Vec<Complex<f32>>,
    buffer: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
}

impl Block {
    fn new(size: usize) -> Self {
        let half = size / 2;
        let fft = FftPlanner::new().plan_fft_forward(half / 2);
        let slope = |x: usize| (PI / 2.0 * ((x as f64 + 0.5) / half as f64 * PI / 2.0).sin().powi(2)).sin() as f32;
        let twiddle = |k: usize| {
            let (sin, cos) = (PI * (k as f64 + 0.125) / half as f64).sin_cos();
            Complex::new(cos as f32, -sin as f32)
        };
        Self {
            slope: (0..half).map(slope).collect(),
            twiddles: (0..half / 2).map(twiddle).collect(),
            buffer: vec![Complex::default(); half / 2],
            scratch: vec![Complex::default(); fft.get_inplace_scratch_len()],
            fft,
        }
    }

    /// The inverse MDCT: `time[i]` is the sum over `k` of `spectrum[k]` times
    /// `cos(2 pi / n * (i + 1/2 + n/4) * (k + 1/2))`, where `n = time.len()`.
    ///
    /// It is a DCT-IV of the spectrum, unfolded, and the DCT-IV is a complex
    /// transform of half its length between two turns by `twiddles`.
    fn inverse(&mut self, spectrum: &[f32], time: &mut [f32]) {
        let half = spectrum.len();
        let quarter = half / 2;
        for (k, (z, w)) in self.buffer.iter_mut().zip(&self.twiddles).enumerate() {
            *z = Complex::new(spectrum[2 * k], spectrum[half - 1 - 2 * k]) * w;
        }
        self.fft.process_with_scratch(&mut self.buffer, &mut self.scratch);
        for (k, (z, w)) in self.buffer.iter().zip(&self.twiddles).enumerate() {
            let z = z * w;
            // Outputs 2k and half-1-2k of the DCT-IV go to two places each.
            for (at, value) in [(2 * k, z.re), (half - 1 - 2 * k, -z.im)] {
                if at >= quarter {
                    time[at - quarter] = value;
                } else {
                    time[at + 3 * quarter] = -value;
                }
                time[3 * quarter - 1 - at] = -value;
            }
        }
    }
}

struct Decoder {
    books: Vec<Codebook>,
    floors: Vec<Floor>,
    residues: Vec<Residue>,
    mappings: Vec<Mapping>,
    /// Long block or not, and the mapping, of each mode.
    modes: Vec<(bool, usize)>,
    /// Short and long.
    blocks: [Block; 2],
    decibels: [f32; 256],
    /// For each channel in Vorbis order.
    curves: Vec<Vec<f32>>,
    spectra: Vec<Vec<f32>>,
    /// The windowed second half of the previous block; empty before the first.
    tails: Vec<Vec<f32>>,
    time: Vec<f32>,
    out: Vec<Vec<f32>>,
}

impl Decoder {
    /// Reads the setup header (4.2.4).
    fn new(id: &Identification, setup: &[u8]) -> Result<Self, SampleError> {
        let mut bits = header(setup, 5)?;
        let bits = &mut bits;
        let books = (0..=bits.field(8)?).map(|_| Codebook::read(bits)).collect::<Result<Vec<_>, _>>()?;
        for _time in 0..=bits.field(6)? {
            bits.expect(16, 0)?;
        }
        let mut floors = Vec::new();
        for _ in 0..=bits.field(6)? {
            floors.push(match bits.field(16)? {
                0 => Floor::Zero(Floor0::read(bits, &books, id.blocks)?),
                1 => Floor::One(Floor1::read(bits, books.len())?),
                _ => return Err(DamagedHeader),
            });
        }
        let residues = (0..=bits.field(6)?).map(|_| Residue::read(bits, &books)).collect::<Result<Vec<_>, _>>()?;
        let mappings = (0..=bits.field(6)?).map(|_| Mapping::read(bits, id.channels, floors.len(), residues.len())).collect::<Result<Vec<_>, _>>()?;
        let mut modes = Vec::new();
        for _ in 0..=bits.field(6)? {
            let long = bits.field(1)? != 0;
            bits.expect(32, 0)?;
            modes.push((long, bits.index(8, mappings.len())?));
        }
        bits.expect(1, 1)?;

        Ok(Self {
            books,
            floors,
            residues,
            mappings,
            modes,
            blocks: id.blocks.map(Block::new),
            // The table of 10.1: 256 steps of 7/256 decade up to 1.
            decibels: std::array::from_fn(|i| 10f64.powf(7.0 * (i as f64 + 1.0) / 256.0 - 7.0) as f32),
            curves: vec![Vec::new(); id.channels],
            spectra: vec![Vec::new(); id.channels],
            tails: vec![Vec::new(); id.channels],
            time: Vec::new(),
            out: vec![Vec::new(); id.channels],
        })
    }

    /// Decodes one audio packet (4.3) and appends the finished frames to `out`.
    fn packet(&mut self, data: &[u8]) -> Result<(), SampleError> {
        let mut bits = Bits { data, pos: 0 };
        let bits = &mut bits;
        // Packets that are not audio, or end before their audio, are passed over.
        if bits.flag() != Some(false) {
            return Ok(());
        }
        let Some(mode) = bits.read(ilog(self.modes.len() as u32 - 1)) else {
            return Ok(());
        };
        let &(long, mapping) = self.modes.get(mode as usize).ok_or(DamagedHeader)?;
        let (mut before, mut after) = (long, long);
        if long {
            let (Some(b), Some(a)) = (bits.flag(), bits.flag()) else {
                return Ok(());
            };
            (before, after) = (b, a);
        }
        let mapping = &self.mappings[mapping];
        let size = 2 * self.blocks[usize::from(long)].slope.len();
        let half = size / 2;

        let mut used = Vec::with_capacity(self.curves.len());
        for (curve, &submap) in self.curves.iter_mut().zip(&mapping.mux) {
            curve.resize(half, 0.0);
            used.push(match &self.floors[mapping.submaps[submap].0] {
                Floor::Zero(floor) => floor.decode(&self.books, bits, long, curve),
                Floor::One(floor) => floor.decode(&self.books, bits, &self.decibels, curve),
            });
        }

        let mut coded = used.clone();
        for &(magnitude, angle) in &mapping.coupling {
            let either = coded[magnitude] || coded[angle];
            (coded[magnitude], coded[angle]) = (either, either);
        }
        for spectrum in &mut self.spectra {
            spectrum.clear();
            spectrum.resize(half, 0.0);
        }
        for (submap, &(_, residue)) in mapping.submaps.iter().enumerate() {
            let bundle: Vec<usize> = (0..mapping.mux.len()).filter(|&channel| mapping.mux[channel] == submap).collect();
            // The end of the packet only leaves the rest at zero (8.6.2).
            let _ = self.residues[residue].decode(&self.books, bits, &bundle, &coded, half, &mut self.spectra);
        }

        for &(magnitude, angle) in mapping.coupling.iter().rev() {
            let mut angles = std::mem::take(&mut self.spectra[angle]);
            for (m, a) in self.spectra[magnitude].iter_mut().zip(&mut angles) {
                // An exact zero is "not greater than zero", though ffmpeg takes it for one that is.
                (*m, *a) = match (*m > 0.0, *a > 0.0) {
                    (true, true) => (*m, *m - *a),
                    (true, false) => (*m + *a, *m),
                    (false, true) => (*m, *m + *a),
                    (false, false) => (*m - *a, *m),
                };
            }
            self.spectra[angle] = angles;
        }

        self.time.resize(size, 0.0);
        for (channel, &used) in used.iter().enumerate() {
            let spectrum = &mut self.spectra[channel];
            if used {
                for (value, floor) in spectrum.iter_mut().zip(&self.curves[channel]) {
                    *value *= floor;
                }
                self.blocks[usize::from(long)].inverse(spectrum, &mut self.time);
            } else {
                self.time.fill(0.0);
            }
            let (left, right) = self.time.split_at_mut(half);
            rise(left.iter_mut(), &self.blocks[usize::from(before)].slope);
            rise(right.iter_mut().rev(), &self.blocks[usize::from(after)].slope);

            // The middle of the previous block to the middle of this one (4.3.8).
            let (tail, out) = (&mut self.tails[channel], &mut self.out[channel]);
            if !tail.is_empty() {
                let from = out.len();
                let count = (tail.len() + half) / 2;
                out.extend(&tail[..tail.len().min(count)]);
                out.resize(from + count, 0.0);
                let at = from + (tail.len() / 2).saturating_sub(half / 2);
                let skip = (half / 2).saturating_sub(tail.len() / 2);
                for (out, value) in out[at..].iter_mut().zip(&left[skip..]) {
                    *out += value;
                }
                out[from..].iter_mut().for_each(|value| *value = finite_sample(*value));
            }
            tail.clear();
            tail.extend_from_slice(right);
        }
        Ok(())
    }
}

/// Applies a rising slope around the middle of `half`, silence before it.
fn rise<'a>(half: impl ExactSizeIterator<Item = &'a mut f32>, slope: &[f32]) {
    let start = (half.len() - slope.len()) / 2;
    for (at, value) in half.enumerate().take(start + slope.len()) {
        *value *= if at < start { 0.0 } else { slope[at - start] };
    }
}

#[cfg(test)]
mod tests {
    use super::super::ogg::{packets, testing};
    use super::*;
    use openplugin_testing::rng::Rng;

    /// Name, sample rate, channels and frames. `tests/data/samples/README.md`
    /// says how the files were made and which parts of the format they use.
    const FIXTURES: &[(&str, f64, usize, usize)] = &[
        ("vorbis_mono", 8000.0, 1, 1500),
        ("vorbis_stereo", 8000.0, 2, 1200),
        ("vorbis_coupling", 8000.0, 2, 1216),
        ("vorbis_5_1", 8000.0, 6, 900),
        ("vorbis_7_1", 8000.0, 8, 700),
        ("vorbis_floor0_stereo", 44_100.0, 2, 267),
        ("vorbis_floor0_3ch", 44_100.0, 3, 731),
        ("vorbis_random_5ch", 44_100.0, 5, 379),
        ("vorbis_random_7ch", 44_100.0, 7, 603),
    ];

    fn read(name: &str) -> Vec<u8> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/samples").join(name);
        std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
    }

    fn fixture(name: &str) -> Vec<u8> {
        read(&format!("{name}.ogg"))
    }

    /// The packets with their granule positions, ready to be changed and written again.
    fn unpack(bytes: &[u8]) -> Vec<(Vec<u8>, i64)> {
        packets(bytes).unwrap().iter().map(|p| (p.data.to_vec(), p.granule.unwrap_or(-1))).collect()
    }

    fn repack(packets: &[(Vec<u8>, i64)]) -> Vec<u8> {
        testing::file(&packets.iter().map(|(data, granule)| (&data[..], *granule)).collect::<Vec<_>>())
    }

    fn open(bytes: &[u8]) -> Result<Samples, SampleError> {
        super::super::decode(bytes)
    }

    #[test]
    fn fixtures_match_the_reference_decoder() {
        for &(name, rate, channels, frames) in FIXTURES {
            let audio = open(&fixture(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!((audio.sample_rate, audio.channels.len()), (rate, channels), "{name}");
            let reference = read(&format!("{name}.s16"));
            assert_eq!(reference.len(), frames * channels * 2, "{name}: reference");
            for (channel, buf) in audio.channels.iter().enumerate() {
                assert_eq!(buf.len(), frames, "{name} channel {channel}");
                for (frame, &got) in buf.iter().enumerate() {
                    let at = (frame * channels + channel) * 2;
                    let want = i16::from_le_bytes([reference[at], reference[at + 1]]);
                    let off = (got * 32768.0 - f32::from(want)).abs();
                    assert!(off < 1.0, "{name} channel {channel} frame {frame}: {off} steps from {want}");
                }
            }
        }
    }

    #[test]
    fn inverse_mdct_matches_the_plain_formula() {
        let mut rng = Rng::new(3);
        for size in [64, 128, 512] {
            let spectrum: Vec<f32> = (0..size / 2).map(|_| rng.range(-1.0, 1.0)).collect();
            let mut time = vec![0.0; size];
            Block::new(size).inverse(&spectrum, &mut time);
            for (i, &got) in time.iter().enumerate() {
                let angle = |k: usize| 2.0 * PI / size as f64 * (i as f64 + 0.5 + size as f64 / 4.0) * (k as f64 + 0.5);
                let want: f64 = spectrum.iter().enumerate().map(|(k, &x)| f64::from(x) * angle(k).cos()).sum();
                assert!((f64::from(got) - want).abs() < 2e-5, "size {size} at {i}: {got}, not {want}");
            }
        }
    }

    #[test]
    fn granule_positions_cut_the_start_and_the_end() {
        let mut file = unpack(&fixture("vorbis_mono"));
        let last = file.len() - 1;
        for (_, granule) in &mut file {
            *granule = -1;
        }
        let whole = open(&repack(&file)).unwrap().channels.remove(0);
        let total = whole.len() as i64;
        let mut check = |first: i64, end: i64, want: &[f32], what: &str| {
            // The first two audio packets finish `first` frames.
            (file[4].1, file[last].1) = (first, end);
            assert_eq!(open(&repack(&file)).unwrap().channels[0], want, "{what}");
        };
        let first = {
            let mut two = unpack(&fixture("vorbis_mono"));
            two.truncate(5);
            two[4].1 = -1;
            open(&repack(&two)).unwrap().channels[0].len() as i64
        };
        assert!(first > 20 && first < total);
        check(first, total, &whole, "nothing cut");
        check(first, total - 7, &whole[..whole.len() - 7], "end");
        check(first - 20, total - 20, &whole[20..], "start");
        check(first - 20, total - 27, &whole[20..whole.len() - 7], "start and end");
        check(first + 1000, total + 1000, &whole, "a stream that starts later");
        check(first + 1000, total + 993, &whole[..whole.len() - 7], "one that starts later and is cut");
        check(first, total + 50, &whole, "no frames are invented");
        check(first, i64::MIN, &[], "nonsense");
        check(i64::MIN, i64::MAX, &[], "nonsense");
        check(i64::MAX, i64::MIN, &[], "nonsense");

        // With one page of audio, too few frames cut the end.
        file.truncate(5);
        file[3].1 = -1;
        file[4].1 = first - 20;
        assert_eq!(open(&repack(&file)).unwrap().channels[0], &whole[..first as usize - 20]);
    }

    #[test]
    fn the_first_packet_gives_no_sound() {
        let mut file = unpack(&fixture("vorbis_mono"));
        file.truncate(4);
        file[3].1 = -1;
        assert_eq!(open(&repack(&file)).unwrap().channels, [Vec::<f32>::new()]);
        file.truncate(3);
        assert_eq!(open(&repack(&file)).unwrap().channels, [Vec::<f32>::new()]);
        file.truncate(2);
        assert_eq!(open(&repack(&file)), Err(DamagedHeader));
    }

    #[test]
    fn every_cut_file_is_an_error() {
        for (name, ..) in FIXTURES {
            let bytes = fixture(name);
            for len in 0..bytes.len() {
                assert!(open(&bytes[..len]).is_err(), "{name} cut at {len}");
            }
        }
    }

    #[test]
    fn cut_packets_never_panic() {
        for (name, ..) in FIXTURES {
            let file = unpack(&fixture(name));
            // The end of a header is an error.
            for len in 0..file[0].0.len() {
                assert!(Identification::read(&file[0].0[..len]).is_err(), "{name} identification cut at {len}");
            }
            let id = Identification::read(&file[0].0).unwrap();
            for len in 0..file[2].0.len() {
                assert!(Decoder::new(&id, &file[2].0[..len]).is_err(), "{name} setup cut at {len}");
            }
            // The end of a sound packet is not.
            let mut decoder = Decoder::new(&id, &file[2].0).unwrap();
            for len in (0..60).chain((60..400).step_by(17)) {
                for (data, _) in &file[3..] {
                    assert_eq!(decoder.packet(&data[..len.min(data.len())]), Ok(()), "{name} sound cut at {len}");
                }
                decoder.out.iter_mut().for_each(Vec::clear);
            }
        }
    }

    #[test]
    fn random_changes_never_panic() {
        // The checksums are made to fit again, or no change would get past them.
        let mut rng = Rng::new(0x5EED);
        let mut below = |n| rng.below(n);
        let mut decoded = 0;
        for (name, ..) in FIXTURES {
            let original = unpack(&fixture(name));
            for _ in 0..150 {
                let mut file = original.clone();
                for _ in 0..1 + below(4) {
                    // Half of the changes go to the setup, which has the most to get wrong.
                    let at = if below(2) == 0 { 2 } else { below(file.len()) };
                    if !file[at].0.is_empty() {
                        let byte = below(file[at].0.len());
                        file[at].0[byte] = below(256) as u8;
                    }
                }
                if let Ok(audio) = open(&repack(&file)) {
                    decoded += 1;
                    assert!(audio.channels.iter().flatten().all(|x| x.is_finite()), "{name}");
                }
            }
        }
        assert!(decoded > 100, "only {decoded} changed files got as far as the sound");
    }

    /// Fields of a header, lowest bit first.
    fn fields(fields: &[(u64, u32)]) -> Vec<u8> {
        let bits = fields.iter().flat_map(|&(value, count)| (0..count).map(move |bit| (value >> bit & 1) as u8));
        bits.collect::<Vec<_>>().chunks(8).map(|byte| byte.iter().rev().fold(0, |byte, bit| byte << 1 | bit)).collect()
    }

    fn book(lengths: &[(u64, u32)]) -> Result<Codebook, SampleError> {
        let data = fields(&[&[(0x56_4342, 24), (1, 16)], lengths, &[(0, 4)]].concat());
        Codebook::read(&mut Bits { data: &data, pos: 0 })
    }

    #[test]
    fn codewords_follow_the_example_of_the_specification() {
        // 3.2.1: lengths 2 4 4 4 4 2 3 3 give 00 0100 0101 0110 0111 10 110 111.
        let lengths = [2, 4, 4, 4, 4, 2, 3, 3u64].map(|len| (len - 1, 5));
        let book = book(&[&[(8, 24), (0, 2)], &lengths[..]].concat()).unwrap();
        for (entry, word) in ["00", "0100", "0101", "0110", "0111", "10", "110", "111"].iter().enumerate() {
            let data = fields(&word.bytes().map(|bit| (u64::from(bit - b'0'), 1)).collect::<Vec<_>>());
            let mut bits = Bits { data: &data, pos: 0 };
            assert_eq!((book.scalar(&mut bits), bits.pos), (Some(entry as u32), word.len()), "{word}");
        }
        assert_eq!(book.scalar(&mut Bits { data: &[], pos: 0 }), None);
    }

    #[test]
    fn codebooks_must_be_complete() {
        assert!(book(&[(2, 24), (0, 2), (0, 5), (0, 5)]).is_ok());
        assert!(book(&[(2, 24), (0, 2), (0, 5), (1, 5)]).is_err(), "a codeword is left over");
        assert!(book(&[(3, 24), (0, 2), (0, 5), (0, 5), (4, 5)]).is_err(), "too many codewords");
        assert!(book(&[(3, 24), (1, 1), (0, 5), (3, 2)]).is_err(), "too many codewords, ordered");
        assert!(book(&[(2, 24), (1, 1), (1, 5), (2, 2)]).is_err(), "codewords left over, ordered");
        // One entry alone has a codeword of one bit, and either bit reads it.
        let alone = [book(&[(1, 24), (0, 2), (0, 5)]), book(&[(1, 24), (1, 1), (0, 5), (1, 1)]), book(&[(2, 24), (2, 2), (0, 1), (1, 1), (0, 5)])];
        for (book, entry) in alone.into_iter().zip([0, 0, 1]) {
            let mut bits = Bits { data: &[0b10], pos: 0 };
            let book = book.unwrap();
            assert_eq!([book.scalar(&mut bits), book.scalar(&mut bits)], [Some(entry); 2]);
            assert_eq!(bits.pos, 2);
        }
        assert!(book(&[(1, 24), (0, 2), (1, 5)]).is_err(), "one entry with two bits");
    }

    /// The 256 entries have codewords of 8 bits, each its own number, highest bit first.
    fn bytes_book() -> Codebook {
        book(&[(256, 24), (1, 1), (7, 5), (256, 9)]).unwrap()
    }

    #[test]
    fn floor_1_points_follow_the_specification() {
        let two = fields(&[(2, 5), (0, 8), (0, 3), (0, 2), (1, 8), (0, 2), (7, 4), (64, 7), (64, 7)]);
        assert!(Floor1::read(&mut Bits { data: &two, pos: 0 }, 1).is_err(), "two points at one place");
        // One partition of one point at 64, between 0 and 128.
        let setup = fields(&[(1, 5), (0, 4), (0, 3), (0, 2), (1, 8), (0, 2), (7, 4), (64, 7)]);
        let floor = Floor1::read(&mut Bits { data: &setup, pos: 0 }, 1).unwrap();
        let table = std::array::from_fn(|i| i as f32);
        let middle = |ends: u64, value: u8| {
            let data = fields(&[(1, 1), (ends, 8), (ends, 8), (u64::from(value.reverse_bits()), 8)]);
            let mut out = [0.0; 128];
            assert!(floor.decode(&[bytes_book()], &mut Bits { data: &data, pos: 0 }, &table, &mut out));
            (out[0], out[64])
        };
        // 7.2.4 step 1: with 56 of room above 200, numbers below 112 go up and
        // down in turn, and the rest go on in the only direction left.
        assert_eq!(middle(200, 0), (200.0, 200.0));
        assert_eq!(middle(200, 20), (200.0, 210.0));
        assert_eq!(middle(200, 21), (200.0, 189.0));
        assert_eq!(middle(200, 150), (200.0, 105.0));
        assert_eq!(middle(40, 100), (40.0, 100.0));
    }

    #[test]
    fn numbers_out_of_range_stay_in_the_table() {
        // The range is 64 with this multiplier, and the codebook goes to 255.
        let setup = fields(&[(1, 5), (0, 4), (0, 3), (0, 2), (1, 8), (3, 2), (7, 4), (64, 7)]);
        let floor = Floor1::read(&mut Bits { data: &setup, pos: 0 }, 1).unwrap();
        for ends in [0, 31, 32, 63] {
            for value in 0..=255u8 {
                let data = fields(&[(1, 1), (ends, 6), (ends, 6), (u64::from(value.reverse_bits()), 8)]);
                let mut out = [-1.0; 128];
                floor.decode(&[bytes_book()], &mut Bits { data: &data, pos: 0 }, &[1.0; 256], &mut out);
                assert_eq!(out, [1.0; 128]);
            }
        }
    }

    #[test]
    fn residue_codebooks_must_fit() {
        // Two classes, the first with codebook `vq` in pass 0.
        let read = |classbook: u64, vq: u64| {
            let four = |dimensions| fields(&[(0x56_4342, 24), (dimensions, 16), (4, 24), (1, 1), (1, 5), (4, 3), (1, 4), (0, 64), (0, 4), (0, 1), (0, 4)]);
            let books = [2, 3].map(|dimensions| Codebook::read(&mut Bits { data: &four(dimensions), pos: 0 }).unwrap());
            let books: Vec<_> = books.into_iter().chain([bytes_book()]).collect();
            let data = fields(&[(1, 16), (0, 24), (8, 24), (3, 24), (1, 6), (classbook, 8), (1, 3), (0, 1), (0, 3), (0, 1), (vq, 8)]);
            Residue::read(&mut Bits { data: &data, pos: 0 }, &books).map(|_| ())
        };
        assert_eq!(read(0, 0), Ok(()));
        assert_eq!(read(1, 0), Err(DamagedHeader), "four entries cannot name three classes out of two");
        assert_eq!(read(0, 2), Err(DamagedHeader), "a codebook without numbers");
    }

    #[test]
    fn claimed_sizes_take_no_memory() {
        // 2^23 codewords of 23 bits, the most entries that fill a tree evenly.
        let book = book(&[(1 << 23, 24), (1, 1), (22, 5), (1 << 23, 24)]).unwrap();
        assert_eq!(book.runs.len(), 1);
        assert_eq!(book.scalar(&mut Bits { data: &[0, 0, 0x40], pos: 0 }), Some(1));

        // The same codebook says it has 2^23 times 65535 numbers.
        let data = fields(&[(0x56_4342, 24), (65535, 16), (1 << 23, 24), (1, 1), (22, 5), (1 << 23, 24), (2, 4), (0, 64), (15, 4), (0, 1), (0, 64)]);
        assert!(matches!(Codebook::read(&mut Bits { data: &data, pos: 0 }), Err(DamagedHeader)));
    }

    #[test]
    fn numbers_unpack_as_in_the_specification() {
        // 9.2.2: a mantissa of 21 bits, an exponent of 10 bits with a bias of 788, a sign.
        assert_eq!(float32(788 << 21 | 3), 3.0);
        assert_eq!(float32(1 << 31 | 786 << 21 | 3), -0.75);
        assert_eq!([0, 1, 7, 8].map(ilog), [0, 1, 3, 4]);
    }

    #[test]
    fn what_the_format_leaves_open_is_unsupported() {
        let change = |at: usize, value: u8| {
            let mut file = unpack(&fixture("vorbis_mono"));
            file[0].0[at] = value;
            open(&repack(&file)).map(|_| ())
        };
        assert_eq!(change(11, 1), Ok(()));
        assert_eq!(change(7, 1), Err(SampleError::UnsupportedCodec), "version 1");
        assert_eq!(change(11, 9), Err(SampleError::UnsupportedCodec), "nine channels");
        assert_eq!(change(11, 0), Err(DamagedHeader), "no channels");
        assert_eq!(change(28, 0x5A), Err(DamagedHeader), "short blocks longer than long ones");
        assert_eq!(change(29, 0), Err(DamagedHeader), "framing bit");
    }
}
