//! The range decoder (RFC 6716, section 4.1). Reading past the end gives zeros, as the standard asks.

const CODE_TOP: u32 = 1 << 31;
const CODE_BOT: u32 = CODE_TOP >> 8;

pub(super) struct RangeDecoder<'a> {
    buf: &'a [u8],
    offs: usize,
    end_offs: usize,
    end_window: u32,
    end_bits: u32,
    total_bits: i32,
    rng: u32,
    val: u32,
    rem: u32,
}

fn ilog(x: u32) -> i32 {
    32 - x.leading_zeros() as i32
}

impl<'a> RangeDecoder<'a> {
    pub(super) fn new(buf: &'a [u8]) -> Self {
        let mut d = Self { buf, offs: 0, end_offs: 0, end_window: 0, end_bits: 0, total_bits: 9, rng: 1 << 7, val: 0, rem: 0 };
        d.rem = d.read_byte();
        d.val = d.rng - 1 - (d.rem >> 1);
        d.normalize();
        d
    }

    fn read_byte(&mut self) -> u32 {
        let byte = self.buf.get(self.offs).copied().unwrap_or(0);
        self.offs += 1;
        u32::from(byte)
    }

    fn read_byte_from_end(&mut self) -> u32 {
        self.end_offs += 1;
        self.buf.len().checked_sub(self.end_offs).map_or(0, |i| u32::from(self.buf[i]))
    }

    fn normalize(&mut self) {
        while self.rng <= CODE_BOT {
            self.total_bits += 8;
            self.rng <<= 8;
            let sym = self.rem << 8;
            self.rem = self.read_byte();
            let sym = (sym | self.rem) >> 1;
            self.val = ((self.val << 8) + (0xFF & !sym)) & (CODE_TOP - 1);
        }
    }

    /// Takes the last `bytes` away from the buffer: they belong to a redundant frame.
    pub(super) fn shorten(&mut self, bytes: usize) {
        self.buf = &self.buf[..self.buf.len().saturating_sub(bytes)];
    }

    pub(super) fn len_bits(&self) -> i32 {
        self.buf.len() as i32 * 8
    }

    /// The final state, which seeds the noise of the next CELT frame.
    pub(super) fn range(&self) -> u32 {
        self.rng
    }

    /// Bits used so far, rounded up.
    pub(super) fn tell(&self) -> i32 {
        self.total_bits - ilog(self.rng)
    }

    /// Bits used so far, in 1/8 bit.
    pub(super) fn tell_frac(&self) -> i32 {
        let mut l = ilog(self.rng);
        let mut r = self.rng >> (l - 16);
        for _ in 0..3 {
            r = (r * r) >> 15;
            let b = r >> 16;
            l = (l << 1) | b as i32;
            r >>= b;
        }
        (self.total_bits << 3) - l
    }

    /// Counts all bits as used.
    pub(super) fn use_up(&mut self) {
        self.total_bits += self.len_bits() - self.tell();
    }

    /// The cumulative frequency of the next symbol out of `ft`; [`Self::update`] must follow.
    pub(super) fn decode(&self, ft: u32) -> u32 {
        let s = self.val / (self.rng / ft);
        ft - (s + 1).min(ft)
    }

    pub(super) fn update(&mut self, fl: u32, fh: u32, ft: u32) {
        let ext = self.rng / ft;
        let s = ext * (ft - fh);
        self.val = self.val.wrapping_sub(s);
        self.rng = if fl > 0 { ext * (fh - fl) } else { self.rng - s };
        self.normalize();
    }

    /// One bit that is 1 with the probability 2^-`logp`.
    pub(super) fn bit_logp(&mut self, logp: u32) -> bool {
        let s = self.rng >> logp;
        let bit = self.val < s;
        if bit {
            self.rng = s;
        } else {
            self.val -= s;
            self.rng -= s;
        }
        self.normalize();
        bit
    }

    /// A symbol from an inverse cumulative table that ends in 0, scaled to 2^`ftb`.
    pub(super) fn icdf(&mut self, table: &[u8], ftb: u32) -> usize {
        let r = self.rng >> ftb;
        let mut s = self.rng;
        let mut symbol = 0;
        loop {
            let t = s;
            s = r * u32::from(table[symbol]);
            if self.val >= s {
                self.val -= s;
                self.rng = t - s;
                self.normalize();
                return symbol;
            }
            symbol += 1;
        }
    }

    /// A number in `0..ft`, all equally likely. `ft` is at least 2.
    pub(super) fn uint(&mut self, ft: u32) -> u32 {
        let last = ft - 1;
        let ftb = ilog(last);
        if ftb > 8 {
            let ftb = ftb - 8;
            let ft = (last >> ftb) + 1;
            let s = self.decode(ft);
            self.update(s, s + 1, ft);
            ((s << ftb) | self.bits(ftb as u32)).min(last)
        } else {
            let s = self.decode(ft);
            self.update(s, s + 1, ft);
            s
        }
    }

    /// Raw bits from the end of the buffer, at most 25.
    pub(super) fn bits(&mut self, bits: u32) -> u32 {
        while self.end_bits < bits {
            self.end_window |= self.read_byte_from_end() << self.end_bits;
            self.end_bits += 8;
        }
        let value = self.end_window & ((1 << bits) - 1);
        self.end_window >>= bits;
        self.end_bits -= bits;
        self.total_bits += bits as i32;
        value
    }

    /// A number with a two-sided geometric distribution (section 4.3.2.1): `fs` is the
    /// probability of 0 out of 32768, `decay` the ratio of the next ones, Q14.
    pub(super) fn laplace(&mut self, fs: u32, decay: u32) -> i32 {
        let mut fs = fs;
        let mut fl = 0;
        let mut value = 0;
        let fm = self.decode(32768);
        if fm >= fs {
            value = 1;
            fl = fs;
            fs = (((32768 - 32 - fs) * (16384 - decay)) >> 15) + 1;
            while fs > 1 && fm >= fl + 2 * fs {
                fs *= 2;
                fl += fs;
                fs = (((fs - 2) * decay) >> 15) + 1;
                value += 1;
            }
            if fs <= 1 {
                let more = (fm - fl) >> 1;
                value += more as i32;
                fl += 2 * more;
            }
            if fm < fl + fs {
                value = -value;
            } else {
                fl += fs;
            }
        }
        self.update(fl, (fl + fs).min(32768), 32768);
        value
    }
}
