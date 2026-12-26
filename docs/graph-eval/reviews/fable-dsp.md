# Review of graph-dsp.json (Fable, high effort)

## Whole-file checks

- JSON parses: yes
- Nodes 400, edges 1179; `stats` matches the real counts: yes
- Edge endpoints that are not a node id: 0
- Duplicate node ids: 0; duplicate edges: 0; self loops: 0
- Node kinds: crate 1, enum 78, fn 61, module 89, struct 161, trait 5, type 5
- Edge relations: defines 397, depends_on 109, implements 10, reexports 298, uses 365

## Method

Sample: 20 nodes and 20 edges drawn with Python `random.Random(20261226).sample` (nodes first, then edges), so the sample can be drawn again. For each node I opened the file at the given line. For each edge I opened both ends and looked for the relation in the source.

How I judged `uses`: correct when the source item's own body (or, for a type, its own `impl` blocks) names the target or works on a value of it. A use that exists only through another function is an error.

## Nodes (20)

| # | id | kind | file:line | source line | verdict |
|---|---|---|---|---|---|
| N01 | `openplugin-dsp::ladder` | module | crates/openplugin-dsp/src/lib.rs:323 | `pub mod ladder;` | ok |
| N02 | `openplugin-dsp::neural::Lstm` | struct | crates/openplugin-dsp/src/neural/neural.rs:500 | `pub struct Lstm {` | ok |
| N03 | `openplugin-dsp::utility::gain_to_db` | fn | crates/openplugin-dsp/src/base/utility.rs:185 | `pub fn gain_to_db(gain: f32) -> f32 {` | ok |
| N04 | `openplugin-dsp::blosc::blep_residual` | fn | crates/openplugin-dsp/src/synth/blosc.rs:117 | `pub fn blep_residual(order: BlepOrder, x: f64) -> f64 {` | ok |
| N05 | `openplugin-dsp::early` | module | crates/openplugin-dsp/src/lib.rs:235 | `pub mod early;` | ok |
| N06 | `openplugin-dsp::plate::PlateLine` | enum | crates/openplugin-dsp/src/reverb/plate.rs:127 | `pub enum PlateLine {` | ok |
| N07 | `openplugin-dsp::surround_adapter::StereoOnSurround` | type | crates/openplugin-dsp/src/surround/surround_adapter.rs:954 | `pub type StereoOnSurround<P> = SurroundAdapter<P, fn() -> P>;` | ok |
| N08 | `openplugin-dsp::declick::Declick` | struct | crates/openplugin-dsp/src/repair/declick.rs:337 | `pub struct Declick {` | ok |
| N09 | `openplugin-dsp::neural::Dense` | struct | crates/openplugin-dsp/src/neural/neural.rs:364 | `pub struct Dense {` | ok |
| N10 | `openplugin-dsp::lfo::LfoShape` | enum | crates/openplugin-dsp/src/modulation/lfo.rs:37 | `pub enum LfoShape {` | ok |
| N11 | `openplugin-dsp::clipper` | module | crates/openplugin-dsp/src/lib.rs:177 | `pub mod clipper;` | ok |
| N12 | `openplugin-dsp::utility::Gain` | struct | crates/openplugin-dsp/src/base/utility.rs:210 | `pub struct Gain {` | ok |
| N13 | `openplugin-dsp::delay_pitch` | module | crates/openplugin-dsp/src/lib.rs:215 | `pub mod delay_pitch;` | ok |
| N14 | `openplugin-dsp::gain_computer::GainComputer` | struct | crates/openplugin-dsp/src/dynamics/gain_computer.rs:51 | `pub struct GainComputer {` | ok |
| N15 | `openplugin-dsp::wdf::Resistor` | struct | crates/openplugin-dsp/src/analog/wdf.rs:142 | `pub struct Resistor {` | ok |
| N16 | `openplugin-dsp::linear_phase` | module | crates/openplugin-dsp/src/lib.rs:118 | `pub mod linear_phase;` | ok |
| N17 | `openplugin-dsp::wdf::WdfPort` | trait | crates/openplugin-dsp/src/analog/wdf.rs:115 | `pub trait WdfPort {` | ok |
| N18 | `openplugin-dsp::reverb_time::ReverbTimeConfig` | struct | crates/openplugin-dsp/src/spectral/reverb_time.rs:35 | `pub struct ReverbTimeConfig {` | ok |
| N19 | `openplugin-dsp::lfo::LfoRate` | enum | crates/openplugin-dsp/src/modulation/lfo.rs:101 | `pub enum LfoRate {` | ok |
| N20 | `openplugin-dsp::utility::db_to_gain` | fn | crates/openplugin-dsp/src/base/utility.rs:175 | `pub fn db_to_gain(db: f32) -> f32 {` | ok |

## Edges (20)

| # | from | rel | to | evidence | verdict |
|---|---|---|---|---|---|
| E01 | `openplugin-dsp::stft::Stft` | uses | `openplugin-dsp::stft::StftError` | crates/openplugin-dsp/src/spectral/stft.rs:255 (impl at 253): `pub fn new(channels: usize, config: StftConfig) -> Result<Self, StftError> {` | ok. Used in `impl Stft`, not in the struct fields. |
| E02 | `openplugin-dsp` | defines | `openplugin-dsp::svf` | crates/openplugin-dsp/src/lib.rs:110 is inside the crate root of the source (crates/openplugin-dsp/src/lib.rs) | ok |
| E03 | `openplugin-dsp::dither::Dither` | uses | `openplugin-dsp::dither::NoiseShaping` | crates/openplugin-dsp/src/base/dither.rs:180 (item body): `shaping: NoiseShaping,` | ok |
| E04 | `openplugin-dsp::waveguide::WaveguideBore` | uses | `openplugin-dsp::rate::effective_rate` | crates/openplugin-dsp/src/physical/waveguide.rs:436 (impl at 410): `self.fs = f64::from(effective_rate(sample_rate));` | ok. Used in `impl WaveguideBore`; imported at waveguide.rs:37 from `crate::rate`. |
| E05 | `openplugin-dsp::phaser` | defines | `openplugin-dsp::phaser::Phaser` | crates/openplugin-dsp/src/lib.rs:229 `#[path = "modulation/phaser.rs"]` puts module `phaser` (line 230) in the target's file | ok |
| E06 | `openplugin-dsp::loudness` | defines | `openplugin-dsp::loudness::Loudness` | crates/openplugin-dsp/src/lib.rs:150 `#[path = "metering/loudness.rs"]` puts module `loudness` (line 151) in the target's file | ok |
| E07 | `openplugin-dsp::ladder::DiodeLadder` | uses | `openplugin-dsp::rate::effective_rate` | crates/openplugin-dsp/src/analog/ladder.rs:386 (impl at 365): `self.sample_rate = f64::from(effective_rate(sample_rate));` | ok. Used in `impl DiodeLadder`; imported at ladder.rs:74 from `crate::rate`. |
| E08 | `openplugin-dsp::pitch` | defines | `openplugin-dsp::pitch::midi_from_hz` | crates/openplugin-dsp/src/lib.rs:79 `#[path = "base/pitch.rs"]` puts module `pitch` (line 80) in the target's file | ok |
| E09 | `openplugin-dsp::clipper` | defines | `openplugin-dsp::clipper::TruePeakClipper` | crates/openplugin-dsp/src/lib.rs:176 `#[path = "dynamics/clipper.rs"]` puts module `clipper` (line 177) in the target's file | ok |
| E10 | `openplugin-dsp::surround_adapter::SurroundAdapter` | uses | `openplugin-dsp::surround_adapter::LfeMode` | crates/openplugin-dsp/src/surround/surround_adapter.rs:313 (item body): `lfe: LfeMode,` | ok |
| E11 | `openplugin-dsp::resample::SincKernel` | uses | `openplugin-dsp::windows::bessel_i0` | crates/openplugin-dsp/src/oversampling/resample.rs:144 (impl at 128): `let norm = bessel_i0(beta);` | ok. Used in `impl SincKernel`; imported at resample.rs:41 from `crate::windows`. |
| E12 | `openplugin-dsp::fir_phase` | defines | `openplugin-dsp::fir_phase::linear_phase_eq` | crates/openplugin-dsp/src/lib.rs:128 `#[path = "fir/fir_phase.rs"]` puts module `fir_phase` (line 129) in the target's file | ok |
| E13 | `openplugin-dsp::fir_phase::minimum_phase_eq` | uses | `openplugin-dsp::fir_design::FirError` | crates/openplugin-dsp/src/fir/fir_phase.rs:248 (item body): `) -> Result<Vec<f32>, FirError> {` | ok |
| E14 | `openplugin-dsp::dereverb::dereverb_strong` | uses | `openplugin-dsp::dereverb::Dereverb` | crates/openplugin-dsp/src/spectral/dereverb.rs:355 (item body): `let mut tail = Dereverb::new(sample_rate, out.len()).map_err(\|_\| WpeError::Config)?;` | ok |
| E15 | `openplugin-dsp::fir_phase::minimum_phase_from_magnitude` | uses | `openplugin-dsp::fir_design::FirError` | crates/openplugin-dsp/src/fir/fir_phase.rs:230 (item body): `pub fn minimum_phase_from_magnitude(mag: &[f64], taps: usize) -> Result<Vec<f32>, FirError> {` | ok |
| E16 | `openplugin-dsp::adsr::Ahdsr` | uses | `openplugin-dsp::adsr::Adsr` | crates/openplugin-dsp/src/synth/adsr.rs:143 (item body): `pub type Ahdsr = Adsr;` | ok |
| E17 | `openplugin-dsp::adsr` | defines | `openplugin-dsp::adsr::RetriggerMode` | crates/openplugin-dsp/src/lib.rs:293 `#[path = "synth/adsr.rs"]` puts module `adsr` (line 294) in the target's file | ok |
| E18 | `openplugin-dsp::reverb_time` | defines | `openplugin-dsp::reverb_time::ReverbTimeConfig` | crates/openplugin-dsp/src/lib.rs:262 `#[path = "spectral/reverb_time.rs"]` puts module `reverb_time` (line 263) in the target's file | ok |
| E19 | `openplugin-dsp` | reexports | `openplugin-dsp::surround_adapter::LinkedDetector` | crates/openplugin-dsp/src/lib.rs:423 (crate root): `pub use surround_adapter::{LfeMode, LinkedDetector, StereoOnSurround, SurroundAdapter};` | ok |
| E20 | `openplugin-dsp::wdf` | defines | `openplugin-dsp::wdf::Inverter` | crates/openplugin-dsp/src/lib.rs:331 `#[path = "analog/wdf.rs"]` puts module `wdf` (line 332) in the target's file | ok |

## Errors

None in the sample.

## Counts

- Nodes checked 20, nodes correct 20
- Edges checked 20, edges correct 20

## Notes outside the sample (not counted in precision)

- A check of all 400 nodes by script: every file exists and every node's name is on its line.
- The graph is at the node cap (400 of 400) and near the edge cap (1179 of 1200), so some items of the crate are likely left out. I did not measure coverage.
- The crate node points at `Cargo.toml:2` (the `name` line). Other graphs point the crate node at `src/lib.rs:1`. Both are defensible, but the six graphs do not agree.

precision nodes 20/20, edges 20/20, parse ok, dangling endpoints 0
