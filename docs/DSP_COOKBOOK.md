# DSP cookbook

Short recipes for using the building blocks in `openplugin-dsp` inside a plugin. Each recipe is written to be pasted into a `Plugin` implementation: set up in `prepare`, keep the work in `process`, and allocate nothing in the audio path. Every block is written from textbooks and papers, and its module documentation names the source.

## Dither

Dither is the last stage of a plugin. Everything before it runs in floating point; dither is the one step that turns the float signal into a shorter word, so nothing that follows may change the signal's level or add gain. Use it when the host is going to write 16 bit (or any fixed word) from your output, or when the plugin's job is a deliberate bit-crusher.

```rust
use openplugin_dsp::{Dither, DitherKind, NoiseShaping};

struct MyPlugin {
    // ... the rest of the plugin ...
    dither: Dither,
}

impl MyPlugin {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        // Allocates here, never in process. The seed makes renders repeatable.
        self.dither = Dither::new(channels, sample_rate, 16, 0x5EED);
        self.dither.set_kind(DitherKind::Tpdf);
        self.dither.set_shaping(NoiseShaping::Perceptual);
    }

    fn reset(&mut self) {
        self.dither.reset();
    }

    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        // ... all other processing first ...
        for (channel, buf) in io.iter_mut().enumerate() {
            self.dither.process(channel, &mut buf[..frames]);
        }
    }
}
```

Choices:

- `DitherKind::Tpdf` is the default and the right answer for output. `Rpdf` is cheaper in noise (total error power one third lower) but leaves noise that follows the signal level. `None` only rounds, and exists to show what dither prevents.
- `NoiseShaping::None` keeps flat noise at `Δ²/4` (`Δ = 2^(1-bits)`). `FirstOrder` pushes noise up in frequency. `Perceptual` is an order 9 curve designed at the session rate from the threshold of hearing; it puts a dip of about 18 dB around 3.5 kHz and raises the noise above 10 kHz. Total noise power rises, so use it only when the target is 16 bit or shorter and the audience is listeners. At a high host rate the shaped noise sits mostly above the audible band.
- Silence stays silent: after `set_blank_after` samples (default 4096) of exact `0.0` the output is exact zero, and the dither resumes on the first non-zero sample.
- To write integers yourself use `process_i16`, `process_i24` or `process_i32`, which dither and convert in one pass. A plugin whose host is float should not dither at all unless it is a deliberate effect.

## Convolution

`openplugin_dsp::partitioned` plays impulses of seconds (reverbs, cabinets, rooms) with no added latency. `BlockConvolver` stays for kernels of up to 1024 taps ([CONVOLVE.md](CONVOLVE.md)).

### What you get

- `ConvolverConfig`: layout, stage sizes and the longest impulse. It fixes every buffer size, so it is chosen at prepare time.
- `LongConvolver`: the running state (input history, frequency-domain delay lines). `build()` allocates; `process_mono`, `process_stereo` and `process` do not.
- `ConvolutionIr`: the prepared impulse, one FFT per partition. `build_ir()` allocates and does the heavy work, so run it on a worker thread. It is `Send`.
- Layouts: `Mono` (one impulse), `Stereo` (two impulses, `[left, right]`, channels independent), `TrueStereo` (four impulses `[LL, LR, RL, RR]`; `XY` is from input `X` to output `Y`, so `out_L = in_L*LL + in_R*RL`).
- Latency is 0. `Plugin::latency` returns 0 for this block.

### How it is cut up

The first `N1` taps run in direct form on every sample. The rest is cut into partitions, small first. With the default stage sizes `[64, 512, 4096]`:

| taps | partition size | FFT size |
|---|---|---|
| 0 to 63 | direct form | none |
| 64 to 511 | 64 | 128 |
| 512 to 4095 | 512 | 1024 |
| 4096 to the end | 4096 | 8192 |

`ConvolverConfig::uniform(layout, 64, max_len)` is the single-size version. Measured on an Apple Silicon laptop (release build, `tests/long_convolution_bench.rs`, mono, 3 s impulse at 48 kHz, host block 64): 4 us per block on average (0.3 % of the 1333 us budget) against 67 us for the uniform scheme, with the worst block at 60 us. A 10 s impulse at 192 kHz costs 16 us per 64-sample block on average (5 % of the budget), worst block 110 us. True stereo costs about three times the mono figure.

Everything runs on the audio thread. The large partitions do their transforms once per 4096 samples, so one block in 64 costs more than the rest (the multiply-adds are spread over the preceding block, the transforms are not). The worst block is therefore many times the average, about 15 times in the 48 kHz case above, but still 4.5 % of its deadline. If a very long impulse at 192 kHz makes the worst block too high for you, use a smaller last size (`with_stages(&[64, 512, 2048])`). Offloading the large stages to a background thread is not done here.

### A reverb plugin

The parameter plane and the audio thread never touch the impulse data directly. The UI thread picks a file, a `Loader` job decodes and transforms it, and `process` swaps the result in.

```rust
use openplugin_core::worker::{loader, Loader, Slot};
use openplugin_dsp::partitioned::{ConvolutionIr, ConvolverConfig, Layout, LongConvolver};

const MAX_TAPS: usize = 6 * 48_000; // six seconds at 48 kHz

struct Reverb {
    config: ConvolverConfig,
    convolver: LongConvolver,
    ir: Slot<ConvolutionIr>,
    loader: Loader<ConvolutionIr>,
}

impl Reverb {
    /// Prepare time. Allocates.
    fn new() -> Self {
        let config = ConvolverConfig::new(Layout::Stereo, MAX_TAPS);
        let convolver = config.build().unwrap();
        // Until a file is loaded the plugin passes audio through (a unit impulse).
        let unit = config.build_ir(&[&[1.0], &[1.0]]).unwrap();
        let (loader, ir) = loader(unit, 2);
        Self { config, convolver, ir, loader }
    }

    /// UI thread: a new impulse arrived (decoded already, left and right).
    fn load(&mut self, left: Vec<f32>, right: Vec<f32>) {
        let config = self.config.clone();
        // The FFTs run on the worker thread. Err means too many jobs are queued.
        let _ = self.loader.submit(move || {
            config.build_ir(&[&left, &right]).expect("impulse within max_len")
        });
    }

    /// Audio thread. No allocation, no lock.
    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        self.ir.poll(); // swaps in a finished impulse, if any
        self.convolver.process_stereo(self.ir.get(), left, right);
    }
}
```

Notes for a real plugin:

- Impulses longer than `MAX_TAPS` are refused by `build_ir` (`ConvolveError::TooLong`). Trim them in the job, or size `MAX_TAPS` from the longest file you ship.
- Memory is about 16 bytes per tap per impulse in the `ConvolutionIr`, plus the same order again in the convolver's delay lines. A 10 s stereo impulse at 192 kHz is about 60 MB of impulse data.
- Swapping an impulse keeps the input history, so there is no gap. The output of the block that crosses the swap mixes old and new partitions. Fade the wet signal for a few milliseconds if that is audible.
- After a transport stop, call `convolver.reset()` (it does not allocate) so the old tail does not play.
- A sample rate change needs a new impulse: resample it with `plan_rate`/`effective_rate` and call `load` again.
- Input NaN and infinity are replaced by zero inside the convolver, and denormals are flushed, so a bad block cannot leave a lasting artefact in the delay lines.
- For a dry/wet mix, keep the dry signal in your own buffer. The convolver processes in place and adds no latency, so no delay compensation is needed.

### Sources

Gardner, "Efficient convolution without input-output delay", JAES 43(3), 1995. Soo and Pang, "Multidelay block frequency domain adaptive filter", IEEE Trans. ASSP 38(2), 1990. Wefers, "Partitioned convolution algorithms for real-time auralization", 2015.

## Dynamics

Sources: D. Giannoulis, M. Massberg, J. D. Reiss, "Digital Dynamic Range Compressor Design - A Tutorial and Analysis", J. Audio Eng. Soc. 60(6), 2012 (envelope followers, gain computer, soft knee); Recommendation ITU-R BS.1770-4 Annex 2 (true peak).

The pieces, from small to large:

| Block | What it is |
| --- | --- |
| `Ballistics` | Attack / release / hold smoother for any scalar. `Topology::Branching` (classic) or `Decoupled`. |
| `EnvelopeFollower` | `Detection::Peak` or `Rms`, smoothed in `Domain::Linear` or `Domain::Log`; output in dB. |
| `GainComputer` | Static curve in dB: compressor, expander, gate; soft knee, ratio up to infinity, range, gate hysteresis. |
| `Dynamics` | Any number of channels, one linked detector, one gain for all of them; sidechain input and filter hook. |
| `Limiter` | Lookahead brickwall with a true-peak ceiling and a reported latency. |
| `TruePeak` | A 4x (BS.1770 structure) or 8x true-peak detector for one channel, accurate up to 0.4 fs. (The limiter has its own, longer detector.) |

Time constants are true time constants: after `attack_ms` a step has covered 63.2 % of its way (tested to 3 %).

### A stereo compressor

```rust
use openplugin_dsp::{Dynamics, DynamicsParams, Smoothing};

// prepare():
let mut comp = Dynamics::new(sample_rate);
comp.set_params(DynamicsParams {
    threshold_db: -18.0,
    ratio: 4.0,          // f32::INFINITY limits
    knee_db: 6.0,        // 0 = hard knee
    attack_ms: 10.0,
    release_ms: 120.0,
    makeup_db: 3.0,
    smoothing: Smoothing::Gain, // ballistics on the gain, in dB (the paper's "smooth" design)
    ..DynamicsParams::default()
});

// process(): left and right get the same gain, so the image does not move.
comp.process(&mut [left, right]);          // left, right: &mut [f32]
let gr = comp.gain_reduction_db();         // for a meter
```

`Link::Max` (default) follows the loudest channel; `Link::Average` follows the mean. The same `Dynamics` works for mono or 5.1/7.1: it keeps no per-channel state. For independent channels, use one `Dynamics` per channel.

Change settings between blocks with `set_params`. The ballistics state survives unless `mode`, `domain` or `smoothing` changes.

### A gate with hysteresis, hold and range

```rust
use openplugin_dsp::{Dynamics, DynamicsMode, DynamicsParams, Smoothing};

let mut gate = Dynamics::new(sample_rate);
gate.set_params(DynamicsParams {
    mode: DynamicsMode::Gate,
    threshold_db: -40.0,   // opens at -40 dB
    hysteresis_db: 6.0,    // and stays open down to -46 dB: no chatter
    range_db: 60.0,        // closed = -60 dB, not silence
    attack_ms: 0.5,        // opening
    hold_ms: 50.0,         // stays open this long after the level last exceeded the output
    release_ms: 120.0,     // closing
    knee_db: 0.0,
    smoothing: Smoothing::Gain,
    ..DynamicsParams::default()
});
```

`DynamicsMode::Expander` is the same with a finite `ratio`: below the threshold the output falls `ratio` dB per dB. In `Smoothing::Gain`, attack means "gain moving toward open" for an expander or gate and "toward more attenuation" for a compressor.

### Sidechain input and sidechain filter

An external key replaces the channels in the detector:

```rust
comp.process_sidechain(&mut [left, right], &[key_left, key_right]);
```

The filter hook is a closure called for every detector sample before it is rectified and linked. It receives the channel index so that each channel can have its own filter state. Plug in any `f32 -> f32` filter: a biquad, a state-variable filter, a crossover band, or your own.

```rust
// A 100 Hz high-pass so bass does not pump the compressor.
// `hp` is one filter per channel; use the crate's SVF / biquad, or any f32 -> f32.
comp.process_filtered(&mut [left, right], None, |ch, x| hp[ch].process(x));

// De-esser: band-pass the key, compress the full signal.
comp.process_filtered(&mut [left, right], None, |ch, x| band[ch].process(x));

// External key, filtered:
comp.process_filtered(&mut [left, right], Some(&[key_l, key_r]), |ch, x| hp[ch].process(x));
```

Only the detector hears the filtered signal; the audio is untouched. Zero-phase is not needed for a detector, but a filter that delays by many samples shifts when the compressor reacts.

Own channel loop? `Dynamics::next_gain(detector_sample)` takes the already-linked, filtered, rectified detector value and returns the linear gain.

### Peak versus RMS, and where to smooth

`detection: Detection::Rms` with `rms_ms` (10 to 50 ms is usual) reads the program level and reacts to loudness; `Peak` reacts to the crest and suits limiting-style jobs. `Smoothing::Level` smooths the detected level before the gain computer (this is what the older `Compressor` does); `Smoothing::Gain` smooths the gain in dB afterwards, which gives release times that do not depend on how far over the threshold the signal is. `Topology::Decoupled` makes attack and release independent of each other and the output never overshoots a peak.

### Static curve for a plot

```rust
use openplugin_dsp::{DynamicsMode, GainComputer};
let curve = GainComputer::new(DynamicsMode::Compressor, -20.0, 4.0, 6.0);
let out_db = curve.static_output_db(-10.0);   // -17.5 with a hard knee, a little higher with this knee
```

### A limiter with a true-peak ceiling

```rust
use openplugin_dsp::Limiter;

// prepare() -- allocates:
let mut limiter = Limiter::prepare(sample_rate, channels, 1.5 /* lookahead ms */, 80.0 /* release ms */);
limiter.set_ceiling_db(-1.0);                  // dBTP
let latency = limiter.latency_samples();       // return this from Plugin::latency

// process(): in place, any block length.
limiter.process(&mut [left, right]);
let gr = limiter.gain_reduction_db();
```

How it works: each frame, every channel is measured by a detector that evaluates three reconstruction filters and takes the largest reading (a Hann-windowed sinc of 48 samples each side at 8 points per sample with a sinusoidal fit of the crest between points, the 4x filter of `TruePeakMeter`, and the 12-tap BS.1770 structure of `TruePeak::new`). The largest value across channels sets one gain for all channels, a sliding minimum over the lookahead makes the gain arrive before the peak, and a moving average over the lookahead turns the corner into linear ramps, so the gain never clicks. The audio is delayed by the lookahead plus the detector's 48 samples (`latency_samples()`: 120 at 48 kHz with 1.5 ms; it was the lookahead plus 9 before the detector was replaced), and the gain recovers exponentially with the release time.

A hold for bass: the release starts right after each peak, so on a loud bass note the gain rises and falls in every half cycle, which is distortion. `Limiter::prepare_with_hold(sample_rate, channels, 1.5, 100.0, 10.0)` keeps the deepest reduction for the last argument in ms before the release starts; `set_hold_ms` changes it while audio runs, up to that value. The hold must cover half a cycle of the lowest note: 10 ms down to 50 Hz, 25 ms down to 20 Hz. Measured on a sine 6 dB over the ceiling, 1.5 ms lookahead, 100 ms release, 48 kHz (harmonics 2 to 20):

| Tone | No hold | 10 ms | 25 ms |
| --- | --- | --- | --- |
| 30 Hz | 3.45 % | 1.09 % | 0.00 % |
| 50 Hz | 2.18 % | 0.00 % | 0.00 % |
| 100 Hz | 1.11 % | 0.00 % | 0.00 % |

A longer release is no substitute: 0.29 % are left at 50 Hz with 1 s. The latency and the ceiling stay the same. The price is level: 0.2 to 0.8 dB more reduction on average with 10 ms, by the signal, and more than 2 dB with 50 ms on bursts of noise.

Why three filters: the true peak of material with energy near Nyquist depends on the reconstruction filter. On full-band white noise a 16-tap interpolator (the limiter's old detector) reads up to 2.6 dB lower than a 96-tap one, and the 24-tap filter of `TruePeakMeter` reads between 2.1 dB lower and 1.3 dB higher, interval by interval. That was the cause of the 1.7 dB excess this section used to report. A limiter can only promise its ceiling for named filters, so it names three and holds all of them.

The margin: a gain multiplied into the samples is not quite a gain on the reconstructed waveform (neighbouring samples carry slightly different gains), by an amount that grows with the speed of the gain and with the energy near Nyquist: measured up to 4.3 dB divided by the lookahead in samples, on white noise. In true-peak mode the limiter therefore aims `4.5 / lookahead samples` dB under the ceiling (0.06 dB at 1.5 ms and 48 kHz, 0.10 dB at 1 ms and 44.1 kHz, never more than 1 dB; `margin_db()` returns it). Material within that margin of the ceiling is turned down by up to that much.

What the ceiling means, measured in `tests/true_peak_ceiling.rs` at 44.1, 48, 96 and 192 kHz with ceilings of -1 and -6 dBFS, every signal 3.5 to 6 dB over full scale, 1.5 ms lookahead and 50 ms release. Two references read the output: a Hann-windowed sinc of 48 samples each side evaluated at 16 points per sample in f64, and `TruePeakMeter`. The figures are the worst case over the rates and ceilings, in dB relative to the ceiling (negative is under it):

| Signal | 16x reference | `TruePeakMeter` | 16x reference, old detector |
| --- | --- | --- | --- |
| full-band white noise | -0.011 | -0.031 | +1.914 |
| pink noise | -0.015 | -0.041 | +0.607 |
| hard square, 1 kHz | -0.022 | -0.158 | +0.109 |
| hard square, period 7 samples | -0.016 | -0.214 | +0.378 |
| sweep, 20 Hz to 0.499 fs | -0.016 | -0.016 | +0.012 |
| impulses (single, opposite pair, alternating run) | -0.013 | -0.016 | +0.620 |
| hard-clipped drum hits | -0.012 | -0.031 | +1.989 |
| fs/4 sine at 45 degrees | -0.016 | -0.031 | -0.003 |

With a 1 ms lookahead and a 20 ms release the worst case is -0.014 dB (it was +2.108 dB, on the drum hits). The test asserts at most +0.1 dB.

What it does not promise: a reconstruction filter that is none of the three can read full-band noise higher. On the limited white noise a Hann sinc of 24 samples each side reads 0.14 dB over the ceiling and one of 200 samples each side 0.42 dB over (the same test prints both; before the change they read 1.49 and 2.20 dB over). Material band-limited below about 0.45 fs reads the same on all of them. If you must satisfy an unknown meter on such material, set the ceiling lower. The short BS.1770 filter's pass band is not flat, so a plain sine can be held up to 0.11 dB under the ceiling.

Cost (Apple M1 Max, `tests/limiter_bench.rs`, noise into a -20 dB ceiling): 69 to 85 ns per sample and channel in true-peak mode (0.69 % of one core for stereo at 48 kHz, 2.8 % at 192 kHz), against 61 to 72 ns for the old detector measured in the same run, and 5 to 15 ns in sample-peak mode. The detector's three filters are symmetric, so their mirrored phases are computed from sums and differences of sample pairs: 420 multiply-adds per sample and channel in place of 792.

`set_true_peak(false)` limits sample peaks only, with no margin: about a tenth of the CPU, but intersample peaks (an fs/4 sine at 45 degrees is 3 dB over) pass through. The latency is the same in both modes.

Return the limiter's latency from `Plugin::latency`, and run a `SoftBypass` or `Delta` with the same figure so that bypass and the dry path line up.

### Using the pieces directly

```rust
use openplugin_dsp::{EnvelopeFollower, Detection, Domain};
let mut env = EnvelopeFollower::new(sample_rate);
env.set_detection(Detection::Rms);
env.set_domain(Domain::Log);
env.set_attack_ms(5.0);
env.set_release_ms(200.0);
let level_db = env.process(sample);       // smoothed level in dB
let raw_db = env.detect(sample);          // level before the ballistics (the RMS window still applies)
```

## Filters

Pick by what you need to do with the cutoff.

| Need | Use |
| --- | --- |
| Cutoff, resonance or gain moves while audio runs (envelopes, LFOs, a knob being dragged, per-sample modulation) | `Svf` |
| A static EQ band that must still match its analog curve near Nyquist (high bell, high shelf, low-pass at 18 kHz and 44.1 kHz) | `MatchedBiquad` |
| The classic RBJ cookbook EQ, unchanged | `Biquad` |
| Band split for multiband processing | `Crossover` (`LinkwitzRiley` for one split) |
| Steep, maximally flat low/high-pass (6 to 48 dB/octave) | `Butterworth` |
| Gentle 6 dB/octave tone control, smoothing | `OnePoleFilter` |
| Remove DC offset | `DcBlocker` |
| Phase shaping without changing magnitude | `Allpass1`, `Allpass2` |

All of them process `f32` and keep `f64` state. Parameter setters are
`configure` (SVF, matched) or `set` (the rest); a NaN or infinite parameter is
ignored and the previous setting kept, out-of-range values are clamped.

### State-variable filter (modulation-safe)

`Svf` is the zero-delay-feedback trapezoidal SVF (Zavalishin, *The Art of VA
Filter Design*; Simper's Cytomic technical paper). Modes: `LowPass`,
`HighPass`, `BandPass` (0 dB peak), `Notch`, `Peak`, `AllPass`, `Bell`,
`LowShelf`, `HighShelf`. It is the bilinear transform of the analog prototype,
pre-warped so the corner lands on `freq`, and the coefficients may change on
every sample.

```rust
use openplugin_dsp::{Svf, SvfMode};

let mut filter = Svf::new();
for x in block.iter_mut() {
    // cutoff follows a smoothed parameter, every sample
    filter.configure(SvfMode::LowPass, sample_rate, smoothed_cutoff.next_value(target), q, 0.0);
    *x = filter.process_sample(*x);
}
```

`process_split` returns `(low, band, high)` at once; they add up to the input.
Proven in `crates/openplugin-dsp/tests/filters.rs`: the response of every mode
equals the pre-warped analog prototype to 0.004 dB (44.1k, 48k, 96k, 192k, 8k),
stays within 0.5 dB of the raw prototype up to fs/16, and 6 seconds of noise
through per-sample random cutoff, Q and gain changes stays finite (peak
output 39 for unit noise at Q up to 20).

### Analog-matched biquad (no cramping)

`MatchedBiquad` follows Vicanek, *Matched Second Order Digital Filters* (2016):
impulse-invariant poles and a numerator fitted to the analog magnitude at DC,
`f0` and Nyquist. The parameters mean the same as for `Biquad`, so it drops in:

```rust
use openplugin_dsp::{MatchedBiquad, MatchedKind};

let mut bell = MatchedBiquad::new();
bell.configure(MatchedKind::Peaking, sample_rate, 15_000.0, 1.0, 9.0);
```

What it buys (measured, worst dB error against the analog prototype where that
is above -12 dB; the RBJ figure is the same measurement on `Biquad`):

| Shape | `f0` up to | Matched | RBJ |
| --- | --- | --- | --- |
| Peaking | 0.4 fs, Q 0.5 to 8 | 4.7 dB (mostly under 2.5 dB) | up to 11 dB |
| Low-pass | 0.4 fs, Q 0.5 to 8 | 1.2 dB | stops at a zero at Nyquist, over 100 dB error |
| High-pass, Q 0.5 to 0.707 | 0.4 fs | 2.1 dB | up to 15 dB |
| Shelves, Q up to 0.707 | 0.25 fs | 1.7 dB | up to 2.6 dB |
| Band-pass, Q 2 to 8 | 0.1 fs | under 2 dB | similar |
| Notch | 0.1 fs | under 1.2 dB, exact null at `f0` | similar |

Limits, stated plainly: the band-pass is zero at DC and Nyquist like any
`[b0, 0, -b0]` form, high-Q high-passes with `f0` near 0.4 fs are no better
than RBJ, bells and shelves with `f0` at 0.45 fs or above can be several dB
off (the module documentation has the numbers), and the filter is a
direct-form biquad, so it is not the one to modulate every sample (a runaway
beyond +-1e6 resets it). The
curve depends only on `f0 / fs`, so the same figures hold at every rate.
`magnitude_at(rate, hz)` evaluates the curve from the coefficients, handy for
an on-screen response plot.

### Butterworth, one-pole, DC blocker, all-pass

```rust
use openplugin_dsp::{Butterworth, ButterworthKind, DcBlocker};

let mut hp = Butterworth::new();
hp.set(ButterworthKind::HighPass, 4, sample_rate, 80.0); // order 1..=8
let mut dc = DcBlocker::new(sample_rate, 20.0);
```

Odd orders add one `OnePoleFilter`; each pair of poles is an `Svf` section
with the Butterworth Q, so the cutoff can be moved at any time. Measured
against `1/sqrt(1 + W^(2N))` (W the pre-warped frequency ratio): within 0.2 %
for orders 1 to 8, exactly -3.01 dB at the cutoff. `DcBlocker` is a bilinear
first-order high-pass (-3 dB at its corner, 20 Hz by default) and removes a
constant 0.7 to under 1e-6 within four seconds. `Allpass1` (-90 degrees at
`freq`) and `Allpass2` (-180 degrees, sharper with Q) are unity gain to
0.1 %.

### Crossovers (Linkwitz-Riley)

```rust
use openplugin_dsp::{Crossover, LrOrder};

let mut xo = Crossover::new(LrOrder::Lr4, 3, sample_rate, &[200.0, 3_000.0]);
let [low, mid, high, _] = xo.process_sample(x);
// later, per block or per sample:
xo.set_frequencies(sample_rate, &[250.0, 3_000.0]);
```

`LrOrder::{Lr2, Lr4, Lr8}` (12, 24, 48 dB/octave); 2, 3 or 4 bands, frequencies
ascending. The bands add up to an all-pass of the input, so the magnitude of
the sum is flat. A band below a later split passes through that split's
all-pass (its own low plus high) so the phase matches the bands above. Measured:
the sum is within 0.01 dB from 20 Hz to 20 kHz for every order and band count at
44.1k, 48k, 96k and 192k, and two-band edges sit at -6.02 dB.

Two things to know. An LR2 high band is polarity-inverted (`low - high` is the
all-pass; `low + high` has a null at the crossover), so sum LR2 bands as the
module returns them. Multiband processing between split and sum should treat
each band as a separate path; the group delay differs per band by design, which
is what the all-pass compensation equalises.

### Robustness rules every filter here follows

- A NaN or infinite input sample is treated as `0.0` and never reaches the
  state, so one bad sample from a host cannot lock a filter up. The filter then
  behaves exactly as if it had been given silence for that sample (tested).
- A result outside the `f32` range (only from enormous finite input) resets the
  state and outputs `0.0`.
- State and output below 1e-30 are flushed to zero: tails reach exactly zero
  and never become subnormal (tested over 1 000 000 samples).
- Nothing allocates, including the `configure`/`set` calls
  (`crates/openplugin-dsp/tests/filters_no_alloc.rs` counts allocations with a
  global allocator while every filter runs and is modulated).

## Spectral

Three pieces: windows with known gain and bandwidth (`WindowKind`), an STFT frame processor with overlap-add (`Stft`), and a lock-free spectrum feed for an editor (`SpectrumAnalyzer`, `spectrum_feed`). Sources: Harris, "On the use of windows for harmonic analysis with the DFT" (Proc. IEEE, 1978) for the windows; Allen (1977) and Griffin and Lim (1984) for analysis, modification and weighted overlap-add; Boehm (2012) for the seqlock.

A spectral effect that zeroes every bin above 5 kHz, with its latency reported to the host:

```rust
use openplugin_dsp::{Complex, Stft, StftConfig};

struct Lowpass {
    stft: Stft,          // built in prepare, never in process
    cutoff_bin: usize,
}

impl Lowpass {
    fn prepare(sample_rate: f32, channels: usize) -> Self {
        let stft = Stft::new(channels, StftConfig::hann(2048)).unwrap(); // hop 512, exact COLA
        Self { cutoff_bin: (5000.0 * 2048.0 / sample_rate) as usize, stft }
    }
}

impl Plugin for Lowpass {
    fn latency(&self) -> u32 {
        self.stft.latency() as u32 // 2048 samples
    }

    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        let cut = self.cutoff_bin;
        for (ch, buf) in io.iter_mut().enumerate() {
            let mut zero_above = |_: usize, bins: &mut [Complex<f32>]| {
                for b in &mut bins[cut..] {
                    *b = Complex::new(0.0, 0.0);
                }
            };
            self.stft.process_in_place(ch, &mut buf[..frames], &mut zero_above);
        }
    }
}
```

Choices:

- Pick the window and hop so that `analysis * synthesis` sums to a constant. `StftConfig::hann` (Hann analysis, rectangular synthesis, hop a quarter of the frame) is exact. Periodic Hann and Hamming are exact at any hop of at most half the frame, four-term Blackman-Harris at a quarter or less, square-root Hann on both sides at half. `check_ola(frame, hop, analysis, synthesis)` returns the ripple (`(max - min) / mean` of the summed product over one hop); `Stft::ola_error()` reports it for what you built. A bad pair (Hann at hop 3/4 of the frame, Blackman-Harris at half, any Kaiser) shows a ripple above 1e-2 and the output is amplitude modulated at the hop rate. `Stft` divides by the mean, so the gain is one, but it cannot remove ripple.
- Latency is `frame` samples whatever the host block size, including 1. Report it with `Plugin::latency` and give a bypass the same delay (`SoftBypass`). A smaller hop costs more FFTs, not more latency; a smaller frame costs resolution.
- The callback sees bins `0..=frame/2`, bin `k` at `k * sample_rate / frame`, and the conjugate half is rebuilt for you. Changing a bin's magnitude without care for its neighbours leaves time-domain aliasing in the result; smooth gain curves, and keep fades short compared to the frame.
- The transform is a complex FFT of the real frame (not half-length real packing), so cost is that of a `frame`-point complex transform and its inverse per hop and channel. Bin phase is relative to the oldest sample of the frame.
- Analysing instead of processing: `SpectrumAnalyzer::new` returns the analyser and a `SpectrumReader`. Feed the analyser from `process`; it publishes a frame every hop. Level is calibrated: a full-scale sine centred on a bin reads 0 dB, whatever the window. A tone between bins reads low by the window's scalloping loss (Hann up to 1.4 dB); flat-top reads within 0.05 dB, at the price of a main lobe about four bins wide. Use Hann or Blackman-Harris for a general display and flat-top to read a level.
- The editor, on its own thread, calls `reader.read(&mut mags, &mut peaks)` on each paint. It returns the frame number, or `None` before the first frame or if the writer overtook the read 64 times; skip that paint. `log_frequency_bins` turns the linear bins into display columns on a logarithmic axis between two frequencies (a column that spans several bins shows their maximum). Smoothing is `average_ms`; the peak trace holds `peak_hold_ms` then falls at `peak_fall_db_per_s`.
- The audio side never waits for the editor: `publish` is relaxed stores between two sequence updates. A reader costs nothing to the audio thread, and any number can exist (`SpectrumReader` is `Clone`).

## Modulation and delay

Chorus, flanger and phaser are a delay line or a string of allpass filters whose time or break frequency is moved by a low-frequency oscillator. The blocks are `ModDelay` (the fractional delay line), `Lfo`, `Chorus`, `Flanger` and `Phaser`. Each allocates in `new` or `prepare` only, takes the real sample rate, treats a non-finite input sample as `0.0`, flushes values below `1e-30` and clamps every parameter, so a bad value from a host cannot panic or leave NaN in the state.

```rust
use openplugin_core::Transport;
use openplugin_dsp::{Chorus, Feel, LfoRate, LfoShape, NoteDivision};

struct MyChorus {
    chorus: Chorus,
}

impl MyChorus {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.chorus.prepare(channels, sample_rate); // allocates here, nowhere else
        self.chorus.set_voices(4);
        self.chorus.set_delay_ms(18.0);
        self.chorus.set_depth_ms(3.0);
        self.chorus.set_mix(0.5);
        self.chorus.set_shape(LfoShape::Sine);
        // Free-running at 0.8 Hz, or one cycle per dotted quarter note:
        self.chorus.set_rate(LfoRate::Sync(NoteDivision::new(4, Feel::Dotted)));
    }

    fn set_transport(&mut self, transport: &Transport) {
        self.chorus.set_transport(transport); // once per block, before process
    }

    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        for (channel, buf) in io.iter_mut().enumerate() {
            self.chorus.process(channel, &mut buf[..frames]);
        }
    }
}
```

`Flanger::new(channels, fs)` and `Phaser::new(channels, fs)` have the same shape: `prepare`, setters, `set_transport`, `process(channel, block)`. Stereo (or wider) is one object with one state per channel, and the LFOs of later channels are offset by up to half a cycle (`set_stereo_spread`).

### Fractional delay

A delay that is not a whole number of samples needs an interpolator. `ModDelay::new(sample_rate, max_delay_ms, Interpolation::...)` sizes the buffer once; `process(x, delay_samples)` takes a delay that may change on every sample. Delay 0 is the sample just written, and each interpolator has a smallest delay (`min_delay()`): linear 0, Hermite 1, Lagrange order `N` `max(N/2 - 0.5, 0)`, Thiran order `N` `N - 0.5`. A request outside `[min_delay, max_delay]` (or NaN) is clamped.

The kinds follow Laakso, Valimaki, Karjalainen and Laine, "Splitting the Unit Delay", IEEE Signal Processing Magazine 13(1), 1996:

| Kind | Cost | What it does well | Where it falls short |
| --- | --- | --- | --- |
| `Linear` | 2 taps | cheapest | low-pass that gets deep at fraction 0.5 (-3 dB at fs/4) |
| `Hermite` | 4 taps | magnitude much flatter than linear (-1.1 dB at fs/4, fraction 0.5), smooth under a sweep | delay is exactly linear's: accurate at low frequency only |
| `Lagrange(N)` | `N+1` taps | delay accurate to high order at low frequency, exact at DC | magnitude falls toward Nyquist |
| `Thiran(N)` | recursive | magnitude exactly 1, delay exact at DC to order `N` | stateful: only for fixed or slowly changing delay |

Measured delay error (phase delay minus the requested delay, in samples, for a delay of 12.25), from the coefficient theory, which the tests also check against the impulse response of a running `ModDelay` to better than 2e-4 samples:

| Kind | 0.05 pi (1.2 kHz at 48 kHz) | 0.1 pi (2.4 kHz) | 0.25 pi (6 kHz) | 0.5 pi (12 kHz) |
| --- | --- | --- | --- | --- |
| Linear / Hermite | -0.00039 | -0.00155 | -0.01002 | -0.04517 |
| Lagrange 3 | -0.00000 | -0.00003 | -0.00123 | -0.01780 |
| Lagrange 5 | -0.00000 | -0.00000 | -0.00016 | -0.00770 |
| Thiran 1 | -0.00144 | -0.00571 | -0.03339 | -0.10911 |
| Thiran 2 | -0.00001 | -0.00013 | -0.00457 | -0.05121 |
| Thiran 3 | -0.00000 | -0.00000 | -0.00063 | -0.02454 |

`phase_delay`, `group_delay` and `Interpolation::frequency_response` give these numbers for any delay and frequency, so a plugin can show them or pick a kind by its own tolerance (`OPENPLUGIN_TABLE=1 cargo test -p openplugin-dsp --test modulation print_error_table -- --nocapture` prints the full table).

For a swept delay (chorus, flanger, vibrato) use Hermite or Lagrange 3. A sine of 1 kHz through a delay swept 5 ms deep at 2 Hz has a largest sample-to-sample step of 0.1390 against a bound of 0.1433 (the tone's slope times one plus the delay's slope), for linear, Hermite and both Lagrange orders: no click. A Thiran filter keeps state that depends on its coefficients, so it stays clean only while the delay moves inside one integer interval (0.1308 against 0.1440 in the test); across integer crossings it jumps (0.2988) and `Chorus` and `Flanger` replace it with Hermite. Use Thiran for tuning a waveguide or a comb to an exact pitch.

A jump in a delay *parameter* is a different problem from a sweep: `Glide` is a one-pole smoother for a delay in samples. A 100 to 600 sample jump on a 500 Hz tone gives a step of 1.06 without it and 0.066 with a 20 ms glide.

### LFO and the host transport

`Lfo` has sine, triangle, saw, square, sample-and-hold and smoothed random shapes, all bipolar and starting at phase 0. `next()` returns the value then advances; `phase_offset` shifts it without disturbing the lock. The random shapes are a function of the cycle number (`splitmix64` of seed and cycle), so a given cycle always gives the same value.

`LfoRate::Hz(f)` free-runs. `LfoRate::Sync(NoteDivision::new(8, Feel::Dotted))` is one cycle per dotted eighth; `LfoRate::Quarters(8.0)` is one cycle per two 4/4 bars. A synced LFO is locked to `Transport::quarter_notes`: call `set_transport` once per block and, while the host plays, the LFO position becomes `quarter_notes / quarters_per_cycle`. It is a function of musical position, not a counter, so a loop, a locate or a tempo change leaves it exactly where the host says, with no drift to correct. Between blocks it advances at `tempo / 60 / length` per second. While the host is stopped it keeps running at the last good tempo and re-locks on play. Tempo 0 (the `Transport` default), NaN or a non-finite position are ignored.

Measured: 400 blocks of 512 samples at 44.1 kHz with a one-quarter-note sine, including a loop back to 0, a locate to quarter note 1234.37 and tempo changes (120, 97.5, 211 BPM): the largest difference between the LFO and `sin(2 pi * host_position)` is 6e-8. A synced random LFO reaches the same value by two different routes (a jump, versus playing there).

### Flanger and chorus

The flanger is a comb filter: `|1 + g e^{-j w d}|` has notches at odd multiples of `fs / (2 d)`; with `d = 48` samples at 48 kHz the tests find them at 500, 1500, 2500 Hz and so on, with depths below -80 dB, and 1.0000 at the peaks. `mix` runs from -1 to 1 and the deepest comb is at +-0.5; a negative mix inverts the wet path and puts a notch at DC. Feedback adds peaks (the loop delay equals the direct delay exactly). `set_through_zero(true)` delays the dry path by `delay_ms` (the plugin must report `latency_samples()`) so the swept path can cross it; with negative mix the two cancel at the crossing: the test sweeps a 90 Hz tone and the output energy falls to 0.0014 of the input's at the crossing.

The chorus sweeps up to eight voices, spaced evenly in LFO phase, and divides the wet sum by the square root of the count. The pitch shift of a swept delay is the slope of the delay: a 1 ms deep sweep at 1 Hz moves a 2 kHz tone by +-12.6 Hz (the theory is 12.57 Hz).

### Phaser

Each stage is the first-order allpass `(a + z^-1) / (1 + a z^-1)`, `a = (tan(pi f / fs) - 1) / (tan(pi f / fs) + 1)`, with phase `-2 atan(tan(w / 2) / tan(pi f / fs))`. Mixed with the dry signal, `N` stages cancel where the total phase is an odd multiple of -180 degrees, at

```text
tan(w_k / 2) = tan(pi f / fs) * tan((2k + 1) pi / (2N))      for 2k + 1 < N
```

`Phaser::notch_frequencies` evaluates this. For 4 to 12 stages, break frequencies 300 Hz, 1 kHz and 2.5 kHz and rates 44.1, 48 and 96 kHz, every notch lands within 2 cents of the prediction and is deeper than -60 dB. Feedback (up to 0.95, either sign) adds a resonance beside each notch; the feedback is one sample late so there is no delay-free loop. The break frequency is swept on a log scale between `set_range`'s limits.

### Limits

- Delay and depth are limited to 100 ms (chorus) and 50 ms (flanger).
- The LFO runs at no more than half the sample rate.
- There is one coefficient computation (a `tan`) per phaser sample per channel; if that matters, drive the phaser from a control-rate sweep in your own wrapper.
- Hermite and Lagrange change the delay of high frequencies, as the table shows; Thiran changes none of the magnitude but is not for sweeps.

## Samples

`openplugin_dsp::samples` turns the bytes of a WAV, RF64, AIFF, AIFF-C, FLAC, Ogg Vorbis or Opus file into the file's sample rate and one planar `f32` buffer per channel. It does no file access, recognises the format from the bytes, and allocates in proportion to the audio bytes present, or for a packed format (FLAC, Ogg Vorbis, Opus) to the decoded audio (much larger than the file when it is mostly silence), so read and decode off the audio thread.

```rust
use openplugin_dsp::samples::{decode, SampleError};

// Main thread or a worker: read the whole file, then decode.
let bytes = std::fs::read("kick.wav").unwrap();
let audio = match decode(&bytes) {
    Ok(audio) => audio,
    Err(SampleError::Truncated) => panic!("the file is truncated"),
    Err(error) => panic!("{error}"),
};
let rate = audio.sample_rate;          // f64 Hz; AIFF keeps the fraction
let left = &audio.channels[0];         // planar f32, one Vec per channel
let mono = audio.channels.len() == 1;  // mono stays one channel
```

Supported formats:

- WAV: PCM 8-bit unsigned, 16, 24 and 32-bit integer, 32 and 64-bit IEEE float, plain and `WAVE_FORMAT_EXTENSIBLE` (the whole SubFormat GUID and `cbSize` are checked; PCM valid bits from 1 to the container width, or 0, decode as the container, while nonzero float valid bits must equal the container), plus RF64 with a `ds64` chunk. Chunks may appear in any order, unknown chunks are skipped, and odd chunk sizes are padded.
- AIFF and AIFF-C: 8-bit signed, 16, 24 and 32-bit big-endian PCM (`NONE`, `twos`), little-endian PCM (`sowt`), and 32/64-bit big-endian float (`fl32`/`FL32`, `fl64`/`FL64`). The 80-bit sample rate keeps its fraction in `f64`.
- FLAC (RFC 9639), also after an ID3v2 tag: 4 to 32 bits, 1 to 8 channels, fixed and variable block size, inside and outside the streamable subset. FLAC in Ogg is not read.
- Ogg Vorbis: everything in the Vorbis I specification that a decoder needs, with 1 to 8 channels. The number of frames is the number that was encoded: the granule positions cut the start and the end. Several streams in one file, at once or one after the other, and more than 8 channels are `UnsupportedCodec`; a wrong page checksum or a missing page is `DamagedHeader`, a file without its last page `Truncated`. Three minutes of 44.1 kHz stereo decode in about a second in a release build.
- Opus in Ogg (RFC 6716 with RFC 8251, and RFC 7845): SILK, CELT and hybrid at every bandwidth and frame size, always at 48 kHz, with exactly the number of frames that was encoded and the header's output gain. 1 to 8 channels come in `SpeakerLayout` order ([SURROUND.md](SURROUND.md)). Samples may lie outside [-1, 1]. Other channel mapping families (ambisonics, unnamed channels) and chained files are `UnsupportedCodec`. Frames that the encoder left empty are filled in with fading noise; there is no concealment for lost packets. A plugin with this reader ships the licence text of the reference decoder, which is in `NOTICE`; `openplugin-port licenses` ([BUILD.md](BUILD.md#licences)) collects it.
- Every channel count from 1 is returned in order; for Ogg Vorbis and Opus that is the order of `SpeakerLayout` (`L R C LFE ...`), not the one in the file.

Integer samples follow the full scale of `pcm` (the half-open range [-1, 1), so `-32768` is `-1.0` for 16-bit PCM and `-2048` for 12-bit FLAC). Non-finite float samples read as `0.0`; a finite 64-bit sample beyond the `f32` range saturates to the largest finite `f32`.

Errors are `SampleError`: `UnknownFormat`, `Truncated`, `UnsupportedCodec` or `DamagedHeader`. A file whose header chunk (`fmt ` or `COMM`) or sound data is cut off is refused, including a data or SSND chunk that claims more bytes than are present, a partial last frame, or AIFF sound data shorter or longer than the frame count in `COMM`; stray bytes or a cut-off chunk after the header and sound data have been read are ignored. A zero channel count, zero or non-finite rate, a block size or align that does not fit the format, more valid bits than the container, nonzero float valid bits other than the container's, and a missing header or data chunk are refused as well. A FLAC file is refused as `DamagedHeader` when the checksum of any frame is wrong, a frame's rate, depth or channel count is not that of STREAMINFO, or there are more samples than it counts, and as `Truncated` when there are fewer. If STREAMINFO leaves the sample count open (0), frames must fill the file to its end, and a cut exactly between two frames cannot be seen. The MD5 of the audio is not checked. An Ogg file with a wrong checksum, a missing page or a damaged Opus packet is `DamagedHeader`.

### Key-zoned sampler voice

`openplugin_dsp::sampler` (feature `sampler`; via `openplugin` `dsp-sampler`, in `full`/`dsp-full`) plays `Samples` buffers across key and velocity zones on the SDK's `VoiceAllocator` (its allocation and stealing rules are unchanged). A `SampleZone` names key range, velocity range, root key, `fine_tune_cents`, linear `gain`, `start..end` frames, an optional forward `loop_points` `ls..le` inside `start..end`, and an `Arc<Samples>` (shared, never copied per voice — also works with `SharedCache<Samples>`, whose `get_or_build` returns `Arc<Samples>`). Buffers come from `samples::decode` or are made in code. `ZoneMap::new` validates and indexes them off the audio thread and returns `ZoneError` for a bad zone (`KeyRange`, `VelocityRange`, `SampleRange` for empty or out-of-bounds `start..end`, `LoopRange` for an empty loop or loop outside `start..end`, `NoSamples`, `ChannelCount` for other than 1 or 2 equal-length channels, `SampleRate`, `RootKey`, `FineTune`, `Gain`).

Maps reach the running audio thread through `openplugin_core::worker`'s `Loader`/`Slot` (`Sampler::with_loader` builds both, or pass a `Slot` to `Sampler::new`). Build `ZoneMap` off the audio thread, submit `loader.submit(move || map)`, and `Sampler::process` calls `slot.poll_held()` at block start: no allocation, lock or free on the audio thread; replaced maps and buffers drop on the worker thread. For cross-instance tables `SharedCache` holds the `Arc`; `Slot` is what moves map swaps without dropping on the audio thread.

```rust
use std::sync::Arc;
use openplugin_dsp::sampler::{SampleZone, Sampler, ZoneMap};
use openplugin_dsp::samples::decode;

// Main or worker thread: decode once, build and check the map off the audio thread.
let bytes = std::fs::read("strings_c4.wav").unwrap();
let sample = Arc::new(decode(&bytes).unwrap());
let zone = SampleZone::new(sample, (36, 96), (1, 127), 60)
    .with_range(0, 48_000)
    .with_loop(4_000, 40_000)
    .with_gain(0.8);
let map = ZoneMap::new(vec![zone]).unwrap();

// `sampler` lives on the audio thread; `maps` (`Loader`) on the main thread.
let (mut sampler, mut maps) = Sampler::<32>::with_loader(48_000.0, map, 4);
sampler.note_on(0, 60, 100); // or note_on(offset, ...) for a sample offset in the block
let (mut l, mut r) = ([0.0f32; 64], [0.0f32; 64]);
sampler.process(&mut [&mut l, &mut r], 64);
sampler.note_off(0, 60);
let _ = maps.submit(|| ZoneMap::empty()); // a later swap, picked up by poll
```

Rules and limits:

- A note or velocity outside every zone takes no `VoiceAllocator` voice and is silent. Overlapping zones that match the same `(note, velocity)` all sound on that note's voice, up to `MAX_ZONES_PER_NOTE` (4) layers in map order. Polyphony for new notes is the allocator's (`N` voices, `set_max_voices` limit). Mono (`channels.len() == 1`) files play identically on L and R; stereo keeps its two channels.
- Pitch step is `2^((pitch - root + bend + fine_tune_cents/100)/12) * file_rate / host_rate`, clamped to `1/64..=16`. `pitch` is `Voice::pitch()` (key, glide, `Expression::Tuning`); `bend` comes from MIDI `0xE0` via `mpe::bend_unit` times the bend range (`set_pitch_bend_range`, 2 semitones default; channel-less notes follow bend channel 0). `note`, `note_off`, `midi`, `note_expression` take a block `offset` and apply at that exact sample inside `process` (offsets at or past block length apply at block end). Blocks of 1, 7, 64 and 1024 produce bit-identical output on the same event script. More than `MAX_EVENTS` (256) events before one `process` applies the oldest queued event immediately and queues the new one, so order is kept and none are dropped. `examples/sampler` is the complete instrument and its `src/lib.rs` shows `Plugin` forwarding and `pull_note_end`.
- Interpolation is band-limited `SincKernel` weights (`Quality::Medium` default, settable with `Sampler::with_quality`) with periodic tap wrapping into the loop so the seam is exact, plus a one-time crossfade on first loop entry. At `ratio == 1.0` and an integer read position the file sample is read directly: root key, zero fine tune, zero bend and file rate == host rate give bit-identical file samples (outside the 32-sample start fade, 32-source-frame non-loop end fade, and envelope * velocity * gain). Non-looped samples free their voice at `end`; loops keep looping during ADSR release and free when release ends. Stolen or retriggered voices fade their outgoing sound over 64 samples, and the voice is kept until those tails finish fading.
- Map swaps never retarget a sounding layer or tail to the new map: each keeps reading the map it started on (`zone_index`, root, file rate, loop) until it ends or its envelope/tail finishes, with no click and no pitch change. Notes started after the swap match and play the new map at once. `Slot::poll_held` keeps each replaced map in one of `HELD_SLOTS` (16) preallocated hold slots while any head slot still references it and `Slot::release_held` hands it back to the worker's return queue once unreferenced, so maps and `Arc<Samples>` buffers always free on the worker thread even when swaps arrive faster than notes end. If all hold slots are occupied, taking a further map waits in the bounded `ready` queue until a later `process` frees one.
- Mono and legato (`allocator_mut().set_mode`): letting go of the top key goes back to the key that is still held and starts that key's zones from the live map. Mono starts the envelope again, legato lets it run on; with no zone for that key the voice is released. `VoiceAllocator` remembers held keys by key number only, so the older key comes back with the velocity, channel and note id of the key just let go.
- Not included: SFZ, disk streaming, round robin, zone filter, or a zone editor.

Measured pitch-up aliasing at 48 kHz host and 48 kHz source (octave up = `note = root + 12`, integer-cycle loops so expected output is a pure tone; spurious is the largest FFT peak of the residual after subtracting a least-squares sine+DC fit):

| `SincKernel` preset | 9 kHz -> 18 kHz fundamental | 9 kHz worst spurious (rel.) | 10 kHz -> 20 kHz fundamental | 10 kHz worst spurious (rel.) | Folded 14 kHz source -> alias at 20 kHz | Folded 15 kHz source -> alias at 18 kHz |
|---|---:|---:|---:|---:|---:|---:|
| `Low` (16 taps, 60 dB) | -4.50 dBFS | -146.0 dB | -11.47 dBFS | -137.0 dB | -79.11 dBFS | -64.64 dBFS |
| `Medium` (32 taps, 80 dB, **default**) | **-0.37 dBFS** | **-153.5 dB** | **-4.90 dBFS** | **-143.7 dB** | **-94.51 dBFS** | **-82.28 dBFS** |
| `High` (64 taps, 100 dB) | -0.00 dBFS | -151.3 dB | -0.11 dBFS | -144.4 dB | -107.29 dBFS | -109.69 dBFS |
| `Best` (128 taps, 120 dB) | 0.00 dBFS | -140.2 dB | 0.00 dBFS | -144.5 dB | -130.65 dBFS | -138.42 dBFS |

`Medium` passband edge at 48 kHz is 16.47 kHz, so 20 kHz sits in its transition band (-4.90 dB) while staying clean (`THD+N` -141.9 dB on the loop render, -150.5 dB at 18 kHz); choose `High` for -0.11 dB at 20 kHz and about -107 dB folded rejection if you accept its CPU cost. `Low` lets -64.6 dB folded content through and droops highs more.

CPU load of 32 stereo voices at 48 kHz, release build, blocks of 64 (Mac Studio, Apple M1 Max). Share of one core from per-thread CPU time (`thread_cpu_time`) divided by audio duration, smallest of 8 runs after 64 warm-up blocks (wall-time minimum was the same to 0.01 % on every row). Looping stereo zone, sustain 1.0:

| Kernel preset | All 32 at root key (ratio 1.0, exact unity reads) | All ratios <= 1 (root 90, notes 36..67; fixed tap count) | Root 60, notes 48..79 (ratios ~0.5..3.0) | 32 notes x 2 overlapping stereo zones (last spread) |
|---|---:|---:|---:|---:|
| `Low` | 4.00 % | 8.60 % | 10.65 % | 19.42 % |
| `Medium` (default) | **4.01 %** | **12.05 %** | **15.78 %** | **29.77 %** |
| `High` | 4.01 % | 21.18 % | 28.42 % | 53.40 % |
| `Best` | 4.18 % | 35.98 % | 51.21 % | 97.95 % |

Reproduce with `cargo test --release -p openplugin-dsp --test sampler_bench -- --ignored --nocapture --test-threads=1`. `VoiceAllocator` itself is unchanged; `crates/openplugin-dsp/tests/sampler.rs` proves zone isolation (with a swapped-zones negative control), silent misses taking no voice, root/1-octave/44.1 kHz pitch and bit-exact unity reads, 4-second loop THD+N below -92 dB with no seam step and exact non-loop freeing, allocator-rule stealing without clicks, bit-identical block sizes, exact event offsets, and zero allocation/free in `process` across 16 live map swaps. `examples/sampler` passes `openplugin-testing`'s conformance kit in debug and release.

## Utility

`openplugin_dsp::utility` holds the small blocks every plugin needs. They are plain functions or small structs; nothing allocates.

```rust
use openplugin_dsp::utility::*;
use openplugin_dsp::{Gain, PanLaw, Panner};

struct MyPlugin {
    gain: Gain,
    panner: Panner,
    width: f32,
}

impl MyPlugin {
    fn prepare(&mut self, sample_rate: f32) {
        self.gain = Gain::new(sample_rate, 0.0);     // 10 ms one-pole smoothing, core OnePole
        self.panner = Panner::new(sample_rate, PanLaw::Minus4p5);
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        // The format entries already flush around this call; a guard of your own
        // is for code run outside them (tests, the kit) and is harmless inside.
        let _guard = DenormalGuard::new();
        stereo_width_in_place(left, right, self.width);   // 0 = mono, 1 = unchanged, 2 = double side
        ms_encode_in_place(left, right);                  // left = mid, right = side
        // ... process mid and side separately ...
        ms_decode_in_place(left, right);
        self.panner.balance(left, right);                 // unity at centre
        self.gain.process_stereo(left, right);            // set_db(x) glides, jump_db(x) snaps
    }
}
```

Choices:

- Mid/side is `M = (L + R) / 2`, `S = (L - R) / 2`; decode is `L = M + S`, `R = M - S`. Mono has `S = 0` and keeps its level. The round trip is bit-exact when the sums are exact, which is almost always.
- Pan laws (`PanLaw`): `ConstantPower` (-3.01 dB at centre, `cos`/`sin`), `Minus4p5` (centre exactly -4.5 dB), `Linear` and `Minus6` (centre -6.02 dB, `1 - x` and `x`). All are 0 dB on the side the signal is panned to. `pan_mono` takes a mono source to two outputs; `balance` takes a stereo source, leaves the near channel at unity and turns the far one down, so centre does nothing.
- `Gain` and `Panner` smooth with the core one-pole. Call `set_db` / `set_pan` from the parameter, never recompute coefficients per sample yourself. `db_to_gain(-120.0)` and below is exactly zero.
- `DenormalGuard` sets flush-to-zero (aarch64 `FPCR.FZ`; x86_64 `MXCSR` FTZ and DAZ) with a few instructions and restores the previous setting when dropped. Every format entry (CLAP, LV2, the VST3, Audio Unit and AAX shells) already holds one around each audio-thread call into the plugin, unless the plugin returns `false` from `Plugin::flush_denormals`; make your own where your code runs outside an entry. It lives in `openplugin-core` and is re-exported here. It is `!Send` on purpose: the setting belongs to one thread. On other targets it does nothing (`guard.active()` says so). A feedback loop that decays into denormals returns exactly zero with the guard and keeps the denormal slow path without it.

## Dry/wet mix and lookup tables

`DryWet` mixes the processed signal with the input delayed by the latency the plugin reports, so the two line up instead of comb-filtering. `LookupTable` samples a function once, off the audio thread, and reads it on the audio thread with linear interpolation.

```rust
use openplugin_dsp::{DryWet, LookupTable};

struct MyStage {
    mix: DryWet,
    curve: LookupTable,
}

impl MyStage {
    fn prepare(&mut self, sample_rate: f32, channels: usize, max_latency: usize) {
        self.mix = DryWet::prepare(channels, max_latency, sample_rate); // allocates here
        self.mix.set_latency(max_latency);
        self.mix.set_mix(0.5);
        self.curve = LookupTable::new(1024, -1.0..=1.0, |x| x.tanh()).unwrap();
    }

    fn process(&mut self, dry: &[&[f32]], io: &mut [&mut [f32]], frames: usize) {
        for channel in io.iter_mut() {
            for sample in &mut channel[..frames] {
                *sample = self.curve.value(*sample);
            }
        }
        self.mix.mix(dry, io); // wet is in place; dry is delayed by the reported latency
    }
}
```

Choices:

- The mix law is linear: `delayed_dry * (1 - mix) + wet * mix`. At `1.0` the output is the wet signal bit for bit and the dry signal contributes nothing; at `0.0` it is the delayed dry signal bit for bit. The mix glides over 10 ms so a step does not click; `snap()` jumps to the target (tests, transport stops). `set_mix` ignores a non-finite value and clamps a finite one to `0..=1`.
- Non-finite dry samples are stored as `0.0` and non-finite wet samples become `0.0`, as in `SoftBypass`. Pass `dry` every block so the delay ring stays full; `reset()` clears the delay and keeps the mix.
- `LookupTable::new(points, start..=end, function)` calls `function` `points` times; the first and last entries are exactly `function(start)` and `function(end)`, and non-finite function values are stored as `0.0`. It returns `None` for fewer than 2 points, a non-finite range, or `start >= end`.
- `value(x)` clamps `x` outside the range to the value at that end and returns `0.0` for a non-finite `x`. It allocates nothing and does not panic. Build the table in `prepare`; to swap tables while audio runs, build them on a worker and publish through `openplugin_core::worker::Slot`.

## Metering

All meters take blocks, allocate in `new` only, and treat NaN and infinity as silence.

### Loudness (EBU Mode)

```rust
use openplugin_dsp::{EbuMeter, EbuScale, Target};
use openplugin_dsp::downmix::roles_of;
use openplugin_core::SpeakerLayout;

// prepare: roles come from the bus layout, never from channel indices.
let roles = roles_of(SpeakerLayout::Surround51).unwrap();
let mut meter = EbuMeter::new(sample_rate, roles);   // -23 LUFS target, +9 scale
meter.set_scale(EbuScale::Plus18);
meter.set_target(Target::ATSC_A85);

// process: one slice per channel.
meter.push(&[l, r, c, lfe, ls, rs]);
let (m, s, i) = (meter.momentary_lu(), meter.short_term_lu(), meter.integrated_lu()); // LU re target
let (m_abs, i_abs) = (meter.momentary_lufs(), meter.integrated_lufs());               // LUFS
let (max_m, max_s) = (meter.max_momentary_lufs(), meter.max_short_term_lufs());
let range = meter.loudness_range_lu();
let tp = meter.max_true_peak_dbtp();
meter.set_running(false);   // stand-by: M, S and maxima follow, I and LRA hold
meter.reset();              // integrated, LRA and true peak together
```

- Weights follow BS.1770-4 by role: L, R, C at 1.0; Ls, Rs at 1.41; LFE left out. Side and back surrounds and the 6.1 back centre take 1.41, heights 1.0: those two are choices, since BS.1770-4 does not give them (see `loudness.rs`). `Loudness::new` is stereo at weight 1 as before.
- Momentary (400 ms) and short-term (3 s) are not gated and are evaluated every 10 ms, so maxima are exact to 10 ms. Integrated is gated at -70 LUFS and -10 LU. The range is EBU Tech 3342: 3 s values every 100 ms, gates at -70 LUFS and -20 LU, 95th minus 10th percentile, in 0.1 LU bins. The meter shows the range as unsettled for the first 60 s (`range_settled`).
- Targets are `Target::EBU_R128` (-23 LUFS +/- 0.5 LU, -1 dBTP) and `Target::ATSC_A85` (-24 LKFS +/- 2 dB, -2 dBTP). Streaming targets are not listed because their values could not be checked.
- Proven in `tests/ebu_conformance.rs` against Tech 3341 v4 cases 1 to 6 and 9 to 14 (+/-0.1) and Tech 3342 v4 cases 1 to 4 (+/-1 LU); the authentic-programme cases (3341 cases 7 and 8, 3342 cases 5 and 6) need the EBU files and are not covered.

### True peak, PPM, K-system, VU

```rust
use openplugin_dsp::{KMeter, KScale, Ppm, PpmType, TruePeakMeter, VuIec};

let mut tp = TruePeakMeter::new(sample_rate, 2);     // 4x below 96 kHz, 2x below 192 kHz
tp.set_hold_ms(2000.0);
tp.process(0, left); tp.process(1, right);
let (held, max) = (tp.held_dbtp(0), tp.max_dbtp(0));

let mut ppm = Ppm::new(sample_rate, PpmType::Ebu);   // Ebu, Din, Nordic, Bbc
ppm.process(left);
let shown = PpmType::Ebu.display(ppm.level_dbfs(), -18.0);   // number on the EBU scale

let mut k = KMeter::new(sample_rate, KScale::K20, 2);
k.process(0, left);
let reading = k.rms_k(0);                         // 0 at -20 dBFS (AES17 RMS), +20 at full-scale sine

let mut vu = VuIec::new(sample_rate);             // 300 ms to 99 %, ~1.3 % overshoot
vu.process(left);
```

- `PpmType` carries the integration and return time of each IEC 60268-10 type (Din and Nordic 5 ms and 20 dB in 1.7 s; Ebu and Bbc 10 ms and 24 dB in 2.8 s) and the scale mapping. The requirements, the model and the measured readings are in "PPM ballistics" below.
- The K-meter reads RMS over 600 ms with a +3 dB offset so a full-scale sine reads 0 dBFS; zones are green to 0, yellow to +4, red above (`KZone`).
- Use `VuIec` where the 300 ms rise matters; the older `VuMeter` (deprecated) is a one-pole and takes about 1.4 s to reach 99 %.

### PPM ballistics

`Ppm` is a quasi-peak meter: a short burst reads low by a specified amount, and the reading falls at a steady rate in dB. `Ppm::new(rate, kind)`, `next`, `process`, `level`, `level_dbfs` and `reset` are as before; `oversampling()` is new. It is `Copy`, allocates nothing, and a reading in silence ends at exactly zero. `MeterBank`'s `ppm` reading is a separate one-pole and is not this meter.

**Requirements.** IEC 60268-10 is not free, so the table is built from public documents. Readings are for one isolated burst of 5 kHz tone (10 kHz for 0.5 ms and less), against the steady reading of the same tone.

| Requirement | Type I (`Din`, `Nordic`) | Type II (`Ebu`, `Bbc`) |
|---|---|---|
| 100 ms burst | 0 dB (+/- 0.5, ours) | 0 dB +/- 0.5 |
| 10 ms burst | -1 dB (+/- 0.5, ours) | -2 dB +/- 0.5 |
| 5 ms burst | -2 dB (+/- 0.5, ours) | -4 dB +/- 0.75 |
| 3 ms burst | -4 dB (+/- 0.75, ours) | not specified |
| 1.5 ms burst | not specified | -9 dB +/- 1.0 |
| 0.5 ms burst | not specified | -17 dB +/- 2.0 |
| 0.4 ms burst | -15 dB (+/- 2.0, ours) | not specified |
| Integration time (burst that reads -2 dB) | 5 ms | 10 +/- 2 ms |
| Return | 20 dB in 1.7 +/- 0.3 s | 24 dB in 2.8 +/- 0.3 s, at about constant speed |
| Delay time (1 kHz switched on) | not found | within 1 dB of steady in 150 ms |
| Overswing (1 kHz switched on) | not found | at most 0.5 dB |
| Reversibility (asymmetric tone, either polarity) | not found | at most 0.5 dB |
| Frequency response, 31.5 Hz to 16 kHz | not found | +/- 0.3 dB |
| Repeated bursts | not found | only for the "slow" mode, which `Ppm` does not have |

Sources:

- Type II: EBU Tech 3205-E, "The EBU standard peak-programme meter for the control of international transmissions", 2nd edition 1979 (tech.ebu.ch/docs/tech/tech3205.pdf): table 2 (bursts and tolerances), 3.3 (integration time), 3.8 (delay), 3.9 (overswing), 3.10 (return), 2.3 and 2.4. Its introduction says IEC types IIa (BBC) and IIb (EBU) "differ only in respect of the scale divisions and marking", so `Bbc` has the same ballistics.
- Type I bursts: the table in Wikipedia's "Peak programme meter" (citing IEC 60268-10:1991) and ITU-T J.15 (1988) table 1, item 3 (10 ms -1 dB, 5 ms -2 dB, 0.4 ms -15 dB). Type I return: ITU-R BS.645-2 (1992) table 1 (1.7 s for 20 dB) and the Wikipedia table (1.7 +/- 0.3 s).
- No public source gives tolerances for the Type I bursts. The ones marked "ours" are Tech 3205-E's tolerance at the same depth of reading.

Where the sources disagree:

- DIN 45406 gives the Type I return as 1.5 s for 20 dB and 2.5 s for 40 dB (ITU-T J.15 table 1; maker's data for DIN instruments; German Wikipedia "Aussteuerungsmesser"), IEC 60268-10 Type I as 1.7 +/- 0.3 s for 20 dB (maker's data for Nordic instruments adds 3.5 s for 40 dB). `Ppm` uses 1.7 s at constant speed, so 40 dB takes 3.4 s; 1.5 s is inside the IEC tolerance, and DIN 45406's faster second 20 dB is not modelled.
- DIN 45406 stated its integration time as 10 ms to 90 % (-1 dB); IEC states the same meter as 5 ms to 80 % (-2 dB). Both are rows of the same table.
- The BBC meter's return is 26 dB in 3 s in ITU-R BS.645-2 and ITU-T J.15, and 24 dB in 2.8 s (scale mark 7 to 1) as IEC Type IIa: 8.67 against 8.57 dB/s.
- The English Wikipedia table, read without its column layout, looks as if 1.5 ms -9 dB were a Type I row; it is Type II (Tech 3205-E table 2).

**What was wrong before.** The old meter was one diode-and-capacitor stage with its time constant set to half the nominal integration time over ln 5. Measured the same way as the table below, at 44.1, 48, 96 and 192 kHz:

| | Requirement | Old reading | Verdict |
|---|---|---|---|
| Type II 10 ms | -2 +/- 0.5 | -2.26 (`Bbc` -2.31) | passes |
| Type II 5 ms | -4 +/- 0.75 | -4.80 to -4.90 | fails by up to 0.15 dB |
| Type II 1.5 ms | -9 +/- 1.0 | -11.72 to -11.97 | fails by up to 2.0 dB |
| Type II 0.5 ms | -17 +/- 2.0 | -19.66 to -20.30 | fails by up to 1.3 dB |
| `Ebu` return | 24 dB in 2.8 +/- 0.3 s | 24 dB in 2.04 s (it used Type I's 20 dB in 1.7 s) | fails |
| Type I 10, 5, 3 ms | -1, -2, -4 | -0.89, -2.35, -4.13 | within 0.37 dB |
| Type I 0.4 ms | -15 | -16.07 to -16.94 | up to 1.94 dB off |
| Steady 1 kHz sine | reads its peak | -0.18 dB (Type I), -0.28 dB (Type II) | uncalibrated |
| Sine at fs/4, 45 degrees (11.025 and 12 kHz) | +/- 0.3 dB | -3.01 dB | fails |

The causes: one stage cannot follow the Type II table, which rises faster in the first millisecond and slower after 5 ms than one capacitor does; the time constant came from the nominal integration time and not from the burst table; the reading was never calibrated on tone, so a steady sine read below its peak; the rectifier saw only sample peaks; and `Ebu` had the Type I return. The old test table also listed 1.5 ms -9 dB under Type I, where the old reading of -7.6 dB looked 1.4 dB off; that row is Type II's. Rate dependence was not a cause: readings agreed to 0.05 dB between rates except for the 0.4 and 0.5 ms bursts at 44.1 kHz.

**The model and its derivation.** Each stage is a capacitor charged through a resistor and an ideal diode from the rectified signal `v = |x|` and discharged at a constant rate in dB:

```text
if v > y { y += (v - y) * (1 - exp(-1 / (tau * fs))) } else { y *= release }
```

For a tone whose period is short against `tau`, the average over one cycle of the charging current `max(|sin| - y, 0)` gives

```text
dy/dt = g(y) / tau,    g(y) = (2 / pi) * (sqrt(1 - y^2) - y * acos(y))
```

with `y` relative to the tone's peak. A burst of length `T` therefore reads `y` where `T / tau = u(y)`, the integral of `dy / g(y)` from 0 to `y`:

| Reading | -1 dB | -2 dB | -4 dB | -9 dB | -15 dB | -17 dB |
|---|---|---|---|---|---|---|
| `u` | 6.654 | 3.918 | 2.082 | 0.780 | 0.325 | 0.250 |

The standard defines the integration time as the burst that reads 2 dB low, so `tau` comes from this table and not from the nominal value: one stage with a 5 ms integration time has `tau` near 5 / 3.918 = 1.28 ms, not 5 ms / ln 5 = 3.1 ms. Dividing each row's burst length by its `u`:

- Type I: 10, 5, 3 and 0.4 ms give 1.50, 1.28, 1.44 and 1.23 ms. One stage fits; `tau` = 1.42 ms has the smallest worst error.
- Type II: 10, 5, 1.5 and 0.5 ms give 2.55, 2.40, 1.92 and 2.00 ms, falling with burst length: no single stage fits. Two stages in parallel do. The reading is `0.75 * y1 + 0.25 * y2` with `tau1` = 1.5 ms and `tau2` = 10 ms, from a search over the weight and both constants for the smallest worst error relative to the table's tolerances. Both stages fall at the same rate, so the return stays a straight line in dB, and neither can exceed the peak, so there is no overswing.

On a steady tone a stage settles below the peak, where the charge near each crest equals the discharge over the rest of the cycle: `g(y) / tau = lambda * y * (1 - (2 / pi) * acos(y))`, with `lambda` the discharge rate in nepers per second. `Ppm::new` solves this for both stages and scales the reading so that a steady sine reads its peak, as the instrument is calibrated on tone. The burst readings above are against that steady reading. A square wave or DC of the same peak then reads up to 0.23 dB (Type II) or 0.17 dB (Type I) high. The release is `exp(-lambda / fs)` per detector step with `lambda = (dB / seconds) * ln(10) / 20`.

The rectifier runs on an oversampled signal: 8x below 88.2 kHz, 4x below 176.4 kHz, 2x below 352.8 kHz (a Kaiser-windowed sinc designed here, 16 taps per phase, beta 7; the reading lags by 8 samples). Sample peaks understate a high tone, by 3 dB for a sine at a quarter of the rate sampled at 45 degrees, and the stages then run at 352.8 kHz or more at every rate, which is why the readings below hardly move with the rate. The cost at 48 kHz is 128 multiplies and 16 stage updates per sample.

**Measured** (`ppm.rs` tests, one per row, each at 44.1, 48, 96 and 192 kHz; the range is over those rates, bursts starting at a zero crossing and at a crest, and four sub-sample offsets):

| Requirement | Type I reading | Type II reading |
|---|---|---|
| 100 ms | 0.00 | -0.06 |
| 10 ms | -0.77 to -0.78 (wanted -1) | -2.01 to -2.02 (wanted -2 +/- 0.5) |
| 5 ms | -2.09 to -2.13 (wanted -2) | -3.76 to -3.80 (wanted -4 +/- 0.75) |
| 3 ms | -3.72 to -3.80 (wanted -4) | -5.64 to -5.72 (no requirement) |
| 1.5 ms | -6.92 to -7.08 (no requirement) | -9.07 to -9.24 (wanted -9 +/- 1.0) |
| 0.5 ms | -13.58 to -14.24 (no requirement) | -15.93 to -16.61 (wanted -17 +/- 2.0) |
| 0.4 ms | -15.21 to -16.38 (wanted -15) | -17.59 to -18.76 (no requirement) |
| Return | 20 dB in 1.700 s, 40 dB in 3.400 s | 24 dB in 2.800 s |
| Time to within 1 dB (1 kHz) | 8.9 ms | 19.5 ms (limit 150 ms) |
| Overswing | none | none (limit 0.5 dB) |
| Polarity difference | 0.000 dB | 0.000 dB (limit 0.5 dB) |
| Steady 1 kHz sine re its peak | +0.003 dB | +0.002 dB |
| Steady sine, 100 Hz to 16 kHz and fs/4 at 45 degrees (11.025, 12 kHz) | within 0.03 dB | within 0.02 dB (limit 0.3 dB) |
| Steady 31.5 Hz (the reading moves between crests) | +0.07 to -0.10 dB | +0.05 to -0.06 dB |
| 10 ms bursts every 100 ms (no requirement) | -0.29 dB | -0.57 dB |

The spread on the 0.4 and 0.5 ms rows is the test signal's own: a gated 10 kHz tone of 18 samples at 44.1 kHz is a different signal at each offset; at 192 kHz the spread is 0.07 dB. A -18 dBFS 1 kHz tone with alignment at -18 dBFS reads TEST on the `Ebu` and `Nordic` scales, 4 on `Bbc` and -9 on `Din`, within 0.05 dB. This is an engineering model after the public requirements, not a type approval against IEC 60268-10.

### Correlation and goniometer

```rust
use openplugin_dsp::scope_feed;

// prepare (any thread): the writer goes to the audio thread, the reader to the editor.
let (mut writer, reader) = scope_feed(sample_rate);

// audio thread
writer.push(left, right);          // no allocation, never waits for the editor

// editor thread, on a timer (about 60 Hz)
let frame = reader.read();         // 256 points (x = side, y = mid), correlation, balance, sequence
if frame.sequence != last_seen { /* redraw */ }
```

The two halves share one core `Seqlock`: the writer does two atomic increments and a 2 KB copy per frame, so a slow or stalled editor costs the audio thread nothing; a reader retries only while a publish is in progress, and an editor that stops reading just misses frames. Correlation is +1 for mono, 0 for uncorrelated and -1 for out of phase, smoothed over 300 ms.

## Reverb

Three blocks, all wet-only (they output the reverb, not the dry signal: mix them with the dry path yourself, or run them on a send), stereo in and stereo out, allocated in `new`, free of allocation, denormals and NaN afterwards (a non-finite input sample counts as zero).

- `FdnReverb` is a feedback delay network after Jot and Chaigne (AES 1991): 8 or 16 delay lines of prime length (so mutually prime), a Householder or Hadamard feedback matrix, and per-line absorption filters set from the decay time at three frequencies by Jot's rule (a line of `m` samples gets gain `10^(-3 m / (fs RT60))`). Smooth, dense, and the decay times you ask for are the ones you measure.
- `PlateReverb` is Dattorro's plate (J. Audio Eng. Soc. 45(9), 1997), checked against the paper's figure and tables, with its delay lengths rescaled from 29761 Hz to the real rate. Brighter and more diffuse, with the characteristic fast build-up; one decay time plus damping. See "The plate against Dattorro's paper" below.
- `EarlyReflections` is a tapped delay with panned taps and five built-in patterns (`SmallRoom`, `LargeRoom`, `Hall`, `Dense`, `Slap`) or your own list of up to 32 taps. `FdnReverb` carries one (`early_mut()`, level starts at 0); it also works alone, or in front of a `PlateReverb`.

```rust
use openplugin_dsp::{EarlyPattern, FdnMatrix, FdnReverb};

struct MyReverb {
    reverb: FdnReverb,
    mix: f32,
}

impl MyReverb {
    fn prepare(&mut self, sample_rate: f32) {
        // Allocates here, never in process.
        self.reverb = FdnReverb::new(sample_rate, 16);
        self.reverb.set_matrix(FdnMatrix::Hadamard);
        // -60 dB times at 125 Hz, 1 kHz and 8 kHz.
        self.reverb.set_rt60(2.8, 2.0, 1.1);
        self.reverb.set_size(1.0);
        self.reverb.set_predelay_ms(20.0);
        self.reverb.set_modulation(0.25, 0.8); // gentle; 0.0 turns it off
        self.reverb.set_width(1.0);
        let early = self.reverb.early_mut();
        early.set_pattern(EarlyPattern::LargeRoom);
        early.set_level(0.4);
    }

    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        let [l, r, ..] = io else { return };
        for i in 0..frames {
            let (wl, wr) = self.reverb.process_frame(l[i], r[i]);
            l[i] += self.mix * wl; // dry plus wet
            r[i] += self.mix * wr;
        }
    }

    // Tell the host how long the sound goes on after the input stops.
    fn tail(&self) -> openplugin_core::Tail {
        if self.reverb.is_frozen() {
            openplugin_core::Tail::Infinite
        } else {
            openplugin_core::Tail::from_samples(self.reverb.tail_samples())
        }
    }
}
```

`process(&mut left, &mut right)` does the same over two slices, replacing them with the wet signal. The plate has the same shape: `PlateReverb::new(sample_rate)`, `set_rt60(seconds)`, `set_damping_hz`, `set_bandwidth_hz`, `set_predelay_ms`, `set_modulation`, `set_width`, `set_freeze`.

Choices and limits:

- Decay times are clamped (FDN 0.05 to 600 s, plate 0.1 to 120 s) and a reverb is stable at every setting: the loop gain is held below one for any combination of times, sizes and frequencies. `set_freeze(true)` fades the input out over about 10 ms, removes damping and sets every band to 10 000 s, so the tail holds with bounded level; report `Tail::Infinite` while frozen.
- Measured decay (Schroeder backward integration, -5 to -35 dB fit, octave bands, 44.1, 48 and 96 kHz): the FDN is within 3.1 % of the setting at 125 Hz, 1 kHz and 8 kHz, with and without modulation, 8 or 16 lines, either matrix; the plate, in the 1 kHz octave with the modulation off, within 2.4 % at 2.5 s and 5 s and 10.1 % long at 1 s (its own section below has the broadband numbers and the reason). The numbers are in `tests/reverb_proof.rs`. Settings far apart between neighbouring bands (for example 4 s next to 0.4 s) can be 5 to 7 % off at the band between, because the absorption is made of first-order shelves.
- `set_reference_hz` moves the three frequencies at which the FDN times hold (default 125, 1000 and 8000 Hz).
- `set_size` scales the FDN delay lengths (0.2 to 4) and, by Jot's rule, does not change the decay time; the lines glide to the new lengths (at most a 2 % pitch bend), so a size knob does not click. `set_predelay_ms` glides the same way.
- Modulation exists to break up fixed modes (metallic ringing). It uses allpass-interpolated reads, which keep unit gain at all frequencies, so it does not shorten the high band. Keep depth at or below 0.5 for a natural tail; at 0 the output is exactly repeatable.
- Level: the FDN's wet level grows with decay time, as in a real room. Set the mix by ear and leave headroom.
- `set_sample_rate` (FDN) reallocates and clears the tail. Do not call it from `process`.

### The plate against Dattorro's paper

Source: Jon Dattorro, "Effect Design, Part 1: Reverberator and Other Filters", J. Audio Eng. Soc., vol. 45, no. 9, pp. 660-684, September 1997: figure 1 (the topology), table 1 (default parameters) and table 2 (output taps). `plate.rs` was compared with the paper line by line; `tests/plate_paper.rs` holds the paper's numbers typed from the paper and fails if the code leaves them.

```rust
use openplugin_dsp::PlateReverb;

let mut plate = PlateReverb::new(sample_rate);
plate.set_rt60(2.5);            // seconds, or set_decay(0.5) for the paper's coefficient
plate.set_damping_hz(6_000.0);  // or set_damping(0.0005)
plate.set_bandwidth_hz(12_000.0); // or set_bandwidth(0.9995)
plate.set_modulation(0.5, 1.0); // depth 0.5 = peak excursion 8 of the paper's 16 samples, 1 Hz
// plate.set_paper_defaults(); // table 1 as printed
let (wet_l, wet_r) = plate.process_frame(in_l, in_r);
```

What the code matches exactly:

- The signal path of figure 1: `(xL + xR) / 2`, pre-delay, the bandwidth one-pole `y = bandwidth x + (1 - bandwidth) y[-1]`, four input diffusers (142 and 107 samples at input diffusion 1 = 0.750, then 379 and 277 at input diffusion 2 = 0.625), and the tank: two halves, each a sum of the diffused input and `decay` times the end of the other half, a modulated diffuser (672 left, 908 right, decay diffusion 1 = 0.70), a delay (4453, 4217), the damping one-pole `y = (1 - damping) x + damping y[-1]`, a multiplication by `decay`, a second diffuser (1800, 2656, decay diffusion 2) and a delay (3720, 3163).
- The lattice and its signs: `w = x - g z`, `y = z + g w` for the input diffusers and decay diffusion 2, and the reversed sign the figure marks for decay diffusion 1, `w = x + g z`, `y = z - g w`.
- Decay diffusion 2 = `decay + 0.15`, floor 0.25, ceiling 0.50.
- Table 2: all fourteen taps, their lines, positions and signs, each times 0.6. Left: `+node48_54[266] +node48_54[2974] -node55_59[1913] +node59_63[1996] -node24_30[1990] -node31_33[187] -node33_39[1066]`. Right: `+node24_30[353] +node24_30[3627] -node31_33[1228] +node33_39[2673] -node48_54[2111] -node55_59[335] -node59_63[121]`.
- Modulation (section 1.3.7): the taps of the two decay diffusion 1 lines move sinusoidally, the two oscillators in quadrature, read with allpass interpolation; EXCURSION = 16 samples is the largest peak excursion, and the default (depth 0.5 at 1 Hz) is the paper's "on the order of 1 Hz, peak excursion of about 8 samples".
- Other sample rates: every length and tap is the paper's number times `fs / 29761`, rounded to the nearest sample (4453 becomes 6598 at 44.1 kHz, 7182 at 48 kHz, 14364 at 96 kHz and 28728 at 192 kHz); the excursion is scaled without rounding because the modulated taps are interpolated. The loop is 21 589 samples, 0.7254 s, at any rate. `PlateReverb::geometry()` returns the lengths and taps in use.

Proof (`tests/plate_paper.rs` and the unit tests in `plate.rs`): at 29761 Hz the lengths and taps equal the paper's; at 44.1, 48, 96 and 192 kHz they equal the scaled values; with every diffusion coefficient at zero an impulse gives exactly seven impulses per channel, each at the time its place in figure 1 implies and with table 2's sign; with the paper's coefficients the left output starts at sample 266 and the right at 353 (scaled at other rates) with the value `0.6 x bandwidth x 0.75^2 x 0.625^2 x -0.70 = -0.0922`, followed by the input diffusers' echoes 107, 142, 214 and 249 samples later with the weights the lattice gives.

Deliberate deviations:

- Parameters in hertz and seconds. `new` starts from a 2 s decay, 16 kHz bandwidth and 9 kHz damping, not table 1's coefficients, because a coefficient is a different sound at each sample rate. The mappings: `bandwidth = 1 - exp(-2 pi fc / fs)`, `damping = exp(-2 pi fc / fs)` (a corner at or above `0.45 fs` turns the filter off), `decay = 10^(-3 k T / (4 RT60))` with `T` the loop time and `k = 1.07` (below). `set_decay`, `set_damping`, `set_bandwidth` and `set_paper_defaults` take the paper's coefficients directly; the last call wins.
- Modulation shape: none. The paper asks for a sinusoid in quadrature and that is what runs; only the depth is a control (0 to the paper's 16 samples). The interpolator is the first-order allpass the paper recommends, in Thiran's form.
- The paper's magnitude truncation (section 1.3.4) is a remedy for limit cycles in fixed-point lattices. In floating point every value written into a loop is flushed to zero below 1e-20 instead; after a burst the output reaches exact zero (15.4 s later at the paper's defaults) and no subnormal number appears on the way.
- Outside the paper: freeze, wet stereo width, a gliding pre-delay, and non-finite input counted as zero.

Measured decay. The loop multiplies by `decay` four times per `T`, which implies `T60 = -3 T / (4 log10 decay)`: 1.807 s at the paper's `decay = 0.50`. Measured by Schroeder backward integration of the whole response (-5 to -35 dB fit, mean of left and right, the paper's bandwidth and damping):

| decay | implied T60 | measured, modulation off | measured, default modulation |
|---|---|---|---|
| 0.20 | 0.778 s | 0.865 s (1.111) | 0.864 s (1.109) |
| 0.35 | 1.193 s | 1.334 s (1.118) | 1.333 s (1.117) |
| 0.50 | 1.807 s | 1.984 s (1.098) | 1.931 s (1.068) |
| 0.65 | 2.908 s | 3.202 s (1.101) | 3.050 s (1.049) |
| 0.80 | 5.614 s | 6.174 s (1.100) | 5.783 s (1.030) |
| 0.90 | 11.890 s | 13.060 s (1.098) | 12.037 s (1.012) |
| 0.95 | 24.423 s | 26.768 s (1.096) | 24.550 s (1.005) |

These are at 29761 Hz; 48 kHz is within 0.6 % of each. The decay is longer than implied because a diffuser is allpass only for steady tones: the resonances that fall where its group delay is long decay more slowly, and they are what remains late. Modulation moves the resonances, and long tails return to the implied time; so, unlike in the FDN, modulation here shortens a long tail by up to 8 %. `set_rt60` uses `k = 1.07`, between the two columns: from 1 s to 10 s at 29.761, 44.1, 48, 96 and 192 kHz the broadband T60 is within 4.3 % of the setting with the modulation off and within 5.0 % at the default modulation. At 1 s and below the tank loses 47 dB or more in one pass of its 0.73 s loop, the response is the first pass through the diffusers and not an exponential tail, and a T60 figure means little (the 1 kHz octave reads 1.10 s at a 1 s setting).

Echo density (Abel and Huang's measure, 1 is Gaussian noise) at 40, 120, 300, 700 and 1400 ms: 0.50, 0.69, 0.82, 0.95, 1.03 at 29761 Hz and 0.38, 0.55, 0.79, 0.98, 0.97 at 48 kHz. The interchannel correlation of the two outputs for a mono input is within 0.006 of zero, for an impulse and for noise, with and without modulation.

## Synthesis

The synthesis blocks make an instrument: band-limited oscillators, wavetables, envelopes, noise, a voice allocator and a sinc resampler for samples. Every one takes the real sample rate, allocates nothing once built, and treats NaN or a negative frequency as zero. `crates/openplugin-dsp/tests/synth_conformance.rs` is a complete eight-voice synth made of them (saw, square, pulse, triangle, pink noise, glide, mono/legato, sustain pedal) that passes `openplugin-testing`'s conformance kit.

### Band-limited oscillators

```rust
use openplugin_dsp::{BandlimitedOsc, BlWave, BlepOrder};

struct Voice { osc: BandlimitedOsc }

impl Voice {
    fn new() -> Self {
        // Order Four is the default: 2 samples of latency, 20 dB or more below the naive saw's aliasing at every pitch.
        Self { osc: BandlimitedOsc::new(BlWave::Pulse).with_order(BlepOrder::Four) }
    }

    fn render(&mut self, hz: f32, width: f32, sample_rate: f32, out: &mut [f32]) {
        for v in out {
            self.osc.set_pulse_width(width); // may change every sample (PWM)
            *v = self.osc.next(hz, sample_rate);
        }
    }
}
```

Hard sync: the master's `last_wrap()` is the fraction of the sample at which it wrapped; give it to the slave.

```rust
let mut master = BandlimitedOsc::new(BlWave::Saw);
let mut slave = BandlimitedOsc::new(BlWave::Saw);
// per sample; sweep slave_hz for the classic sync sound:
master.next(master_hz, sample_rate);
let y = slave.next_sync(slave_hz, sample_rate, master.last_wrap());
```

How it works: the naive waveform is corrected at each step (PolyBLEP, Välimäki and Huovilainen 2007) and each slope change (PolyBLAMP, for the triangle) by the residual of a band-limited step, a polynomial of the distance in samples (Välimäki, Pekonen and Nam 2012). The kernels are B-splines of width 2, 4, 6 or 8 samples (`BlepOrder`), checked in the tests against an independent recursion. The output is `latency()` samples late (1 to 4); that is what lets the correction reach the samples before a step and what makes sync and PWM exact between samples.

Choices:

- Aliased power relative to the fundamental, measured with coherent FFTs at 44.1 kHz (`tests/synth_proof.rs`, dB; each wider order buys about 9 dB):

  | wave, f0 | naive | order 2 | order 4 | order 6 | order 8 | wavetable |
  | --- | --- | --- | --- | --- | --- | --- |
  | saw 100 Hz | -23.4 | -39.5 | -49.4 | -58.6 | -67.5 | -90.8 |
  | saw 1 kHz | -13.5 | -30.2 | -40.5 | -50.2 | -59.5 | -135.0 |
  | saw 5 kHz | -6.5 | -23.2 | -33.9 | -44.1 | -54.1 | -144.3 |
  | square 2 kHz | -13.8 | -32.4 | -44.6 | -56.2 | -67.7 | |
  | square 5 kHz | -9.1 | -23.9 | -34.1 | -44.1 | -54.2 | |
  | triangle 1 kHz | -48.1 | -60.4 | -70.1 | -79.3 | -88.3 | |
  | triangle 5 kHz | -26.3 | -38.0 | -48.0 | -58.1 | -68.1 | |

  Hard sync (500 Hz master, slave 2.71x): -1.8 dB naive, -27.6 dB band-limited at order 4. The sync jump is the weakest case; use a wider order or oversample for bright sync leads.
- PolyBLEP lowers aliasing, it does not remove it. For a clean saw at the top of the range pick order 6 or 8, or use the wavetable oscillator.
- DC and level are the waveform's: saw, square and triangle have zero mean, a pulse has mean `2 w - 1`, peaks are 1.0 within the BLEP overshoot.

### Wavetables

```rust
use openplugin_core::worker::{loader, Loader, Slot};
use openplugin_dsp::{WavetableOsc, WavetableSet};

struct Synth {
    jobs: Loader<WavetableSet>,
    table: Slot<WavetableSet>,
    osc: WavetableOsc,
}

impl Synth {
    fn new() -> Self {
        // The audio thread starts with a cheap sine.
        let (jobs, table) = loader(WavetableSet::sine(), 2);
        Self { jobs, table, osc: WavetableOsc::new() }
    }

    /// Main thread: building runs FFTs and allocates, so it goes to the worker.
    fn load_cycle(&mut self, cycle: Vec<f32>) {
        let _ = self.jobs.submit(move || {
            WavetableSet::from_cycle(&cycle, 2048).unwrap_or_else(|_| WavetableSet::sine())
        });
    }

    fn process(&mut self, hz: f32, sample_rate: f32, out: &mut [f32]) {
        self.table.poll(); // swaps in a finished table without a lock or an allocation
        for v in out {
            *v = self.osc.next(self.table.get(), hz, sample_rate);
        }
    }
}
```

A `WavetableSet` holds one octave level per halving of the harmonic count (256, 128, ... 1 for 2048 points); the oscillator reads the level with the most harmonics that stay below Nyquist at the current `hz / sample_rate`, with cubic interpolation. Tables are sample-rate independent, so the same set serves 44.1 kHz and 384 kHz. `from_harmonics`, `saw` and `square` build a set from a spectrum. The measured floor is in the table above.

### Envelopes

```rust
use openplugin_dsp::{Adsr, Curve, Gate, RetriggerMode};

let mut env = Adsr::new(sample_rate);
env.set_ahdsr(0.005, 0.0, 0.15, 0.6, 0.4); // attack, hold, decay (s), sustain level, release (s); hold 0 is an ADSR
env.set_curves(Curve::Linear, Curve::Exponential, Curve::Exponential);
env.set_mode(RetriggerMode::Legato); // a gate_on while held is ignored

// In process: gate events with block offsets, applied at their sample.
env.process(&mut level[..frames], &[(0, Gate::On), (200, Gate::Off)]);
```

Choices:

- Segments are whole samples (`round(seconds * sample_rate)`) and reach their target on the last one: the peak is sample `attack`, the sustain level is sample `attack + hold + decay`, and the level is exactly 0.0 `release` samples after `gate_off`. The tests check this at five sample rates and both curve shapes.
- The exponential shape is the RC curve normalised to end on target, so a long release never lingers near zero. `set_curvature` (default 5) sets how bent it is.
- A retrigger attacks from the current level, so there is no click; the attack time is scaled by the distance left to climb.
- The sustain level is read each sample while sustaining. If it is automated, pass it through a smoother.

### Noise

```rust
use openplugin_dsp::{PinkNoise, WhiteNoise};

let mut white = WhiteNoise::new(0x5EED);            // uniform in [-1, 1), repeatable
let mut pink = PinkNoise::new(sample_rate, 0x5EED); // RMS 0.2, power falls 3 dB per octave
pink.set_sample_rate(new_rate);                      // in prepare, if the rate changes
let sample = white.next() * 0.5 + pink.next();
```

Pink noise is white noise through a pole/zero ladder whose poles and zeros are recomputed for the real sample rate (a generalisation of Paul Kellet's filter, whose coefficients are fixed for 44.1 kHz). Measured over 10 Hz to 100 kHz at 384 kHz (four decades): slope -2.99 dB per octave, no half-octave band more than about 0.5 dB off the fit; 10 Hz to 25 kHz at 96 kHz: -2.98 dB per octave. The slope holds to about 0.3 of the sample rate and then bends down toward Nyquist. Below 4 Hz the spectrum levels off, so there is no drift.

### Voice allocation

```rust
use openplugin_dsp::{Adsr, BandlimitedOsc, GlideMode, StealPolicy, VoiceAllocator};

#[derive(Default)]
struct SynthVoice { osc: Option<BandlimitedOsc>, env: Option<Adsr> }

let mut voices = VoiceAllocator::<SynthVoice, 8>::new(sample_rate);
voices.set_policy(StealPolicy::Quietest);
voices.set_glide(0.08, GlideMode::LegatoOnly);

// note_on(offset, note, velocity):
if let Some(a) = voices.note_on(note, velocity) {
    let v = voices.voice_mut(a.voice).unwrap();
    if a.retrigger { /* v.state.env: gate_on() */ }
}
// note_off:
if let Some(i) = voices.note_off(note).released { /* gate_off on voice i's envelope */ }
// per sample, per active voice: v.advance(1); let hz = v.hz();
// when a released voice's envelope is idle: voices.free(i);
// once per block, for StealPolicy::Quietest: voices.set_level(i, envelope_level * velocity);
```

Choices:

- Stealing order: the same held note retriggers its voice; then a free voice; then a voice already in its release tail; then a held voice, picked by the policy: `Oldest`, `Quietest` (lowest level set with `set_level`), or `SameNote` (also reuses a tail of the same note, else the oldest).
- `VoiceMode::Mono` and `Legato` use voice 0 with a held-key stack and last-note priority: letting go of the top key returns to the older one. Mono retriggers the envelope on each change; Legato only when no key was held (`Allocation::retrigger`).
- Glide is linear in semitones and takes exactly `glide * sample_rate` samples (rounded) whatever the interval, and lands on the note.
- The sustain pedal (`set_sustain_pedal`) defers releases; it and `all_notes_off` call back with each voice to release, so nothing allocates.
- The per-voice state `S` is yours (oscillators, envelope, filter) and is never touched by the allocator.

### Per-note expression on the voices

```rust
use openplugin_core::{Expression, NoteRef};

// Plugin::note_on_ref / note_off_ref (the host's note id, port, channel, key):
voices.note_on_ref(note, velocity);
while voices.note_off_ref(note).released.is_some() {}
// Plugin::note_expression: reaches the voices whose note `note` names, and no other.
voices.note_expression(note, expression, value);
// Plugin::param_modulation for a POLY_MODULATION parameter, into slot 0:
voices.poly_modulation(note, 0, amount);
// per sample, per active voice:
v.advance(1);                                       // glide and expression ramps
let hz = v.hz();                                    // includes the voice's tuning
let level = 0.25 + 0.75 * v.expression(Expression::Pressure);
let tone = v.expression(Expression::Brightness) + v.modulation(0);
```

- Routing (`NoteRef::matches`, the CLAP wildcard rule): by note id when the event and the voice both have one, else by port, channel and key with `-1` matching anything. MPE gives each note its own channel, so channel and key find it; a key held on two channels is two voices.
- Each value ramps linearly over `set_expression_smoothing` (5 ms by default) as `advance` runs; one sent before the voice's first sample (at the note-on's own sample, or MPE's initial bend, pressure and CC 74) is taken at once, so the note does not swoop. A new note starts neutral: unity volume, centre pan, no detune, zero for the rest.
- `NoteExpressions` is the per-voice table on its own, for a voice list of your own.
- The format side (CLAP, VST3, MPE) is in [EXPRESSION.md](EXPRESSION.md); `examples/expression_synth` is a complete synth, proven in every format.

### Sample playback

```rust
use openplugin_dsp::{playback_ratio, Quality, SincKernel, SincPlayer};

// prepare (allocates the table once; share it between voices):
let kernel = SincKernel::new(Quality::High);
// note on:
let mut player = SincPlayer::new();
player.start(playback_ratio(root_hz, note_hz, file_sample_rate, host_rate));
player.set_loop(Some((loop_start, loop_end))); // or None for a one-shot
// per sample:
let y = player.next(&kernel, &sample_data);
// pitch bend: player.set_ratio(new_ratio);
```

The kernel is a Kaiser-windowed sinc stored as a table of 256 to 2048 phases per input sample (a polyphase decomposition) with linear interpolation between phases. Reading up in pitch (ratio above 1) stretches the kernel so material that would fold above the new Nyquist is filtered first; the ratio is limited to 1/64 to 16. Weights are normalised, so a constant reads back exactly.

| `Quality` | taps | passband edge (cycles/sample) | ripple | stopband (measured) |
| --- | --- | --- | --- | --- |
| `Low` | 16 | 0.27 | 0.016 dB | -59.1 dB |
| `Medium` | 32 | 0.34 | 0.0015 dB | -80.0 dB |
| `High` | 64 | 0.40 | 0.0002 dB | -99.9 dB |
| `Best` | 128 | 0.44 | 0.00002 dB | -118.9 dB |

Folding test (a 0.30 cycles/sample tone read at ratio 1.7 would land above Nyquist): the residue is -60.4, -84.4, -101.3 and -132.3 dB for the four qualities, and a tone that stays in band keeps unit gain to within 0.14 % (`Low`) or better. `SincConfig` sets the taps, attenuation and phases by hand.

## Neural models

`openplugin_dsp::neural` runs small neural networks for amp and pedal models, one sample at a time: `Dense` (identity, tanh, ReLU, sigmoid), `Gru`, `Lstm` and a causal dilated `Conv1d`, chained by a `Model` with input size 1 (audio) or 2 (audio and a conditioning value such as a gain knob) and output size 1, with an optional residual (`output + input`). The equations are written from the papers: Cho et al. 2014 (GRU, reset gate before the recurrent matrix; frameworks that apply it after, as cuDNN does, compute a different function), Hochreiter and Schmidhuber 1997 with the forget gate of Gers, Schmidhuber and Cummins 2000 (LSTM, no peepholes), van den Oord et al. 2016 (dilated causal convolution; the gated activation inside a WaveNet block is not modelled). It is a separate implementation, not a port of any existing amp-model runtime. The exact formulas, the limits and the JSON format are in the module docs.

### Load off the audio thread, run on it

```rust
use openplugin_core::worker::loader;
use openplugin_dsp::neural::Model;

// constructor: the audio side starts with no model
let (mut loader, mut slot) = loader::<Option<Model>>(None, 2);
// UI thread, when the user picks a file (parse + allocate happen on the worker):
let text = std::fs::read_to_string(path)?;
loader.submit(move || Model::from_json(&text).ok())?;
// audio thread, top of process:
slot.poll();
if let Some(model) = slot.get_mut() {
    for s in buf.iter_mut() { *s = model.process_sample(*s, drive); }
}
```

`Model::from_json` returns a `ModelError` that names the field (`layers[0].w_h has 26 values, expected 27`). Call `model.reset()` on transport stop or a parameter jump. `process_sample` and `process_block` do not allocate (a counting allocator test proves it) and treat NaN or infinite input as 0.

### JSON (version 1)

```json
{ "version": 1, "sample_rate": 48000, "input_size": 1, "residual": true,
  "layers": [
    { "type": "gru",   "in": 1, "hidden": 2, "w_x": [6 numbers], "w_h": [12], "b": [6] },
    { "type": "dense", "in": 2, "out": 1, "activation": "identity", "weights": [2], "bias": [1] } ] }
```

Matrices are flat, row-major, one row per output unit. GRU row blocks are z, r, n; LSTM blocks are i, f, g, o; a `conv1d` weight is `out x kernel x in`, tap 0 (the current sample) first. Unknown or missing fields, NaN or infinite numbers, wrong lengths, sizes over 512 (kernel 64, dilation 4096, 256 layers, 4 million weights counting the history each `conv1d` layer keeps, 64 MiB of text) and layers that do not chain are errors. A complete example is `crates/openplugin-dsp/tests/data/tiny_model.json`.

### Sample rate

A model is trained at one rate (`Model::sample_rate()`), and its memory is counted in samples. `rate_ratio(host)` is `host / trained`. When it is not 1, resample to the trained rate (`LinearPhaseOversampler` for integer ratios, `SincKernel` otherwise), run the model, and resample back; the model never resamples, and the resampler's latency is yours to report. Running a 48 kHz model at 96 kHz unchanged halves every time constant and shifts the sound up.

### Silence and DC

A model with non-zero biases outputs a small DC level for silent input, like the trained amp. A plugin that must be silent for silence (the conformance kit's reset check demands it) should train without biases or high-pass the output. Recurrent states and the output are flushed to zero below 1e-30, so decay never reaches denormals.

### Proof and cost

* Output against an independent plain-`f64` reference of the same equations, written in the test from the JSON alone: ten stacks (Dense with all four activations, GRU, LSTM, Conv1d with dilation, hidden sizes 1 to 64, two-input conditioning, residual), 10 000 samples each, worst absolute error 1.4e-7 (tolerance 1e-5).
* Single-unit GRU and LSTM with chosen weights, three steps against hand-computed values, and a convolution whose impulse response is its kernel at the dilated taps.
* Hostile files: wrong sizes, mismatched lengths, NaN and infinity spellings, `1e999`, sizes of 2^40, kernel and dilation over the limits, 100 000-deep nesting, all refused with an error and without allocating the declared size.
* `openplugin-testing` conformance kit on an LSTM amp with random weights loaded through `worker::loader`.

The matrix-vector product stores the weights transposed at load, so each product is `out[0..rows] += column * x[c]` over contiguous slices: pure vertical multiply-adds that the compiler vectorises (NEON here), with no horizontal sum per row. A first version that took one dot product per row (eight accumulators, then a horizontal reduction) was 1.8 times slower on LSTM 64 (1945 us per block against 1098 us).

CPU per 512-sample block at 48 kHz, one hidden layer plus a one-output dense layer, `--release`, best of 30 timings, Apple Silicon (`cargo test --release -p openplugin-dsp --test neural -- --ignored --nocapture`). Real-time fraction is time per block divided by the 10.67 ms the block lasts:

| layer | us / block | real-time fraction |
| --- | --- | --- |
| LSTM 16 | 176 | 0.017 |
| LSTM 32 | 407 | 0.038 |
| LSTM 64 | 1098 | 0.103 |
| GRU 16 | 155 | 0.015 |
| GRU 32 | 368 | 0.035 |
| GRU 64 | 817 | 0.077 |

So one LSTM 64 voice uses about a tenth of a core; a stereo plugin running two of them needs a fifth. `set_fast_activations(true)` swaps `tanh` for a [7/6] rational (error about 1e-4 at its clamp) and the logistic function built on it; on this machine it saves 0 to 9 percent (LSTM 64 1085 us, GRU 64 743 us), so the matrix products, not the activations, dominate and it is off by default. In the reference test its error is below 2e-3, but the activations in that test are small, where the rational is most accurate; do not read the 1e-7 it prints as its bound.

Not covered: peephole LSTMs, bidirectional or multi-layer cuDNN weight packing (export each layer separately), the gated blocks and skip sums inside WaveNet, batch norm, and f64 or quantised weights.

## FIR design and phase

All of this designs on a worker thread (it allocates); only the finished taps reach the audio thread. Sources: Oppenheim and Schafer, "Discrete-Time Signal Processing" (windowed sinc, Kaiser's formulas, the real cepstrum and minimum phase); Parks and Burrus, "Digital Filter Design" (least squares); Smith, "Spectral Audio Signal Processing" (spectral factorisation of a linear-phase design); Vaidyanathan, "Multirate Systems and Filter Banks" (half-band filters). Parks-McClellan (Remez) is not implemented.

### Windowed sinc and Kaiser

```rust
use openplugin_dsp::{design_kaiser, design_windowed, kaiser_attenuation_db, FirKind, WindowKind};

// 80 dB, 500 Hz transition, cutoff (-6 dB point) 6 kHz at 48 kHz: 483 taps, odd.
let taps = design_kaiser(FirKind::LowPass { cutoff_hz: 6000.0 }, 48_000.0, 80.0, 500.0)?;
// Any window from windows.rs, your own length (odd for HighPass / BandStop):
let hp = design_windowed(FirKind::HighPass { cutoff_hz: 80.0 }, 48_000.0, 1023, WindowKind::Blackman)?;
// From a ripple and attenuation pair (the stricter deviation rules):
let a = kaiser_attenuation_db(0.01 /* dB peak ripple */, 60.0);
```

Measured at 48 kHz (peak over the whole stopband; ripple over the whole passband):

| spec (A dB, transition) | Kaiser estimate | stopband peak | passband ripple | achieved transition |
| --- | --- | --- | --- | --- |
| 60 dB, 1000 Hz | 175 taps | -59.6 dB | 0.0087 dB | 1085 Hz |
| 80 dB, 500 Hz | 483 taps | -80.2 dB | 0.0009 dB | 521 Hz |
| 100 dB, 2000 Hz | 155 taps | -100.0 dB | 0.0001 dB | 2049 Hz |

The formula is an estimate: attenuation lands within 0.4 dB and the transition within 9 % of the request. Pad the spec by a dB if it is a hard limit. High-pass, band-pass and band-stop at 70 dB / 800 Hz come out at 261 taps and meet the stopband to within 2 dB of the request.

### Least squares

```rust
use openplugin_dsp::{design_least_squares, ls_grid, LsBand};
let bands = [LsBand::flat(0.0, 5000.0, 1.0, 1.0), LsBand::flat(7000.0, 24_000.0, 0.0, 1.0)];
let fit = design_least_squares(101, 48_000.0, &ls_grid(&bands, 48_000.0, 101))?;
// fit.taps, fit.rms_error, fit.condition_estimate
```

Bands may slope (`gain_lo` to `gain_hi`) and carry weights; arbitrary grids go in as `LsPoint`s. It solves the normal equations by Cholesky. With the grid covering the band, conditioning is about 5; leave a wide gap with many taps (801 taps, a 10 kHz gap) and the estimate rises to 3e5; a longer or wider gap fails with `FirError::Singular` rather than returning noise. Measured: 101 taps, 5 kHz / 7 kHz edges, RMS amplitude error 7.9e-5, against 9.0e-4 for a Kaiser design on the same measure; weighting the stopband by 100 lowers the stopband peak.

### Linear-phase EQ from a curve

```rust
use openplugin_dsp::{linear_phase_eq, linear_phase_latency, EqPoint, WindowKind};
let curve: [EqPoint; 4] = [(100.0, 0.0), (1000.0, 12.0), (3000.0, 0.0), (8000.0, -9.0)];
let taps = linear_phase_eq(&curve, 48_000.0, 2049, WindowKind::Kaiser { beta: 8.0 })?;
let latency = linear_phase_latency(taps.len()); // (N-1)/2 = 1024, report via Plugin::latency
```

The curve is linear in dB over log frequency and flat outside its ends. Taps are exactly symmetric; the measured group delay error is 5e-12 samples; the magnitude is within 0.15 dB of the curve at test points for 2049 taps. Resolution is limited by the length: about `4 fs / N` smoothing.

### Minimum-phase and mixed-phase EQ

```rust
use openplugin_dsp::{minimum_phase_eq, mixed_phase_eq, partial_energy};
let min = minimum_phase_eq(&curve, 48_000.0, 2049)?;       // almost no latency
let mix = mixed_phase_eq(&curve, 48_000.0, 2049, 0.5)?;    // half the pre-ringing, about half the delay
let kept = partial_energy(&min, 256);                       // share of energy in the first 256 taps
```

The cepstral method uses an FFT of at least 32 times the length; a 4x larger FFT changes the taps by 1.5e-8, so aliasing is not the limit. At 2049 taps against a linear-phase design of the same curve: magnitude within 0.02 dB of the target; group delay at 1 kHz 33 samples against 1024; 99.9965 % of the energy in the first 256 taps against 2.5e-10 for linear phase. Mixed phase at amount 1, 0.5, 0 has 3.8, 258 and 512 samples of delay at 400 Hz. Minimum phase changes the phase, so apply the same filter to both channels of a stereo pair, and expect phase differences against the dry signal in parallel mixes.

### Handing taps to a running convolver

```rust
use openplugin_core::worker::loader;
use openplugin_dsp::partitioned::{ConvolverConfig, Layout};

// prepare:
let config = ConvolverConfig::new(Layout::Mono, 4096);
let mut conv = config.build()?;                       // audio-side state
let (mut loader, mut slot) = loader(config.build_ir(&[&[1.0]])?, 4);

// UI / message thread, when the curve changes:
let cfg = config.clone();
loader.submit(move || cfg.build_ir(&[&minimum_phase_eq(&curve, 48_000.0, 1024).unwrap()]).unwrap())?;

// audio thread, every block:
slot.poll();                                          // picks up the new ConvolutionIr
conv.process_mono(slot.get(), block);
```

`tests/fir_swap_no_alloc.rs` runs this with a counting allocator: no allocation or free on the audio thread across the swap and the blocks after it, and the output equals direct convolution with the designed taps (max difference 6e-8). The swap switches the impulse between blocks, so a sharp change can click; crossfade two convolvers if the EQ moves fast. A linear-phase EQ adds `(N-1)/2` samples of latency.

### Minimum-phase half-band oversampling

```rust
use openplugin_dsp::MinPhaseHalfband;
let mut os = MinPhaseHalfband::design(44_100.0, 20_000.0, 80.0)?; // prepare, allocates
os.upsample_2x(&input, &mut doubled);       // same call shape as Oversampler2x
/* process at 2x */
os.downsample_2x(&doubled, &mut output);
```

`Oversampler2x` is this type designed at 0.45 fs and 80 dB. The prototype (Kaiser, linear phase, asked for `2A + 10` dB) is spectrally factored into a minimum-phase filter of about half its length. Measured at 44.1 kHz base rate:

| passband edge / rejection | taps (at 2x) | stopband (24.1 kHz and up) | passband ripple | group delay, DC to edge (base samples) | linear-phase equivalent |
| --- | --- | --- | --- | --- | --- |
| 18 kHz / 60 dB | 48 | -61.8 dB | 2e-6 dB | 0.97 to 2.56 | 10.0 |
| 20 kHz / 80 dB | 123 | -81.5 dB | below 1e-6 dB | 1.40 to 6.50 | 27.0 |
| 20 kHz / 100 dB | 153 | -101.0 dB | below 1e-6 dB | 1.72 to 7.89 | 34.5 |

Signal path at 80 dB: a 10 kHz tone upsamples to unity (1.0002) with its image at 34.1 kHz 78 dB down (the measurement window limits this reading; the filter response above is the reference), a 2x-rate tone that folds onto 10 kHz leaves -85 dB, and a 5 kHz round trip has unity gain. The delay is not constant, so the pair is not linear phase: use it where phase at the band edge does not matter (non-linear processing, most effects). Taps are `f32`, which bounds usable rejection to about 130 dB.

## Virtual analog

Zero-delay-feedback filters, wave digital filters and a tape model. Sources are in the module docs; where a paper's exact equation was not available the derivation is ours and says so. All are allocation-free, `f64` inside, treat a non-finite input as 0 and recover from it.

### Ladder, diode ladder and Korg-35 filters

```rust
use openplugin_dsp::{DiodeLadder, Korg35, Korg35Mode, TransistorLadder};

let mut ladder = TransistorLadder::new(sample_rate); // 4 poles, tanh per stage
ladder.set_cutoff(800.0);      // Hz; |H| = 1/(4-k) here
ladder.set_resonance(0.9);     // k = 4 r, self-oscillation at 1.0
ladder.set_drive(2.0);         // gain before the first tanh
ladder.set_poles(4);           // tap 1..=4
// per sample (cutoff and resonance may change every sample):
let y = ladder.process_sample(x);

let mut diode = DiodeLadder::new(sample_rate);   // k = r * 901/49, oscillates at 1.195 fc
let mut korg = Korg35::new(sample_rate);         // 2-pole Sallen-Key, K = 2 r
korg.set_mode(Korg35Mode::HighPass);
```

The transistor ladder places a `tanh` at the input of each stage and in the feedback sum, and solves the one unknown (the loop input) per sample by Newton's method inside a bracket that always contains the root, so it cannot diverge; the diode ladder solves its 4x4 system by damped Newton; the Korg-35 solves a scalar monotone equation. All three are capped (16, 16 and 12 iterations; typically 2 to 4).

Measured (tests in `crates/openplugin-dsp/tests/va_proof.rs`), small signal against the linear analog prototype with the bilinear frequency mapping (rates 44.1, 48, 96, 192 kHz, cutoffs 1 to 4 kHz, several resonances):

| filter | worst magnitude error | worst phase error |
| --- | --- | --- |
| transistor ladder, `1/((1+s)^4 + k)` | 0.0041 dB | below 1e-4 rad |
| diode ladder, `1/(s^4+7s^3+15s^2+10s+1+k)` | 0.0001 dB | |
| Korg-35 low-pass and high-pass, `1/(s^2+(2-K)s+1)` | 0.0002 dB | |

At 192 kHz the transistor ladder's resonance peak (k = 3.6) is at 973.3 Hz and 11.14 dB against 973.3 Hz and 11.14 dB for the unwarped analog prototype. Self-oscillation: below the critical resonance a kick decays to nothing (below 1e-8 after 3 s); above it a bounded oscillation grows (transistor ladder r 1.05: 996 Hz at 1 kHz cutoff, amplitude 0.08; diode ladder r 1.1: 1104 Hz, about 1.2 times the cutoff as derived; Korg-35 r 1.05: 1008 Hz). With white noise in and cutoff (20 Hz to 0.45 fs), resonance (0 to 1.25) and drive (0 to 8) random every sample for 60 000 samples at 44.1 and 192 kHz, the outputs stay finite and below 4.2; the ladders use at most 10 iterations.

### Wave digital filters and the diode clipper

```rust
use openplugin_dsp::{Capacitor, DiodePair, DiodeParams, Parallel, ResistiveVoltageSource, WdfPort};

let mut tree = Parallel::new(ResistiveVoltageSource::new(2200.0), Capacitor::new(10e-9, sample_rate));
let root = DiodePair::new(DiodeParams::D1N4148);
// per sample:
tree.a.set_voltage(f64::from(x));
let v = root.process(&mut tree);   // reflect up, solve the root, send down
// after changing a component: tree.a.set_resistance(..); tree.refresh();
```

`Series`, `Parallel` and `Inverter` are generic adaptors (adapted towards the root), with `Resistor`, `Capacitor`, `Inductor` and `ResistiveVoltageSource` as leaves, so a circuit is a type and the audio path has no allocation or dynamic dispatch. The root is a `DiodePair` (Werner et al. 2015 via `wright_omega`, plus two Newton steps on the exact `sinh` equation) or a `SingleDiode`. `DiodeClipper` is the finished example.

Against an independent trapezoidal implicit solve of `C dv/dt = (vs - v)/R - 2 Is sinh(v/nVt)` run at 3.07 MHz, maximum error as a share of the output peak (2.2 kohm, 10 nF, 1N4148):

| input | 48 kHz | 96 kHz | 192 kHz |
| --- | --- | --- | --- |
| 200 Hz, 0.3 V | 0.086 % | 0.020 % | 0.005 % |
| 1 kHz, 2 V | 1.9 % | 0.53 % | 0.17 % |
| 1 kHz, 8 V | 5.6 % | 2.8 % | 1.3 % |
| 3 kHz, 4 V | 10.6 % | 5.1 % | 2.2 % |

The remaining error is the bilinear capacitor meeting a clipping edge shorter than a sample, so it falls with the rate and a clipper wants oversampling. Against the same scheme at its own rate the WDF agrees to 3e-8 V, which shows the wave algebra and root are exact.

### Tape (Jiles-Atherton hysteresis)

```rust
use openplugin_dsp::{LinearPhaseOversampler, TapeHysteresis};

let mut os = LinearPhaseOversampler::prepare(4, 1, max_block)?;
let mut tape = TapeHysteresis::new(4.0 * sample_rate); // the model runs at the oversampled rate
tape.set_drive(3.0);       // input gain
tape.set_saturation(0.8);  // field scale, earlier knee
tape.set_width(0.5);       // pinning, loop width
os.process(&[input], &mut [&mut output[..]], |s| s[0] = tape.process_sample(s[0]))?;
// report os.latency_samples() as the plugin latency
```

The model is the Jiles-Atherton equations in normalised form, integrated in the field variable with fourth-order Runge-Kutta (substeps of at most 0.25 field units, 1 to 32), after Chowdhury (DAFx-19). Parameter values are our own, not the paper's; no head-gap or loss filter. Measured: at drive 1 the output against input is a closed loop (closure 1e-6) with remanent values of -0.233 and +0.233 at the input's zero crossings, and the loop area grows from 0.20 (width 0) to 0.53 (width 1). Harmonics grow with drive (odd harmonics dominate): THD 7.0 %, 9.6 %, 11.0 %, 13.3 %, 19.7 % at drives 0.25, 0.5, 1, 2, 4, and the output rms rises monotonically. Aliasing of a 7001 Hz sine at 48 kHz (energy outside the harmonics of the tone, relative to the fundamental): tape at drive 3, saturation 0.8: -17.8 dB at 1x and -43.2 dB with 4x `LinearPhaseOversampler`; transistor ladder at 12 kHz cutoff, drive 10: -14.9 dB and -41.1 dB.

## Physical modelling

Karplus-Strong strings, digital waveguides and modal banks make sound from a physical description instead of a table: a pitch and a decay time go in, a plucked, struck or blown tone comes out. All of them compute for the real sample rate, run in `f64`, never allocate after construction, flush denormals, ignore non-finite settings and read non-finite input as 0. Sources are in the module docs of `pluck.rs`, `waveguide.rs`, `modal.rs` and `phys_common.rs`; nothing is ported.

### Plucked string (Karplus-Strong, Jaffe-Smith)

```rust
use openplugin_dsp::{hz_from_midi, PluckedString, Tuning};

// prepare (allocates; one per voice):
let mut string = PluckedString::new(sample_rate, 25.0); // lowest pitch it must reach
string.set_stretch(0.1);       // Jaffe-Smith S: 0.5 is the original average, near 0 stays bright
string.set_decay(2.5);         // seconds for the first partial to fall 60 dB
string.set_pick_position(0.15);
// note on:
string.set_frequency(hz_from_midi(note as f32)); // the first partial
string.pluck(velocity);        // 0..=1: velocity sets level and brightness
// per sample (or string.process(&mut block)):
let y = string.next();
```

The loop is an integer delay, a first-order allpass for the fractional delay (`Tuning::Allpass`, the default; `Tuning::Integer` is the original algorithm), the loss filter `(1 - S) + S z^-1` with a loop gain chosen for the T60, and up to eight dispersion allpasses when `set_stiffness(B)` is above 0. The tuning allpass is designed for the exact phase delay at the fundamental, counting the loss filter's delay (`a = sin(w (1 - d) / 2) / sin(w (1 + d) / 2)`), so the pitch is right to a hundredth of a cent. `next_with(x)` adds an outside excitation into the loop (a bow, an exciter).

Limits to know: the loop gain never exceeds 1, so when the loss filter alone already decays faster than asked (high notes with `S` near 0.5) the real T60 is shorter than the setting; lower `S` for long high notes. `set_frequency` clamps to the prepared lowest pitch and to a quarter of the sample rate. The pick-position comb is an integer number of samples (`D = round(beta N)`) applied to an excitation that fills only the integer part of the loop, so its notches are shallower than the waveguide string's exact ones (27 dB below the neighbouring partials in the test, beta 0.2).

Measured (`tests/physical_proof.rs`, release build; frequencies by a Hann-windowed DFT maximised by golden-section search):

| Check | Result |
| --- | --- |
| Pitch, allpass tuning, MIDI 28 to 100 in steps of 4, at 44.1, 48, 96 and 192 kHz | worst error 0.008 cent |
| Pitch, integer delay only, same grid | quantisation up to 33.4 cents off the note; the signal matches its own loop model (`partial_frequency`) within 0.12 cent |
| Partials 2 to 4 (allpass tuning), notes 36 to 72 | within 0.002 cent of the loop's phase condition; within 0.03 cent of exact harmonics |
| T60 of the first partial, 0.6 / 1.5 / 4 s, notes 36 to 72, 48 and 96 kHz | within 0.01 % |
| Stiffness, `B = 1e-4`, 196 Hz at 96 kHz, partials 1 to 8 vs `f_k = k f_1 sqrt((1 + B k^2) / (1 + B))` | worst 0.20 cent with 4 sections (0.12 with 8) |
| `B = 4e-4` | 1.56 cents with 4 sections (0.95 with 8); the formula itself moves partial 8 by 21.5 cents |
| `B = 1e-3` | 5.2 cents with 4 sections (3.2 with 8); partial 8 moves 52.8 cents |
| `B = 3e-3` | 17 cents with 4 sections (10 with 8): beyond what one coefficient can do |

The dispersion coefficient is a least-squares fit at partials 2 to 12, weighted towards the low ones, so the error grows with the partial number and with `B`; piano-like values (`B` from 1e-4 to 1e-3 in the mid range) are the intended use, and the first partial is always tuned exactly. `stiff_partial_hz(f1, b, k)` gives the formula.

### Digital waveguide string and bore

```rust
use openplugin_dsp::{BoreEnd, WaveguideBore, WaveguideString};

let mut s = WaveguideString::new(sample_rate, 25.0);
s.set_frequency(196.0);
s.set_decay(3.0);
s.set_pluck_position(0.2);   // fraction of the string
s.set_pickup_position(0.35);
s.pluck(0.8);                // triangular displacement, two half-amplitude waves
let y = s.next();            // or s.next_with(x): x enters at set_input_position

let mut tube = WaveguideBore::new(sample_rate, 25.0, BoreEnd::Closed, BoreEnd::Open);
tube.set_frequency(261.6);   // lowest resonance
let p = tube.next_with(excitation); // pressure at the right end
```

The string is a right-going and a left-going delay line with inverting ends; the loss filter, tuning and optional dispersion are lumped at the bridge. The bore has closed (+1) and open (-1) ends: open-open and closed-closed resonate at `f, 2f, 3f`, closed-open at `f, 3f, 5f` (the loop is then half as long for the same pitch; `physical_length(343.0)` gives the tube length). Positions are fractions of the string length, interpolated linearly between samples; pluck, input and pickup positions put comb notches at partials `k = m / beta`.

| Check | Result |
| --- | --- |
| Pitch, MIDI 28 to 100 in steps of 6, 44.1 to 192 kHz | worst 0.017 cent |
| Partial amplitudes vs `sin(pi k beta) sin(pi k q) / k^2` (pluck beta 0.2, pickup q 0.35), partials 2 to 9 | within 0.005 dB |
| Pluck notches (partials 5 and 10) | 67.7 and 52.6 dB below the theory without a notch |
| Input at 1/4 of the string, pickup at 0.35: partials 4 and 8 | 94.5 and 91.2 dB below partial 1 |
| T60, three notes from 1 to 2.5 s | within 0.1 % |
| Stiffness `B = 4e-4`, partials 1 to 8 | worst 1.56 cents |
| Bore, open-open and closed-closed, harmonics 1 to 4 at 44.1 and 96 kHz | fundamental exact; harmonics within 0.01 cent |
| Bore, closed-open | even harmonics 123 and 126 dB below the odd ones; fundamental exact |

### Modal resonator bank

```rust
use openplugin_dsp::{Exciter, ModalBank, ModalPreset, PresetSettings, Strike};

let mut bank = ModalBank::new(sample_rate, 32);          // allocates once
bank.load_preset(ModalPreset::BarFreeFree, &PresetSettings {
    f1: 440.0, t60: 3.0, decay_tilt: 0.7, gain_tilt: 0.0, modes: 5,
});
// or by hand: bank.set_mode(i, freq_hz, t60_seconds, gain);
let mut hit = Exciter::new(sample_rate, Strike::Mallet { contact_ms: 0.5 });
hit.trigger(velocity);
// per sample:
let y = bank.next(hit.next());
```

Each mode is `y[n] = 2 r cos(w) y[n-1] - r^2 y[n-2] + g sin(w) x[n]` with `r = 10^(-3 / (T60 fs))`, whose impulse response is exactly `g r^n sin(w (n + 1))`: the frequency, the 60 dB time and the amplitude are the settings, not approximations. Coefficients and states are `f64` in arrays (a 30 Hz mode at 192 kHz would detune in `f32`) and the bank sums four modes at a time: 0.8 ns per mode per sample (64 modes, 48 kHz, Apple Silicon, release). A mode at 0.49 of the sample rate or above is silenced.

Presets give ratios from formulas: `BarFreeFree` and `BarClampedFree` (roots of `cos x cosh x = +-1` by Newton: 1, 2.757, 5.404, 8.933 and 1, 6.267, 17.55), `BarSimplySupported` (`n^2`), `Plate { aspect }` (simply supported rectangle, `m^2 + (n a/b)^2`, Leissa 1969) and `Membrane` (zeros of Bessel `J_m`, tabulated in `MEMBRANE_ZEROS` from Abramowitz and Stegun table 9.5; 28 modes up to 14.93). The test evaluates `J_m` by its integral form and checks that every tabulated value is a zero and that no zero below 14.93 is missing. `decay_tilt` makes higher modes die faster (`T60_k = T60_1 (f_1 / f_k)^tilt`) and `gain_tilt` shapes their level.

`Exciter` makes `Strike::Impulse`, `Strike::NoiseBurst { ms }` and `Strike::Mallet { contact_ms }` (a half-sine force pulse of unit area; a short contact excites the high modes, a long one hardly does).

| Check | Result |
| --- | --- |
| Free-free bar, clamped-free bar, 1:1.6 plate, 12-mode membrane; 44.1 and 96 kHz; isolated modes | frequency within 0.009 cent, T60 within 0.02 % of the specification |
| Mode 5 of a free-free bar, level relative to mode 0 | impulse 1.000, 0.15 ms mallet 0.49, 2 ms mallet 0.002 |

### Test instrument

`tests/physical_conformance.rs` is a six-voice plucked-string instrument (notes in, mono out, decay, brightness and pick position as parameters; note-off shortens the decay) that passes the `openplugin-testing` conformance kit (228 sessions, including the allocation check). `tests/physical_no_alloc.rs` changes every setting and strikes every model while a counting allocator is armed: zero allocations and zero frees.

## Multiband and dynamic EQ

Five blocks built from the crossovers, the SVF, the envelope followers, the gain computer, the limiter and the linear-phase oversampler. All are allocation-free after construction, have `f64` filter state where they filter, treat non-finite input as `0.0`, ignore NaN settings, and are proven in `crates/openplugin-dsp/tests/multiband.rs`, `multiband_no_alloc.rs` and `multiband_conformance.rs`.

### Multiband compressor

```rust
use openplugin_dsp::{DynamicsParams, LrOrder, MultibandCompressor};

// prepare (allocates once): 3 bands, LR4, split at 200 Hz and 3 kHz
let mut mb = MultibandCompressor::new(sample_rate, channels, 3, LrOrder::Lr4, &[200.0, 3000.0]);
mb.set_band_params(0, DynamicsParams { threshold_db: -24.0, ratio: 3.0, ..Default::default() });
mb.set_band_link(0.3);          // 0 independent .. 1 every band follows the deepest
mb.set_band_solo(1, false);
mb.set_band_bypass(2, false);
mb.set_band_trim_db(2, -1.5);   // slewed over 5 ms, like solo changes
// process (any block size):
mb.process(&mut [&mut left, &mut right]);
let gr0 = mb.gain_reduction_db(0); // for a meter
```

Each band is a `Dynamics` (compressor, expander or gate), so every parameter of `DynamicsParams` is per band. With every band bypassed, or at unity gain, the sum is flat: measured within 0.0025 dB (limit 0.01) from 20 Hz to 20 kHz for LR2, LR4 and LR8, 2, 3 and 4 bands, at 44.1, 48, 96 and 192 kHz. No latency. Neighbouring bands leak into each other (an LR4 band is only 42 dB down at 1.7 octaves), so a deep reduction in one band shifts what a tone near its edge measures; the static-curve test uses LR8 with the tone three octaves from either edge, and then agrees with the ideal `(1 - 1/ratio)` line within 0.01 dB.

Measured per-band static curve (LR8, mid band of a 100 Hz / 8 kHz split, 1 kHz tone, threshold -26 dB, ratio 4, hard knee, linear-domain decoupled peak detector): gain 0.00, -7.49, -14.99, -19.49 dB at -26, -16, -6, 0 dB input (ideal 0, -7.5, -15, -19.5). Use `Domain::Linear` with `Topology::Decoupled` when the reading must be exact.

### Dynamic EQ band

```rust
use openplugin_dsp::{DynEqKind, DynEqMode, DynamicEqBand, DynamicEqParams};

let mut band = DynamicEqBand::new(sample_rate, channels);
band.set_params(DynamicEqParams {
    kind: DynEqKind::Bell, mode: DynEqMode::Above,
    freq_hz: 3500.0, q: 2.0,
    gain_db: 0.0,                 // resting gain
    threshold_db: -24.0, ratio: 4.0, knee_db: 6.0,
    range_db: -9.0,               // cut up to 9 dB; positive boosts
    attack_ms: 8.0, release_ms: 120.0,
    ..Default::default()
});
band.process(&mut [&mut left, &mut right]);                              // detector on the band's own signal
band.process_sidechain(&mut [&mut left, &mut right], &[&key_l, &key_r]); // or an external key
```

Bell, low shelf and high shelf on the `Svf`. The detector is band-limited to the band (band-pass for a bell, low-pass for a low shelf, high-pass for a high shelf), RMS, calibrated so a sine reads its peak: the threshold is in dBFS of a sine. `Above` engages over the threshold, `Below` under it (upward processing). The engagement `min(|range|, (1 - 1/ratio) excess)` is smoothed in dB by `Ballistics`. The SVF coefficients are recomputed every 125 us (6 samples at 48 kHz) rather than every sample: a bell needs a `tan` and a `powf`, the engagement is smoothed at audio rate, and the TPT filter has no coefficient-change transient. A change below 0.001 dB is not applied. `DynamicEqParams::static_gain_db(level)` is the curve for drawing.

Measured (1 kHz bell, Q 1, threshold -30 dB, ratio 4, range -12 dB): steady gain 0.00, -3.83, -7.58, -11.33, -12.00 dB at -30, -25, -20, -15, -10 dB, against the ideal 0, -3.75, -7.5, -11.25, -12. A step to -20 dB with attack 40 ms reached 63.2 % of its target at 41.0 ms; the release back to quiet left 36.8 % at 120.7 ms (set 120). A quiet external key leaves a tone alone and a loud key cuts it the full 12 dB. A high shelf with an infinite ratio and a 9 dB range cuts 8 kHz by 8.5 dB (the shelf's own gain there) and leaves 200 Hz.

### Transient shaper

```rust
use openplugin_dsp::TransientShaper;

let mut ts = TransientShaper::new(sample_rate);
ts.set_attack(0.6);     // -1..1: soften .. emphasise onsets
ts.set_sustain(-0.3);   // -1..1: shorten .. lift the tail
ts.set_max_gain_db(12.0);
ts.process(&mut [&mut left, &mut right]); // one linked gain
```

A fast and a slow envelope follower (defaults 1/20 ms and 25/150 ms, linear, decoupled peak; Zoelzer, "DAFX", 2nd ed., section 4.2 for the followers); their dB difference `d` is positive on onsets and negative in decays. The gain is `attack * d` on onsets and `-sustain * d` on tails, limited to +-12 dB, faded out below -70 dB so noise floors are not shaped, and smoothed over 0.3 ms. Keep the fast release a few periods of the lowest frequency, or the gain follows the waveform. Measured on a 1 kHz tone burst: attack +1 raised the first 5 ms by 12.0 dB (the limit), +0.5 by 11.7 dB, -0.5 and -1 lowered it by 4.7 and 4.8 dB, steady state unchanged (0.000 dB); on a 60 ms exponential decay sustain +1 lifted the tail by 11.5 dB and -1 lowered it by 11.5 dB with the onset unchanged. The effect is program dependent (the gain tracks the envelope difference in dB); lower `max_gain_db` for gentler shaping.

### De-esser

```rust
use openplugin_dsp::{DeEssDetect, DeEssMode, DeEsser};

let mut de = DeEsser::new(sample_rate, channels);
de.set_frequency(6500.0);  de.set_q(1.5);
de.set_threshold_db(-30.0); de.set_ratio(4.0); de.set_range_db(12.0);
de.set_mode(DeEssMode::SplitBand);       // or WideBand
de.set_detect(DeEssDetect::BandPass);    // or HighPass
de.set_listen(false);                    // true: hear the detector
de.process(&mut [&mut left, &mut right]);
```

Detection is a band-pass (or high-pass) of the input or of a key, into a `Dynamics` compressor. Wide-band multiplies everything by the gain. Split-band with a band-pass detector outputs `x + (g - 1) band`: exact at `g = 1` and exactly `g` at the band centre. With a high-pass detector it outputs `low + g high` of an LR4 split (only half the reduction at the corner itself, where both halves are -6 dB). Measured with a 0.3 amplitude tone, threshold -30 dB, ratio 6, range 15 dB: 7 kHz reduced by 15.0 dB in both modes (band-pass), 200 Hz untouched (0.00 dB); high-pass detection at 4 kHz reduced 7 kHz by 15.0 dB wide-band and 12.3 dB split-band. With a 200 Hz tone riding on the sibilant, split-band leaves it alone (0.00 dB) and wide-band ducks it 15 dB.

### True-peak clipper

```rust
use openplugin_dsp::TruePeakClipper;

// prepare (allocates): 4x, stereo, host blocks up to 512
let mut clip = TruePeakClipper::prepare(sample_rate, 4, 2, 512).unwrap();
clip.set_ceiling_db(-1.0);
clip.set_drive_db(6.0);
clip.set_knee_db(3.0);          // 0 = hard clip, else a tanh knee
clip.set_guard_db(0.0);         // optional extra margin under the ceiling
clip.process(&mut [&mut left, &mut right]);
let latency = clip.latency_samples(); // return from Plugin::latency
```

The curve is linear up to `ceiling - knee`, then `x_k + w tanh((x - x_k)/w)` with `w` the knee width (C1, never reaching the ceiling), or a hard clamp for knee 0. It runs at 2x or 4x on `LinearPhaseOversampler`, then through the crate's lookahead true-peak `Limiter` (1 ms lookahead, 20 ms release) that removes what the decimation filter's ringing adds back, and a final sample clamp. `latency_samples()` is the oversampler's 64 plus the limiter's delay (1 ms plus 48 samples): 160 at 48 kHz, 156 at 44.1 kHz (it was 121 at 48 kHz before the limiter's detector was replaced). Why the limiter: without it a hard-clipped 11 kHz sine at 4x measured 1.8 dB over the ceiling, and clamping samples to the ceiling is no cure (samples pinned at an fs/4 tone's 45-degree phase have an inter-sample peak 3 dB higher).

True-peak result, measured in `tests/true_peak_ceiling.rs` like the limiter's (44.1, 48, 96 and 192 kHz, ceilings -1 and -6 dBFS, inputs 3.5 to 6 dB over full scale; a 16x Hann-windowed-sinc reference and `TruePeakMeter`; worst case over rates and ceilings, dB relative to the ceiling), at 4x with a hard clip:

| Signal | 16x reference | `TruePeakMeter` | 16x reference, old limiter |
| --- | --- | --- | --- |
| full-band white noise | -0.022 | -0.042 | +1.352 |
| pink noise | -0.021 | -0.027 | +0.934 |
| hard square, 1 kHz | -0.025 | -0.093 | +0.077 |
| hard square, period 7 samples | -0.027 | -0.195 | +0.341 |
| sweep, 20 Hz to 0.499 fs | -0.023 | -0.023 | +0.364 |
| impulses | -0.020 | -0.023 | +0.737 |
| hard-clipped drum hits | -0.023 | -0.030 | +1.174 |
| fs/4 sine at 45 degrees | -0.024 | -0.047 | -0.003 |

At 2x with a 6 dB knee the worst case is -0.017 dB. The test asserts at most +0.1 dB for every signal, and `tests/multiband.rs` asserts the same on its own six signals (2x and 4x, knees 0 and 6 dB; worst -0.062 dB). The sample peak never exceeds the ceiling. The limiter inside aims its margin (4.5 dB divided by its lookahead in samples: 0.09 dB at 48 kHz, 0.02 dB at 192 kHz) under the ceiling, so a signal clipped flat comes out that much below it. As for the limiter, a reconstruction filter other than the three it evaluates can read full-band noise a few tenths of a dB higher. Below the ceiling the block is a delayed wire (error 1e-6).

Cost (Apple M1 Max, `tests/limiter_bench.rs`): 1.17 to 1.23 microseconds per sample and channel at 4x (11 % of one core for stereo at 48 kHz, 45 % at 192 kHz), against 1.16 to 1.21 before. Nearly all of it is the linear-phase oversampler; the limiter is about 6 % of it.

## Time and pitch

Three families: a phase vocoder (`TimeStretch`, `PitchShifter`), a low-latency delay-line shifter (`DelayPitchShifter`), and pitch detection (`YinDetector`, `MpmDetector`). All allocate in the constructor and nowhere after; all treat non-finite input as zero; all work at the real sample rate. Every number below is measured by a test in `crates/openplugin-dsp/tests/` (named in each subsection).

### Pitch detection

```rust
use openplugin_dsp::{MpmDetector, PitchDetector, YinDetector};

// prepare (allocates):
let mut det = MpmDetector::new(sample_rate, 50.0, 2000.0); // or YinDetector
let mut ring = vec![0.0f32; det.window()];                  // the plugin keeps the last window()
// every so often, with the newest `window()` samples in order:
let p = det.detect(&ring);
if p.is_voiced(0.8) { /* p.frequency in Hz, p.confidence 0..1 */ }
```

`window()` is about two periods of the lowest frequency asked for (50 Hz at 48 kHz: 1922 samples for YIN, 1922 for MPM; the detector uses the last `window()` samples of whatever slice it is given, and answers `Pitch::NONE` for a shorter one or for silence). `detect` is `O(n log n)`: both compute their autocorrelation with an FFT (`f64`, planned once).

- **YIN** (de Cheveigne and Kawahara, JASA 2002): difference function, cumulative mean normalised difference (CMND), absolute threshold (default 0.15, `set_threshold`), parabolic interpolation. Two choices that differ from a literal reading of the paper, both found by measurement: within the dip under the threshold it takes the lowest point of the whole dip, not the first local minimum (a noisy dip has ripples on its flank; stopping at the first one biased 50 Hz at 96 kHz by 39 cents at 20 dB SNR, now 6), and it interpolates the difference function `d(t)` as the paper's step 5 does, not the CMND (whose running-mean denominator tilts the dip; clean-sine error fell from 1.8 to 0.04 cents). Confidence is `1 - d'(t)`.
- **MPM** (McLeod and Wyvill, ICMC 2005): the normalised square difference function from an FFT autocorrelation and the recursive `m'(t)`, key maxima, first key maximum over `k` times the highest (`k` = 0.93, `set_cutoff`), parabolic interpolation. Confidence is the interpolated NSDF peak (the paper's clarity).

Measured (`tests/pitch_detect_proof.rs`; 50 Hz to 2 kHz in ten steps, at 44.1, 48 and 96 kHz, two phases each; windows of `window() + 512` samples):

| Signal | YIN worst error | MPM worst error | Confidence |
| --- | --- | --- | --- |
| Sine | 0.04 cents | 0.06 cents | at least 0.996 |
| Harmonic (6 partials, 1/k) | 0.39 cents | 0.40 cents | at least 0.985 |
| Missing fundamental (partials 2 to 6 only) | 0.64 cents | 0.64 cents | above 0.8 (asserted) |
| Sine plus white noise at 20 dB SNR | 6.4 cents | 6.2 cents | at least 0.98 |
| White noise (24 realisations) | | | at most 0.14 (YIN), 0.13 (MPM) |

So a threshold of 0.5 to 0.8 on `confidence` separates tone from noise with a wide gap. Limits: a tone needs about two periods in the window (a longer window for lower fundamentals costs time resolution); an octave error is possible on signals whose second harmonic is much stronger than the fundamental when the period is near the top of the range (the missing-fundamental test passes, but this is not a polyphonic or robust-to-everything tracker); vibrato inside the window blurs the period.

### Time stretch

```rust
use openplugin_dsp::{PhaseLocking, TimeStretch, VocoderConfig};

let mut cfg = VocoderConfig::for_rate(sample_rate); // frame ~40 ms, identity locking
cfg.transients = true;                              // reset phases at onsets
let mut ts = TimeStretch::new(channels, sample_rate, cfg);
ts.set_ratio(1.5);                                  // output is 1.5x as long; pitch unchanged

// Offline (allocates the result; exact length round(len * ratio)):
let out = ts.stretch_offline(0, &input);

// Streaming: output length differs from input length, so use push/pop.
let took = ts.push(0, &input_block);         // may take less than the block if output is full
while ts.available(0) > 0 {
    let n = ts.pop(0, &mut out_block);       // finished samples
}
```

Method: analysis frames at a fractional-accurate hop `hop_s / ratio`, synthesis at a fixed `frame / 4`, per-bin phase advance from the measured instantaneous frequency (Flanagan and Golden 1966; Dolson 1986), Hann analysis and synthesis windows normalised like `Stft`. Frames are anchored by their centres, so the output is time-aligned (the first `lead()` output samples precede the input). The ratio may change at any time (0.25 to 4).

Measured (`tests/time_pitch_proof.rs`; harmonic tones at 110, 440 and 1500 Hz; 44.1, 48 and 96 kHz): for ratios 0.5, 0.8, 1.25 and 2 the output length is exactly `round(len * ratio)`, the pitch of the steady state is within 0.001 cents (a spectral-line measurement; it is bin-exact because every bin advances at its measured frequency) and the level is within 1 dB of the input's.

#### Phase locking and phasiness

`PhaseLocking::Identity` is Laroche and Dolson's identity phase locking (IEEE TSAP 1999): spectral peaks propagate their phase, every other bin keeps its analysis phase relative to its peak. `PhaseLocking::None` is the plain per-bin vocoder.

Metric (`tests/time_pitch_quality.rs`, `identity_phase_locking_reduces_phasiness`): phasiness shows as partials smeared over neighbouring bins and beating between them, which a magnitude spectrogram sees. The test signal is a six-partial tone with 1 % vibrato at 5 Hz, whose ideal time-stretched version is known in closed form (the same pitch with the vibrato slowed to `5 Hz / ratio`). The metric is the relative L2 distance between the magnitude spectrograms (Hann 2048, hop 512) of the stretched output and the ideal, away from the ends. Zero is a perfect match, and the metric is exactly 0 at ratio 1 for both.

| ratio | plain | identity locking | reduction |
| --- | --- | --- | --- |
| 0.8 | 0.058 / 0.042 | 0.0041 / 0.0048 | 14x / 9x |
| 1.25 | 0.040 / 0.040 | 0.0039 / 0.0049 | 10x / 8x |
| 1.5 | 0.142 / 0.141 | 0.0025 / 0.0021 | 58x / 68x |
| 2 | 0.470 / 0.466 | 0.0039 / 0.0028 | 122x / 166x |

(first figure 44.1 kHz, second 48 kHz). The test asserts at least a 3x reduction. This is a tonal, slowly modulated signal on which locking should help most; noisy and dense material shows less.

#### Transients

`VocoderConfig::transients` turns on onset handling. An onset is a frame whose half-wave-rectified spectral flux (Bello et al., IEEE TSAP 2005), normalised by the summed magnitude, exceeds `flux_threshold` (0.5); it stays on while the flux is above 0.4 of that so the frames that carry the transient near the middle of the window are caught too. On an onset frame, phases are reset to the analysis phases (the idea of Roebel, DAFx-03, and Duxbury et al., AES 112, 2002), and the frame's energy centroid is moved by a linear-phase ramp from `c` to `mid + ratio * (c - mid)` (clipped to the frame) so the transient lands at its stretched position.

Measured on a click train (0.5 ms broadband bursts, 350 ms apart; `tests/time_pitch_quality.rs`, `transient_option_reduces_smearing`). Spread is the time between 5 % and 95 % of the energy around each click, in ms (a perfect click is about 0.5 ms); timing error is the distance of the energy peak from the ideal `ratio * t`:

| fs | ratio | spread off | spread on | timing error off | on |
| --- | --- | --- | --- | --- | --- |
| 44.1 kHz | 0.5 | 4.66 | 2.29 | 4.32 | 0.17 |
| 44.1 kHz | 0.8 | 2.08 | 1.09 | 0.77 | 0.40 |
| 44.1 kHz | 1.25 | 4.01 | 1.66 | 0.67 | 0.50 |
| 44.1 kHz | 2 | 15.59 | 8.15 | 1.45 | 0.84 |
| 48 kHz | 0.5 | 2.17 | 1.13 | 2.62 | 0.14 |
| 48 kHz | 0.8 | 1.71 | 0.80 | 0.79 | 0.11 |
| 48 kHz | 1.25 | 4.35 | 2.10 | 0.69 | 0.33 |
| 48 kHz | 2 | 15.22 | 8.45 | 1.62 | 1.34 |

The test asserts the mean spread falls to under 0.7 of its value without the option in every row. It halves the smear but does not remove it: at ratio 2 a click still spreads over 8 ms, because a frame that sees the click at the window edge cannot place it inside the frame at twice the distance. Real drum hits (which have tonal content) are less clean than this test.

### Pitch shift (phase vocoder)

```rust
use openplugin_dsp::{PitchShifter, VocoderConfig};

let cfg = VocoderConfig::for_rate(sample_rate);
let mut shifter = PitchShifter::new(channels, sample_rate, cfg);
shifter.set_semitones(-7.0);                  // -12..=+12; or set_ratio
// Plugin::latency: shifter.latency()  (1.5 frames + 64; the same at every ratio)
// per channel, any block size, in place:
shifter.process(ch, &mut block);
```

Method: stretch by the pitch ratio `p` (above), then read the stretched stream `p` samples per output sample with a 24-tap Kaiser-windowed sinc (512 phases). For `p > 1` the bins above Nyquist/`p` are removed in the vocoder frame first, so nothing folds. The alternative, direct bin shifting (Laroche and Dolson, WASPAA 1999), was not used: this path reuses the time stretcher and gives the exact ratio. Formants move with the pitch. Channels are independent (no inter-channel phase locking, so a stereo image can wander a little).

Latency is fixed so a plugin can report it once: `frame / 2 + frame / (2 min_ratio) + 64` samples (a stretch-then-resample shifter needs `frame / (2 p)` samples of look-ahead at ratio `p`, so it is sized for the lowest ratio). That is 3136 samples (65 ms) at 44.1 and 48 kHz and 6208 (65 ms) at 96 kHz for the default range of -12 to +12 semitones; `PitchShifter::with_min_ratio` trades range for latency (a minimum ratio of 0.75, about -5 semitones, gives `frame / 2 + frame / 1.5 + 64` = 2453 samples, 51 ms, at 48 kHz). The impulse latency check of `openplugin-testing` passes on a plugin built from it. Measured latency (energy-centroid delay of a Gaussian burst, `tests/pitch_shift_latency.rs`): equal to the reported value to within 0.1 sample at -12, -7, 0, +3, +7 and +12 semitones, 44.1, 48 and 96 kHz.

Measured pitch (`tests/time_pitch_proof.rs`): sines at 220, 440 and 1000 Hz and a four-partial harmonic tone, shifted by -12, -7, +3, +7 and +12 semitones, at 44.1, 48 and 96 kHz, host blocks of 1 to 1024 samples: every partial within 0.001 cents of the target (asserted under 0.5), no underruns.

The cost is one FFT and one inverse FFT of `frame` points per channel per `frame / 4` input samples (at a ratio of 2, per `frame / 8`), in bursts.

### Pitch shift (delay line)

```rust
use openplugin_dsp::DelayPitchShifter;

let mut ds = DelayPitchShifter::new(channels, sample_rate, 30.0, 2); // 30 ms window, 2 taps
ds.set_semitones(7.0);
// Plugin::latency: ds.latency()  (15.0 ms: 722 samples at 48 kHz)
ds.process(ch, &mut block);
// Optional, for a monophonic tonal input: feed it the detected pitch.
ds.set_period_hz(Some(detected_hz));
```

Method: Dattorro's delay-line modulation (JAES 1997): sawtooth-modulated taps on a `ModDelay` (Hermite reads), crossfaded so a tap is silent when it wraps. Two taps with a short `sin^2` crossfade (`set_crossfade`, default 0.3) are the default; three to six taps use `sin^2` weights over the whole cycle and are rougher on tones, not smoother (more delayed copies are mixed at any moment). Latency is the mean tap delay, 722 samples (15.04 ms) at 48 kHz for 30 ms, and the delay at ratio 1 measured 722.00 samples. The cost is two interpolated reads per sample.

Quality is the price of that latency. The two copies being crossfaded are `W/2` apart, so for a tone of frequency `f` they add as `|w1 + w2 exp(j pi f W)|`: in phase if `f W` is an even integer, out of phase otherwise, and since the weights move that is a level ripple at the wrap rate and a pitch error of up to half a wrap rate. Measured with the perceived pitch (median MPM over a second) on sines (`tests/pitch_shift_latency.rs`, 48 kHz, 30 ms window, two taps, crossfade 0.3):

| shift | 220 Hz | 330 Hz | 1000 Hz |
| --- | --- | --- | --- |
| -12 st | +33.6 cents | -28.7 | +6.8 |
| -7 st | +11.3 | -11.3 | +3.2 |
| +3 st | -0.7 | +1.0 | -0.2 |
| +7 st | -10.4 | +13.3 | -2.2 |
| +12 st | -14.2 | +19.9 | -3.1 |

(level ripple, the 95th over the 5th percentile of 10 ms RMS: 0.1 to 0.9 dB, 1.6 to 6.2 dB at 330 Hz). With full `sin^2` crossfade (`set_crossfade(1.0)`) 220 Hz is worse (+135 cents at -12 st) and 1000 Hz, where `f W = 30`, is exact. Four taps are far worse (up to several hundred cents; some tones cancel almost completely). So do not use more than two taps for tonal input.

`set_period_hz(Some(f0))` is the cure for a monophonic tonal input: the distance between the taps is rounded to a whole number of periods, so the crossfaded copies are in phase. Measured, every one of the 15 cases above is within 0.03 cents with a level ripple of at most 0.7 dB; and with `f0` taken from `MpmDetector` run on the input (`tests/delay_pitch_detected.rs`, 173 Hz harmonic tone, +-7 semitones) the result is within 1 cent (asserted) with no knowledge of the true frequency. The cycle length follows the pitch with a 100 ms time constant. For chords, speech with fast pitch movement or noise, the unsynchronised shifter's roughness is what you get; use the phase vocoder when quality matters more than 15 ms.

Anti-aliasing: shifting up folds content above Nyquist over `r`; the vocoder shifter filters first, this one does not.

### Which one

| | `PitchShifter` | `DelayPitchShifter` |
| --- | --- | --- |
| Latency | 65 ms (frame 2048 at 48 kHz, -12..+12) | 15 ms, adjustable by `W` |
| Tonal quality | exact pitch, no ripple | roughness, exact only with `set_period_hz` |
| Polyphonic input | yes | rough |
| Transients | `transients` option | passes through, shifted |
| CPU | two FFTs per `frame / 4` | two reads per sample |

### Real-time notes

Nothing allocates in `process`, `push`, `pop` or `detect` (`tests/time_pitch_no_alloc.rs`, with NaN and infinity in the input, host blocks of 1 to 1024 samples and shift and stretch changes in the middle). `openplugin-testing`'s conformance kit passes on a plugin built from `PitchShifter` (`tests/pitch_shift_conformance.rs`: all sample rates 22.05 to 384 kHz, block sizes 1 to 8192, hostile input, parameter fuzz, state, layouts, and the latency-by-impulse check against `Plugin::latency`). A sudden change of the pitch ratio changes the stretch of frames already in flight; the reader re-syncs and may glitch once, and `underruns()` counts times it had to hold. Change the ratio smoothly, or from a parameter smoother, to avoid it.

## Vectorised kernels

`openplugin_dsp::simd` holds the hot loops of audio code in three versions: a scalar reference, aarch64 NEON, and x86_64 SSE2 or AVX with FMA. `Kernels::detect()` picks the best one once (NEON is part of aarch64; on x86_64 `is_x86_feature_detected!("avx")` and `("fma")` choose AVX, otherwise SSE2) and stores function pointers. Take it in `prepare` and keep the value; each call afterwards is one indirect call. No kernel allocates (`tests/simd_no_alloc.rs`), all take unaligned slices of any length, and the scalar versions are public in `simd::scalar`. No SIMD crate is used: the code is `core::arch` intrinsics behind a small trait, `#[target_feature(enable = "avx,fma")]` entry points that run only after detection, and a SAFETY comment on every `unsafe` block. It builds on Rust 1.85.

```rust
use openplugin_dsp::simd::{BiquadBank4, Kernels};

let k = Kernels::detect();                       // once, in prepare()
k.gain(&mut out, &input, 0.5);                   // out = 0.5 * input
k.mix_add(&mut bus, &voice, 0.25);               // bus += 0.25 * voice
k.crossfade(&mut out, &dry, &wet, 0.0, 1.0 / n as f32); // linear ramp, g = g0 + step * i
k.cmac_interleaved(&mut acc, &spectrum, &partition);    // acc += spectrum * partition, [re, im, ..]
k.cmac_complex(&mut acc_c, &x_c, &h_c);          // the same on rustfft Complex<f32> slices
k.fir(&mut y, &history_then_block, &taps_reversed);
let d = k.dot(&a, &b);
k.matvec(&mut y, &weights_row_major, &x, Some(&bias));

let mut bank = BiquadBank4::new(&[[b0, b1, b2, a1, a2]; 4]); // off the audio thread
bank.process_interleaved(&mut frames_of_four_channels);
```

### The kernels and their layouts

| Kernel | Does | Layout |
| --- | --- | --- |
| `gain`, `scale`, `mix_add` | `y = a*x`, `x *= a`, `y += a*x` | plain slices |
| `crossfade` | `y = a*(1-g) + b*g`, `g = g0 + step*i` | `g` is computed from the index, not accumulated, so every path gives the same ramp; blocks up to 2^24 |
| `cmac_interleaved`, `cmac_complex` | `acc += x*h`, complex | `[re0, im0, re1, im1, ..]`, the memory layout of `Complex<f32>` that `partitioned.rs` uses |
| `cmac_split` | the same | separate `re` and `im` slices |
| `fir` | `y[n] = sum_k taps_rev[k] * x[n+k]` | taps **reversed**; `x` is `taps-1` samples of history, then the block, so `x.len() >= y.len() + taps - 1`; any tap count |
| `dot`, `matvec` | dot product, `y = W x + bias` | row-major `W[row * cols + col]` |
| `BiquadBank4` | a cascade of any number of sections on four channels at once | audio interleaved by frame `[c0 c1 c2 c3 ..]` (`process_interleaved`) or four planar slices (`process`, which transposes through a stack buffer); coefficients `[b0, b1, b2, a1, a2]` shared by the four channels; state of section `s` is `[z1 of c0..c3, z2 of c0..c3]`; transposed direct form II |

A FIR in direct form needs the history in one buffer. Keep `taps-1` samples of history ahead of the block (copy the block's tail to the front after each call, or use a double-length ring), and store the taps reversed once at design time. The kernel vectorises across outputs: for each tap it multiplies a broadcast tap by several unaligned vectors of the history, so the sum for every output runs in increasing tap order with no horizontal reduction at the end.

`BiquadBank4` is SIMD across channels: one register holds the same state variable of four channels, so one instruction advances four independent filters, the opposite of vectorising along time (which a recursive filter forbids). It suits two stereo pairs (mid/side plus a linked bank), four voices, or four bands. Up to four sections keep their coefficients and state in registers for the whole block; a longer cascade reads and writes the state per sample and is slower. On x86_64 the AVX table runs this kernel on the 128-bit register as well: eight channels would be a different API and the cascade is latency-bound. Unlike `Biquad` it does not guard against NaN or flush denormals; do that around it.

### Equality with the scalar reference

The scalar twin fixes the order of operations and the vector paths follow it.

- **Bit-identical on every path:** `gain`, `scale`, `mix_add`, `crossfade`, `BiquadBank4`. They use separate multiply and add, never a fused multiply-add.
- **Bit-identical on SSE2 and scalar; within the last bit on NEON and AVX+FMA:** `cmac_*`, `fir`, `dot`, `matvec`. NEON and AVX use a fused multiply-add (one rounding instead of two), so a result can differ from the scalar one by a few units in the last place. The tested bound is `n * f32::EPSILON * sum(|terms|)` for a sum of `n` terms.
- `dot` and `matvec` sum in the same order on every path (sixteen logical lanes, folded `i + 8`, `i + 4`, then `(s0 + s2) + (s1 + s3)`, then the tail element by element), so vector and scalar differ only by the fusing.
- NaN and infinity propagate as in the scalar code; the tests put NaN and both infinities into the kernels and compare. The one exception is a product that overflows to infinity in a scalar multiply and cancels in the next subtraction, where a fused path keeps the exact value; it needs magnitudes above 1e19.
- Lengths are checked with `assert!` and panic on mismatch; that is a programming error, not an input case.

Tests (`simd::tests`, `tests/simd_no_alloc.rs`): random inputs at lengths 0, 1, 3, 7, 8, 9, 15, 16, 17, 33, 255 and 1023, slices starting at odd offsets so they are not 16-byte aligned, FIR with 1 to 255 taps, `matvec` shapes from 1x1 to 7x1023, `BiquadBank4` with 1 to 8 sections in both entry points, and an eight-lane generic run (`simd::tests::emu`) that checks the AVX-width unrolling and tails exactly on any machine.

### Measured

`cargo test -p openplugin-dsp --release --lib simd::tests::bench_report -- --ignored --nocapture` prints the table. Apple Silicon, `--release`, a 1024-sample block, best of five, ns per call; the scalar column is plain Rust that LLVM auto-vectorises where it can. The x86_64 columns are the x86_64 build run under Rosetta 2.

| Kernel | scalar | NEON | speed-up | Rosetta scalar | SSE2 | speed-up |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `gain` 1024 | 55 | 54 | 1.0x | 73 | 79 | 0.9x |
| `mix_add` 1024 | 69 | 70 | 1.0x | 103 | 105 | 1.0x |
| `crossfade` 1024 | 443 | 199 | 2.2x | 521 | 264 | 2.0x |
| `cmac_interleaved` 1024 bins | 430 | 472 | 0.9x | 391 | 428 | 0.9x |
| `fir` 64 taps x 1024 | 24 400 | 3 650 | 6.7x | 38 800 | 4 530 | 8.6x |
| `dot` 1024 | 447 | 67 | 6.7x | 589 | 81 | 7.3x |
| `matvec` 64x64 | 2 010 | 255 | 7.9x | 2 540 | 417 | 6.1x |
| `BiquadBank4`, 3 sections x 4 channels x 1024 frames | 15 050 | 3 680 | 4.1x | 19 170 | 3 670 | 5.2x |

How to read it:

- **Gain, mix and the complex multiply-accumulate gain nothing.** LLVM already vectorises these elementwise loops, and they are limited by memory, not arithmetic (section 7 of [PERFORMANCE.md](PERFORMANCE.md) found the same for a simple map). The scalar `mac` loop in `partitioned.rs` is already at this speed; switching it to the kernel buys about nothing on its own. The kernels exist so the path is explicit and tested, not because they beat the compiler here.
- **Reductions and recursions are where hand-written SIMD wins.** The compiler may not reassociate a float sum, so a scalar `dot` is one dependency chain; the kernels keep sixteen independent partial sums. `fir`, `dot` and `matvec` are 6 to 9 times faster, `BiquadBank4` four to five times, `crossfade` twice (the compiler does not vectorise the index-derived ramp).
- Expected gain when adopted, as an estimate and not a measurement: the `neural.rs` matrix-vector products and any direct FIR about 6 to 8 times on those loops; a `LongConvolver` is dominated by its FFTs and its multiply-accumulate is already vectorised, so little; biquad cascades by running four channels or bands in one bank, about 3 to 4 times. Adopting the kernels inside `partitioned.rs` and `neural.rs` is a separate follow-up and changes nothing there yet.
- **What was not run.** Rosetta 2 translates x86_64 code to the Apple CPU and reports no AVX or FMA, so the `AvxFma` path compiled (`cargo check --target x86_64-apple-darwin -p openplugin-dsp --tests`) but never executed on real hardware here; only its width-dependent logic was run, through the eight-lane test. Its intrinsics (`_mm256_*` shuffles, unpacks, FMA) are untested on a CPU. The x86 numbers are Rosetta's, not an Intel or AMD chip's; run the benchmark and `cargo test -p openplugin-dsp simd` on real x86_64 hardware to complete the picture.

## Spectral repair

`SpectralRepair` is a spectral gate and a noise reducer driven by a learned noise profile or by its own noise tracker, built on the `Stft` of the Spectral section. Every hop it computes a real gain per bin from the frame power `P = |X_k|^2` and the learned noise power `N_k`, smooths it, and multiplies the bin. Phase is untouched. It uses sqrt-Hann analysis and synthesis at `frame / 4` hop (exact COLA), so latency is the STFT's, `frame` samples, from `latency()`.

```rust
use openplugin_dsp::{GainRule, RepairConfig, RepairParams, SpectralRepair};

let mut r = SpectralRepair::new(RepairConfig::new(48_000.0, 2, 2048))?;   // prepare
r.set_params(RepairParams {
    amount_db: 18.0,
    rule: GainRule::MmseStsa,
    decision_directed: true,
    over_subtraction: 1.0,
    ..RepairParams::default()
});
r.start_learning();            // feed a second or two of noise-only audio...
r.process_in_place(0, noise);
r.stop_learning();             // ...the profile is the mean power per bin
r.process_in_place(0, audio);  // audio path: no allocation
let bytes = r.save_profile();  // versioned bytes for plugin state
```

### Gains

Sources: S. F. Boll, "Suppression of acoustic noise in speech using spectral subtraction" (IEEE Trans. ASSP 27(2), 1979); M. Berouti, R. Schwartz and J. Makhoul, "Enhancement of speech corrupted by acoustic noise" (ICASSP 1979) for the over-subtraction factor `alpha` and the spectral floor `beta`; Y. Ephraim and D. Malah, "Speech enhancement using a minimum mean-square error short-time spectral amplitude estimator" (IEEE Trans. ASSP 32(6), 1984) for the MMSE-STSA gain and the decision-directed a-priori SNR, and "Speech enhancement using a minimum mean-square error log-spectral amplitude estimator" (IEEE Trans. ASSP 33(2), 1985) for the LSA gain; I. Cohen and B. Berdugo, "Speech enhancement for non-stationary noise environments" (Signal Processing 81(11), 2001) for the OM-LSA presence weighting; T. Gerkmann and R. C. Hendriks, "Unbiased MMSE-based noise power estimation with low complexity and low tracking delay" (IEEE Trans. ASLP 20(4), 2012) for the tracker; Abramowitz and Stegun 9.8.1 to 9.8.4 for the Bessel functions and 5.1.22 for the exponential integral. Written from the papers. For the musical-noise measures below: Y. Uemura, Y. Takahashi, H. Saruwatari, K. Shikano and K. Kondo, "Automatic optimization scheme of spectral subtraction based on musical noise assessment via higher-order statistics" (IWAENC 2008); O. Cappe, "Elimination of the musical noise phenomenon with the Ephraim and Malah noise suppressor" (IEEE Trans. Speech and Audio Processing 2(2), 1994).

| Mode or rule | Gain |
| --- | --- |
| `Gate` | `1` where `P >= N 10^(threshold/10)`, else the floor |
| `SpectralSubtraction` | `sqrt(max(P - alpha N, beta N) / P)` |
| `Wiener` | `xi / (1 + xi)` |
| `MmseStsa` | `(sqrt(pi)/2) (sqrt(v)/gamma) e^(-v/2) [(1+v) I0(v/2) + v I1(v/2)]`, `v = xi gamma / (1 + xi)` |
| `LogSpectralAmplitude` | `xi/(1 + xi) e^(E1(v)/2)`, `v = xi gamma / (1 + xi)`, `E1` the exponential integral |
| `OmLsa` | `g_lsa^p G_min^(1 - p)` with the presence probability `p` of the tracker |

`gamma = P / (alpha N)`. The a-priori SNR `xi` is `max(gamma - 1, 0)`, or with `decision_directed` the estimate `a A_{t-1}^2 / (alpha N) + (1 - a) max(gamma - 1, 0)` with `a = 0.98` and `A_{t-1}^2` the previous frame's clean-power estimate, floored at -25 dB (Ephraim and Malah's values). The exponential is folded into exponentially scaled Bessel functions, so a large `v` cannot overflow; they are checked against the power series, and the MMSE gain against a hand value, in `spectral_repair.rs`.

The spectral floor `beta` applies to every rule. `amount_db` is separate and is the deepest the gain may go: `floor = 10^(-amount_db/20)`, so noise is lowered rather than muted. Measured with the gate (threshold far above the noise, so every bin is closed) the reduction is the amount exactly, 6.00, 12.00, 24.00 and 40.00 dB for those settings. Spectral subtraction on pure noise reaches less than `amount_db` (2.98, 5.75, 10.25 and 15.25 dB for 3, 6, 12 and 24 dB with `alpha = 3`) because the strongest 5 % of noise bins exceed `3 N` and pass.

### Smoothing and musical noise

Raw gains are smoothed by a box average over `2r + 1` bins (`freq_smooth_bins`), then per bin over frames with a one-pole whose time is `attack_ms` when the gain rises (the gate opens) and `release_ms` when it falls. "Listen to removed" outputs `X (1 - g)`, the exact complement, so remains plus removed equals the input (checked to 1e-5).

Musical noise is a residual of isolated time-frequency peaks that come and go. Two measures on the residual of noise-only input, both over the bin power of a Hann 1024 analysis at 75 % overlap: the kurtosis ratio of Uemura et al. (2008) (kurtosis of the residual's bin power over that of the input noise; 1 for a quieter copy of Gaussian noise), and the coefficient of variation of the bin power, the variance of the residual spectrum over time normalised by its mean (1 for Gaussian noise). Measured (`tests/spectral_repair_proof.rs`, white noise, 40 dB of reduction, no spectral floor):

| Rule | smoothing off | time 20/120 ms | freq 4 bins + time 40/200 ms |
| --- | --- | --- | --- |
| Spectral subtraction | 6.64, 2.35 | 4.37, 1.69 | 4.16, 1.41 |
| Wiener | 12.28, 2.84 | 7.75, 1.98 | 5.54, 1.48 |
| MMSE-STSA, decision-directed | 13.70, 1.47 | 1.83, 1.13 | 1.22, 1.03 |
| Gate | 4.63, 2.28 | 3.10, 1.64 | 4.29, 1.43 |

(kurtosis ratio, coefficient of variation; the input is 9.18 and 1.00.) Smoothing over frames lowers both for every rule. Smoothing across bins alone does not lower them in this measure: it makes the reduction deeper (a lone surviving bin is averaged down with its closed neighbours), which leaves a sparser residual, and bins of a Hann analysis are correlated over about three neighbours anyway. Use it together with time smoothing. Decision-directed MMSE-STSA with smoothing leaves an essentially Gaussian residual (Cappe, 1994, found the same of the decision-directed estimate). Decision-directed Wiener without time smoothing is the worst case measured (kurtosis ratio above 400 at 37 dB of reduction): it locks bins on and off.

### Results

White noise of standard deviation 0.1 (learned from 2 s of a different noise sequence), 2048-sample frame at 48 kHz, tone of 0.3 amplitude at 1000.37 Hz (6.5 dB SNR), harmonic signal of 8 partials on 220 Hz (6.8 dB). SNR out is the clean component's power over the power of `output - clean` (noise left plus the signal's own damage). Clean SDR is the clean component alone through the same settings: its power over the power of what the repair changed.

| Setting | tone + white | tone + pink | harmonic + white |
| --- | --- | --- | --- |
| SS alpha 1, beta .05, 12 dB | +3.8 dB, SDR 39.6 | +3.6, 31.4 | +3.7, 25.1 |
| SS alpha 2, beta .02, 30 dB | +7.7, 33.6 | +7.1, 25.3 | +6.8, 20.2 |
| SS alpha 3, beta 0, 40 dB | +15.8, 29.9 | +13.4, 21.2 | +9.8, 15.6 |
| Wiener alpha 1.5 | +8.0, 30.7 | +7.2, 22.9 | +6.8, 18.8 |
| Wiener, decision-directed | +10.0, 26.8 | +7.0, 16.3 | +3.8, 11.1 |
| MMSE-STSA, decision-directed | +8.8, 35.7 | +8.1, 27.4 | +7.8, 21.3 |
| Gate, 6 dB over noise, 30 dB | +13.9, 45.5 | +13.0, 45.5 | +10.5, 16.7 |

The pink noise (`PinkNoise`) is learned like the white: the profile follows the -3 dB per octave tilt (14.8 dB between 200 Hz and 6.4 kHz against the ideal 15.0). The harmonic signal suffers most because its partials sit in many bins, where noise and signal overlap in the same frames; the gate, which acts on whole bins, hurts it least per dB removed. Spending more reduction costs signal: the more aggressive a setting, the lower its SDR.

### Noise tracking

`NoiseSource::Tracked` needs no learn period. Every hop and bin, with `gamma = P / N`, the decision-directed a-priori SNR `xi`, and

`p = 1 / (1 + (1 + xi) exp(-gamma xi / (1 + xi)))`,

the noise power follows `N <- p N + (1 - p) P`: it moves towards the observed power where speech is absent (`p` near 0) and holds where it is present. This is the speech-presence-probability MMSE estimator of Gerkmann and Hendriks (2012): the soft `p` replaces the hard "a-posteriori SNR below one" update of the earlier MMSE tracker, and the estimator needs no bias correction.

Music holds notes and pads, which a plain tracker would learn as noise. Two guards bound that:

- `track_window_ms` (default 3000 ms) is the length of a minimum window over the tracked `N`. `N` is smoothed over 200 ms, averaged over 16 sub-blocks of the window, and the minimum of those means is multiplied by the minimum's bias (1.8 at the default window), so stationary noise is not under-estimated. The gain uses that minimum: a held note is not taken for noise until it has lasted the window, and a rising noise floor is followed once the window has passed it. A falling floor is followed at once.
- `track_limit_db` (default 12 dB) caps the tracked reduction, whatever `amount_db` says: `floor = max(10^(-amount_db/20), 10^(-track_limit_db/20))`.

The tracker starts from the profile when one is loaded, otherwise from the first frame, and restarts after a reset, a new learn period, or a change of source or window. `start_learning`/`stop_learning` still work in tracked mode and give the tracker a noise-only starting point.

```rust
use openplugin_dsp::{GainRule, NoiseSource, RepairConfig, RepairParams, SpectralRepair};

let mut r = SpectralRepair::new(RepairConfig::new(48_000.0, 2, 2048))?;
r.set_params(RepairParams {
    noise_source: NoiseSource::Tracked,
    rule: GainRule::OmLsa,
    amount_db: 18.0,
    track_window_ms: 3_000.0,
    track_limit_db: 12.0,
    ..RepairParams::default()
});
r.process_in_place(0, audio);   // no learn period; the tracker follows
```

Measured (`tests/spectral_repair_tracking.rs`, white noise unless said otherwise, 2048 frame, 48 kHz, MMSE-STSA, decision-directed, `alpha = 1`, no spectral floor, `amount_db = 24`, 12 dB tracked limit and the default 3 s window):

| Case | Measured |
| --- | --- |
| Stationary white noise | 8.94 dB reduction, settles in 3.75 s |
| 10 dB step in the noise power at second 2 | 7.87 dB reduction before, 8.35 dB after, settled 3.25 s after the step; the output level follows the step by 9.54 dB |
| Held tone 20 dB above the noise | level change -0.01 dB |
| Tracked limit 6 dB / 24 dB | 5.05 dB / 10.62 dB reduction |
| Pink noise | 8.33 dB reduction |

The same file measures each gain rule on a music-like signal (a four-chord progression, five harmonics per chord, 0.75 s per chord) with white noise at 0.1 standard deviation (input SNR 0.45 dB) and a 30 dB amount, decision-directed, `alpha = 1`, no spectral floor, learned from 2 s of the noise; and the musical-noise figures (kurtosis ratio, coefficient of variation; the input is 8.89 and 1.00) on the noise-only residual with time smoothing off and 20/120 ms:

| Rule | SNR gain | noise reduction | clean SDR | musical noise off | time 20/120 ms |
| --- | --- | --- | --- | --- | --- |
| Spectral subtraction | +6.03 dB | 6.3 dB | 16.9 dB | 2.51, 1.52 | 1.89, 1.24 |
| Wiener, decision-directed | +13.38 | 27.2 | 14.1 | 209.37, 4.91 | 434.85, 3.34 |
| MMSE-STSA, decision-directed | +9.63 | 10.6 | 16.6 | 12.08, 1.44 | 1.85, 1.13 |
| LSA, decision-directed | +12.02 | 15.0 | 15.5 | 28.23, 1.62 | 3.16, 1.19 |
| OM-LSA, decision-directed | +12.42 | 24.5 | 13.3 | 746.85, 1.95 | 54.65, 1.20 |

Time smoothing lowers the coefficient of variation for every rule and the kurtosis for every
rule except the decision-directed Wiener on this take, whose on/off events get longer (209 to
435) while its CV falls (4.91 to 3.34). OM-LSA's raw gain is the most peaky without smoothing
(747) and comes down to 55, still above the MMSE rule.

### The profile

`start_learning` clears an accumulator, every frame adds `|X_k|^2`, and `stop_learning` replaces the profile with the mean. Power is averaged, not magnitude: it is what the rules need, and the squared mean magnitude of Gaussian noise is `pi/4` of its mean power. The first `frame / hop` frames after a reset still hold the zeros of start-up and are skipped. While learning the audio passes through unchanged. Convergence against the true power `sigma^2 sum(w^2)` of white noise (`tests/spectral_repair_proof.rs`):

| Learn time | frames | rms error over bins | 1/sqrt(frames) | bias |
| --- | --- | --- | --- | --- |
| 0.25 s | 19 | 0.350 | 0.229 | +0.001 |
| 1 s | 89 | 0.159 | 0.106 | -0.002 |
| 4 s | 371 | 0.079 | 0.052 | +0.0004 |
| 16 s | 1496 | 0.039 | 0.026 | -0.0002 |

The error falls as `1 / sqrt(frames)` times about 1.5; frames at 75 % overlap are correlated, so there are fewer independent ones than frames. The mean is unbiased. Learn for at least a second; the profile is a mean, so a noise that varies slowly is averaged over the period.

`save_profile` returns bytes: `"OPNP"`, a version, frame, hop, channels, then per channel a frame count and one f32 power per bin, then an FNV-1a checksum, little-endian. A one-channel instance writes version 1. An instance of two or more channels writes version 2, which adds one f32 per bin of mid power and of side power for channels 0 and 1, before the checksum; an SDK from before version 2 refuses those bytes. `load_profile` reads both versions and refuses (and changes nothing) for bad magic, another version, another frame size, hop or channel count, truncation, trailing bytes, a checksum mismatch, and NaN, infinite or negative powers (every truncation and every single-bit flip of a saved profile is refused in the test). The profile is in the units of this STFT, so it is only valid at the same frame and hop. A plugin returns the bytes from `save_state` and loads them in `load_state`, as the test plugin does.

`StereoLink::MidSide` needs the noise power of mid `(L + R) / 2` and of side `(L - R) / 2`. The left and right powers do not give them: they depend on how far the noise of the two channels is correlated. A learn period fed through `process_stereo` measures both, and version 2 bytes carry them, so a profile that is saved and loaded again, as a plugin does in every `prepare`, gives the same Mid/Side output bit for bit (`tests/spectral_repair_stereo.rs`). A left/right profile that comes without them (learned through the per-channel calls, installed with `set_profile`, or loaded from version 1 bytes) gets `(P_L + P_R) / 4` for mid and for side, the same way every time. That is exact for uncorrelated noise. For noise common to both channels it is 3 dB too low for the mid and puts the other half into the side, which has none, so `MidSide` then reduces the mid too little and the side too much: relearn in stereo. A learn period that saw no frames changes no profile.

### Identity and real-time notes

Disabled, `amount_db = 0`, while learning, and in Learned mode with no profile, the spectra are not touched, so the output equals a plain `Stft` built from `SpectralRepair::stft_config(frame, hop)` with `Identity`, bit for bit (asserted with `to_bits`), and that is the input delayed by `latency()` to within the STFT's tolerance (1e-5). "Listen to removed" has no effect then. `process_stereo` is the same path under `Independent` and `LinkedMax`; under `MidSide` the untouched spectra are still encoded and decoded, which rounds (below 1e-6 in the test).

Nothing allocates in `process`, `process_in_place`, `tick`, `start_learning`, `stop_learning`, `set_params`, `load_profile` or `reset` (`tests/spectral_repair_no_alloc.rs`, with NaN and infinity in the input, host blocks of 37 and every mode and rule; `process_stereo` in every link mode, in blocks of 1 and 37 and with buffers of unequal length); `save_profile` allocates. NaN and infinity in the input are zeroed by the STFT, non-finite parameters are ignored, and every gain is checked finite. The conformance kit passes on a tiny denoiser plugin (`tests/spectral_repair_conformance.rs`: all sample rates 22.05 to 384 kHz, block sizes, hostile input, parameter fuzz including the learn toggle, a state round trip that carries the profile, layouts, allocation and latency by impulse).

### Music denoising

For broadband noise on music mixes, `SpectralRepair::process_stereo` (built on `Stft::process_stereo` and `StereoSpectralProcessor`) and `RepairParams` add:

* `stereo_link`: `Independent` (default); `LinkedMax`, which gives both channels of the pair the gain `max(g_L, g_R)` so that a panned source keeps its place (a side without a profile is bypassed, its gain counts as one, and then neither side is reduced); or `MidSide`, which turns the pair's spectra into mid `0.5 (L + R)` and side `0.5 (L - R)`, reduces each against its own noise power and decodes them back. "The profile" above says where the mid and side noise powers come from.
* `transient_preserve`, `transient_hold_ms` (default 25 ms), `transient_sensitivity` (default 2.5): per-bin onset preservation. The half-wave rectified spectral flux of the frame above 300 Hz is compared with its running average. In a frame whose flux exceeds `transient_sensitivity` times that average (an onset), a bin that rose above twice its previous power and twice the noise (or above `sens^2` times and four times) skips the decision-directed lag, opens at once whatever `attack_ms` says, and keeps its gain from falling for `transient_hold_ms`. A hold of zero leaves the instant attack of the onset frame and holds nothing after it. Outside an onset frame no bin qualifies: in stationary noise a single bin jumps that far by chance about once in a hundred frames, and opening those would be musical noise.
* `masking_strength` (0..=4, 0 = off): perceptual masking floor after N. Virag, "Single channel speech enhancement based on masking properties of the human auditory system" (IEEE Trans. SAP 7(2), 1999) over 25 Zwicker Bark bands with Schroeder asymmetric spreading and Johnston's tonality-dependent offset (`14.5 + i` dB below the excitation for a tonal masker in band `i`, counted from one; 5.5 dB for a noise-like one), clamping gains above `sqrt(T_k / N_k)`.
* `soft_knee`: quadratic floor `sqrt(g^2 + g_floor^2)` instead of hard clipping at `g_floor`.
* `two_step_snr` (C. Plapous, C. Marro, and P. Scalart, "Improved signal-to-noise ratio estimation for speech enhancement", IEEE Trans. ASLP 14(6), 2006), and `xi_min_db` (-50..-5 dB, default -25 dB), the a-priori SNR floor of the gain rules.

`process_stereo` works on channels 0 and 1 and leaves further channels alone. At its edges: on a one-channel instance the left buffer is processed as channel 0 and the right is silenced; of two buffers of unequal length the common part is processed and the rest of the longer one is silenced, never passed dry; and it may be mixed with the per-channel calls. If those left the pair at different points of its hop, the pair takes its next frame as soon as either channel is due, so the other has one short hop: the latency does not change, that channel's overlap-add gain is off for less than one frame, and from then on the two hop together (`reset` before switching avoids it). The host's block size is no part of the result: blocks of 1, 37 and 4096 give the same bits in every link mode and both noise sources (`tests/spectral_repair_stereo.rs`, `tests/stft_identity.rs`).

Settings from before these features give the output they gave before, bit for bit. With `soft_knee`, `masking_strength`, `two_step_snr` and `transient_preserve` all off, the decision-directed estimate uses the rule's gain before the reduction floor and the tracker weighs its own estimate with `dd_alpha`, as both did. `tests/spectral_repair_compat.rs` keeps the earlier frame processor verbatim and compares 36 settings with it: all five rules and the gate, both noise sources, maximum-likelihood and decision-directed, with and without a profile for the tracker, and two settings off the defaults. With one of the four on, the decision-directed estimate uses the gain after the floor, the knee and the masking floor, and the tracker's weight is fixed at 0.98, where its bias of 1.8 was measured, so the preset's lower `dd_alpha` does not move the tracker.

`RepairParams::music()` combines `MidSide`, `MmseStsa` (`over_subtraction = 1.3`, `spectral_floor = 0.03`, `dd_alpha = 0.92`, `xi_min_db = -18.0`, `two_step_snr = true`), `masking_strength = 1.0`, `soft_knee = true`, and `transient_preserve = true`. Measured on the restoration bench at 48 kHz stereo (frame 2048, hop 512, latency 2048 samples / 42.67 ms). SNR+ is the mean over the 13 stationary-noise items; `step_white` is one item of its own:

| Configuration | Song noise13 SNR+ | Syn noise13 SNR+ | Song onsets E | Musical/s (song) | `step_white` SNR+ (song/syn) | CPU | Latency |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `sdk-main` SS default | +3.50 dB | +3.88 dB | -0.20 dB | 136.8 | +1.10 / +1.31 dB | 0.37% | 2048 |
| `sdk-main` MMSE-STSA DD (`alpha=1`) | +3.35 | +3.63 | -0.54 | 74.7 | +1.00 / +1.11 | 0.58% | 2048 |
| Earlier settings, Learned MMSE-STSA | +3.35 | +3.63 | -0.54 | 74.7 | +1.00 / +1.11 | 0.69% | 2048 |
| Earlier settings, Learned LSA | +3.29 | +3.66 | -0.78 | 84.1 | +1.34 / +1.59 | 1.33% | 2048 |
| Earlier settings, Learned OM-LSA | +2.70 | +3.23 | -1.01 | 87.7 | +2.33 / +3.06 | 1.71% | 2048 |
| Earlier settings, Tracked MMSE-STSA | -0.78 | +0.84 | -0.99 | 86.7 | +1.25 / +2.57 | 0.98% | 2048 |
| Earlier settings, Tracked LSA | -1.67 | +0.42 | -1.36 | 91.0 | +0.80 / +2.64 | 2.12% | 2048 |
| Earlier settings, Tracked OM-LSA | -2.92 | -0.16 | -1.77 | 91.6 | -0.04 / +2.54 | 2.51% | 2048 |
| `music()` Learned MMSE-STSA | +3.78 | +4.17 | +0.13 | 80.5 | +0.44 / +0.55 | 0.88% | 2048 |
| `music()` Learned LSA | +3.82 | +4.22 | +0.12 | 79.8 | +0.46 / +0.60 | 1.54% | 2048 |
| `music()` Learned OM-LSA | +3.84 | +4.28 | +0.11 | 78.6 | +0.48 / +0.63 | 1.93% | 2048 |
| `music()` Tracked MMSE-STSA | +1.92 | +2.78 | +0.03 | 82.9 | +2.39 / +3.06 | 1.25% | 2048 |
| `music()` Tracked LSA | +1.82 | +2.74 | +0.01 | 82.1 | +2.41 / +3.15 | 5.71% | 2048 |
| `music()` Tracked OM-LSA | +1.72 | +2.73 | +0.00 | 81.7 | +2.41 / +3.19 | 6.33% | 2048 |

How to read the table:

* It compares whole configurations and is not an ablation. Against the earlier settings the preset changes the over-subtraction, the spectral floor, `dd_alpha`, the `xi` floor and the stereo domain together with the four features, and the rows of the earlier settings process each channel on its own where the preset's rows are Mid/Side. A difference between two rows cannot be credited to one mechanism. The only single changes measured are the link (`LinkedMax` in place of `MidSide` in the learned preset: +2.82 / +3.24 dB against +3.78 / +4.17 dB) and `masking_strength = 2.0` in the tracked preset (+2.01 / +2.62 dB against +1.92 / +2.78 dB).
* The preset is worse on `step_white` with a learned profile: +0.44 / +0.55 dB, where the earlier learned MMSE-STSA setting has +1.00 / +1.11 dB.
* The tracked LSA and OM-LSA presets cost 2.7 times the CPU of the same rules at the earlier settings (5.71 % and 6.33 % against 2.12 % and 2.51 %). The cause has not been measured.
* The rows of the earlier settings were measured on the code before these features. The comparison above shows that the frame processor gives the same bits for them now.
* The preset's rows were measured before two corrections that change its output, and have not been measured again on the bench: a transient bin now needs a frame onset, which closes the chance openings in stationary noise (the musical-noise and onset columns are the ones this can move), and the tonal masking offset now counts the bands from one (thresholds up to 1 dB lower).

Limits: in Learned mode the profile is stationary, so it cannot follow changing noise (relearn, load another profile, or use the tracker); the tracker keeps a held note out of the noise for its window, so a pad held longer than `track_window_ms` can be learned as noise, which is what the reduction limit bounds; there is no per-band reduction control; the box frequency smoothing blurs gains across narrow tonal peaks, which costs a little of the signal; the transform is a complex FFT of the real frame, twice the work of a real transform.

### Cost and the exact shortcuts

The LSA and OM-LSA rules spend most of their time in the exponential integral `E1(v)`: a series with one `ln` below `v = 1`, a 128-step continued fraction above, then an `exp`. Three shortcuts avoid that work. None changes a bit of the output, of the gains kept between frames or of a saved profile; where a shortcut is not certain the original operations run.

- **Floor skip.** The gain ends as `max(g, floor)`. `exp(E1(v))` is at most `e^(-gamma_E) (1 + v + (e - 2) v^2) / v` below one and at most 1.2454 above it, which bounds the gain with a few multiplications. Where the bound, with a margin of 3e-6, is under the floor (and, for OM-LSA, the gain floor is too), the result is the floor whatever the integral is, and it is not evaluated.
- **Early end of the fraction.** One step `f -> num / (den + f)` never rises when `f` rises, under any monotone rounding. So the full 128-step value lies between the `m`-step and the `(m + 1)`-step values. Equal: that is the value. Within 1e-11: the gain from it is taken only when the interval around it of relative half-width 1e-10 rounds to one f32; else all 128 steps run. `m` is 6 to 36 by a table of `v`, from 4 up; the table decides speed, never the result.
- **Series.** A 14-term polynomial in place of the division loop, sharing the `ln`, is within 1e-13 of the loop's sum; the gain from it is accepted by the same f32 test.

The certificate and the floor skip rely on the platform's f64 `exp` being within 1e-11 (relative) of the true function. `ln` enters only the floor skip, through its absolute error, with a much looser bound. `maths_library_is_as_accurate_as_assumed` samples both against a series that calls no library, itself good to about 1e-13, over the ranges the rules use, and asserts 1e-12. It is a sampled check: it can show the assumption holds at its samples, but it cannot prove it for an arbitrary library, and a library that is worse only between its samples would not be seen. The shortcuts are guaranteed only for a library that meets the assumption.

The STFT's overlap-add runs as two straight pieces when the inverse transform of the frame is all finite, and as the original indexed loop when it is not. With finite products each sum has at most one NaN operand, so the NaN that survives does not depend on the instruction the compiler picks; with a NaN on both sides it would.

The source before this change is kept as a test-only module, compiled in the same build as the new one. `spectral_repair::exact_tests` runs both on the same input and compares every output sample and, at intervals, every word of the state reachable from the tests (the profile and its accumulator, the gains kept between frames, the tracker, the smoothed gains, the STFT's buffers) and the saved profile bytes with `to_bits`, NaN sign and payload included: rules, modes, frame sizes 4 to 4096, hops, 1 to 6 channels, 8 to 384 kHz and refused rates, host blocks from 1 sample, resets, learning, profile round trips, hostile and non-finite parameters, NaN, infinity, subnormal and `f32::MAX` input. The full matrix (`--ignored`) is 869 cases and 266245939 samples with no differing bit, on aarch64 and on x86_64; the four negative controls fail and the fifth stays at 0, as designed. The NaN bits of the old source itself change with the optimisation level while its values do not, so the comparison is only ever between two modules of one build. Four faults put in on purpose (one gain bit, a skip bound four times too low, a two-step fraction with no test, a four-term series) each fail most of their cases. A fifth, the fraction at the table's depth with no test, fails none: its error is below the f32 rounding, which the matrix cannot see and only the proof covers.

Time per stereo sample at 48 kHz, frame 2048, host block 512, on the integration machine (macOS arm64), median of 5 interleaved whole-module pairs; the raw TSV log has the loads before and after each row and the same-bits flag. The minimum ratio is shown after the median.

| Rule | Program, noise | Before, ns | After, ns | Ratio (median / min) |
| --- | --- | --- | --- | --- |
| LSA, decision-directed | white, 10 dB | 559 | 132 | 3.8 / 2.3 |
| LSA, decision-directed | pink, 30 dB | 1442 | 243 | 5.5 / 5.1 |
| OM-LSA, decision-directed | white, 10 dB | 753 | 194 | 2.3 / 1.8 |
| OM-LSA, decision-directed | pink, 30 dB | 1871 | 428 | 4.4 / 3.0 |
| LSA, tracked noise | white, 10 dB | 1181 | 251 | 4.2 / 2.9 |
| LSA, tracked noise | pink, 30 dB | 1123 | 290 | 4.0 / 3.5 |
| OM-LSA, tracked noise | white, 10 dB | 588 | 257 | 2.2 / 1.8 |
| OM-LSA, tracked noise | pink, 30 dB | 1366 | 408 | 3.3 / 2.8 |
| Wiener, decision-directed | white, 10 dB | 139 | 82 | 1.2 / 1.1 |
| Identity (disabled) | white, 10 dB | 66 | 37 | 1.8 / 0.6 |

At 10 dB most bins are skipped and what is left is the frame's fixed work: the two transforms, the per-bin power and smoothing, the tracker. At 30 dB few bins reach the floor and the early end carries the gain. OM-LSA keeps a `ln`, an `exp` and the presence probability for every bin that is not skipped.


## Hum removal

`Dehum` removes mains hum and buzz: a fundamental at 50 or 60 Hz and its harmonics, with no look-ahead (latency 0). The mains frequency is set, or found automatically, and followed as it drifts.

### Method

A bank of up to 48 narrow notches in series, one at each multiple of the fundamental (M. Brandt, J. Bitzer, "Hum removal filters: overview and analysis", AES 132nd Convention, paper 8638, 2012). Each notch has its zeros on the unit circle and its poles just inside at the same angle, the constrained form of A. Nehorai, "A minimal parameter adaptive notch filter with constrained poles and zeros", Proc. IEEE ICASSP, 1985, with `alpha = tan(pi * width / sample_rate)` so the `-3 dB` width stays exact up near Nyquist.

- **Width.** Every notch is `width_hz` wide (-3 dB at full depth), whatever its harmonic number or sample rate up to `0.45 * sample_rate`. A width that grows with the harmonic number takes much of the music higher up: at 48 harmonics the notches become wider than their spacing.
- **Depth.** A section puts out `x + m (notch(x) - x)` with `m = 1 - 10^(-depth/20)`: a cut of `depth` dB at its centre. At `m = 0` the section is the identity, so a notch fades in and out without a step.
- **Retuning.** Notch targets follow the tracker every 32 samples and coefficients glide to them with a 30 ms one-pole; once settled, smoothing is skipped and only active harmonics run. A change between 50 and 60 Hz fades the notches out (`~345 ms` at 48 dB depth to reach the `1e-5` snap) and in again instead of sweeping them.

The tracker demodulates harmonics 1 to 4 of 50 Hz and 60 Hz (`2-pole 4.5 Hz` low-pass) plus a fast fundamental (`4-pole 9.0 Hz` low-pass) using a block-resynced quadrature oscillator, sampling every 20 ms into a `0.30 s` two-pole coherent spectral bank (`±0.72 Hz` fine bins, `±0.96..±1.25 Hz` out-of-band guards, `±1.5..±3.0 Hz` sideband background so `2 Hz` kick harmonics raise the floor). When the fundamental is clean (`< 2%` amplitude ripple and `> 3.5x` sideband floor), Fixed tracking uses a `22 ms`-smoothed fast FLL with step-gated ramp lead compensation so frequency steps settle without overshoot and `1 Hz/s` drift stays within `0.1 Hz`; under music interference it follows the multi-harmonic bank peak within `±0.75 Hz` of nominal (excluding out-of-range bass notes such as `G1 = 49.00 Hz`). All channels share one tracker decision so stereo imaging cannot skew. Automatic mode watches `±0.54 Hz`, locks without requiring an exposed hum lead-in (`0.90 s` hold on `>= 2` harmonics above `SNR 9.5` and `1.3x` the rival mains, or clean single-harmonic hum above `SNR 8` with `< 12%` ripple), and releases back to bypass after `1.80 s` if the tone stops. Non-finite inputs are zeroed and output subnormals are flushed below `1e-30`.

```rust
use openplugin_dsp::{Dehum, DehumParams, Mains};

let mut dehum = Dehum::new(48_000.0, 2);
dehum.set_params(DehumParams {
    mains: Mains::Auto, // or Hz50, Hz60
    harmonics: 16,
    width_hz: 1.0,
    depth_db: 48.0,
});
// In the audio callback, planar channels:
let mut left = vec![0.0_f32; 512];
let mut right = vec![0.0_f32; 512];
dehum.process_all(&mut [&mut left, &mut right]);
assert_eq!(dehum.latency(), 0);
// 0 while automatic mode is still searching:
let _hz = dehum.tracked_hz(0);
```

### Measured

48 kHz, 1 Hz width and 48 dB depth unless said (`tests/dehum_proof.rs`, `-- --nocapture`).

| Test | Result |
| --- | --- |
| 60 Hz hum with 16 harmonics on a music-like signal | **46.5 dB less** |
| That signal without hum, partials half way between the notches | level **-0.0024 dB**, worst partial -0.0030 dB |
| Fundamental sliding from 59.5 to 60.5 Hz in 10 s, 8 harmonics | tracking error after the first second at most **0.0030 Hz**; hum **47.4 dB less** over the last 2 s |
| `0.6 Hz` step and `1.0 Hz/s` drift, 8 harmonics | step settles within 0.05 Hz in **0.16 s** (`+0.026 Hz` max overshoot); drift max error **0.079 Hz** |
| Fundamental at 49.5 or 60.5 Hz, fixed mode | found to **0.002 Hz**, **47.8** and **48.0 dB less** |
| Held `G1` (`49.00 Hz`) bass note vs `49.5..50.5 Hz` hum, fixed `Hz50` | `G1` kept within **-0.78 dB** (`50.000 Hz` tracked); `49.5` and `50.5 Hz` hum **47.8 dB less** |
| `-14 dB` / `-20 dB` `60.3 Hz` hum and `59.5->60.5 Hz` drift under realistic music | settles within 0.05 Hz in **0.42 s** / **0.88 s** (**31.3** / **25.4 dB** hum drop); drift max error **0.086 Hz** |
| Automatic mode, 50 and 60 Hz hum under the signal | found after **1.27 s** / **1.23 s**; **48.0** and **46.6 dB less** (`-20 dB` `60.3 Hz` under music locks in **2.52 s**, releases after tone ends) |
| Automatic mode, no hum: signal, held 49.00..61.74 Hz notes, 50 Hz drum | **bit-identical** |
| Fixed mode, no hum | level -0.008 dB at most; difference -28 dB (50 Hz) and -38 dB (60 Hz) |
| Harmonics, depth, width and mains changed while running | peak 0.5096 for 0.500 in, largest sample step 1.02 times the input's |
| 22.05 to 384 kHz, automatic mode, hum at 50.1 Hz | **47.9 dB less** at every rate; `-3 dB` width at 2640 Hz / 6 kHz measures `-3.08 dB` (`-3.01 dB` ideal) |

On the finished stereo mix and synthetic test bench (`-20 dB` hum, 10 harmonics, fixed mode), log-spectral distance falls from `1.39` to `0.72 dB` (`1 Hz` 50 Hz mix) and `1.38` to `0.70 dB` (`1 Hz` 60 Hz mix), while `segSNR` rises from `16.6` to `18.8–22.5 dB` on the mix; at 0.5 Hz width waveform SNR stays ~`3 dB` higher because narrower notches remove less music lying on harmonics. Use the narrowest width and the fewest harmonics that remove the hum.

Measured release CPU on stereo 48 kHz 512-sample blocks (a song with 50 Hz hum, an arm64 desktop): `0.11%` of one core in idle `Auto`, `0.14%` in 1-harmonic Fixed, `0.27%` in 16-harmonic Fixed, and `0.64%` in 48-harmonic Fixed; ten seconds of digital silence costs `0.04%`. The block calls run the notches sixteen sections at a time in pairs of `f64` lanes; in automatic mode the 50 Hz and 60 Hz tones run in the two lanes of one vector (NEON on aarch64, SSE2 on x86_64), the sines and cosines of a block end are computed once per bank time and call, a harmonic whose demodulator output is zero takes no angle, and digital silence into a settled detector only turns its oscillator. Against the earlier sample-by-sample path, whole-module speed on this machine is 4.3 to 5.57 times with 48 notches at 512 samples (lowest adjacent pair 4.29), 4.04 at 32 and 4.72 at 64; with 16 notches 3 to 3.61 (lowest pair 3), 2.82 at 32 and 3.28 at 64; automatic mode with 48 notches 5.11 (lowest pair 5.08), idle automatic 1.65 and digital silence 4.42. Five times is not universal: with one, three or four notches the gain is 1.07 to 1.29 times, and output that overflows costs what it did before. Sample by sample through `tick` the same work costs `0.93%` and `3.15%`. Both give the same output, bit for bit, in round-to-nearest and toward-zero, each with or without flush to zero (on x86_64 also denormals-are-zero); directed rounding toward either infinity on arm64 is outside that promise (`src/dehum/exact.rs`). The scratch of a block call is allocated with the processor, so a block call needs about 2 KB of stack of its own and about 4 KB at a measurement block end.

The plug-in passes the strict conformance kit (`tests/dehum_conformance.rs` in `--release` across `22.05`–`384 kHz`), including strict output denormal, allocation, hostile-input, and latency checks.

### Limits

- Automatic mode searches within `±0.54 Hz` of 50 and 60 Hz for `0.90 s` before locking, and releases after `1.80 s` if the tone ends (requiring `reset` or mode change only if you want an immediate manual override). Equal-amplitude 50 and 60 Hz tones keep it bypassed.
- Fixed-mode tracking covers `±0.75 Hz` around nominal (`49.25..50.75 Hz` and `59.25..60.75 Hz`) so equal-temperament bass notes like `G1 = 49.00 Hz` are not captured. Hum drifting beyond `±0.75 Hz` clamps there, and a held note right inside `±0.5 Hz` is treated as hum while it plays.
- Sample rates below `1000 Hz` passed to `Dehum::new` fall back to `48_000 Hz`.
- The fundamental must be present (except in multi-harmonic music cases where Fixed mode still follows harmonics `2..4` within `±0.75 Hz`, though `Auto` favors fundamental + harmonics): a buzz of very weak fundamental alone may take longer to engage.
- A 1 Hz notch takes about 1.5 s to reach 40 dB; narrower notches take longer and forgive less frequency error.
- All channels share one tracker decision while keeping independent filter state.
- A note that sustains on a mains harmonic is reduced with the hum; there is no source separation.

## Pop removal

`Depop` removes two kinds of low pop: the thump a scratch or a big click leaves on a disc, and the burst of a "p" or "b" on a voice. It works with a fixed look-ahead of **50 ms**, which is its latency (2400 samples at 48 kHz, `latency()`). It is meant for a voice, a stem or a marked stretch of a disc transfer: on a full mix a kick drum looks like a pop.

### Method

The work is done on a copy of the signal decimated to about 2 kHz (three box filters, so little aliases into the low band). Each channel has its own detector, the same for both modes, so a pop in one channel leaves the other alone. It opens an event when the level below 150 Hz jumps over its running level and holds much of the signal's whole level. Its threshold follows the material, so a quiet recording's pops are found. The event ends when that level has been 6 dB under the opening threshold for 20 ms, or at the latest after 600 ms for a thump and 300 ms for a plosive, and the removal then fades out over 40 or 30 ms. A pop only dies away: a level that rises again inside an event, 6 dB over what it was 15 to 40 ms before, is a second pop and starts an event with its own onset. The output is the delayed input less a gated estimate of the pop: outside events it is the input, bit for bit, except that values under 1e-30 become zero, so no subnormal sample comes out.

- **Thump.** The onset is the first large step near the detection. The pulse is then estimated by two-pass split-window filtering and polynomial fitting (P. A. A. Esquef, L. W. P. Biscainho, V. Välimäki, "An efficient algorithm for the restoration of audio signals corrupted with low-frequency pulses", J. Audio Eng. Soc. 51(6), 2003). First pass: each sample against the mean of a ±3 ms window without its middle ±1 ms; one that lies three times further from it than usual is replaced by it. Second pass: a cubic fitted by least squares around each point, over a window that grows from ±2.5 ms at the onset to ±12 ms after 150 ms as the pulse slows, and that never reaches across the onset.
- **Plosive.** A linear-phase low-pass at the high-pass frequency is the estimate: taking it away is a high-pass without phase shift, faded in over the 10 ms before the burst and out over 30 ms.

```rust
use openplugin_dsp::{Depop, DepopMode, DepopParams};

let mut depop = Depop::new(48_000.0, 2);
depop.set_params(DepopParams {
    mode: DepopMode::Plosive, // or Thump
    sensitivity: 0.5,         // 0..1: the jump asked for falls from 21 to 3 dB
    highpass_hz: 120.0,       // plosive mode, 40..300 Hz (-6 dB)
    monitor: false,           // true: only what is removed
});
// In the audio callback, planar channels:
let mut left = vec![0.0_f32; 512];
let mut right = vec![0.0_f32; 512];
depop.process(&mut [&mut left, &mut right]);
assert_eq!(depop.latency(), 2400);
```

### Measured

48 kHz, default settings (`tests/depop_proof.rs` and `tests/depop_review.rs`, `-- --nocapture`).

| Test | Result |
| --- | --- |
| Thumps (a pulse slowing from 120 to 25 Hz, 80 ms decay) 7.8 dB over a music-like signal | 5 to 300 ms after the onset **17.1 dB** of the pulse is gone; error against the clean signal 9.4 dB under it |
| The same thumps 1.7 dB over it | 11.9 dB gone; error 10.2 dB under the signal |
| A thump alone, 44.1 to 192 kHz, 5 to 300 ms after the onset | 23.7 to 23.8 dB gone at every rate |
| A thump with its click alone, whole file, 22.05, 48 and 384 kHz | 15.3, 17.6 and 17.5 dB down |
| The same thump at -46 dBFS | found; 17.6 dB down |
| A thump in one channel, a loud 2 kHz tone in the other | 17.6 dB down; the other channel is untouched |
| Two pops 100 to 350 ms apart | two events; the second 18 dB (thump) and 22 dB (plosive) down, no less than the first |
| Bursts of 38 to 87 Hz on a voice at 130 Hz | energy below 150 Hz **22.0 dB down** (99.4 %); 23.9 dB for the bursts alone; change above 300 Hz 62 dB under the voice |
| Music and voices at 100, 130 and 220 Hz without pops, both modes | no event; output equal to the input, delayed |
| Kick drum, alone and in music | every hit is taken: what is removed carries 69 to 74 % of the kick's energy in thump mode, 79 to 81 % in plosive mode |
| High-pass frequency switched every 64 samples through a burst | largest sample step no larger than the input's |

On excerpts of a loud finished mix with thumps added (three 20 s stretches, 11 thumps each, thump mode): of thumps 3 to 5 dB over the music, 10 or 11 are found and 7 to 15 dB removed; of thumps level with it, 5 to 9 are found and 1 to 4 dB removed; 5 dB or more under it, from none to 6 are found and little is removed. On the untouched mix both modes open about 20 events a minute in each channel, on kicks and bass.

The test plug-in passes the conformance kit with strict denormals, in a release build at 22.05 to 384 kHz, allocation, latency and tail included (`tests/depop_conformance.rs`). About 0.15 % of one core, stereo at 48 kHz.

### Limits

- The estimate takes the signal's own low content along with the pop: bass under a thump, the fundamental of a voice below the high-pass frequency under a plosive (on a 100 Hz voice a 100 Hz corner left less error than 120 Hz).
- The click at the start of a thump (the first milliseconds) is not repaired; that is a declicker's work.
- A thump must stand clear of what is around it, by some 3 dB, to be found. Raising the sensitivity on a full mix does not help: kicks then open events that swallow thumps.
- A low note or drum that starts out of quiet looks like a pop.
- A second thump less than about 0.1 s after the first is not told apart: at 80 ms only about 3 dB of it goes.
- Each channel is judged by itself: near the threshold a pop can be taken in one channel of a pair and not in the other.
- The first 50 ms after a reset (one look-ahead) only set the running level: a pop there is missed.

## Click and crackle removal

`Declick` removes clicks (vinyl ticks, digital errors) and dense crackle. It looks at all channels of a block together, replaces what it finds with what the surrounding music predicts, and leaves every other sample as it was. Latency is 53 ms (2560 samples at 48 kHz), from `latency()`.

```rust
use openplugin_dsp::{Declick, DeclickConfig, DeclickMode, DeclickParams};

let mut declick = Declick::new(DeclickConfig::new(48_000.0, 2));   // prepare
declick.set_params(DeclickParams {
    sensitivity: 0.5,
    mode: DeclickMode::Clicks,       // or Crackle
    monitor_removed: false,          // true: hear only what is taken out
});
declick.process(io, frames);         // audio path: all channels, no allocation
let latency = declick.latency();     // report from Plugin::latency
```

### Method

Over a few tens of milliseconds music is close to an autoregressive (AR) process, and a click is not. Every 1024 samples an AR model of order 100 at 48 kHz (scaled proportionally below 48 kHz down to a minimum of 16, raised to 192 at 64–110 kHz, and capped at 128 from 110 kHz; sample rates clamp to `8–768 kHz`) is fitted to a 2048-sample block (autocorrelation with a Hann window, Levinson-Durbin; up to 96 kHz Round 0 bridges sharp second-difference bursts in the windowed fit buffer) and the block is filtered by it forwards and backwards. A sample is a click when both prediction errors exceed the threshold times their scale (1.4826 times the median error, taken a few milliseconds to either side, the larger side counting), or when a short (<= 0.5 ms) alternating burst hits >= 26 sigma causal entry and anti-causal exit errors (`min / 4 > threshold`) while pointwise `min` stays moderate. Accepted events grow over neighbours exceeding half the threshold after core merging and length checks, and in Clicks mode (`max_gap > 0.5 ms`) subsequent rounds extend unflagged boundary samples just outside repaired runs using the clean side's prediction error so incomplete click edges do not cause AR overshoot. A matched filter (the forward error correlated with the model's coefficients) catches weaker impulses. Samples muted to exact zero (three or more at 48 kHz) or 16-bit dither levels (`<= 3.5e-5`, around `-89 dBFS`, across four or more samples with `> 2e-3` `-54 dBFS` shoulders) inside audible sound (`> -46 dBFS` on both sides) count as dropouts up to `2 ms` in both modes, since prediction error sees only one edge of a flat stretch. Flagged samples are replaced by least-squares AR interpolation; at `>= 110 kHz`, blocks containing a flagged run longer than `order / 2` decimate a linearly bridged scratch copy by power-of-2 factors (`2 / 4 / 8 / 16` via a zero-phase Kaiser-windowed FIR) down to `44.1–67.5 kHz`, interpolate at the lower order (`92–128`, spanning `~2 ms`), and upsample strictly into the flagged indices without modifying any sample outside them. When Round 0 finds clicks, the model fits again on the repaired block and repeats (two rounds for Clicks, three for Crackle), skipping extra rounds immediately on clean blocks or when no new flags appear. Crackle mode uses a lower threshold and `0.5 ms` AR clicks (while still repairing `2 ms` dropouts). Sensitivity sets the threshold: 9.5 to 4.5 for Clicks, 5.7 to 3.7 for Crackle. Subnormals (`< 1e-30`) and non-finite samples flush to zero on entry and exit, and monitor mixing uses `f64` intermediates to keep `±f32::MAX` finite.

Work per block is spread into `26` lightweight sub-stages per channel (chunked lag batches, split FIR passes, and chunked Cholesky rows or decimated low-rate solve) spread across the calls collecting the next 1024 samples; keeping `53 ms` latency (`2560` samples) keeps worst `64`-sample callbacks below `70%` of real-time budget at `48 kHz` (`<= 15%`) and `192 kHz` (`<= 54%`, even while repairing `2 ms` clicks), whereas a `32 ms` minimum look-ahead concentrates a full block into one callback (`1.9x–14.8x` real-time). At `384 kHz`, `64`-sample worst calls can exceed `70%`, so `>= 128`-sample host buffers are recommended at `384 kHz`. Long gaps are capped at `2 ms` (`0.5 ms` for AR clicks in Crackle mode), and low-rate interpolation at `>= 110 kHz` holds `2 ms` click completion across `22.05–384 kHz` within `5` percentage points and `1.6 dB` error-under-clicks of `48 kHz` (`88–94%` repaired vs `92%` at `48 kHz`).

Drum hits and plucked attacks are the usual false positives. What protects them: the scale taken on both sides (a noisy hit keeps the error up after it); the demand that forward and backward errors stand out together (a note that begins is badly predicted forwards from its start on, backwards only up to it); a veto on runs followed within 5 ms by audio 12 dB louder or brighter (medians) than before (unless a `>= 0.5 ms` quiet gap below `10%` of the approaching level and brightness separates a pre-hit click from a loud onset); and the largest gap.

Sources: S. V. Vaseghi and P. J. W. Rayner, "Detection and suppression of impulsive noise in speech communication systems" (IEE Proceedings I 137(1), 1990); S. J. Godsill and P. J. W. Rayner, "Digital Audio Restoration: A Statistical Model Based Approach" (Springer, 1998); A. J. E. M. Janssen, R. N. J. Veldhuis and L. B. Vries, "Adaptive interpolation of discrete-time signals that can be modeled as autoregressive processes" (IEEE Trans. ASSP 34(2), 1986). Written from the papers.

The order and block length were chosen by measuring interpolation error on a chord over a bass note: order 100 filled gaps of 10 to 30 samples 4 to 7 dB better than order 64, and a 1024-sample block was clearly worse than 2048.

### Results

Measured by `tests/declick_proof.rs` at 48 kHz and default sensitivity. The music is chords of decaying partials over a bass line with a noise floor near -60 dBFS; the attack signal is kicks with a noise beater, snares and plucks that start with no ramp. A click is *found* when at least half its samples are replaced and *repaired* when the error left over it is at least 10 dB under it.

| Damage | found | repaired | error left, median per click, under the music |
| --- | --- | --- | --- |
| 150 clicks of 1 to 50 samples added, peaks 0.1 to 0.5 | 100 % | 99 % | 18 dB |
| 150 digital errors (samples overwritten) | 100 % | 97 % | 18 dB |
| 150 dropouts (muted to zero) of 1 to 50 samples | 99 % | 86 % | 20 dB |
| 150 faint clicks, peaks 0.01 to 0.05 | 80 % | 31 % | 17 dB |
| the first set among drum hits and plucks | 79 % | 77 % | 20 dB |
| crackle: 187 ticks a second of 1 to 4 samples | 99.9 % | 99.5 % | 34 dB |

A faint, long click is found but the interpolation's own error can be larger than it was: the error follows the music's spectrum, where the click stood out. Among hits, the clicks missed sit under a snare as loud as themselves or on an attack.

With no clicks present, Clicks mode changed nothing in the music or in the attack signal (`0.00/s` even on dense `8.67 hits/s` percussion); Crackle mode changed 0.1 places a second (-81 and -48 dB under the signal). On a loud stereo mix with much percussion, Clicks mode changed about 1.9 places a second per channel (-38 dB under the programme) and Crackle mode about 11.7 (-34 dB): some percussive ticks are indistinguishable from clicks. Listen to the monitor to check what goes, and lower the sensitivity.

| Sensitivity | faint clicks found | false changes, attack signal: Clicks | Crackle |
| --- | --- | --- | --- |
| 0 | 57 % | none | none |
| 0.5 | 80 % | none | 0.25/s |
| 1 | 96 % | 0.25/s | 6/s |

Cost at 48 kHz stereo on an Apple M1 Max: 1.5 to 4 % of one core on average (`<= 15 %` worst `64`-sample call), 7 to 14 % on average at 192 kHz (`<= 54 %` worst `64`-sample call). Nothing allocates after `new` and no denormals leave `process` under `strict_denormals` across `22.05–384 kHz` (`tests/declick_conformance.rs`). With nothing found the output is the input delayed by `latency()`, bit for bit, and the monitor output is the delayed input minus the repaired signal (finite for all finite inputs up to `±f32::MAX`).

## Dereverb

`Dereverb` shortens reverb tails by late-reverberation suppression on the `Stft`. It does not remove early reflections (about the first 50 ms). The reverb time is set by hand, or from a suggested starting value (below). For a render there are also the offline dereverb by [weighted prediction error](#dereverberation-by-weighted-prediction-error-offline), which keeps much more of the quiet detail, and a strong mode that runs both.

```rust
use openplugin_dsp::{Dereverb, DereverbParams};

let mut d = Dereverb::new(48_000.0, 2)?;   // prepare
d.set_params(DereverbParams {
    t60_s: 1.2,       // 60 dB decay of the room, 0.2 to 5 s
    amount: 1.0,      // 0 to 2, share of the estimated late power; 0 is identity
    floor_db: -18.0,  // no bin is lowered by more than this
});

// process: per channel, any block size; report d.latency() to the host
d.process_in_place(0, left);
d.process_in_place(1, right);
```

### Method

The room is J.-D. Polack's statistical model, noise under an exponential decay, so the late reverberant power of a bin is the power of an earlier frame, decayed (K. Lebart, J.-M. Boucher, P. N. Denbigh, "A new method based on spectral subtraction for speech dereverberation", Acta Acustica 87(3):359-366, 2001), in the recursive form that does not count the direct sound as reverberating in full (E. A. P. Habets, S. Gannot, I. Cohen, "Late reverberant spectral variance estimation based on a statistical model", IEEE Signal Process. Lett. 16(9):770-773, 2009):

- `P(t)`: frame power smoothed over 20 ms
- `Q(t) = 10^(-6 R / T60) [(1 - kappa) Q(t-1) + kappa P(t-1)]`, `R` the hop, `kappa = 0.25`
- `L(t) = 10^(-6 (T - R) / T60) Q(t - T/R + 1)`, `T` the 50 ms where reverberation counts as late, in whole hops

`amount * L` takes the place of the noise power in `SpectralRepair`'s spectral subtraction (S. F. Boll, IEEE Trans. ASSP 27(2), 1979), with a maximum-likelihood SNR, the gains averaged over 9 bins, a 20 ms release and the floor. The frame is the power of two nearest 43 ms (2048 samples at 44.1 and 48 kHz, 4096 at 88.2 and 96, 8192 at 176.4 and 192), hop a quarter, sqrt-Hann; latency is one frame.

Three choices made by measurement, all against the textbook setting: `kappa = 0.25` instead of 1 changes dry material 2 to 3 dB less (at 1 s) for about 0.3 dB less reduction; the decision-directed SNR estimate (and with it the MMSE amplitude rule at its best) warbles less but feeds its own attenuation back on held notes; the wider gain average and the release take about half of the added warble away, for about 0.1 dB of DRR.

### Figures

Music-like notes with rests, convolved with decaying Gaussian noise as strong as the direct sound (`tests/dereverb_proof.rs`, `amount` 1, floor -18 dB). DRR: the output split into a gain on the direct signal and one on the tail in 3 by 3 patches. "Dry / rest": the dry signal against everything else in the output, which also counts damage to the direct sound. "Tail drop": level in the rests, 50 ms after each note.

| room T60 | set T60 | DRR dB, before to after | dry / rest dB | tail drop dB |
| --- | --- | --- | --- | --- |
| 0.5 s | 0.5 s | -0.4 to 0.6 | -0.4 to 1.4 | 4.4 |
| 0.5 s | 1 s | -0.4 to 1.4 | -0.4 to 2.0 | 8.1 |
| 1 s | 1 s | -0.5 to 1.8 | -0.5 to 2.5 | 7.2 |
| 1 s | 2 s | -0.5 to 2.7 | -0.5 to 2.9 | 10.4 |
| 2 s | 2 s | -0.4 to 2.6 | -0.4 to 3.2 | 8.5 |
| 2 s | 4 s | -0.4 to 3.3 | -0.4 to 3.5 | 10.2 |

A reverb time set too long takes more away and scores higher on reverberant material; on dry material it only costs more. What it does to material with no reverberation (signal to change, level):

| set T60 | notes with their own decay | held chords |
| --- | --- | --- |
| 0.5 s | 10.0 dB, -1.8 dB | 20.4 dB, -0.8 dB |
| 1 s | 6.4 dB, -2.8 dB | 13.2 dB, -2.0 dB |
| 2 s | 5.8 dB, -3.1 dB | 8.7 dB, -3.8 dB |

That cost is the method's: a held or slowly decaying note is indistinguishable from its own reverberation. A steady tone is lowered by 0.6, 1.8 and 3.7 dB at 0.5, 1 and 2 s, the figures of the formulas above (checked to 0.05 dB). Use it on material that has the reverberation, with the shortest `t60_s` that helps.

CPU: 20 s of stereo at 48 kHz in 0.10 s on one core of the development machine (release build), 0.5 % of real time.

Limits: the channels are processed on their own (gains not linked); one reverb time for all frequencies; some warble remains on long tails; `kappa`, the 50 ms and the gain rule are fixed. `process`, `process_in_place`, `set_params` and `reset` do not allocate (`tests/dereverb_conformance.rs`); NaN and infinity in the input are zeroed and nothing of them stays.

### Suggested reverb time

```rust
use openplugin_dsp::{suggest_t60, DereverbParams};

// On a worker thread: it allocates.
fn starting_value(left: &[f32], right: &[f32], rate: f32) -> DereverbParams {
    let mut p = DereverbParams::default();
    if let Some(t60_s) = suggest_t60(&[left, right], rate) {
        p.t60_s = t60_s;
    }
    p
}
```

`suggest_t60` is `estimate_reverb_time` (below) over one band, 88 Hz to 11.3 kHz, at its 10th percentile, kept within 0.2 to 5 s. The suppressor stays real time: the value comes from a stretch analysed first, as a noise profile is learned. A host should:

1. take 10 to 30 s in which notes stop now and then, read from the timeline, or copied in `process` into a buffer made in `prepare`;
2. call `suggest_t60` on a worker thread;
3. show the value, set the parameter from it, and let the user change it. `None` (no free decay found) leaves the parameter alone. Do not re-estimate by itself during playback.

How good it is depends on the material:

| material | room added | suggested |
| --- | --- | --- |
| notes with 0.15 s rests | 0.5 / 1 / 2 s | 0.51 / 0.85 / 1.04 s |
| synthetic piece with held notes | 0.5 / 1 / 2 s | 2.3 / 2.0 to 3.1 / 2.0 to 3.1 s |
| finished mix | 0.5 / 1 / 2 s | 1.3 to 1.6 / 1.4 to 1.5 / 1.4 to 2.4 s |

So it is a starting value. On the six reverberant versions of each of the last two (0.5, 1 and 2 s, with and without early reflections) the suppressor with the suggested value did better on average than with the true one (DRR +0.5 and +0.2 dB, SNR +0.8 and +0.4 dB), because a long value takes more away; the price is quiet detail (21 % kept against 49 % on the synthetic piece, 30 against 42 on the mix) and more change to dry material. On the notes with short rests it did 0.3 dB (1 s) and 1.1 dB (2 s) of DRR worse than the true value.

### Strong mode (offline)

```rust
use openplugin_dsp::{dereverb_strong, suggest_t60};

fn render(left: &[f32], right: &[f32], rate: f32) -> Vec<Vec<f32>> {
    let t60_s = suggest_t60(&[left, right], rate).unwrap_or(1.0);
    dereverb_strong(&[left, right], rate, 0.5, t60_s).expect("equal lengths")
}
```

`wpe` with `WpeConfig::music` at the floor, then the suppressor at `amount` 0.5 (`STRONG_AMOUNT`). It cuts the tails more than WPE alone (rests down 10.9 dB against 6.2 on the notes at 1 s) and costs quiet detail. Means over the six reverberant versions of the two pieces (floor 0.5; "quiet kept": how much of the clean signal's energy that lay under the reverb survives):

| | synthetic: DRR gain / SNR gain / quiet kept | mix: DRR gain / SNR gain / quiet kept |
| --- | --- | --- |
| suppressor, suggested time (real time) | 1.0 dB / 2.9 dB / 21 % | 1.1 dB / 2.8 dB / 30 % |
| WPE, floor 0.5 | 2.0 dB / 3.0 dB / 29 % | 4.5 dB / 4.0 dB / 68 % |
| WPE, floor 0.3 | 3.2 dB / 2.6 dB / 12 % | 5.9 dB / 4.6 dB / 65 % |
| strong | 3.0 dB / 3.0 dB / 13 % | 5.4 dB / 4.8 dB / 29 % |

On the finished mix WPE alone at floor 0.3 gets more DRR than the strong mode and keeps twice the quiet detail; the strong mode is for when the tails themselves must go.

## Dereverberation by weighted prediction error (offline)

`wpe(&[&left, &right], &WpeConfig::default())` removes late reverberation from a whole recording by multichannel linear prediction in the STFT domain, and returns the channels time-aligned with the input. It is an offline function: it allocates and holds the whole signal, so call it from a render or an analysis thread, never from `process`.

Method: T. Nakatani, T. Yoshioka, K. Kinoshita, M. Miyoshi and B.-H. Juang, "Speech dereverberation based on variance-normalized delayed linear prediction", IEEE Trans. Audio, Speech, Lang. Process. 18(7):1717-1731, 2010; T. Yoshioka and T. Nakatani, "Generalization of multi-channel linear prediction methods for blind MIMO impulse response shortening", IEEE Trans. Audio, Speech, Lang. Process. 20(10):2707-2720, 2012. In each bin, frame `t` is predicted from frames `t - delay - j` (`j < taps`) of every channel; the prediction is subtracted. The filter minimises the prediction error weighted by the inverse of the desired signal's power, which is re-estimated over `iterations` rounds. The prediction delay keeps the direct sound and early reflections. The filter of each bin is solved by a complex Cholesky factorisation in `f64`.

```rust
use openplugin_dsp::{wpe, WpeConfig};

// `floor` is the amount: 0.7 light, 0.5 the default, 0.3 strong.
fn render(left: &[f32], right: &[f32], rate: f32, floor: f32) -> Vec<Vec<f32>> {
    wpe(&[left, right], &WpeConfig::music(rate, floor)).expect("equal lengths")
}
```

Choices, measured on a 20 s synthetic stereo piece (plucked and held notes, a pad, drums) through a 1 s exponential noise tail at 0 dB direct-to-reverberant ratio, 48 kHz. SRR is the spectral signal-to-reverberation ratio against the direct sound; the reverberant input reads 3.0 dB.

- **Music needs the output floor.** A sustained note is predictable from its own past, so WPE cancels it: with the papers' setting (2048-sample frames, delay 3, 10 taps, 3 rounds) a chord held 4.5 s came out 64 dB below its direct sound, and the direct sound as a whole lost 5.8 dB. Longer delays, fewer rounds, diagonal loading, a variance floor or a context average reduce that but never below 25 dB of loss. `min_gain` bounds the loss in each time-frequency point: at 0.5 (6 dB) the chord sits 1 dB under its direct level and the SRR rises to 5.9 to 6.7 dB. It is on by default. Note what that means against the input, which the reverb had made 5 dB louder: a chord held for seconds loses all of the 6 dB the floor allows (3.1 dB at 0.7), and a perfectly steady chord loses even with no reverberation at all: 4.5 dB at 0.5, 2.7 dB at 0.7 (`tests/dereverb_proof.rs`).
- **The default** (frame 4096, hop 1024, delay 2, taps 10, 3 rounds, `min_gain` 0.5) gave the best SRR, 6.7 dB, with 4.9 dB less energy in the reverb-dominated cells and a dry input left at 48 dB SI-SDR (practically untouched). It costs 0.14 s of one core per second of stereo at 48 kHz; the bins are shared among the cores, and 20 s of stereo took 0.7 s on the development machine.
- **Taps and channels.** Two channels predict a tail only as long as about `taps` frames; a longer tail is shortened, not removed (20 taps: 3.9 dB; 40 taps: 4.5 dB, at 0.32 and 1.1 s per second). Each channel alone did worse than the pair. The cost grows with `(channels * taps)^2`.
- **Not carried:** a sparse-prior weight and a context average of the variance cancelled even a dry chord (24 to 67 dB).
- **Padding.** The filter is fitted on frames inside the signal only: the zero padding after the end, with its tiny variance, would otherwise take over the fit and pull the filter to zero.

## Blind reverb time

`estimate_reverb_time(&[&left, &right], rate, &edges_hz, &ReverbTimeConfig::default())` estimates the reverb time (T60) of a recording per band from its free decays. Offline; it allocates.

Method: R. Ratnam, D. L. Jones, B. C. Wheeler, W. D. O'Brien Jr., C. R. Lansing and A. S. Feng, "Blind estimation of reverberation time", J. Acoust. Soc. Am. 114(5):2877-2892, 2003 (maximum-likelihood fit of an exponentially decaying envelope), and H. W. Loellmann, E. Yilmaz, M. Jeub and P. Vary, "An improved algorithm for blind reverberation time estimation", Proc. IWAENC 2010 (fit only segments whose energy falls through all of their sub-blocks, then take a statistic of the many estimates). Here the fit runs on STFT band powers (21 ms frames), over 0.2 s segments of three sub-blocks, on a grid of 240 decay times from 0.05 to 20 s. A decay seen in music is never faster than the room's but often slower (notes fading by themselves), so the result is the 10th percentile of the estimates.

```rust
use openplugin_dsp::{estimate_reverb_time, ReverbTimeConfig};

fn t60_per_octave(left: &[f32], right: &[f32], rate: f32) -> Vec<Option<f32>> {
    let edges = [88.0, 177.0, 354.0, 707.0, 1_414.0, 2_828.0, 5_657.0, 11_314.0];
    estimate_reverb_time(&[left, right], rate, &edges, &ReverbTimeConfig::default())
        .into_iter()
        .map(|band| band.t60)
        .collect()
}
```

Measured, synthetic stereo music through exponential noise tails, octave bands 125 Hz to 8 kHz:

| true T60 | 0.3 s | 0.5 s | 1 s | 2 s | 3 s |
|---|---|---|---|---|---|
| broadband | 0.33 | 0.53 | 0.92 | 1.47 | 1.67 |
| octave bands | 0.30 to 0.33 | 0.48 to 0.53 | 0.83 to 0.96 | 1.24 to 1.51 | 1.40 to 1.90 |

- Within 10 % up to 1 s. Above, it reads low (by 25 % at 2 s, 45 % at 3 s): 0.2 s segments in busy music rarely hold a long clean decay. Reading low is the safe side for a suppressor.
- A frequency-dependent response (2.0 s below 500 Hz, 1.2 s to 4 kHz, 0.6 s above) read 1.27 to 1.40, 1.12 to 1.24 and 0.58: the shape is found, the long low end reads low.
- Early reflections pull the estimate low (0.6 for 1 s).
- On a dense, mastered mix the estimator mostly reads the mix's own reverb (about 1 s on the test song) and cannot tell an added 0.3 s or 0.5 s from it. Use it on stems and sparse material, and show the value to the user to confirm.
- Material whose notes never stop reads long: its decays are the instruments' (see the table under Dereverb).
