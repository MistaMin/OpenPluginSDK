//! Linear-phase 1x / 2x / 4x / 8x oversampling.
//!
//! The up/down path is a Blackman-windowed sinc at the original
//! Nyquist, prepared outside the callback. At 2x, 4x and 8x the combined
//! latency is 64 host samples. At 1x it is 0. A dry or bypass path has to delay by
//! [`LinearPhaseOversampler::latency_samples`] or the mix will comb-filter.
//!
//! `prepare` allocates. `process` does not, and it checks the buffer shape
//! before it touches filter state.

use std::f64::consts::PI;

/// Samples a phase reaches back: its taps less one. The newest sample is the last one read.
const HIST: usize = 64;
/// Frames per chunk: the up side of a whole chunk runs before the processor sees its frames.
const CHUNK: usize = 64;
/// Length of every history line: `HIST` old samples, then room for three chunks, so a chunk never wraps.
const LEN: usize = HIST + 3 * CHUNK;
/// Output sums computed side by side: sixteen, in eight 2-lane registers (four 4-lane ones with AVX).
const GROUP: usize = 16;
/// Chunks shorter than this sum one output at a time: a group costs the same whatever it holds.
const VECTOR_MIN: usize = 4;

/// Why [`LinearPhaseOversampler::prepare`] or `process` refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OversampleError {
    /// The factor is not 1, 2, 4 or 8.
    Factor,
    /// The channel count is not 1 to 8.
    Channels,
    /// The block size is 0 or above 1 048 576 at prepare time, or a block is
    /// longer than the prepared one.
    BlockSize,
    /// The buffers do not match the prepared channel count, or their lengths
    /// differ.
    BufferShape,
}

/// Linear-phase 1x, 2x, 4x or 8x oversampling around a per-sample closure; see the
/// module documentation. `prepare` allocates; `process` does not.
///
/// # Example
///
/// ```
/// use openplugin_dsp::LinearPhaseOversampler;
///
/// let mut os = LinearPhaseOversampler::prepare(2, 2, 512).unwrap();
/// assert_eq!(os.latency_samples(), 64);
///
/// let input = [vec![0.5f32; 512], vec![0.5f32; 512]];
/// let mut left = vec![0.0f32; 512];
/// let mut right = vec![0.0f32; 512];
/// let inputs: [&[f32]; 2] = [&input[0], &input[1]];
/// os.process(&inputs, &mut [&mut left, &mut right], |frame| {
///     for s in frame.iter_mut() {
///         *s = s.tanh(); // the non-linearity runs at 96 kHz
///     }
/// })
/// .unwrap();
/// assert!((left[511] - 0.5f32.tanh()).abs() < 1e-3);
/// ```
pub struct LinearPhaseOversampler {
    factor: usize,
    channels: usize,
    max_block: usize,
    taps: Vec<f64>,
    /// `phases[p]` = `taps[p], taps[p + factor], ...` times `factor`: the up
    /// side only meets the non-zero (every `factor`-th) samples of the stuffed signal.
    phases: Vec<Vec<f64>>,
    /// Window offset of tap `k` of an up phase: `HIST - k`.
    up_offsets: Vec<usize>,
    /// Window offset of tap `k` of the down filter, into a channel's `done` lines.
    down_offsets: Vec<usize>,
    /// The largest of `down_offsets`.
    down_reach: usize,
    /// Base-rate input per channel, `LEN` samples. The frame at `position` is the next to write.
    inputs: Vec<f64>,
    /// Processed samples per channel and phase, `LEN` each, laid out like `inputs`.
    done: Vec<f64>,
    /// Up side of the current chunk per channel and phase, before the processor sees it.
    raised: Vec<f64>,
    /// Slot of the next frame in `inputs` and `done`: `HIST` after a compaction, at most `LEN`.
    position: usize,
    frame_f32: Vec<f32>,
}

impl LinearPhaseOversampler {
    /// `factor` is 1, 2, 4 or 8. `channels` is 1 to 8. `max_block` is the largest
    /// host block `process` will accept.
    pub fn prepare(
        factor: usize,
        channels: usize,
        max_block: usize,
    ) -> Result<Self, OversampleError> {
        if ![1, 2, 4, 8].contains(&factor) {
            return Err(OversampleError::Factor);
        }
        if !(1..=8).contains(&channels) {
            return Err(OversampleError::Channels);
        }
        if max_block == 0 || max_block > 1_048_576 {
            return Err(OversampleError::BlockSize);
        }
        let taps = coefficients(factor)?;
        let phases: Vec<Vec<f64>> = (0..factor)
            .map(|phase| {
                taps.iter()
                    .skip(phase)
                    .step_by(factor)
                    .map(|tap| tap * factor as f64)
                    .collect()
            })
            .collect();
        // Tap k meets the sample k steps back from phase 0 of the current frame: phase 0 of frame
        // q back when k = q * factor, else phase factor - r of frame q + 1 back (k = q * factor + r).
        let down_offsets: Vec<usize> = (0..taps.len())
            .map(|k| {
                if k % factor == 0 {
                    HIST - k / factor
                } else {
                    (factor - k % factor) * LEN + HIST - k / factor - 1
                }
            })
            .collect();
        Ok(Self {
            factor,
            channels,
            max_block,
            taps,
            phases,
            up_offsets: (0..=HIST).map(|k| HIST - k).collect(),
            down_reach: down_offsets.iter().copied().max().unwrap_or(0),
            down_offsets,
            inputs: vec![0.0; channels * LEN],
            done: vec![0.0; channels * factor * LEN],
            raised: vec![0.0; channels * factor * CHUNK],
            position: HIST,
            frame_f32: vec![0.0; channels],
        })
    }

    /// The oversampling factor, 1, 2, 4 or 8.
    pub fn factor(&self) -> usize {
        self.factor
    }

    /// Latency at the host rate in samples: 64 at 2x, 4x and 8x, 0 at 1x. Report it
    /// and delay any dry path by it.
    pub fn latency_samples(&self) -> usize {
        if self.factor == 1 {
            0
        } else {
            (self.taps.len() - 1) / self.factor
        }
    }

    /// Clears the filter history. Does not allocate.
    pub fn reset(&mut self) {
        self.inputs.fill(0.0);
        self.done.fill(0.0);
        self.raised.fill(0.0);
        self.frame_f32.fill(0.0);
        self.position = HIST;
    }

    /// Planar input and output. Every channel must have the same length, and
    /// that length must be at most the prepared block. `processor` sees one
    /// sample of every channel at the internal rate.
    pub fn process<F: FnMut(&mut [f32])>(
        &mut self,
        input: &[&[f32]],
        output: &mut [&mut [f32]],
        mut processor: F,
    ) -> Result<(), OversampleError> {
        if input.len() != self.channels || output.len() != self.channels {
            return Err(OversampleError::BufferShape);
        }
        let frames = input[0].len();
        if frames > self.max_block {
            return Err(OversampleError::BlockSize);
        }
        if input.iter().any(|channel| channel.len() != frames)
            || output.iter().any(|channel| channel.len() != frames)
        {
            return Err(OversampleError::BufferShape);
        }
        if self.factor == 1 {
            for index in 0..frames {
                for (slot, source) in self.frame_f32.iter_mut().zip(input.iter()) {
                    *slot = source[index];
                }
                processor(&mut self.frame_f32);
                for (slot, dest) in self.frame_f32.iter().zip(output.iter_mut()) {
                    dest[index] = *slot;
                }
            }
            return Ok(());
        }
        #[cfg(target_arch = "x86_64")]
        let use_avx = std::arch::is_x86_feature_detected!("avx");
        #[cfg(not(target_arch = "x86_64"))]
        let use_avx = false;
        let mut start = 0;
        while start < frames {
            let n = (frames - start).min(CHUNK);
            if self.position + CHUNK > LEN {
                self.compact();
            }
            self.chunk(input, output, start, n, use_avx, &mut processor);
            start += n;
        }
        Ok(())
    }

    /// Moves the last `HIST` samples of every line to the front, so the next chunk reads one slice.
    fn compact(&mut self) {
        let (from, to) = (self.position - HIST, self.position);
        for line in self.inputs.chunks_exact_mut(LEN).chain(self.done.chunks_exact_mut(LEN)) {
            line.copy_within(from..to, 0);
        }
        self.position = HIST;
    }

    /// Frames `start..start + n` of the block. The up side of every frame runs first, so the
    /// processor sees the same frames in the same order as one frame at a time would give it.
    fn chunk<F: FnMut(&mut [f32])>(
        &mut self,
        input: &[&[f32]],
        output: &mut [&mut [f32]],
        start: usize,
        n: usize,
        use_avx: bool,
        processor: &mut F,
    ) {
        let (factor, pos) = (self.factor, self.position);
        let vector = n >= VECTOR_MIN;
        for (c, source) in input.iter().enumerate() {
            let line = &mut self.inputs[c * LEN..(c + 1) * LEN];
            for (slot, &x) in line[pos..pos + n].iter_mut().zip(&source[start..start + n]) {
                *slot = f64::from(x);
            }
            if vector {
                let window = &line[pos - HIST..];
                for phase in 0..factor {
                    let raised = &mut self.raised[(c * factor + phase) * CHUNK..][..CHUNK];
                    for (j0, out) in (0..n).step_by(GROUP).zip(raised.chunks_mut(GROUP)) {
                        sum_group(use_avx, &self.phases[phase], &self.up_offsets, HIST, &window[j0..], out);
                    }
                }
            }
        }
        // Two loops: a branch per frame added about 1.5% instructions to long blocks (bench.sh --quick).
        if vector {
            for j in 0..n {
                for phase in 0..factor {
                    for (c, slot) in self.frame_f32.iter_mut().enumerate() {
                        *slot = self.raised[(c * factor + phase) * CHUNK + j] as f32;
                    }
                    processor(&mut self.frame_f32);
                    for (c, &sample) in self.frame_f32.iter().enumerate() {
                        self.done[(c * factor + phase) * LEN + pos + j] = f64::from(sample);
                    }
                }
            }
        } else {
            for j in 0..n {
                for phase in 0..factor {
                    for (c, slot) in self.frame_f32.iter_mut().enumerate() {
                        let window = &self.inputs[c * LEN + pos - HIST..(c + 1) * LEN];
                        *slot = sum_up(&self.phases[phase], window, j) as f32;
                    }
                    processor(&mut self.frame_f32);
                    for (c, &sample) in self.frame_f32.iter().enumerate() {
                        self.done[(c * factor + phase) * LEN + pos + j] = f64::from(sample);
                    }
                }
            }
        }
        for (c, dest) in output.iter_mut().enumerate() {
            let done = &self.done[c * factor * LEN..(c + 1) * factor * LEN];
            let window = &done[pos - HIST..];
            let out = &mut dest[start..start + n];
            if vector {
                let mut sums = [0.0f64; GROUP];
                for (j0, group) in (0..n).step_by(GROUP).zip(out.chunks_mut(GROUP)) {
                    sum_group(use_avx, &self.taps, &self.down_offsets, self.down_reach, &window[j0..], &mut sums);
                    for (slot, &sum) in group.iter_mut().zip(&sums) {
                        *slot = sum as f32;
                    }
                }
            } else {
                for (j, slot) in out.iter_mut().enumerate() {
                    *slot = sum_down(&self.taps, &self.down_offsets, self.down_reach, window, j) as f32;
                }
            }
        }
        self.position = pos + n;
    }
}

/// `sum taps[k] * window[offsets[k] + j]`, each product added in tap order from 0.0. The scalar form of
/// `sum_group`: its fallback uses it on targets without the lanes, and the tests use it.
#[cfg(any(
    test,
    not(any(
        all(target_arch = "aarch64", target_feature = "neon"),
        all(target_arch = "x86_64", target_feature = "sse2")
    ))
))]
fn sum_at(taps: &[f64], offsets: &[usize], window: &[f64], j: usize) -> f64 {
    let mut sum = 0.0;
    for (&tap, &offset) in taps.iter().zip(offsets) {
        sum += tap * window[offset + j];
    }
    sum
}

/// `sum_at(taps, up_offsets, window, j)` for a short chunk: the window is read backwards as one slice,
/// four taps at a time. Every product is still added in tap order.
fn sum_up(taps: &[f64], window: &[f64], j: usize) -> f64 {
    let Some(past) = window.get(j..=j + HIST) else {
        return 0.0;
    };
    let mut sum = 0.0;
    for (t, x) in taps.chunks_exact(4).zip(past.rchunks_exact(4)) {
        // Tap `4q + i` meets `x[3 - i]`: `x` runs oldest to newest.
        sum += t[0] * x[3];
        sum += t[1] * x[2];
        sum += t[2] * x[1];
        sum += t[3] * x[0];
    }
    for (k, &tap) in taps.iter().enumerate().skip(taps.len() / 4 * 4) {
        sum += tap * past[HIST - k];
    }
    sum
}

/// `sum_at(taps, offsets, window, j)` for a short chunk, with the window length checked once for the
/// furthest tap instead of once per tap. `reach` must be the largest of `offsets`.
fn sum_down(taps: &[f64], offsets: &[usize], reach: usize, window: &[f64], j: usize) -> f64 {
    let Some(past) = window.get(j..=j + reach) else {
        return 0.0;
    };
    debug_assert!(offsets.iter().all(|&offset| offset <= reach));
    let mut sum = 0.0;
    let (mut quads, mut offset_quads) = (taps.chunks_exact(4), offsets.chunks_exact(4));
    for (t, o) in (&mut quads).zip(&mut offset_quads) {
        // SAFETY: every offset is at most `reach`, and `past` holds `reach + 1` samples.
        unsafe {
            sum += t[0] * *past.get_unchecked(o[0]);
            sum += t[1] * *past.get_unchecked(o[1]);
            sum += t[2] * *past.get_unchecked(o[2]);
            sum += t[3] * *past.get_unchecked(o[3]);
        }
    }
    for (&tap, &offset) in quads.remainder().iter().zip(offset_quads.remainder()) {
        // SAFETY: as above.
        sum += tap * unsafe { *past.get_unchecked(offset) };
    }
    sum
}

/// `GROUP` sums at once: `out[i]` is `sum_at(taps, offsets, win, i)`, with the same products added in the
/// same order and no fused multiply-add. `reach` is the largest offset.
fn sum_group(use_avx: bool, taps: &[f64], offsets: &[usize], reach: usize, win: &[f64], out: &mut [f64]) {
    // Holds for every call `chunk` makes. Checked anyway: no read may leave `win`, no store leave `out`.
    if win.len() < reach + GROUP || out.len() < GROUP {
        return;
    }
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    {
        let _ = use_avx;
        // SAFETY: NEON is part of the aarch64 baseline; the check above bounds every access.
        unsafe { group_neon(taps, offsets, win.as_ptr(), out.as_mut_ptr()) };
    }
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    {
        if use_avx {
            // SAFETY: `use_avx` comes from `is_x86_feature_detected!("avx")`; the check above bounds every access.
            unsafe { group_avx(taps, offsets, win.as_ptr(), out.as_mut_ptr()) };
        } else {
            // SAFETY: SSE2 is part of the x86_64 baseline; the check above bounds every access.
            unsafe { group_sse2(taps, offsets, win.as_ptr(), out.as_mut_ptr()) };
        }
    }
    #[cfg(not(any(
        all(target_arch = "aarch64", target_feature = "neon"),
        all(target_arch = "x86_64", target_feature = "sse2")
    )))]
    {
        let _ = use_avx;
        for (i, slot) in out[..GROUP].iter_mut().enumerate() {
            *slot = sum_at(taps, offsets, win, i);
        }
    }
}

/// Eight `float64x2_t` accumulators. `vmulq_f64` and `vaddq_f64` round like the scalar `*` and `+`.
#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
#[inline(always)]
unsafe fn group_neon(taps: &[f64], offsets: &[usize], win: *const f64, out: *mut f64) {
    use std::arch::aarch64::*;
    // SAFETY: `sum_group` checked that `win + offset .. + GROUP` and `out .. + GROUP` are in bounds.
    unsafe {
        let mut a0 = vdupq_n_f64(0.0);
        let mut a1 = vdupq_n_f64(0.0);
        let mut a2 = vdupq_n_f64(0.0);
        let mut a3 = vdupq_n_f64(0.0);
        let mut a4 = vdupq_n_f64(0.0);
        let mut a5 = vdupq_n_f64(0.0);
        let mut a6 = vdupq_n_f64(0.0);
        let mut a7 = vdupq_n_f64(0.0);
        for (&tap, &offset) in taps.iter().zip(offsets) {
            let t = vdupq_n_f64(tap);
            let p = win.add(offset);
            a0 = vaddq_f64(a0, vmulq_f64(t, vld1q_f64(p)));
            a1 = vaddq_f64(a1, vmulq_f64(t, vld1q_f64(p.add(2))));
            a2 = vaddq_f64(a2, vmulq_f64(t, vld1q_f64(p.add(4))));
            a3 = vaddq_f64(a3, vmulq_f64(t, vld1q_f64(p.add(6))));
            a4 = vaddq_f64(a4, vmulq_f64(t, vld1q_f64(p.add(8))));
            a5 = vaddq_f64(a5, vmulq_f64(t, vld1q_f64(p.add(10))));
            a6 = vaddq_f64(a6, vmulq_f64(t, vld1q_f64(p.add(12))));
            a7 = vaddq_f64(a7, vmulq_f64(t, vld1q_f64(p.add(14))));
        }
        vst1q_f64(out, a0);
        vst1q_f64(out.add(2), a1);
        vst1q_f64(out.add(4), a2);
        vst1q_f64(out.add(6), a3);
        vst1q_f64(out.add(8), a4);
        vst1q_f64(out.add(10), a5);
        vst1q_f64(out.add(12), a6);
        vst1q_f64(out.add(14), a7);
    }
}

/// Eight `__m128d` accumulators. `_mm_mul_pd` and `_mm_add_pd`, never an FMA.
#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
unsafe fn group_sse2(taps: &[f64], offsets: &[usize], win: *const f64, out: *mut f64) {
    use std::arch::x86_64::*;
    // SAFETY: `sum_group` checked that `win + offset .. + GROUP` and `out .. + GROUP` are in bounds.
    unsafe {
        let mut a0 = _mm_setzero_pd();
        let mut a1 = _mm_setzero_pd();
        let mut a2 = _mm_setzero_pd();
        let mut a3 = _mm_setzero_pd();
        let mut a4 = _mm_setzero_pd();
        let mut a5 = _mm_setzero_pd();
        let mut a6 = _mm_setzero_pd();
        let mut a7 = _mm_setzero_pd();
        for (&tap, &offset) in taps.iter().zip(offsets) {
            let t = _mm_set1_pd(tap);
            let p = win.add(offset);
            a0 = _mm_add_pd(a0, _mm_mul_pd(t, _mm_loadu_pd(p)));
            a1 = _mm_add_pd(a1, _mm_mul_pd(t, _mm_loadu_pd(p.add(2))));
            a2 = _mm_add_pd(a2, _mm_mul_pd(t, _mm_loadu_pd(p.add(4))));
            a3 = _mm_add_pd(a3, _mm_mul_pd(t, _mm_loadu_pd(p.add(6))));
            a4 = _mm_add_pd(a4, _mm_mul_pd(t, _mm_loadu_pd(p.add(8))));
            a5 = _mm_add_pd(a5, _mm_mul_pd(t, _mm_loadu_pd(p.add(10))));
            a6 = _mm_add_pd(a6, _mm_mul_pd(t, _mm_loadu_pd(p.add(12))));
            a7 = _mm_add_pd(a7, _mm_mul_pd(t, _mm_loadu_pd(p.add(14))));
        }
        _mm_storeu_pd(out, a0);
        _mm_storeu_pd(out.add(2), a1);
        _mm_storeu_pd(out.add(4), a2);
        _mm_storeu_pd(out.add(6), a3);
        _mm_storeu_pd(out.add(8), a4);
        _mm_storeu_pd(out.add(10), a5);
        _mm_storeu_pd(out.add(12), a6);
        _mm_storeu_pd(out.add(14), a7);
    }
}

/// Four `__m256d` accumulators. `_mm256_mul_pd` and `_mm256_add_pd`, never an FMA: this only enables `avx`.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx")]
unsafe fn group_avx(taps: &[f64], offsets: &[usize], win: *const f64, out: *mut f64) {
    use std::arch::x86_64::*;
    // SAFETY: `sum_group` checked that `win + offset .. + GROUP` and `out .. + GROUP` are in bounds.
    unsafe {
        let mut a0 = _mm256_setzero_pd();
        let mut a1 = _mm256_setzero_pd();
        let mut a2 = _mm256_setzero_pd();
        let mut a3 = _mm256_setzero_pd();
        for (&tap, &offset) in taps.iter().zip(offsets) {
            let t = _mm256_set1_pd(tap);
            let p = win.add(offset);
            a0 = _mm256_add_pd(a0, _mm256_mul_pd(t, _mm256_loadu_pd(p)));
            a1 = _mm256_add_pd(a1, _mm256_mul_pd(t, _mm256_loadu_pd(p.add(4))));
            a2 = _mm256_add_pd(a2, _mm256_mul_pd(t, _mm256_loadu_pd(p.add(8))));
            a3 = _mm256_add_pd(a3, _mm256_mul_pd(t, _mm256_loadu_pd(p.add(12))));
        }
        _mm256_storeu_pd(out, a0);
        _mm256_storeu_pd(out.add(4), a1);
        _mm256_storeu_pd(out.add(8), a2);
        _mm256_storeu_pd(out.add(12), a3);
    }
}

fn coefficients(factor: usize) -> Result<Vec<f64>, OversampleError> {
    if ![1, 2, 4, 8].contains(&factor) {
        return Err(OversampleError::Factor);
    }
    if factor == 1 {
        return Ok(vec![1.0]);
    }
    let order = 64 * factor;
    let cutoff = 0.5 / factor as f64;
    let mut coeffs: Vec<f64> = (0..=order)
        .map(|i| {
            let x = i as f64 - order as f64 / 2.0;
            let sinc = if x == 0.0 {
                2.0 * cutoff
            } else {
                (2.0 * PI * cutoff * x).sin() / (PI * x)
            };
            let phase = 2.0 * PI * i as f64 / order as f64;
            sinc * (0.42 - 0.5 * phase.cos() + 0.08 * (2.0 * phase).cos())
        })
        .collect();
    let sum: f64 = coeffs.iter().sum();
    for coeff in &mut coeffs {
        *coeff /= sum;
    }
    Ok(coeffs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(factor: usize, input: &[f32], blocks: &[usize]) -> Vec<f32> {
        let mut oversampler = LinearPhaseOversampler::prepare(factor, 1, input.len()).unwrap();
        let mut output = vec![0.0; input.len()];
        let mut start = 0;
        for &count in blocks {
            oversampler
                .process(
                    &[&input[start..start + count]],
                    &mut [&mut output[start..start + count]],
                    |_| {},
                )
                .unwrap();
            start += count;
        }
        assert_eq!(start, input.len());
        output
    }

    #[test]
    fn block_splits_match_and_the_impulse_lands_on_the_latency() {
        let input: Vec<f32> = (0..1000).map(|i| (i as f32 * 0.137).sin()).collect();
        for factor in [1, 2, 4, 8] {
            let whole = run(factor, &input, &[1000]);
            let chunks = run(factor, &input, &[1, 0, 63, 128, 7, 256, 545]);
            for (left, right) in whole.iter().zip(chunks.iter()) {
                assert!((left - right).abs() < 1e-5, "{left} vs {right}");
            }
            assert!(whole.iter().all(|sample| sample.is_finite()));
            let mut impulse = vec![0.0; 512];
            impulse[0] = 1.0;
            let response = run(factor, &impulse, &[512]);
            let peak = response
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
                .unwrap()
                .0;
            let oversampler = LinearPhaseOversampler::prepare(factor, 1, 512).unwrap();
            assert_eq!(peak, oversampler.latency_samples());
            if factor != 1 {
                assert_eq!(oversampler.latency_samples(), 64);
            }
        }
    }

    /// The direct form this module ran before the polyphase rewrite: every
    /// tap against the zero-stuffed ring, with a modulo per tap.
    fn reference(factor: usize, input: &[f32], drive: f32) -> Vec<f32> {
        let taps = coefficients(factor).unwrap();
        let n = taps.len();
        let ring_sum = |ring: &[f64], position: usize| -> f64 {
            taps.iter()
                .enumerate()
                .map(|(k, tap)| tap * ring[(position + n - k) % n])
                .fold(0.0, |sum, term| sum + term)
        };
        let (mut up, mut down, mut position) = (vec![0.0; n], vec![0.0; n], 0);
        let mut output = Vec::new();
        for &x in input {
            for phase in 0..factor {
                up[position] = if phase == 0 { f64::from(x) * factor as f64 } else { 0.0 };
                let y = (ring_sum(&up, position) as f32 * drive).tanh();
                down[position] = f64::from(y);
                if phase == 0 {
                    output.push(ring_sum(&down, position) as f32);
                }
                position = (position + 1) % n;
            }
        }
        output
    }

    #[test]
    fn polyphase_matches_the_direct_form() {
        let input: Vec<f32> = (0..3000).map(|i| (i as f32 * 0.0731).sin() * 0.9).collect();
        for factor in [2, 4, 8] {
            let want = reference(factor, &input, 3.0);
            let mut oversampler = LinearPhaseOversampler::prepare(factor, 2, 700).unwrap();
            let mut got = [vec![0.0f32; input.len()], vec![0.0f32; input.len()]];
            for (start, end) in [(0, 1), (1, 700), (700, 1337), (1337, 2000), (2000, 2700), (2700, 3000)] {
                let [left, right] = &mut got;
                let chunk = &input[start..end];
                oversampler
                    .process(&[chunk, chunk], &mut [&mut left[start..end], &mut right[start..end]], |frame| {
                        for sample in frame.iter_mut() {
                            *sample = (*sample * 3.0).tanh();
                        }
                    })
                    .unwrap();
            }
            // Same terms in the same order (the skipped ones are exact zeros), so the bound is 0.
            for channel in &got {
                let worst = channel.iter().zip(&want).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
                assert!(worst <= 0.0, "factor {factor}: {worst}");
            }
        }
    }

    #[test]
    fn reset_gives_the_output_of_a_fresh_oversampler() {
        let input: Vec<f32> = (0..700).map(|i| (i as f32 * 0.0517).sin() * 0.7).collect();
        for factor in [2, 4, 8] {
            let fresh = run(factor, &input, &[700]);
            let mut os = LinearPhaseOversampler::prepare(factor, 1, 700).unwrap();
            let mut first = vec![0.0f32; 700];
            os.process(&[&input], &mut [&mut first], |_| {}).unwrap();
            os.reset();
            let mut again = vec![0.0f32; 700];
            os.process(&[&input], &mut [&mut again], |_| {}).unwrap();
            for got in [&first, &again] {
                assert!(fresh.iter().zip(got.iter()).all(|(a, b)| a.to_bits() == b.to_bits()), "factor {factor}");
            }
        }
    }

    fn avx_available() -> bool {
        #[cfg(target_arch = "x86_64")]
        {
            std::arch::is_x86_feature_detected!("avx")
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            false
        }
    }

    #[test]
    fn simd_group_sums_match_the_scalar_sums() {
        let modes: Vec<bool> = [false, true].into_iter().filter(|&avx| !avx || avx_available()).collect();
        for factor in [2, 4, 8] {
            let os = LinearPhaseOversampler::prepare(factor, 1, 64).unwrap();
            let all: Vec<f64> = (0..factor * LEN).map(|i| (i as f64 * 0.37).sin() * 1e3 + (i as f64 * 0.11).cos()).collect();
            for start in [HIST, HIST + 5, 100] {
                let window = &all[start..];
                for (taps, offsets, reach) in [
                    (&os.phases[0][..], &os.up_offsets[..], HIST),
                    (&os.phases[1][..], &os.up_offsets[..], HIST),
                    (&os.taps[..], &os.down_offsets[..], os.down_reach),
                ] {
                    let want: Vec<u64> = (0..GROUP).map(|i| sum_at(taps, offsets, window, i).to_bits()).collect();
                    for &use_avx in &modes {
                        let mut got = [0.0f64; GROUP];
                        sum_group(use_avx, taps, offsets, reach, window, &mut got);
                        let bits: Vec<u64> = got.iter().map(|x| x.to_bits()).collect();
                        assert_eq!(bits, want, "factor {factor}, start {start}, avx {use_avx}");
                    }
                }
            }
        }
    }

    #[test]
    fn simd_every_block_size_gives_the_same_bits() {
        let input: Vec<f32> = (0..300).map(|i| (i as f32 * 0.0731).sin() * 0.9).collect();
        for factor in [2, 4, 8] {
            let whole = run(factor, &input, &[300]);
            for block in 1..=40 {
                let blocks: Vec<usize> = (0..300).step_by(block).map(|at| block.min(300 - at)).collect();
                let got = run(factor, &input, &blocks);
                assert!(got.iter().zip(&whole).all(|(a, b)| a.to_bits() == b.to_bits()), "factor {factor}, block {block}");
            }
        }
    }

    #[test]
    fn short_calls_on_many_channels_match_the_direct_form() {
        // One to three frames per call, mixed with longer blocks and a reset. Three and eight
        // channels: the other tests use one or two.
        let blocks = [1, 2, 3, 1, 3, 2, 17, 1, 64, 2, 3, 100, 1, 1, 3, 2, 2];
        let total: usize = blocks.iter().sum();
        let reset_at: usize = blocks[..8].iter().sum();
        for factor in [2, 4, 8] {
            for channels in [3, 8] {
                let inputs: Vec<Vec<f32>> = (0..channels)
                    .map(|c| (0..total).map(|i| (i as f32 * (0.0731 + 0.0113 * c as f32)).sin() * 0.9).collect())
                    .collect();
                let mut oversampler = LinearPhaseOversampler::prepare(factor, channels, 128).unwrap();
                let mut got: Vec<Vec<f32>> = vec![Vec::new(); channels];
                let mut start = 0;
                for &count in &blocks {
                    if start == reset_at {
                        oversampler.reset();
                    }
                    let input: Vec<&[f32]> = inputs.iter().map(|x| &x[start..start + count]).collect();
                    let mut outputs = vec![vec![0.0f32; count]; channels];
                    let mut output: Vec<&mut [f32]> = outputs.iter_mut().map(|x| x.as_mut_slice()).collect();
                    oversampler
                        .process(&input, &mut output, |frame| {
                            for sample in frame.iter_mut() {
                                *sample = (*sample * 3.0).tanh();
                            }
                        })
                        .unwrap();
                    for (channel, out) in got.iter_mut().zip(&outputs) {
                        channel.extend_from_slice(out);
                    }
                    start += count;
                }
                for (c, input) in inputs.iter().enumerate() {
                    let want: Vec<f32> = reference(factor, &input[..reset_at], 3.0)
                        .into_iter()
                        .chain(reference(factor, &input[reset_at..total], 3.0))
                        .collect();
                    assert_eq!(got[c].len(), want.len());
                    assert!(
                        got[c].iter().zip(&want).all(|(a, b)| a.to_bits() == b.to_bits()),
                        "factor {factor}, {channels} channels, channel {c}"
                    );
                }
            }
        }
    }

    #[test]
    fn bad_shapes_do_not_change_state() {
        let mut oversampler = LinearPhaseOversampler::prepare(2, 1, 8).unwrap();
        let input = [0.5f32; 4];
        let mut output = [0.0f32; 4];
        assert_eq!(
            oversampler.process(&[&input], &mut [&mut output], |_| {}),
            Ok(())
        );
        let position = oversampler.position;
        assert_eq!(
            oversampler.process(&[&input, &input], &mut [&mut output], |_| {}),
            Err(OversampleError::BufferShape)
        );
        assert_eq!(oversampler.position, position);
        for factor in [0, 3, 16] {
            assert_eq!(LinearPhaseOversampler::prepare(factor, 1, 8).err(), Some(OversampleError::Factor));
        }
    }

    #[test]
    fn tones_pass_and_what_folds_is_removed() {
        for factor in [2, 4, 8] {
            for hz in [1_000.0, 10_000.0, 18_000.0, 20_000.0] {
                // The closure adds 30 kHz, which would fold to 18 kHz. At 18 kHz the
                // tone hides it, so that one runs clean.
                let step = std::f64::consts::TAU * hz / 48_000.0;
                let input: Vec<f32> = (0..2_400).map(|n| (0.5 * (step * n as f64).sin()) as f32).collect();
                let run = |block: usize| {
                    let mut os = LinearPhaseOversampler::prepare(factor, 1, 2_400).unwrap();
                    let mut output = vec![0.0f32; input.len()];
                    let mut n = 0usize;
                    for (x, y) in input.chunks(block).zip(output.chunks_mut(block)) {
                        os.process(&[x], &mut [y], |frame| {
                            if hz != 18_000.0 {
                                let turn = 30_000.0 * n as f64 / (48_000 * factor) as f64;
                                frame[0] += (0.5 * (std::f64::consts::TAU * turn).sin()) as f32;
                            }
                            n += 1;
                        })
                        .unwrap();
                    }
                    output
                };
                let output = run(2_400);
                assert!([1, 7, 512].iter().all(|&block| run(block) == output), "{factor}x, {hz} Hz");
                // 480 samples hold whole cycles of every tone here.
                let level = |hz: f64| {
                    let step = std::f64::consts::TAU * hz / 48_000.0;
                    let (mut re, mut im) = (0.0, 0.0);
                    for (n, y) in output[1_920..].iter().enumerate() {
                        let (s, c) = (step * n as f64).sin_cos();
                        re += f64::from(*y) * s;
                        im += f64::from(*y) * c;
                    }
                    20.0 * (re.hypot(im) / 240.0 / 0.5).log10()
                };
                assert!(level(hz).abs() < 0.02, "{} dB at {hz} Hz, {factor}x", level(hz));
                if hz != 18_000.0 {
                    assert!(level(18_000.0) < -80.0, "30 kHz comes out at {} dB, {factor}x", level(18_000.0));
                }
            }
        }
    }
}
