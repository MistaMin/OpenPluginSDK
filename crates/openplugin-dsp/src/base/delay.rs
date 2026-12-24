//! Delay lines for dry-path alignment.
//!
//! A dry, bypass or wet/dry path has to be delayed by the latency the plugin
//! reports, or the mix comb-filters. The buffers are allocated in `new`, and
//! processing does not allocate. A delay of 0 returns the input.
//!
//! Which one to use when the delay changes while audio runs:
//!
//! - [`DelayLine`] jumps to the new delay. That is a click, so it suits a
//!   latency that stays the same until the next `prepare`.
//! - [`CrossfadeDelay`] fades from the old delay to the new one, for the dry
//!   path of a plugin whose latency changes.
//! - `ModDelay` with a `Glide` slides to the new delay, which bends the pitch
//!   for a moment. That suits an effect and is wrong for a dry path.

#[derive(Clone, Debug)]
/// A delay of a whole number of samples, for one channel.
///
/// # Example
///
/// ```
/// use openplugin_dsp::DelayLine;
///
/// let mut line = DelayLine::new(8);
/// let out: Vec<f32> = [1.0, 2.0, 3.0, 4.0]
///     .iter()
///     .map(|&x| line.process_sample(x, 2))
///     .collect();
/// assert_eq!(out, [0.0, 0.0, 1.0, 2.0]);
/// ```
pub struct DelayLine {
    buf: Vec<f32>,
    write: usize,
}

impl DelayLine {
    /// `max_delay` is the largest delay, in samples, that `process_sample` will honour.
    pub fn new(max_delay: usize) -> Self {
        Self {
            buf: vec![0.0; max_delay.max(1)],
            write: 0,
        }
    }

    /// The largest delay in samples (at least 1).
    pub fn max_delay(&self) -> usize {
        self.buf.len()
    }

    /// Fills the line with silence.
    pub fn reset(&mut self) {
        self.buf.fill(0.0);
        self.write = 0;
    }

    #[inline]
    /// Writes `input` and returns the sample written `delay` samples ago.
    /// `delay` is clamped to [`max_delay`](Self::max_delay); 0 returns `input`.
    /// A non-finite `input` is stored as `0.0`. Does not allocate.
    pub fn process_sample(&mut self, input: f32, delay: usize) -> f32 {
        let sample = if input.is_finite() { input } else { 0.0 };
        let output = self.read(sample, delay.min(self.buf.len()));
        self.store(sample);
        output
    }

    /// The sample `delay` before `sample`, which is not stored yet. `delay` is at most the length.
    #[inline]
    fn read(&self, sample: f32, delay: usize) -> f32 {
        if delay == 0 {
            return sample;
        }
        let length = self.buf.len();
        self.buf[(self.write + length - delay) % length]
    }

    #[inline]
    fn store(&mut self, sample: f32) {
        self.buf[self.write] = sample;
        self.write = (self.write + 1) % self.buf.len();
    }
}

/// A delay of a whole number of samples that crossfades to a new time, for one
/// channel: the dry path of a plugin whose latency changes while audio runs.
///
/// During the fade both delays are heard, which is a short comb filter and no
/// click. A delay set during a fade waits for its end; of several, the last one
/// counts. Before the first sample, and after [`reset`](Self::reset), a new
/// delay applies at once.
///
/// [`new`](Self::new) allocates; nothing after it does.
///
/// # Example
///
/// ```
/// use openplugin_dsp::CrossfadeDelay;
///
/// // One for each channel, 10 ms of fade.
/// let mut dry = CrossfadeDelay::new(4_096, 48_000.0, 10.0);
/// dry.set_delay(64);
/// let mut block = vec![1.0f32; 256];
/// dry.process(&mut block);
/// assert_eq!((block[63], block[64]), (0.0, 1.0));
///
/// dry.set_delay(1_024); // the latency changed: 480 samples of fade
/// dry.process(&mut block);
/// ```
#[derive(Clone, Debug)]
pub struct CrossfadeDelay {
    line: DelayLine,
    /// The delay that is heard, and the one a fade starts from.
    now: usize,
    from: usize,
    wanted: usize,
    fade: usize,
    /// Samples of the fade still to come; 0 when only `now` is heard.
    left: usize,
    /// No sample has been played since `new` or `reset`.
    fresh: bool,
}

impl CrossfadeDelay {
    /// `max_delay` is the largest delay in samples, `fade_ms` the length of a
    /// crossfade. With a fade of 0, or one that is negative or not finite, a
    /// new delay applies at once. Allocates.
    pub fn new(max_delay: usize, sample_rate: f32, fade_ms: f32) -> Self {
        let ms = if fade_ms.is_finite() { fade_ms.max(0.0) } else { 0.0 };
        let fade = (f64::from(ms) * 0.001 * f64::from(crate::rate::effective_rate(sample_rate))).round() as usize;
        Self { line: DelayLine::new(max_delay), now: 0, from: 0, wanted: 0, fade, left: 0, fresh: true }
    }

    /// The largest delay in samples (at least 1).
    pub fn max_delay(&self) -> usize {
        self.line.max_delay()
    }

    /// The delay to go to, in samples, clamped to [`max_delay`](Self::max_delay).
    pub fn set_delay(&mut self, samples: usize) {
        self.wanted = samples.min(self.max_delay());
        if self.fresh {
            self.now = self.wanted;
        }
    }

    /// The delay asked for last, which a fade may not have reached yet.
    pub fn delay(&self) -> usize {
        self.wanted
    }

    /// Delays `samples` in place. A non-finite sample counts as `0.0`.
    pub fn process(&mut self, samples: &mut [f32]) {
        for x in samples {
            self.fresh = false;
            if self.left == 0 && self.now != self.wanted {
                (self.from, self.now, self.left) = (self.now, self.wanted, self.fade);
            }
            let input = if x.is_finite() { *x } else { 0.0 };
            let new = self.line.read(input, self.now);
            *x = if self.left == 0 {
                new
            } else {
                self.left -= 1;
                let blend = 1.0 - self.left as f32 / self.fade as f32;
                self.line.read(input, self.from) * (1.0 - blend) + new * blend
            };
            self.line.store(input);
        }
    }

    /// Fills the line with silence and ends a fade. The next delay applies at once.
    pub fn reset(&mut self) {
        self.line.reset();
        (self.now, self.left, self.fresh) = (self.wanted, 0, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn impulse_lands_on_the_requested_delay() {
        let mut delay = DelayLine::new(64);
        assert_eq!(delay.process_sample(1.0, 0), 1.0);
        delay.reset();
        let mut response = Vec::new();
        response.push(delay.process_sample(1.0, 4));
        for _ in 0..8 {
            response.push(delay.process_sample(0.0, 4));
        }
        assert_eq!(response.iter().position(|sample| *sample == 1.0), Some(4));
        delay.reset();
        assert_eq!(delay.process_sample(0.5, 4), 0.0);
    }

    /// Numbers with no pattern, between -1 and 1.
    fn noise(frames: usize) -> Vec<f32> {
        let mut state = 0x5eed_u64;
        let mut next = || {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (state >> 40) as f32 / (1u64 << 23) as f32 - 1.0
        };
        (0..frames).map(|_| next()).collect()
    }

    fn bits(x: &[f32]) -> Vec<u32> {
        x.iter().map(|v| v.to_bits()).collect()
    }

    fn played(line: &mut CrossfadeDelay, x: &[f32]) -> Vec<f32> {
        let mut out = x.to_vec();
        line.process(&mut out);
        out
    }

    /// `x`, `delay` samples late.
    fn late(x: &[f32], delay: usize) -> Vec<f32> {
        (0..x.len()).map(|i| if i < delay { 0.0 } else { x[i - delay] }).collect()
    }

    fn largest_step(x: &[f32]) -> f32 {
        x.windows(2).fold(0.0, |m, w| m.max((w[1] - w[0]).abs()))
    }

    #[test]
    fn a_constant_delay_is_a_delay_line() {
        let mut x = noise(2_000);
        x[700] = f32::NAN;
        x[701] = f32::INFINITY;
        x[702] = -0.0;
        for delay in [0, 1, 37, 299, 300, 5_000] {
            let mut line = DelayLine::new(300);
            let expected: Vec<f32> = x.iter().map(|&v| line.process_sample(v, delay)).collect();
            let mut fading = CrossfadeDelay::new(300, 48_000.0, 10.0);
            fading.set_delay(delay);
            assert_eq!(fading.delay(), delay.min(300));
            assert_eq!(bits(&played(&mut fading, &x)), bits(&expected), "delay {delay}");
        }
        // A finite input passes a delay of 0 as it is, the largest values included.
        let x = [f32::MAX, -f32::MAX, 1.0e-40, -0.0];
        assert_eq!(bits(&played(&mut CrossfadeDelay::new(8, 48_000.0, 10.0), &x)), bits(&x));
    }

    #[test]
    fn a_change_is_a_straight_blend_and_the_next_one_waits_for_it() {
        // 480 samples of fade.
        let x = noise(4_000);
        let mut line = CrossfadeDelay::new(300, 48_000.0, 10.0);
        line.set_delay(20);
        let mut out = played(&mut line, &x[..1_000]);
        line.set_delay(250);
        out.extend(played(&mut line, &x[1_000..1_100]));
        line.set_delay(3); // replaced before its turn comes
        line.set_delay(90);
        assert_eq!(line.delay(), 90);
        out.extend(played(&mut line, &x[1_100..]));

        let (a, b, c) = (late(&x, 20), late(&x, 250), late(&x, 90));
        for i in 0..x.len() {
            let expected = match i {
                0..1_000 => a[i],
                1_000..1_480 => a[i] + (b[i] - a[i]) * (i - 999) as f32 / 480.0,
                1_480..1_960 => b[i] + (c[i] - b[i]) * (i - 1_479) as f32 / 480.0,
                _ => c[i],
            };
            assert!((out[i] - expected).abs() < 1.0e-6, "sample {i}: {} instead of {expected}", out[i]);
        }
    }

    #[test]
    fn a_change_makes_no_step() {
        // 100 Hz at a crest: 240 samples are half a cycle, the largest step there is.
        let x: Vec<f32> = (0..9_600).map(|i| (std::f32::consts::TAU * (i % 480) as f32 / 480.0).cos()).collect();
        let mut line = CrossfadeDelay::new(240, 48_000.0, 10.0);
        let mut out = played(&mut line, &x[..4_800]);
        line.set_delay(240);
        out.extend(played(&mut line, &x[4_800..]));
        assert!(largest_step(&out) <= 0.0131 + 2.0 / 480.0, "{}", largest_step(&out));

        let mut hard = DelayLine::new(240);
        let jump: Vec<f32> = x.iter().enumerate().map(|(i, &v)| hard.process_sample(v, if i < 4_800 { 0 } else { 240 })).collect();
        assert!(largest_step(&jump) > 1.9);
    }

    #[test]
    fn block_sizes_do_not_matter() {
        let x = noise(6_000);
        let run = |sizes: &[usize]| {
            let mut line = CrossfadeDelay::new(500, 44_100.0, 7.0);
            let mut out = x.clone();
            let (mut at, mut sizes) = (0, sizes.iter().cycle());
            for (end, delay) in [(1_000, 100), (1_200, 400), (3_333, 0), (6_000, 500)] {
                line.set_delay(delay);
                while at < end {
                    let n = (*sizes.next().unwrap()).min(end - at);
                    line.process(&mut out[at..at + n]);
                    at += n;
                }
            }
            bits(&out)
        };
        assert_eq!(run(&[1]), run(&[1, 64, 7, 0, 512, 33]));
    }

    #[test]
    fn a_reset_is_silence_and_ends_the_fade() {
        let x = noise(1_000);
        let mut line = CrossfadeDelay::new(300, 48_000.0, 10.0);
        line.set_delay(20);
        played(&mut line, &x);
        line.set_delay(200);
        played(&mut line, &x[..100]);
        line.reset();
        assert_eq!(bits(&played(&mut line, &x)), bits(&late(&x, 200)));
    }

    #[test]
    fn without_a_fade_the_delay_changes_at_once() {
        let x = noise(1_000);
        for fade in [0.0, -5.0, f32::NAN, f32::INFINITY] {
            let mut line = CrossfadeDelay::new(300, 48_000.0, fade);
            let mut out = played(&mut line, &x[..500]);
            line.set_delay(100);
            out.extend(played(&mut line, &x[500..]));
            let expected = [&x[..500], &late(&x, 100)[500..]].concat();
            assert_eq!(bits(&out), bits(&expected), "a fade of {fade} ms");
        }
    }
}
