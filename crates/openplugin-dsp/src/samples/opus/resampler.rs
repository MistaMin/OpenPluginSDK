//! SILK's way from 8, 12 or 16 kHz to 48 kHz. The standard leaves the filter
//! open; this one has the delay that lines SILK up with CELT.

use super::math::{round, sat16, smlawb, smulwb};
use super::tables::{RESAMPLER_FRAC_FIR, RESAMPLER_UP2_0, RESAMPLER_UP2_1};

const TAPS: usize = 8;
/// Samples of 10 ms at 16 kHz.
const BATCH: usize = 160;

#[derive(Clone)]
pub(super) struct Resampler {
    khz: usize,
    allpass: [[i32; 3]; 2],
    fir: [i16; TAPS],
    delay: [i16; TAPS],
}

impl Resampler {
    /// `khz` is 8, 12 or 16.
    pub(super) fn new(khz: usize) -> Self {
        Self { khz, allpass: [[0; 3]; 2], fir: [0; TAPS], delay: [0; TAPS] }
    }

    /// Puts out `48 / khz` samples for each of `input`, which is a whole number of 10 ms.
    pub(super) fn process<'a>(&mut self, input: &[i16], mut out: impl Iterator<Item = &'a mut i16>) {
        let held = match self.khz {
            8 => 0,
            12 => 4,
            _ => 7,
        };
        // Input samples for each output sample, Q16, at twice the rate and rounded up.
        let step = ((2 * self.khz) << 16).div_ceil(48);
        let (now, later) = input.split_at(input.len() - held);
        let delay = self.delay;
        let mut signal = delay[..held].iter().chain(now).copied();
        for _ in 0..input.len() / (10 * self.khz) {
            let mut buf = [0i16; 2 * BATCH + TAPS];
            buf[..TAPS].copy_from_slice(&self.fir);
            let end = 2 * 10 * self.khz;
            for (pair, x) in buf[TAPS..TAPS + end].chunks_exact_mut(2).zip(&mut signal) {
                self.double(x, pair);
            }
            for at in (0..end << 16).step_by(step) {
                let phase = ((at & 0xffff) * 12) >> 16;
                let x = &buf[at >> 16..][..TAPS];
                let (rise, fall) = (&RESAMPLER_FRAC_FIR[phase], &RESAMPLER_FRAC_FIR[11 - phase]);
                let sum: i32 = (0..4).map(|i| i32::from(x[i]) * rise[i] + i32::from(x[7 - i]) * fall[i]).sum();
                if let Some(out) = out.next() {
                    *out = sat16(round(sum, 15));
                }
            }
            self.fir.copy_from_slice(&buf[end..end + TAPS]);
        }
        self.delay[..held].copy_from_slice(later);
    }

    fn double(&mut self, x: i16, out: &mut [i16]) {
        for ((state, coefs), out) in self.allpass.iter_mut().zip([RESAMPLER_UP2_0, RESAMPLER_UP2_1]).zip(out) {
            let mut x = i32::from(x) << 10;
            for (i, (state, coef)) in state.iter_mut().zip(coefs).enumerate() {
                let y = x.wrapping_sub(*state);
                let y = if i == 2 { smlawb(y, y, coef) } else { smulwb(y, coef) };
                let next = state.wrapping_add(y);
                *state = x.wrapping_add(y);
                x = next;
            }
            *out = sat16(round(x, 10));
        }
    }
}
