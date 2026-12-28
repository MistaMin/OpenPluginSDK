//! The inverse MDCT with CELT's window (RFC 6716, section 4.3.7), on top of `rustfft`.

use std::f64::consts::PI;
use std::sync::Arc;

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

/// Samples in which two CELT frames overlap.
pub(super) const OVERLAP: usize = 120;

struct Size {
    fft: Arc<dyn Fft<f32>>,
    twiddles: Vec<Complex32>,
}

pub(super) struct Mdct {
    sizes: [Size; 4],
    pub(super) window: [f32; OVERLAP],
    buf: Vec<Complex32>,
    scratch: Vec<Complex32>,
}

impl Mdct {
    pub(super) fn new() -> Self {
        let mut planner = FftPlanner::new();
        let sizes = [120usize, 240, 480, 960].map(|bins| {
            let quarter = bins / 2;
            let twiddles = (0..quarter).map(|i| {
                let angle = PI * (i as f64 + 0.125) / bins as f64;
                Complex32::new(angle.cos() as f32, angle.sin() as f32)
            });
            Size { fft: planner.plan_fft_inverse(quarter), twiddles: twiddles.collect() }
        });
        let scratch = sizes.iter().map(|s| s.fft.get_inplace_scratch_len()).max().unwrap_or(0);
        let window = std::array::from_fn(|i| {
            let s = (0.5 * PI * (i as f64 + 0.5) / OVERLAP as f64).sin();
            (0.5 * PI * s * s).sin() as f32
        });
        Self { sizes, window, buf: vec![Complex32::default(); 480], scratch: vec![Complex32::default(); scratch] }
    }

    /// Transforms the bins `input[offset]`, `input[offset + stride]`, ... of a block of
    /// `120 << lm` bins and adds the windowed result to the first `(120 << lm) + OVERLAP` samples of `out`.
    pub(super) fn backward(&mut self, input: &[f32], offset: usize, stride: usize, lm: usize, out: &mut [f32]) {
        let bins = 120usize << lm;
        let quarter = bins / 2;
        let Size { fft, twiddles } = &self.sizes[lm];
        let buf = &mut self.buf[..quarter];
        for (i, (z, w)) in buf.iter_mut().zip(twiddles).enumerate() {
            let low = input[offset + stride * 2 * i];
            let high = input[offset + stride * (bins - 1 - 2 * i)];
            *z = -(Complex32::new(high, low) * w);
        }
        fft.process_with_scratch(buf, &mut self.scratch);
        for (z, w) in buf.iter_mut().zip(twiddles) {
            *z *= w;
        }
        // The transform's middle half, before the time-domain aliasing is unfolded.
        let folded = |i: usize| if i % 2 == 0 { -buf[i / 2].re } else { buf[quarter - 1 - i / 2].im };
        let flat = (bins - OVERLAP) / 2;
        let base = flat + OVERLAP;
        for i in 0..flat {
            out[base - 1 - i] += folded(quarter - 1 - i);
            out[base + i] += folded(quarter + i);
        }
        for i in 0..OVERLAP / 2 {
            let (rise, fall) = (self.window[i], self.window[OVERLAP - 1 - i]);
            let left = folded(quarter - 1 - flat - i);
            out[i] -= rise * left;
            out[OVERLAP - 1 - i] += fall * left;
            let right = folded(quarter + flat + i);
            out[bins + OVERLAP - 1 - i] += rise * right;
            out[bins + i] += fall * right;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backward_is_the_sum_of_section_4_3_7() {
        let mut mdct = Mdct::new();
        for lm in 0..4 {
            for stride in [1, 2] {
                let bins = 120 << lm;
                let input: Vec<f32> = (0..bins * stride + 1).map(|i| ((i * i * 7 + i * 3) % 23) as f32 - 11.0).collect();
                let mut out = vec![0.0; bins + OVERLAP];
                mdct.backward(&input, stride - 1, stride, lm, &mut out);
                // Of the 2 * bins samples only the middle ones are not zero, and its edges are windowed.
                let skip = (bins - OVERLAP) / 2;
                for (n, &got) in out.iter().enumerate() {
                    let phase = std::f64::consts::PI / bins as f64 * ((n + skip) as f64 + 0.5 + bins as f64 / 2.0);
                    let sum: f64 = (0..bins).map(|k| f64::from(input[stride - 1 + k * stride]) * (phase * (k as f64 + 0.5)).cos()).sum();
                    let edge = n.min(bins + OVERLAP - 1 - n);
                    let want = sum * mdct.window.get(edge).map_or(1.0, |&w| f64::from(w));
                    assert!((f64::from(got) - want).abs() < 0.02, "lm {lm}, stride {stride}, sample {n}: {got} is not {want}");
                }
            }
        }
    }
}
