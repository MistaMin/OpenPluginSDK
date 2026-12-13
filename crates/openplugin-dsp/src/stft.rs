//! Short-time Fourier transform frame processor with overlap-add resynthesis.
//!
//! Method: J. B. Allen, "Short term spectral analysis, synthesis, and
//! modification by discrete Fourier transform", IEEE Trans. ASSP 25(3), 1977,
//! and D. W. Griffin and J. S. Lim, "Signal estimation from modified
//! short-time Fourier transform", IEEE Trans. ASSP 32(2), 1984 (weighted
//! overlap-add, WOLA). Every `hop` samples the last `frame` samples are
//! multiplied by the analysis window, transformed, handed to a
//! [`SpectralProcessor`], transformed back, multiplied by the synthesis
//! window and added into an output accumulator.
//!
//! Reconstruction needs the sum over frames of `analysis[n] * synthesis[n]` to
//! be a constant for every sample (the COLA condition, or WOLA when the two
//! windows differ). [`check_ola`] measures how far a window/hop pair is from
//! that, and [`Stft`] divides by the mean so the constant is exactly one. With
//! a pair that has ripple, resynthesis is modulated by it; read
//! [`Stft::ola_error`].
//!
//! Latency is exactly `frame` samples, for every host block size including 1:
//! the output at time `t` is the resynthesised sample of time `t - frame`,
//! which is final one sample before it is read.
//!
//! The transform is a `rustfft` complex transform of the real frame, planned in
//! [`Stft::new`] (the prepare call). The callback sees the non-redundant half,
//! bins `0..=frame/2`; the conjugate half is rebuilt before the inverse, so the
//! output is real by construction. (A real-to-complex packing at half the
//! length would halve the cost; it is not done here.) Bin `k` is at
//! `k * sample_rate / frame`. Bin phase is referred to the first (oldest)
//! sample of the frame, not its centre. `process*` does not allocate.

use crate::windows::WindowKind;
pub use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};
use std::sync::Arc;

/// Receives each spectrum, in place.
/// Called on the audio thread from [`Stft::process`] and friends, so an
/// implementation must not allocate or lock. A closure
/// `FnMut(usize, &mut [Complex<f32>])` implements it.
///
/// # Example
///
/// ```
/// use openplugin_dsp::{Complex, SpectralProcessor, Stft, StftConfig};
///
/// /// Zeroes every bin above a cutoff: a brick-wall low-pass.
/// struct BrickWall {
///     cutoff_bin: usize,
/// }
///
/// impl SpectralProcessor for BrickWall {
///     fn process_frame(&mut self, _channel: usize, bins: &mut [Complex<f32>]) {
///         for bin in bins.iter_mut().skip(self.cutoff_bin) {
///             *bin = Complex::new(0.0, 0.0);
///         }
///     }
/// }
///
/// let mut stft = Stft::new(1, StftConfig::hann(256)).unwrap();
/// let mut buffer = vec![0.5f32; 2_048];
/// stft.process_in_place(0, &mut buffer, &mut BrickWall { cutoff_bin: 8 });
/// // DC passes, delayed by the frame.
/// assert!((buffer[2_047] - 0.5).abs() < 1e-3);
/// ```
pub trait SpectralProcessor {
    /// `bins` holds frequency bins `0..=frame/2` of `channel`'s windowed frame.
    /// Bins 0 and `frame/2` are real by definition; their imaginary parts are ignored.
    fn process_frame(&mut self, channel: usize, bins: &mut [Complex<f32>]);
}

impl<F: FnMut(usize, &mut [Complex<f32>])> SpectralProcessor for F {
    fn process_frame(&mut self, channel: usize, bins: &mut [Complex<f32>]) {
        self(channel, bins)
    }
}

/// Paired-channel callback invoked at every hop by [`Stft::process_stereo`].
pub trait StereoSpectralProcessor {
    /// Process left and right bins (`0..=frame/2`) simultaneously in place.
    fn process_stereo_frame(&mut self, left: &mut [Complex<f32>], right: &mut [Complex<f32>]);
}

impl<F: FnMut(&mut [Complex<f32>], &mut [Complex<f32>])> StereoSpectralProcessor for F {
    fn process_stereo_frame(&mut self, left: &mut [Complex<f32>], right: &mut [Complex<f32>]) {
        self(left, right)
    }
}

/// A processor that leaves the spectrum alone.
/// # Example
///
/// ```
/// use openplugin_dsp::{Identity, Stft, StftConfig};
///
/// let mut stft = Stft::new(1, StftConfig::hann(64)).unwrap();
/// let input: Vec<f32> = (0..512).map(|n| (n as f32 * 0.1).sin()).collect();
/// let mut output = vec![0.0f32; 512];
/// stft.process(0, &input, &mut output, &mut Identity);
/// // The input comes back delayed by exactly one frame.
/// assert!((output[300] - input[300 - 64]).abs() < 1e-4);
/// ```
pub struct Identity;

impl SpectralProcessor for Identity {
    fn process_frame(&mut self, _: usize, _: &mut [Complex<f32>]) {}
}

/// Why an [`Stft`] could not be made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum StftError {
    /// Frame size is not a power of two of at least 4.
    FrameSize,
    /// Hop is zero or larger than the frame.
    Hop,
    /// The windows have no overlap-add gain (all zero), so no resynthesis exists.
    NoGain,
}

/// Overlap-add quality of a window pair at a hop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OlaReport {
    /// Mean of `sum_k analysis * synthesis` over one hop. [`Stft`] divides by it.
    pub gain: f64,
    /// `(max - min) / mean` of that sum over the hop phases. Zero is exact COLA.
    pub ripple: f64,
    /// `20 log10(ripple)`, or -inf when exact.
    pub ripple_db: f64,
}

impl OlaReport {
    /// True when the ripple is at most `tolerance` (for example `1e-4`).
    pub fn is_cola(&self, tolerance: f64) -> bool {
        self.ripple <= tolerance
    }
}

/// Measure the weighted overlap-add condition for window pair `analysis`,
/// `synthesis` (both length `frame`) at `hop`. For equal windows this is the
/// COLA check of the windows squared; with `synthesis` all ones it is the
/// plain COLA check of `analysis`.
pub fn check_ola_windows(analysis: &[f32], synthesis: &[f32], hop: usize) -> OlaReport {
    let n = analysis.len().min(synthesis.len());
    let hop = hop.clamp(1, n.max(1));
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    let mut total = 0.0;
    for p in 0..hop {
        let mut sum = 0.0f64;
        let mut i = p;
        while i < n {
            sum += analysis[i] as f64 * synthesis[i] as f64;
            i += hop;
        }
        min = min.min(sum);
        max = max.max(sum);
        total += sum;
    }
    let mean = total / hop as f64;
    let ripple = if mean.abs() > 0.0 {
        (max - min) / mean.abs()
    } else {
        f64::INFINITY
    };
    OlaReport {
        gain: mean,
        ripple,
        ripple_db: 20.0 * ripple.log10(),
    }
}

/// [`check_ola_windows`] for named windows (periodic form).
pub fn check_ola(frame: usize, hop: usize, analysis: WindowKind, synthesis: WindowKind) -> OlaReport {
    check_ola_windows(
        &analysis.to_vec(frame, true),
        &synthesis.to_vec(frame, true),
        hop,
    )
}

/// STFT settings.
/// # Example
///
/// ```
/// use openplugin_dsp::{check_ola, StftConfig};
/// use openplugin_dsp::windows::WindowKind;
///
/// let config = StftConfig { synthesis: WindowKind::Hann, hop: 256, ..StftConfig::hann(1024) };
/// assert!(check_ola(config.frame, config.hop, config.analysis, config.synthesis).is_cola(1e-4));
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StftConfig {
    /// Frame size, a power of two of at least 4.
    pub frame: usize,
    /// Samples between frames, `1..=frame`.
    pub hop: usize,
    /// Window applied before the forward transform.
    pub analysis: WindowKind,
    /// Window applied after the inverse transform.
    pub synthesis: WindowKind,
}

impl StftConfig {
    /// Hann analysis, rectangular synthesis, 75 % overlap: exact COLA.
    pub fn hann(frame: usize) -> Self {
        Self {
            frame,
            hop: frame / 4,
            analysis: WindowKind::Hann,
            synthesis: WindowKind::Rectangular,
        }
    }
}

struct Channel {
    input: Vec<f32>,
    acc: Vec<f32>,
    pos: usize,
    since: usize,
}

impl Channel {
    #[inline]
    fn step(&mut self, x: f32, n: usize) -> f32 {
        let pos = self.pos;
        self.input[pos] = x;
        let y = self.acc[pos];
        self.acc[pos] = 0.0;
        self.pos = if pos + 1 == n { 0 } else { pos + 1 };
        self.since += 1;
        y
    }
}

/// Multichannel STFT analysis/resynthesis.
/// `new` allocates; `process`, `process_in_place` and `tick` do not. See
/// [`SpectralProcessor`] and [`Identity`] for examples.
pub struct Stft {
    n: usize,
    hop: usize,
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
    scratch: Vec<Complex<f32>>,
    buf: Vec<Complex<f32>>,
    buf2: Vec<Complex<f32>>,
    analysis: Vec<f32>,
    /// Synthesis window already divided by the OLA gain and by `n`.
    synthesis: Vec<f32>,
    report: OlaReport,
    channels: Vec<Channel>,
}

impl Stft {
    /// Prepare: plans the transforms and allocates every buffer.
    pub fn new(channels: usize, config: StftConfig) -> Result<Self, StftError> {
        let n = config.frame;
        if n < 4 || !n.is_power_of_two() {
            return Err(StftError::FrameSize);
        }
        if config.hop == 0 || config.hop > n {
            return Err(StftError::Hop);
        }
        let analysis = config.analysis.to_vec(n, true);
        let mut synthesis = config.synthesis.to_vec(n, true);
        let report = check_ola_windows(&analysis, &synthesis, config.hop);
        if report.gain.is_nan() || report.gain.abs() <= 1e-9 {
            return Err(StftError::NoGain);
        }
        let scale = (1.0 / (report.gain * n as f64)) as f32;
        for v in &mut synthesis {
            *v *= scale;
        }
        let mut planner = FftPlanner::<f32>::new();
        let forward = planner.plan_fft_forward(n);
        let inverse = planner.plan_fft_inverse(n);
        let scratch_len = forward
            .get_inplace_scratch_len()
            .max(inverse.get_inplace_scratch_len());
        let ch_count = channels.max(1);
        Ok(Self {
            n,
            hop: config.hop,
            forward,
            inverse,
            scratch: vec![Complex::default(); scratch_len],
            buf: vec![Complex::default(); n],
            buf2: if ch_count >= 2 {
                vec![Complex::default(); n]
            } else {
                Vec::new()
            },
            analysis,
            synthesis,
            report,
            channels: (0..ch_count)
                .map(|_| Channel {
                    input: vec![0.0; n],
                    acc: vec![0.0; n],
                    pos: 0,
                    since: 0,
                })
                .collect(),
        })
    }

    /// The channel count.
    pub fn channels(&self) -> usize {
        self.channels.len()
    }

    /// The frame size, samples.
    pub fn frame(&self) -> usize {
        self.n
    }

    /// The hop, samples.
    pub fn hop(&self) -> usize {
        self.hop
    }

    /// Number of bins the callback sees, `frame / 2 + 1`.
    pub fn bins(&self) -> usize {
        self.n / 2 + 1
    }

    /// Latency in samples for `Plugin::latency`: equal to the frame size.
    pub fn latency(&self) -> usize {
        self.n
    }

    /// Overlap-add quality of the configured pair (already compensated for gain).
    pub fn ola_error(&self) -> OlaReport {
        self.report
    }

    /// Clear all signal history.
    pub fn reset(&mut self) {
        for c in &mut self.channels {
            c.input.fill(0.0);
            c.acc.fill(0.0);
            c.pos = 0;
            c.since = 0;
        }
    }

    /// Process `input` into `output` (same length) for one channel.
    pub fn process<P: SpectralProcessor>(
        &mut self,
        channel: usize,
        input: &[f32],
        output: &mut [f32],
        processor: &mut P,
    ) {
        let len = input.len().min(output.len());
        output[..len].copy_from_slice(&input[..len]);
        self.process_in_place(channel, &mut output[..len], processor);
    }

    /// Process a buffer in place for one channel.
    pub fn process_in_place<P: SpectralProcessor>(
        &mut self,
        channel: usize,
        buffer: &mut [f32],
        processor: &mut P,
    ) {
        if channel >= self.channels.len() {
            // As `tick`: a channel the transform was not made with gives 0.
            buffer.fill(0.0);
            return;
        }
        let (n, hop) = (self.n, self.hop);
        let mut done = 0;
        while done < buffer.len() {
            // What `tick` does sample by sample, for a run that ends at the
            // next frame, at the end of the rings or with the buffer.
            let c = &mut self.channels[channel];
            let pos = c.pos;
            let take = (hop - c.since).min(buffer.len() - done).min(n - pos);
            let run = &mut buffer[done..done + take];
            let rings = c.input[pos..pos + take].iter_mut().zip(&mut c.acc[pos..pos + take]);
            for (s, (held, acc)) in run.iter_mut().zip(rings) {
                let x = *s;
                *held = if x.is_finite() { x } else { 0.0 };
                *s = *acc;
                *acc = 0.0;
            }
            c.pos = if pos + take == n { 0 } else { pos + take };
            c.since += take;
            done += take;
            if c.since == hop {
                c.since = 0;
                self.run_frame(channel, processor);
            }
        }
    }

    /// One frame of `channel`, whose oldest sample is at the ring position:
    /// window, transform, callback, inverse transform, overlap-add. The rings
    /// are walked as two straight pieces, `start..n` then `0..start`.
    fn run_frame<P: SpectralProcessor>(&mut self, channel: usize, processor: &mut P) {
        let n = self.n;
        let c = &mut self.channels[channel];
        let start = c.pos;
        let split = n - start;
        {
            let (late, early) = c.input.split_at(start);
            let (buf_early, buf_late) = self.buf.split_at_mut(split);
            let (win_early, win_late) = self.analysis.split_at(split);
            for ((b, x), w) in buf_early.iter_mut().zip(early).zip(win_early) {
                *b = Complex::new(*x * *w, 0.0);
            }
            for ((b, x), w) in buf_late.iter_mut().zip(late).zip(win_late) {
                *b = Complex::new(*x * *w, 0.0);
            }
        }
        self.forward
            .process_with_scratch(&mut self.buf, &mut self.scratch);
        processor.process_frame(channel, &mut self.buf[..=n / 2]);
        self.buf[0].im = 0.0;
        self.buf[n / 2].im = 0.0;
        for k in 1..n / 2 {
            self.buf[n - k] = self.buf[k].conj();
        }
        self.inverse
            .process_with_scratch(&mut self.buf, &mut self.scratch);
        // A sum that meets a NaN on both sides keeps one of the two, and
        // which one follows the instruction the compiler picks: the bits of
        // such a sum belong to a build, not to the source.
        let mut finite = true;
        for b in self.buf.iter() {
            finite &= b.re.is_finite();
        }
        if finite {
            // No product is a NaN here (the windows are finite), so a sum
            // has at most one NaN operand, the accumulator's, and then its
            // result is that NaN whatever the order of the operands. Every
            // other sum is commutative bit for bit. The frame is added in
            // two straight pieces.
            let (late, early) = c.acc.split_at_mut(start);
            let (buf_early, buf_late) = self.buf.split_at(split);
            let (win_early, win_late) = self.synthesis.split_at(split);
            for ((a, b), w) in early.iter_mut().zip(buf_early).zip(win_early) {
                *a += b.re * *w;
            }
            for ((a, b), w) in late.iter_mut().zip(buf_late).zip(win_late) {
                *a += b.re * *w;
            }
        } else {
            // The statement as `tick` always had it, not rearranged.
            for k in 0..n {
                let idx = if start + k >= n { start + k - n } else { start + k };
                c.acc[idx] += self.buf[k].re * self.synthesis[k];
            }
        }
    }

    fn analyze_channel(
        c: &Channel,
        n: usize,
        analysis: &[f32],
        buf: &mut [Complex<f32>],
        forward: &dyn Fft<f32>,
        scratch: &mut [Complex<f32>],
    ) {
        // Oldest sample of the frame is at `c.pos`.
        let start = c.pos;
        for k in 0..n {
            let idx = if start + k >= n { start + k - n } else { start + k };
            buf[k] = Complex::new(c.input[idx] * analysis[k], 0.0);
        }
        forward.process_with_scratch(buf, scratch);
    }

    fn synthesize_channel(
        c: &mut Channel,
        n: usize,
        synthesis: &[f32],
        buf: &mut [Complex<f32>],
        inverse: &dyn Fft<f32>,
        scratch: &mut [Complex<f32>],
    ) {
        buf[0].im = 0.0;
        buf[n / 2].im = 0.0;
        for k in 1..n / 2 {
            buf[n - k] = buf[k].conj();
        }
        inverse.process_with_scratch(buf, scratch);
        let start = c.pos;
        for k in 0..n {
            let idx = if start + k >= n { start + k - n } else { start + k };
            c.acc[idx] += buf[k].re * synthesis[k];
        }
    }

    /// Process paired `left` and `right` buffers in place through channels 0
    /// and 1, invoking `processor` with both spectra at each hop. No allocation.
    ///
    /// At the edges:
    ///
    /// * A transform made with fewer than two channels has no pair: both
    ///   buffers are silenced, as [`Stft::tick`] gives 0 for a missing channel.
    /// * The buffers should be equally long. Only the common length is
    ///   processed; the rest of the longer buffer is silenced and never enters
    ///   the transform (dry input beside delayed output would be wrong by the
    ///   latency).
    /// * This call may be mixed with the per-channel calls. When those have
    ///   left the two channels at different points of their hop, the pair
    ///   takes its next frame as soon as either channel is due, so the other
    ///   has one short hop: the latency stays [`Stft::latency`], that
    ///   channel's overlap-add gain is off for less than one frame, and from
    ///   then on the two hop together. [`Stft::reset`] before switching
    ///   avoids it.
    pub fn process_stereo<P: StereoSpectralProcessor>(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        processor: &mut P,
    ) {
        if self.channels.len() < 2 || self.buf2.is_empty() {
            left.fill(0.0);
            right.fill(0.0);
            return;
        }
        let n = self.n;
        let hop = self.hop;
        let len = left.len().min(right.len());
        left[len..].fill(0.0);
        right[len..].fill(0.0);
        let (c0_slice, c1_slice) = self.channels.split_at_mut(1);
        let c0 = &mut c0_slice[0];
        let c1 = &mut c1_slice[0];
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let lx = if l.is_finite() { *l } else { 0.0 };
            let rx = if r.is_finite() { *r } else { 0.0 };
            *l = c0.step(lx, n);
            *r = c1.step(rx, n);
            // Either counter: a per-channel call may have left them apart, and
            // waiting for both to be due at once would never take a frame again.
            if c0.since >= hop || c1.since >= hop {
                c0.since = 0;
                c1.since = 0;
                Self::analyze_channel(c0, n, &self.analysis, &mut self.buf, &*self.forward, &mut self.scratch);
                Self::analyze_channel(c1, n, &self.analysis, &mut self.buf2, &*self.forward, &mut self.scratch);
                processor.process_stereo_frame(&mut self.buf[..=n / 2], &mut self.buf2[..=n / 2]);
                Self::synthesize_channel(c0, n, &self.synthesis, &mut self.buf, &*self.inverse, &mut self.scratch);
                Self::synthesize_channel(c1, n, &self.synthesis, &mut self.buf2, &*self.inverse, &mut self.scratch);
            }
        }
    }

    /// One sample in, one sample out (delayed by [`Stft::latency`]). A
    /// `channel` the transform was not made with gives 0.
    pub fn tick<P: SpectralProcessor>(&mut self, channel: usize, x: f32, processor: &mut P) -> f32 {
        let x = if x.is_finite() { x } else { 0.0 };
        let n = self.n;
        let Some(c) = self.channels.get_mut(channel) else { return 0.0 };
        let y = c.step(x, n);
        if c.since == self.hop {
            c.since = 0;
            Self::analyze_channel(c, n, &self.analysis, &mut self.buf, &*self.forward, &mut self.scratch);
            processor.process_frame(channel, &mut self.buf[..=n / 2]);
            Self::synthesize_channel(c, n, &self.synthesis, &mut self.buf, &*self.inverse, &mut self.scratch);
        }
        y
    }
}

#[cfg(test)]
impl Stft {
    /// The rings and counters of every channel, for tests that compare state
    /// (the transform scratch is not state).
    pub(crate) fn state_words(&self, out: &mut Vec<u64>) {
        for c in &self.channels {
            out.extend(c.input.iter().map(|x| x.to_bits() as u64));
            out.extend(c.acc.iter().map(|x| x.to_bits() as u64));
            out.extend([c.pos as u64, c.since as u64]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_bad_settings() {
        let ok = StftConfig::hann(256);
        assert_eq!(Stft::new(1, StftConfig { frame: 100, ..ok }).err(), Some(StftError::FrameSize));
        assert_eq!(Stft::new(1, StftConfig { hop: 0, ..ok }).err(), Some(StftError::Hop));
        assert_eq!(Stft::new(1, StftConfig { hop: 512, ..ok }).err(), Some(StftError::Hop));
    }

    #[test]
    fn cola_checker_accepts_good_and_flags_bad() {
        use WindowKind::*;
        let one = Rectangular;
        assert!(check_ola(1024, 256, Hann, one).is_cola(1e-6));
        assert!(check_ola(1024, 512, Hann, one).is_cola(1e-6));
        assert!(check_ola(1024, 512, Hamming, one).is_cola(1e-6));
        assert!(check_ola(1024, 256, BlackmanHarris, one).is_cola(1e-6));
        assert!(check_ola(1024, 512, SqrtHann, SqrtHann).is_cola(1e-6));
        assert!(check_ola(1024, 128, Rectangular, one).is_cola(1e-9));
        // Bad pairs.
        let bad = check_ola(1024, 768, Hann, one);
        assert!(bad.ripple > 0.5, "{bad:?}");
        assert!(check_ola(1024, 1024, Hann, one).ripple > 1.0);
        assert!(check_ola(1024, 512, BlackmanHarris, one).ripple > 0.1);
        assert!(check_ola(1024, 512, Kaiser { beta: 8.0 }, one).ripple > 0.01);
    }

    #[test]
    fn sixteen_samples_of_latency_for_a_frame_of_sixteen() {
        let mut s = Stft::new(1, StftConfig::hann(16)).unwrap();
        assert_eq!(s.latency(), 16);
        let mut out = Vec::new();
        for t in 0..40 {
            out.push(s.tick(0, if t == 3 { 1.0 } else { 0.0 }, &mut Identity));
        }
        assert!((out[19] - 1.0).abs() < 1e-5, "{out:?}");
    }

    #[test]
    fn a_channel_that_does_not_exist_gives_silence() {
        let mut s = Stft::new(2, StftConfig::hann(16)).unwrap();
        assert_eq!(s.tick(2, 1.0, &mut Identity), 0.0);
        let mut out = [1.0_f32; 40];
        s.process(2, &[1.0; 40], &mut out, &mut Identity);
        assert_eq!(out, [0.0; 40]);
        s.process_in_place(usize::MAX, &mut out, &mut Identity);
    }
}
