//! FLAC reading: files made by the `flac` program, frames built here bit by
//! bit for what that program does not write, every cut, every flipped bit,
//! random subframes and the memory a hostile file costs.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::PathBuf;

use openplugin_dsp::samples::{decode, SampleError, Samples};

thread_local! {
    /// Bytes this thread allocated, without subtracting what it freed.
    static ALLOCATED: Cell<usize> = const { Cell::new(0) };
}

struct Count;

unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        ALLOCATED.with(|a| a.set(a.get() + l.size()));
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static GLOBAL: Count = Count;

const FIXTURES: [(&str, u32, usize); 4] = [("flac_8_mono.flac", 8, 1), ("flac_16_stereo.flac", 16, 2), ("flac_24_3ch.flac", 24, 3), ("flac_32_stereo.flac", 32, 2)];

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/samples").join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// The signal of `tests/data/samples/make_flac.py`, one `Vec` per channel.
fn signal(bits: u32, channels: usize) -> Vec<Vec<i64>> {
    let full = 1i64 << (bits - 1);
    let mut state = 1i64;
    let mut ring = vec![[0, full / 3]; channels];
    let mut out = vec![Vec::new(); channels];
    for section in 0..9 {
        for t in 0..64i64 {
            let noise: Vec<i64> = (0..channels)
                .map(|_| {
                    state = (state * 1_103_515_245 + 12_345) % (1 << 31);
                    (state >> 7) % (2 * full) - full
                })
                .collect();
            let (a, b) = (noise[0] >> 3, noise[channels - 1] >> 3);
            for c in 0..channels {
                let [old, last] = ring[c];
                ring[c] = [last, ((((-70 - 20 * c as i64) * last) >> 6) - old).clamp(-full, full - 1)];
                let second = c % 2 == 1;
                out[c].push(match section {
                    0 => 7 - 12 * c as i64,
                    1 => noise[c],
                    2 => [full - 1, -full][(t as usize + c) % 2],
                    3 => [t - 32, 31 - t][c % 2],
                    4 => last,
                    5 => a + if second { b } else { 0 },
                    6 => b + if second { 0 } else { a },
                    7 => a + if second { -(b >> 2) } else { b >> 2 },
                    _ => (noise[c] >> 4) << 3,
                });
            }
        }
    }
    out
}

/// Integers at a full scale of `bits`, as the reader must return them.
fn floats(channels: &[Vec<i64>], bits: u32) -> Vec<Vec<f32>> {
    channels.iter().map(|c| c.iter().map(|&v| (v as f64 / f64::from(1u32 << (bits - 1))) as f32).collect()).collect()
}

/// Writes bits, highest first.
#[derive(Clone, Default)]
struct Bits {
    bytes: Vec<u8>,
    used: usize,
}

impl Bits {
    fn put(&mut self, value: i64, n: u32) {
        for i in (0..n).rev() {
            if self.used % 8 == 0 {
                self.bytes.push(0);
            }
            *self.bytes.last_mut().unwrap() |= ((value >> i.min(63) & 1) as u8) << (7 - self.used % 8);
            self.used += 1;
        }
    }

    fn unary(&mut self, zeros: i64) {
        (0..zeros).for_each(|_| self.put(0, 1));
        self.put(1, 1);
    }

    fn rice(&mut self, value: i64, parameter: u32) {
        let folded = if value < 0 { -2 * value - 1 } else { 2 * value };
        self.unary(folded >> parameter);
        self.put(folded, parameter);
    }

    fn verbatim(&mut self, samples: &[i64], depth: u32) {
        self.put(0b0000_0010, 8);
        samples.iter().for_each(|&v| self.put(v, depth));
    }
}

fn crc(bytes: &[u8], width: u32, polynomial: u32) -> u32 {
    let mut crc = 0u32;
    for &byte in bytes {
        for i in (0..8).rev() {
            let bit = (crc >> (width - 1) ^ u32::from(byte) >> i) & 1;
            crc = ((crc << 1) ^ (bit * polynomial)) & ((1 << width) - 1);
        }
    }
    crc
}

/// `fLaC` and a STREAMINFO block.
fn head(rate: u32, channels: usize, bits: u32, total: u64) -> Vec<u8> {
    let mut w = Bits { bytes: b"fLaC\x80\0\0\x22\0\x10\xFF\xFF\0\0\0\0\0\0".to_vec(), used: 0 };
    w.put(i64::from(rate), 20);
    w.put(channels as i64 - 1, 3);
    w.put(i64::from(bits) - 1, 5);
    w.put(total as i64, 36);
    w.bytes.extend([0; 16]);
    w.bytes
}

/// The codes in a frame header; the rest follows from the block size.
#[derive(Clone, Copy)]
struct Codes {
    sync: i64,
    rate: (i64, i64, u32),
    layout: i64,
    depth: i64,
    reserved: i64,
}

const MONO: Codes = Codes { sync: 0xFFF8, rate: (0, 0, 0), layout: 0, depth: 0, reserved: 0 };

fn frame_head(block: usize, codes: Codes, number: &[u8]) -> Bits {
    let mut w = Bits::default();
    w.put(codes.sync, 16);
    w.put(7, 4);
    w.put(codes.rate.0, 4);
    w.put(codes.layout, 4);
    w.put(codes.depth, 3);
    w.put(codes.reserved, 1);
    number.iter().for_each(|&b| w.put(i64::from(b), 8));
    w.put(block as i64 - 1, 16);
    w.put(codes.rate.1, codes.rate.2);
    w.put(i64::from(crc(&w.bytes, 8, 0x07)), 8);
    w
}

fn frame(block: usize, codes: Codes, number: &[u8], body: impl Fn(&mut Bits)) -> Vec<u8> {
    let mut w = frame_head(block, codes, number);
    body(&mut w);
    let crc = crc(&w.bytes, 16, 0x8005);
    w.bytes.extend((crc as u16).to_be_bytes());
    w.bytes
}

/// A mono file of 16 bits with one frame.
fn mono(block: usize, body: impl Fn(&mut Bits)) -> Vec<u8> {
    [head(48_000, 1, 16, block as u64), frame(block, MONO, &[0], body)].concat()
}

fn random() -> impl FnMut() -> i64 {
    let mut state = 0x1234_5678_9abc_def0u64;
    move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 1) as i64
    }
}

#[test]
fn files_of_the_flac_program_decode_to_the_integers_written() {
    for (name, bits, channels) in FIXTURES {
        let audio = decode(&fixture(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(audio.sample_rate, 44_100.0, "{name}");
        assert_eq!(audio.channels, floats(&signal(bits, channels), bits), "{name}");
    }
}

#[test]
fn a_cut_file_is_truncated_at_every_byte() {
    for (name, ..) in FIXTURES {
        let bytes = fixture(name);
        for len in 4..bytes.len() {
            assert_eq!(decode(&bytes[..len]), Err(SampleError::Truncated), "{name}: {len} bytes");
        }
        assert_eq!(decode(&bytes[..3]), Err(SampleError::UnknownFormat));
    }
}

#[test]
fn a_flipped_bit_is_an_error_or_changes_nothing() {
    for (name, ..) in &FIXTURES[..2] {
        let mut bytes = fixture(name);
        let right = decode(&bytes).unwrap();
        let frames = bytes.windows(2).position(|w| w == [0xFF, 0xF8]).unwrap();
        for bit in 0..bytes.len() * 8 {
            bytes[bit / 8] ^= 1 << (bit % 8);
            if let Ok(audio) = decode(&bytes) {
                assert!(bit / 8 < frames, "{name}: bit {bit} of a frame was not noticed");
                assert_eq!(audio, right, "{name}: bit {bit}");
            }
            bytes[bit / 8] ^= 1 << (bit % 8);
        }
    }
}

#[test]
fn variable_block_size_with_long_coded_numbers() {
    let samples: Vec<i64> = (0..391).map(|i| i * 83 - 16_000).collect();
    let mut file = head(48_000, 1, 16, 391);
    let codes = Codes { sync: 0xFFF9, ..MONO };
    let mut at = 0;
    for (block, number) in [(16, &[0u8][..]), (300, &[16]), (70, &[0xC4, 0xBC]), (5, &[0xFE, 0x80, 0x80, 0x80, 0x80, 0x86, 0x82])] {
        file.extend(frame(block, codes, number, |w| w.verbatim(&samples[at..at + block], 16)));
        at += block;
    }
    assert_eq!(decode(&file).unwrap().channels, floats(&[samples], 16));
}

#[test]
fn every_depth_from_4_to_32_bits_has_its_own_full_scale() {
    for bits in 4..=32 {
        let full = 1i64 << (bits - 1);
        let samples = [-full, full - 1, 0, 1, -1, full / 2, -full, full - 1];
        let explicit = [8, 12, 0, 16, 20, 24, 32].iter().position(|&b| b == bits).map_or(0, |i| i as i64 + 1);
        for depth in [0, explicit] {
            let body = frame(8, Codes { depth, ..MONO }, &[0], |w| w.verbatim(&samples, bits));
            let audio = decode(&[head(48_000, 1, bits, 8), body].concat()).unwrap();
            assert_eq!(audio.channels, floats(&[samples.to_vec()], bits), "{bits} bits");
            assert_eq!(audio.channels[0][0], -1.0);
        }
    }
}

#[test]
fn every_stereo_mode_and_channel_count_at_32_bits() {
    let (low, high) = (i64::from(i32::MIN), i64::from(i32::MAX));
    let left = vec![low, high, low, high, 3, -4, 0, -1];
    let right = vec![high, low, low, high, -4, 3, -1, 0];
    let side: Vec<i64> = left.iter().zip(&right).map(|(l, r)| l - r).collect();
    let mid: Vec<i64> = left.iter().zip(&right).map(|(l, r)| (l + r) >> 1).collect();
    for (layout, first, second) in [(1, (&left, 32), (&right, 32)), (8, (&left, 32), (&side, 33)), (9, (&side, 33), (&right, 32)), (10, (&mid, 32), (&side, 33))] {
        let body = frame(8, Codes { layout, ..MONO }, &[0], |w| {
            w.verbatim(first.0, first.1);
            w.verbatim(second.0, second.1);
        });
        let audio = decode(&[head(48_000, 2, 32, 8), body].concat()).unwrap();
        assert_eq!(audio.channels, floats(&[left.clone(), right.clone()], 32), "layout {layout}");
    }
    for channels in 1..=8usize {
        let samples: Vec<Vec<i64>> = (0..channels as i64).map(|c| (0..8).map(|i| c * 1_000 - i).collect()).collect();
        let body = frame(8, Codes { layout: channels as i64 - 1, ..MONO }, &[0], |w| samples.iter().for_each(|c| w.verbatim(c, 32)));
        assert_eq!(decode(&[head(48_000, channels, 32, 8), body].concat()).unwrap().channels, floats(&samples, 32));
    }
}

/// Every LPC and fixed order, with the residual in both Rice codings, in escaped partitions, and with wasted bits.
#[test]
fn every_predictor_order_and_residual_coding() {
    const FIXED: [&[i64]; 5] = [&[], &[1], &[2, -1], &[3, -3, 1], &[4, -6, 4, -1]];
    let mut next = random();
    for kind in (8..=12).chain(32..=63usize) {
        for (method, wasted) in [(0, 0), (1, 0), (0, 3), (1, 1)] {
            let depth = 16 - wasted;
            let samples: Vec<i64> = (0..256).map(|_| next() % (1 << depth) - (1 << (depth - 1))).collect();
            // 15 bits is the highest precision; large coefficients of both signs.
            let (coefficients, shift) = if kind < 32 {
                (FIXED[kind - 8].to_vec(), 0)
            } else {
                ((0..kind - 31).map(|i| if i == 0 { -(1 << 14) } else { next() % (1 << 15) - (1 << 14) }).collect(), 14)
            };
            let order = coefficients.len();
            let residual: Vec<i64> = (order..256).map(|n| samples[n] - ((0..order).map(|i| coefficients[i] * samples[n - 1 - i]).sum::<i64>() >> shift)).collect();
            let file = mono(256, |w| {
                w.put((kind as i64) << 1 | i64::from(wasted > 0), 8);
                if wasted > 0 {
                    w.unary(i64::from(wasted) - 1);
                }
                samples[..order].iter().for_each(|&v| w.put(v, depth));
                if kind >= 32 {
                    w.put(14, 4);
                    w.put(shift, 5);
                    coefficients.iter().for_each(|&c| w.put(c, 15));
                }
                w.put(method, 2);
                w.put(2, 4);
                let bits = 4 + method as u32;
                let (a, rest) = residual.split_at(64 - order);
                w.put(14, bits);
                a.iter().for_each(|&v| w.rice(v, 14));
                w.put(-1, bits);
                w.put(31, 5);
                rest[..64].iter().for_each(|&v| w.put(v, 31));
                w.put(12, bits);
                rest[64..128].iter().for_each(|&v| w.rice(v, 12));
                w.put(-1, bits);
                w.put(25, 5);
                rest[128..].iter().for_each(|&v| w.put(v, 25));
            });
            let expected: Vec<i64> = samples.iter().map(|v| v << wasted).collect();
            assert_eq!(decode(&file).unwrap().channels, floats(&[expected], 16), "type {kind}, method {method}, {wasted} wasted");
        }
    }
    // Rice parameters above 14 exist only in the 5-bit coding; an escaped width of 0 is silence.
    let wide = mono(16, |w| {
        w.put(8 << 1, 8);
        w.put(1, 2);
        w.put(1, 4);
        w.put(30, 5);
        (0..8).for_each(|i| w.rice(i * 4_000 - 16_000, 30));
        w.put(31, 5);
        w.put(0, 5);
    });
    let expected = (0..16).map(|i| if i < 8 { i * 4_000 - 16_000 } else { 0 }).collect();
    assert_eq!(decode(&wide).unwrap().channels, floats(&[expected], 16));
}

#[test]
fn sample_rates_from_the_frame_must_match_streaminfo() {
    let silence = |w: &mut Bits| w.put(0, 24);
    let coded = [88_200, 176_400, 192_000, 8_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 96_000];
    let mut rates: Vec<(u32, (i64, i64, u32))> = coded.iter().zip(1..).map(|(&r, code)| (r, (code, 0, 0))).collect();
    rates.extend([(1_048_575, (0, 0, 0)), (11_000, (12, 11, 8)), (11_025, (13, 11_025, 16)), (655_350, (14, 65_535, 16))]);
    for (rate, code) in rates {
        let body = frame(16, Codes { rate: code, ..MONO }, &[0], silence);
        assert_eq!(decode(&[head(rate, 1, 16, 16), body.clone()].concat()).unwrap().sample_rate, f64::from(rate));
        if code.0 != 0 {
            assert_eq!(decode(&[head(rate + 1, 1, 16, 16), body].concat()), Err(SampleError::DamagedHeader), "{rate}");
        }
    }
}

#[test]
fn unknown_sample_count_tags_and_trailing_bytes() {
    let one = frame(16, MONO, &[0], |w| w.put(5, 24));
    let sound = |n: usize| Ok(Samples { sample_rate: 48_000.0, channels: vec![vec![5.0 / 32_768.0; n]] });
    let unknown = head(48_000, 1, 16, 0);
    assert_eq!(decode(&unknown), sound(0));
    assert_eq!(decode(&[&unknown[..], &one, &one].concat()), sound(32));
    assert_eq!(decode(&[&unknown[..], &one, &one[..9]].concat()), Err(SampleError::Truncated));
    assert_eq!(decode(&[&unknown[..], &one, b"TAG and more"].concat()), Err(SampleError::DamagedHeader));

    let known = [head(48_000, 1, 16, 16), one.clone()].concat();
    assert_eq!(decode(&[&known[..], b"TAG and more"].concat()), sound(16));
    // More or fewer samples than STREAMINFO says.
    assert_eq!(decode(&[&known[..], &one].concat()), Err(SampleError::DamagedHeader));
    assert_eq!(decode(&[head(48_000, 1, 16, 15), one].concat()), Err(SampleError::DamagedHeader));

    // 200 bytes of tag, without and with a footer.
    let tag = [&b"ID3\x04\0\0\0\0\x01\x48"[..], &[0xFF; 200]].concat();
    assert_eq!(decode(&[&tag[..], &known].concat()), sound(16));
    let mut footer = [&tag[..], &[0; 10]].concat();
    footer[5] = 0x10;
    assert_eq!(decode(&[&footer[..], &known].concat()), sound(16));
    assert_eq!(decode(&tag[..100]), Err(SampleError::Truncated));
    assert_eq!(decode(&[&tag[..], b"\xFF\xFBmp3"].concat()), Err(SampleError::UnknownFormat));
}

#[test]
fn damaged_headers_and_impossible_values_are_refused() {
    let silence = |w: &mut Bits| w.put(0, 24);
    let refused = |what: &str, file: Vec<u8>| assert_eq!(decode(&file), Err(SampleError::DamagedHeader), "{what}");
    let good = head(48_000, 1, 16, 16);
    for (what, codes) in [
        ("sync", Codes { sync: 0xFFFA, ..MONO }),
        ("rate code 15", Codes { rate: (15, 0, 0), ..MONO }),
        ("channel code 11", Codes { layout: 11, ..MONO }),
        ("other channel count", Codes { layout: 1, ..MONO }),
        ("depth code 3", Codes { depth: 3, ..MONO }),
        ("other depth", Codes { depth: 6, ..MONO }),
        ("reserved bit", Codes { reserved: 1, ..MONO }),
    ] {
        refused(what, [good.clone(), frame(16, codes, &[0], silence)].concat());
    }
    refused("coded number", [good.clone(), frame(16, MONO, &[0x80], silence)].concat());
    refused("block of 65536", [head(48_000, 1, 16, 65_536), frame(65_536, MONO, &[0], silence)].concat());
    refused("rate 0", head(0, 1, 16, 0));
    refused("3 bits", head(48_000, 1, 3, 0));
    for (at, value) in [(4, 0x81), (4, 0xFF), (7, 33)] {
        let mut bad = good.clone();
        bad[at] = value;
        refused("first metadata block", bad);
    }
    let mut second = good.clone();
    second[4] = 0;
    refused("forbidden metadata type", [&second[..], &[0xFF, 0, 0, 0], &frame(16, MONO, &[0], silence)].concat());
    // Only the CRC-8 is wrong: the CRC-16 is made after it.
    let sealed = |header: &[u8], crc8: u32| {
        let mut bytes = [header, &[crc8 as u8, 0, 0, 5]].concat();
        bytes.extend((crc(&bytes, 16, 0x8005) as u16).to_be_bytes());
        [&good[..], &bytes].concat()
    };
    let header = [0xFF, 0xF8, 0x60, 0, 0, 15];
    assert!(decode(&sealed(&header, crc(&header, 8, 0x07))).is_ok());
    refused("CRC-8", sealed(&header, crc(&header, 8, 0x07) ^ 1));
    let header = [0xFF, 0xF8, 0, 0, 0];
    refused("block size code 0", sealed(&header, crc(&header, 8, 0x07)));

    let body = |what: &str, block: usize, values: &[(i64, u32)]| refused(what, mono(block, |w| values.iter().for_each(|&(v, n)| w.put(v, n))));
    body("first bit of a subframe", 16, &[(0x80, 8)]);
    body("reserved subframe type", 16, &[(2 << 1, 8)]);
    body("16 wasted bits", 16, &[(1, 8), (1, 16), (0, 200)]);
    body("more warm-up than samples", 3, &[(12 << 1, 8), (0, 200)]);
    body("LPC precision 16", 16, &[(32 << 1, 8), (0, 16), (15, 4), (0, 200)]);
    body("negative LPC shift", 16, &[(32 << 1, 8), (0, 16), (3, 4), (-1, 5), (0, 200)]);
    body("reserved Rice coding", 16, &[(8 << 1, 8), (2, 2), (0, 200)]);
    body("uneven partitions", 18, &[(8 << 1, 8), (0, 2), (2, 4), (-1, 200)]);
    body("partition below the order", 16, &[(12 << 1, 8), (0, 64), (0, 2), (3, 4), (-1, 200)]);
    body("residual above 32 bits", 16, &[(8 << 1, 8), (1, 2), (0, 4), (30, 5), (1, 5), (0, 600)]);
    // One above the highest and one below the lowest sample.
    body("prediction out of range", 16, &[(9 << 1, 8), (32_767, 16), (0, 6), (0, 4), (0b001, 3), (-1, 14)]);
    body("prediction out of range", 16, &[(9 << 1, 8), (-32_768, 16), (0, 6), (0, 4), (0b01, 2), (-1, 14)]);
    // Left 0 and side -32768 make a right channel of 32768.
    let side = frame(16, Codes { layout: 8, ..MONO }, &[0], |w| {
        w.put(0, 24 + 8);
        w.put(-32_768, 17);
    });
    refused("stereo out of range", [head(48_000, 2, 16, 16), side].concat());
}

#[test]
fn random_subframes_never_panic() {
    let mut next = random();
    for round in 0..20_000 {
        let layout = [0, 1, 7, 8, 9, 10][next() as usize % 6];
        let channels = if layout < 8 { layout as usize + 1 } else { 2 };
        let bits = next() as u32 % 29 + 4;
        let block = [1, 5, 16, 64, 4_096][next() as usize % 5];
        let mut w = frame_head(block, Codes { layout, ..MONO }, &[0]);
        // Any subframe type: mostly the ones with a residual, then random bits.
        w.put([next() % 128, (next() % 5 + 8) << 1, (next() % 32 + 32) << 1][round % 3], 8);
        (0..next() % 60).for_each(|_| w.put(next(), 32));
        let _ = decode(&[head(48_000, channels, bits, 0), w.bytes].concat());
    }
}

#[test]
fn a_small_file_costs_little_memory_whatever_it_claims() {
    // 2^36 - 1 samples of 8 channels, and a frame that claims the largest block.
    let layout = Codes { layout: 7, ..MONO };
    let one = frame(65_535, layout, &[0], |w| w.put(0, 8 * 24));
    let file = [head(48_000, 8, 16, (1 << 36) - 1), one].concat();
    assert!(file.len() < 100);
    let before = ALLOCATED.with(Cell::get);
    assert_eq!(decode(&file), Err(SampleError::Truncated));
    let used = ALLOCATED.with(Cell::get) - before;
    // One block as i64 and as f32: 12 bytes for each of its 8 * 65535 samples.
    assert!(used < 8 << 20, "{used} bytes");
}
