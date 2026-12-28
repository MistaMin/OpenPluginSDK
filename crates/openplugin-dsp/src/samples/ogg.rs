//! The Ogg container (RFC 3533): the packets of a file with one logical stream.

use std::borrow::Cow;

use super::{opus, vorbis, SampleError, Samples};

/// For each channel count, the file's channel for each SDK channel: `MAP_LCR`,
/// `MAP_QUAD` and so on in `openplugin_core::layout`. Vorbis I (4.3.9) and
/// Opus (RFC 7845, 5.1.1.2) share the order.
pub(super) const CHANNEL_ORDER: [&[usize]; 8] =
    [&[0], &[0, 1], &[0, 2, 1], &[0, 1, 2, 3], &[0, 2, 1, 3, 4], &[0, 2, 1, 5, 3, 4], &[0, 2, 1, 6, 3, 4, 5], &[0, 2, 1, 7, 3, 4, 5, 6]];

/// One packet of the stream, in file order.
#[derive(Debug, PartialEq)]
pub(crate) struct Packet<'a> {
    /// The bytes; borrowed from the file unless the packet lies in several pieces.
    pub data: Cow<'a, [u8]>,
    /// The granule position of the page if this is the last packet that ends on it.
    pub granule: Option<i64>,
    /// True for the last packet of the stream.
    pub last: bool,
}

/// Decodes an Ogg file with the codec its first packet names.
pub(super) fn decode(bytes: &[u8]) -> Result<Samples, SampleError> {
    let packets = packets(bytes)?;
    match &packets[0].data[..] {
        first if first.starts_with(b"OpusHead") => opus::decode(packets.iter().map(|p| (&p.data[..], p.granule))),
        first if first.starts_with(b"\x01vorbis") => vorbis::decode(&packets),
        _ => Err(SampleError::UnsupportedCodec),
    }
}

/// The packets of the file's only logical stream; never empty.
///
/// Several streams at once and chained files are `UnsupportedCodec`. A stream
/// that stops before its end-of-stream page is `Truncated`. A wrong checksum,
/// a missing page and a broken page header are `DamagedHeader`. Bytes after
/// the last page that are not another page are ignored.
pub(crate) fn packets(bytes: &[u8]) -> Result<Vec<Packet<'_>>, SampleError> {
    let mut out: Vec<Packet> = Vec::new();
    let mut open: Option<Cow<[u8]>> = None;
    let mut expected: Option<(u32, u32)> = None;
    let mut rest = bytes;
    loop {
        let page = Page::read(rest)?;
        rest = &rest[page.len..];
        if let Some((serial, sequence)) = expected {
            if page.first || page.serial != serial {
                return Err(SampleError::UnsupportedCodec);
            }
            if page.sequence != sequence {
                return Err(SampleError::DamagedHeader);
            }
        } else if !page.first {
            return Err(SampleError::DamagedHeader);
        }
        expected = Some((page.serial, page.sequence.wrapping_add(1)));
        if page.continued != open.is_some() {
            return Err(SampleError::DamagedHeader);
        }

        let before = out.len();
        let mut body = page.body;
        let mut len = 0usize;
        for (at, &lace) in page.lacing.iter().enumerate() {
            len += usize::from(lace);
            let ends = lace < 255;
            if !ends && at + 1 < page.lacing.len() {
                continue;
            }
            let (piece, after) = body.split_at(len);
            (body, len) = (after, 0);
            let data = match open.take() {
                None => Cow::Borrowed(piece),
                Some(mut start) => {
                    start.to_mut().extend_from_slice(piece);
                    start
                }
            };
            if ends {
                out.push(Packet { data, granule: None, last: false });
            } else {
                open = Some(data);
            }
        }
        if out.len() > before && page.granule != -1 {
            out[before..].last_mut().expect("a packet ended here").granule = Some(page.granule);
        }

        if page.last {
            if open.is_some() {
                return Err(SampleError::Truncated);
            }
            if rest.starts_with(b"OggS") {
                return Err(SampleError::UnsupportedCodec);
            }
            // The end-of-stream page may hold no packet at all.
            out.last_mut().ok_or(SampleError::DamagedHeader)?.last = true;
            return Ok(out);
        }
    }
}

struct Page<'a> {
    continued: bool,
    first: bool,
    last: bool,
    granule: i64,
    serial: u32,
    sequence: u32,
    lacing: &'a [u8],
    body: &'a [u8],
    len: usize,
}

impl<'a> Page<'a> {
    /// Reads the page at the start of `bytes` and checks its CRC.
    fn read(bytes: &'a [u8]) -> Result<Self, SampleError> {
        let header = bytes.get(..27).ok_or(SampleError::Truncated)?;
        if &header[..4] != b"OggS" || header[4] != 0 {
            return Err(SampleError::DamagedHeader);
        }
        let word = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().expect("4 bytes"));
        let body_at = 27 + usize::from(header[26]);
        let lacing = bytes.get(27..body_at).ok_or(SampleError::Truncated)?;
        let len = body_at + lacing.iter().map(|&l| usize::from(l)).sum::<usize>();
        let page = bytes.get(..len).ok_or(SampleError::Truncated)?;
        // The checksum counts its own four bytes as zero.
        if crc(crc(crc(0, &page[..22]), &[0; 4]), &page[26..]) != word(22) {
            return Err(SampleError::DamagedHeader);
        }
        Ok(Self {
            continued: header[5] & 1 != 0,
            first: header[5] & 2 != 0,
            last: header[5] & 4 != 0,
            granule: i64::from_le_bytes(header[6..14].try_into().expect("8 bytes")),
            serial: word(14),
            sequence: word(18),
            lacing,
            body: &page[body_at..],
            len,
        })
    }
}

/// CRC-32 with the polynomial 0x04C11DB7, highest bit first, nothing inverted.
fn crc(start: u32, bytes: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0u32; 256];
        let mut i = 0;
        while i < 256 {
            let mut r = (i as u32) << 24;
            let mut bit = 0;
            while bit < 8 {
                r = if r & 0x8000_0000 != 0 { (r << 1) ^ 0x04C1_1DB7 } else { r << 1 };
                bit += 1;
            }
            table[i] = r;
            i += 1;
        }
        table
    };
    bytes.iter().fold(start, |r, &b| (r << 8) ^ TABLE[usize::from((r >> 24) as u8 ^ b)])
}

/// Writes Ogg files for the tests of the codecs.
#[cfg(test)]
pub(super) mod testing {
    /// One page with the checksum filled in. `flags`: 1 continued, 2 first, 4 last.
    pub fn page(flags: u8, granule: i64, serial: u32, sequence: u32, lacing: &[u8], body: &[u8]) -> Vec<u8> {
        let mut page = b"OggS\0".to_vec();
        page.push(flags);
        page.extend(granule.to_le_bytes());
        page.extend(serial.to_le_bytes());
        page.extend(sequence.to_le_bytes());
        page.extend([0; 4]);
        page.push(lacing.len() as u8);
        page.extend(lacing);
        page.extend(body);
        let sum = super::crc(0, &page);
        page[22..26].copy_from_slice(&sum.to_le_bytes());
        page
    }

    /// A file with every packet on pages of its own, each with its granule position.
    pub fn file(packets: &[(&[u8], i64)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut sequence = 0;
        for (index, &(data, granule)) in packets.iter().enumerate() {
            let mut lacing = vec![255u8; data.len() / 255];
            lacing.push((data.len() % 255) as u8);
            let pages = lacing.len().div_ceil(255);
            for (at, lacing) in lacing.chunks(255).enumerate() {
                let ends = at + 1 == pages;
                let flags = u8::from(at > 0) | u8::from(sequence == 0) << 1 | u8::from(ends && index + 1 == packets.len()) << 2;
                let body = &data[at * 255 * 255..data.len().min((at + 1) * 255 * 255)];
                out.extend(page(flags, if ends { granule } else { -1 }, 7, sequence, lacing, body));
                sequence += 1;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{file, page};
    use super::*;

    fn refused(bytes: &[u8]) -> SampleError {
        packets(bytes).expect_err("this file must be refused")
    }

    #[test]
    fn checksum_matches_its_published_check_value() {
        // CRC-32/MPEG-2 is the same sum started at all ones: check value 0x0376E6E7.
        assert_eq!(crc(!0, b"123456789"), 0x0376_E6E7);
        assert_eq!(crc(0, b""), 0);
    }

    #[test]
    fn packets_granules_and_the_last_flag() {
        let mut bytes = page(2, 0, 7, 5, &[3], b"abc");
        // Two packets end here, one of 255 bytes with its closing zero, and a third begins.
        let long = [9u8; 255];
        let body = [&long[..], b"de", &long[..]].concat();
        bytes.extend(page(0, 40, 7, 6, &[255, 0, 2, 255], &body));
        // A page on which no packet ends, then the rest.
        bytes.extend(page(1, -1, 7, 7, &[255], &long));
        bytes.extend(page(5, 90, 7, 8, &[1, 0], b"f"));
        bytes.extend(b"trailing bytes");
        let got = packets(&bytes).unwrap();
        let joined = [&long[..], &long[..], b"f"].concat();
        let want: [(&[u8], Option<i64>, bool); 5] =
            [(b"abc", Some(0), false), (&long, None, false), (b"de", Some(40), false), (&joined, None, false), (b"", Some(90), true)];
        assert_eq!(got.len(), want.len());
        for (got, (data, granule, last)) in got.iter().zip(want) {
            assert_eq!((&got.data[..], got.granule, got.last), (data, granule, last));
        }
        assert!(matches!(got[0].data, Cow::Borrowed(_)));
    }

    #[test]
    fn a_packet_over_several_pages_comes_back_whole() {
        for len in [0, 1, 254, 255, 256, 255 * 255 - 1, 255 * 255, 255 * 255 + 1, 200_000] {
            let data: Vec<u8> = (0..len).map(|i| (i * 31 % 251) as u8).collect();
            let bytes = file(&[(b"head", 0), (&data, 12)]);
            let got = packets(&bytes).unwrap();
            assert_eq!(got.len(), 2, "{len}");
            assert_eq!((&got[1].data[..], got[1].granule, got[1].last), (&data[..], Some(12), true), "{len}");
        }
    }

    #[test]
    fn an_empty_last_page_ends_the_stream() {
        let bytes = [page(2, 0, 7, 0, &[1], b"a"), page(0, 5, 7, 1, &[1], b"b"), page(4, -1, 7, 2, &[], b"")].concat();
        let got = packets(&bytes).unwrap();
        assert_eq!((got.len(), got[0].last, got[1].last, got[1].granule), (2, false, true, Some(5)));
    }

    #[test]
    fn other_streams_are_unsupported() {
        let one = file(&[(b"a", 0), (b"b", 1)]);
        assert_eq!(refused(&[&one[..], &one[..]].concat()), SampleError::UnsupportedCodec, "chained");
        let start = page(2, 0, 7, 0, &[1], b"a");
        let other = page(2, 0, 8, 0, &[1], b"a");
        assert_eq!(refused(&[&start[..], &other[..]].concat()), SampleError::UnsupportedCodec, "multiplexed");
        let stray = page(4, 0, 8, 1, &[1], b"a");
        assert_eq!(refused(&[&start[..], &stray[..]].concat()), SampleError::UnsupportedCodec, "other serial number");
    }

    #[test]
    fn broken_pages_are_refused() {
        let start = page(2, 0, 7, 0, &[1], b"a");
        let with = |next: Vec<u8>| [&start[..], &next[..]].concat();
        assert_eq!(refused(&page(4, 0, 7, 0, &[1], b"a")), SampleError::DamagedHeader, "no first page");
        assert_eq!(refused(&with(page(4, 0, 7, 2, &[1], b"a"))), SampleError::DamagedHeader, "a page is missing");
        assert_eq!(refused(&with(page(5, 0, 7, 1, &[1], b"a"))), SampleError::DamagedHeader, "nothing to continue");
        assert_eq!(refused(&page(6, 0, 7, 0, &[], b"")), SampleError::DamagedHeader, "no packet at all");
        assert_eq!(refused(&with(page(4, 0, 7, 1, &[255], &[0; 255]))), SampleError::Truncated, "last packet open");
        let open = [page(2, 0, 7, 0, &[255], &[0; 255]), page(4, 0, 7, 1, &[1], b"a")].concat();
        assert_eq!(refused(&open), SampleError::DamagedHeader, "a packet is not continued");
        assert_eq!(refused(&with(b"not a page, but long enough for its header".to_vec())), SampleError::DamagedHeader);

        let whole = file(&[(b"abc", 0), (&[5; 600], 1)]);
        assert!(packets(&whole).is_ok());
        for len in 0..whole.len() {
            assert_eq!(refused(&whole[..len]), SampleError::Truncated, "cut at {len}");
        }
        for at in 0..whole.len() {
            let mut bytes = whole.clone();
            bytes[at] ^= 0x10;
            assert!(packets(&bytes).is_err(), "byte {at} changed");
        }
    }

    #[test]
    fn an_unknown_codec_is_unsupported() {
        assert_eq!(super::super::decode(&file(&[(b"\x7fFLAC", 0)])), Err(SampleError::UnsupportedCodec));
    }
}
