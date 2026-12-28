//! What an Opus packet says about itself, and the frames in it (RFC 6716, section 3).

/// The layers a frame is made of.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Mode {
    Silk,
    Hybrid,
    Celt,
}

pub(super) struct Packet<'a> {
    pub(super) mode: Mode,
    /// SILK's sample rate in kHz; 16 in hybrid frames.
    pub(super) khz: usize,
    /// First band that CELT does not code.
    pub(super) end_band: usize,
    /// Length of each frame at 48 kHz.
    pub(super) frame_len: usize,
    pub(super) channels: usize,
    /// The frames; an empty one has no data and has to be filled in.
    pub(super) frames: Vec<&'a [u8]>,
}

/// Longest packet: 120 ms.
const MAX_LEN: usize = 5760;
const MAX_FRAME_BYTES: usize = 1275;

/// Takes `len` bytes from the front of `data`.
fn take<'a>(data: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
    let (head, rest) = data.split_at_checked(len)?;
    *data = rest;
    Some(head)
}

fn take_byte(data: &mut &[u8]) -> Option<usize> {
    take(data, 1).map(|b| usize::from(b[0]))
}

/// Reads the length of a frame, in one byte or two.
fn take_size(data: &mut &[u8]) -> Option<usize> {
    let first = take_byte(data)?;
    Some(if first < 252 { first } else { first + 4 * take_byte(data)? })
}

impl<'a> Packet<'a> {
    /// Reads one packet from the front of `data`: all of it, or, if it is `delimited` (appendix B), as much as it says.
    /// `None` if it breaks one of the rules of section 3.4.
    pub(super) fn read(data: &mut &'a [u8], delimited: bool) -> Option<Self> {
        let toc = take_byte(data)?;
        let config = toc >> 3;
        let (mode, khz, end_band, frame_len) = match config {
            0..=11 => (Mode::Silk, [8, 12, 16][config / 4], [13, 17, 17][config / 4], [480, 960, 1920, 2880][config % 4]),
            12..=15 => (Mode::Hybrid, 16, [19, 21][config / 2 % 2], [480, 960][config % 2]),
            _ => (Mode::Celt, 16, [13, 17, 19, 21][config / 4 - 4], 120 << (config % 4)),
        };
        // How many frames, whether all have the same length, and the padding behind them.
        let (count, equal, padding) = match toc & 3 {
            0 => (1, true, 0),
            1 => (2, true, 0),
            2 => (2, false, 0),
            _ => {
                let byte = take_byte(data)?;
                let mut padding = 0;
                if byte & 0x40 != 0 {
                    loop {
                        let more = take_byte(data)?;
                        padding += more.min(254);
                        if more < 255 {
                            break;
                        }
                    }
                }
                (byte & 0x3f, byte & 0x80 == 0, padding)
            }
        };
        if count == 0 || count * frame_len > MAX_LEN {
            return None;
        }
        let mut sizes = [0; 48];
        let sizes = &mut sizes[..count];
        if !equal {
            for size in &mut sizes[..count - 1] {
                *size = take_size(data)?;
            }
        }
        if delimited {
            let last = take_size(data)?;
            sizes[count - 1] = last;
            if equal {
                sizes.fill(last);
            }
        } else {
            let len = data.len().checked_sub(padding)?;
            if equal {
                if len % count != 0 {
                    return None;
                }
                sizes.fill(len / count);
            } else {
                sizes[count - 1] = len.checked_sub(sizes.iter().sum())?;
            }
            if sizes[count - 1] > MAX_FRAME_BYTES {
                return None;
            }
        }
        let frames = sizes.iter().map(|&size| take(data, size)).collect::<Option<Vec<_>>>()?;
        take(data, padding)?;
        Some(Self { mode, khz, end_band, frame_len, channels: 1 + (toc >> 2 & 1), frames })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lens(bytes: &[u8], delimited: bool) -> Option<(Vec<usize>, usize)> {
        let mut rest = bytes;
        let packet = Packet::read(&mut rest, delimited)?;
        Some((packet.frames.iter().map(|f| f.len()).collect(), rest.len()))
    }

    #[test]
    fn configurations() {
        let read = |config: u8| {
            let bytes = [config << 3 | 4];
            let p = Packet::read(&mut &bytes[..], false).unwrap();
            assert_eq!(p.channels, 2);
            (p.mode, p.khz, p.end_band, p.frame_len)
        };
        assert_eq!(read(0), (Mode::Silk, 8, 13, 480));
        assert_eq!(read(7), (Mode::Silk, 12, 17, 2880));
        assert_eq!(read(10), (Mode::Silk, 16, 17, 1920));
        assert_eq!(read(12), (Mode::Hybrid, 16, 19, 480));
        assert_eq!(read(15), (Mode::Hybrid, 16, 21, 960));
        assert_eq!(read(16), (Mode::Celt, 16, 13, 120));
        assert_eq!(read(21), (Mode::Celt, 16, 17, 240));
        assert_eq!(read(26), (Mode::Celt, 16, 19, 480));
        assert_eq!(read(31), (Mode::Celt, 16, 21, 960));
    }

    #[test]
    fn framings() {
        let packet = |toc: &[u8], body: usize| [toc, &vec![0; body]].concat();
        // One frame, two of one length, two of different lengths.
        assert_eq!(lens(&packet(&[0xf8], 7), false), Some((vec![7], 0)));
        assert_eq!(lens(&packet(&[0xf9], 6), false), Some((vec![3, 3], 0)));
        assert_eq!(lens(&packet(&[0xf9], 7), false), None);
        assert_eq!(lens(&packet(&[0xfa, 2], 6), false), Some((vec![2, 4], 0)));
        assert_eq!(lens(&packet(&[0xfa, 252, 1], 300), false), Some((vec![256, 44], 0)));
        assert_eq!(lens(&packet(&[0xfa, 7], 6), false), None);
        assert_eq!(lens(&[0xfa], false), None);
        // Any number of frames, without and with padding: the byte 255 stands for 254 and another byte.
        assert_eq!(lens(&packet(&[0xfb, 3], 6), false), Some((vec![2, 2, 2], 0)));
        assert_eq!(lens(&packet(&[0xfb, 3], 7), false), None);
        assert_eq!(lens(&packet(&[0xfb, 0x83, 1, 2], 6), false), Some((vec![1, 2, 3], 0)));
        assert_eq!(lens(&packet(&[0xfb, 0x43, 4], 10), false), Some((vec![2, 2, 2], 0)));
        assert_eq!(lens(&packet(&[0xfb, 0xc2, 255, 1, 3], 260), false), Some((vec![3, 2], 0)));
        assert_eq!(lens(&packet(&[0xfb, 0x41, 5], 4), false), None);
        assert_eq!(lens(&packet(&[0xfb, 0], 4), false), None);
        // 120 ms is the limit, and 1275 bytes.
        assert_eq!(lens(&[0xfb, 6], false), Some((vec![0; 6], 0)));
        assert_eq!(lens(&[0xfb, 7], false), None);
        assert_eq!(lens(&packet(&[0xf8], 1275), false), Some((vec![1275], 0)));
        assert_eq!(lens(&packet(&[0xf8], 1276), false), None);
        assert_eq!(lens(&[], false), None);
    }

    #[test]
    fn delimited_framings_leave_the_next_packet() {
        let packet = |toc: &[u8], body: usize| [toc, &vec![0; body]].concat();
        assert_eq!(lens(&packet(&[0xf8, 5], 9), true), Some((vec![5], 4)));
        assert_eq!(lens(&packet(&[0xf9, 3], 9), true), Some((vec![3, 3], 3)));
        assert_eq!(lens(&packet(&[0xfa, 2, 4], 9), true), Some((vec![2, 4], 3)));
        assert_eq!(lens(&packet(&[0xfb, 0x43, 1, 2], 9), true), Some((vec![2, 2, 2], 2)));
        assert_eq!(lens(&packet(&[0xfb, 0xc2, 2, 1, 3], 9), true), Some((vec![1, 3], 3)));
        assert_eq!(lens(&packet(&[0xf8, 5], 4), true), None);
        assert_eq!(lens(&packet(&[0xfb, 0x41, 3, 2], 4), true), None);
    }
}
