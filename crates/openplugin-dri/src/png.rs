//! The PNG writer behind the GUI checker's picture. `std` only: rows are filtered "up", repeated
//! pixels become runs, and everything is written with deflate's fixed codes.

/// Pixels `0x00RRGGBB`, top row first, as the bytes of a PNG file.
pub(crate) fn encode(pixels: &[u32], width: usize, height: usize) -> Vec<u8> {
    assert_eq!(pixels.len(), width * height, "one value per pixel");
    let row_len = 1 + 3 * width;
    let mut raw = vec![0u8; row_len * height];
    for y in 0..height {
        raw[y * row_len] = 2; // the filter "up"
        for x in 0..width {
            let above = if y == 0 { 0 } else { pixels[(y - 1) * width + x] };
            let here = pixels[y * width + x];
            for (i, shift) in [16, 8, 0].into_iter().enumerate() {
                raw[y * row_len + 1 + 3 * x + i] = ((here >> shift) as u8).wrapping_sub((above >> shift) as u8);
            }
        }
    }

    let mut header = Vec::with_capacity(13);
    header.extend((width as u32).to_be_bytes());
    header.extend((height as u32).to_be_bytes());
    header.extend([8, 2, 0, 0, 0]); // 8 bits, RGB, deflate, filters per row, not interlaced

    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &header);
    chunk(&mut out, b"IDAT", &zlib(&raw));
    chunk(&mut out, b"IEND", &[]);
    out
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend((data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend(kind);
    out.extend(data);
    let crc = crc32(&out[start..]);
    out.extend(crc.to_be_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, entry) in table.iter_mut().enumerate() {
        *entry = (0..8).fold(i as u32, |c, _| if c & 1 == 1 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 });
    }
    !data.iter().fold(!0u32, |c, &b| table[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8))
}

/// Bits, the lowest first.
struct Bits {
    out: Vec<u8>,
    hold: u32,
    held: u32,
}

impl Bits {
    fn put(&mut self, value: u32, count: u32) {
        self.hold |= value << self.held;
        self.held += count;
        while self.held >= 8 {
            self.out.push(self.hold as u8);
            self.hold >>= 8;
            self.held -= 8;
        }
    }

    /// A symbol in deflate's fixed code. Codes go out with the highest bit first.
    fn symbol(&mut self, symbol: u32) {
        let (code, count) = match symbol {
            0..=143 => (0x30 + symbol, 8),
            144..=255 => (0x190 + symbol - 144, 9),
            256..=279 => (symbol - 256, 7),
            _ => (0xc0 + symbol - 280, 8),
        };
        self.put(code.reverse_bits() >> (32 - count), count);
    }
}

/// The longest run one length code can name.
const LONGEST: usize = 258;

fn zlib(raw: &[u8]) -> Vec<u8> {
    let mut bits = Bits { out: vec![0x78, 0x01], hold: 0, held: 0 };
    bits.put(0b011, 3); // the last block, fixed codes
    let mut at = 0;
    while at < raw.len() {
        // A run repeats the pixel before it, so its distance is always 3.
        let run = match at {
            0..=2 => 0,
            _ => raw[at..].iter().zip(&raw[at - 3..]).take(LONGEST).take_while(|(a, b)| a == b).count(),
        };
        if run < 3 {
            bits.symbol(raw[at] as u32);
            at += 1;
            continue;
        }
        if run == LONGEST {
            bits.symbol(285);
        } else {
            let long = run as u32 - 3;
            // Four codes for each number of extra bits, after the first eight without any.
            let extra = if long < 8 { 0 } else { long.ilog2() - 2 };
            bits.symbol(257 + 4 * extra + (long >> extra));
            bits.put(long & ((1 << extra) - 1), extra);
        }
        bits.put(2u32.reverse_bits() >> 27, 5); // distance code 2 is distance 3
        at += run;
    }
    bits.symbol(256);
    bits.put(0, 7); // to a whole byte
    let mut out = bits.out;

    let (mut a, mut b) = (1u32, 0u32);
    for byte in raw {
        a = (a + *byte as u32) % 65_521;
        b = (b + a) % 65_521;
    }
    out.extend(((b << 16) | a).to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Flat areas, a slope and noise: literals over and under 143, short and long runs.
    fn picture(width: usize, height: usize) -> Vec<u32> {
        let mut noise = 1u32;
        (0..width * height)
            .map(|i| {
                let (x, y) = (i % width, i / width);
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                match (x / 16, y / 16) {
                    (0, _) => 0x0010_1214,
                    (1, _) => (((x * 7) as u32) << 16) | (((y * 4) as u32) << 8) | 0x40,
                    (2, 1) => noise >> 8,
                    _ => 0x00ff_9a3c,
                }
            })
            .collect()
    }

    /// The bytes were read back once with Python's `zlib` (every filtered row, and the CRC of
    /// every chunk) and gave this picture. The checksum stands for those bytes.
    #[test]
    fn a_picture_that_was_decoded_once_keeps_its_bytes() {
        let png = encode(&picture(64, 64), 64, 64);
        assert_eq!((png.len(), crc32(&png)), (1757, 3_472_852_630));
    }

    #[test]
    fn a_flat_picture_is_small_and_an_empty_one_is_a_file() {
        assert!(encode(&vec![0x00ff_ffff; 1000 * 700], 1000, 700).len() < 20_000);
        assert_eq!(&encode(&[], 0, 0)[..8], b"\x89PNG\r\n\x1a\n");
    }
}
