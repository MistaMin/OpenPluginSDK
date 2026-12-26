# Haiku review: graph-dsp.json

Repo: /Volumes/Developer 2/Dependencies/OpenPluginSDK (read only). Graph: 400 nodes, 1179 edges.

## Method

- Parse: json.load succeeded. Node ids are unique. Every edge endpoint is a node id (0 dangling).
- Sample: Python `random.Random("haiku-review-dsp-2026-12-26")`, 20 of 400 nodes and 20 of 1179 edges, drawn without replacement.
- Node check: opened the cited file and checked that the line declares the named item with the claimed kind. `const` and `static` are separate kinds. An attribute or doc line directly above the declaration is accepted.
- Crate nodes in this graph point at `Cargo.toml` line 2. Checked that the `name` line matches the crate id. The crate root is `src/lib.rs`.
- Edge check: checked both endpoints as nodes, then the relation in source.
  - `defines`: the container declares the item. For a file-based module, the item must be in the module's own file, resolved through `#[path]` or the standard `name.rs` / `name/mod.rs` layout. For an inline module, the item must be inside the module span.
  - `uses`: the name appears as code in the from-item's body. For a struct or enum, the body or an `impl` block for that type in the same file also counts. Imports checked where the name lives in another file.
  - `reexports`: a `pub use` in the crate root or module, including multi-line `pub use` blocks.
  - `depends_on`: a Cargo dependency, or a `use` import in the module's own file.
- Strict rule: an edge counts as correct only when both endpoints resolve (file, line, kind) and the relation holds.

## Nodes (20 sampled)

| # | kind | id | cited | result |
|---|---|---|---|---|
| N01 | module | openplugin-dsp::bypass | lib.rs:64 | OK |
| N02 | enum | openplugin-dsp::voice_alloc::GlideMode | synth/voice_alloc.rs:114 | OK |
| N03 | struct | openplugin-dsp::voice_alloc::NoteOff | synth/voice_alloc.rs:290 | OK |
| N04 | module | openplugin-dsp::wpe | lib.rs:278 | OK |
| N05 | module | openplugin-dsp::spectrum | lib.rs:269 | OK |
| N06 | enum | openplugin-dsp::spectral_repair::RepairMode | spectral/spectral_repair.rs:192 | OK |
| N07 | enum | openplugin-dsp::lfo::LfoShape | modulation/lfo.rs:37 | OK |
| N08 | struct | openplugin-dsp::vocoder::TimeStretch | spectral/vocoder.rs:462 | OK |
| N09 | struct | openplugin-dsp::voice::Polyphony | synth/voice.rs:308 | OK |
| N10 | module | openplugin-dsp::rate | lib.rs:82 | OK |
| N11 | module | openplugin-dsp::voice_alloc | lib.rs:306 | OK |
| N12 | struct | openplugin-dsp::wdf::ResistiveVoltageSource | analog/wdf.rs:284 | OK |
| N13 | struct | openplugin-dsp::dereverb::DereverbParams | spectral/dereverb.rs:103 | OK |
| N14 | fn | openplugin-dsp::utility::stereo_width | base/utility.rs:96 | OK |
| N15 | module | openplugin-dsp::crossover | lib.rs:101 | OK |
| N16 | fn | openplugin-dsp::utility::balance_gains | base/utility.rs:161 | OK |
| N17 | enum | openplugin-dsp::neural::ModelError | neural/neural.rs:138 | OK |
| N18 | module | openplugin-dsp::plate | lib.rs:241 | OK |
| N19 | enum | openplugin-dsp::ppm::PpmType | metering/ppm.rs:141 | OK |
| N20 | struct | openplugin-dsp::adsr::Adsr | synth/adsr.rs:122 | OK |

## Edges (20 sampled)

| # | relation | from -> to | result |
|---|---|---|---|
| E01 | reexports | openplugin-dsp -> openplugin-dsp::meter::MeterReadings | OK (lib.rs:434) |
| E02 | defines | openplugin-dsp::musical -> openplugin-dsp::musical::samples_from_ticks | OK (own file base/musical.rs) |
| E03 | defines | openplugin-dsp::crossover -> openplugin-dsp::crossover::LrOrder | OK (own file filters/crossover.rs) |
| E04 | uses | openplugin-dsp::biquad::Biquad -> openplugin-dsp::biquad::FilterType | OK at type level, with a note: the struct body (biquad.rs:51-61) does not name `FilterType`. The use is in `impl Biquad` (biquad.rs:90), `configure` parameter at biquad.rs:111. |
| E05 | uses | openplugin-dsp::dynamic_eq::DynamicEqBand -> openplugin-dsp::envelope::EnvelopeFollower | OK (dynamic_eq.rs:212 field; import at line 49) |
| E06 | uses | openplugin-dsp::scope::scope_feed -> openplugin-dsp::scope::ScopeReader | OK (scope.rs:55 return type, scope.rs:71 literal) |
| E07 | reexports | openplugin-dsp -> openplugin-dsp::spectral_repair::StereoLink | OK (lib.rs:512-515 multi-line `pub use`) |
| E08 | defines | openplugin-dsp::modal -> openplugin-dsp::modal::PresetSettings | OK (own file physical/modal.rs) |
| E09 | depends_on | openplugin-dsp::ladder -> openplugin-dsp::rate | OK (analog/ladder.rs:74 `use crate::rate::effective_rate;`) |
| E10 | reexports | openplugin-dsp -> openplugin-dsp::upward::UpwardMode | OK (lib.rs:465) |
| E11 | defines | openplugin-dsp -> openplugin-dsp::gain_comp | OK (lib.rs:72) |
| E12 | reexports | openplugin-dsp -> openplugin-dsp::rate::RateError | OK (lib.rs:366) |
| E13 | reexports | openplugin-dsp -> openplugin-dsp::downmix::Upmix | OK (lib.rs:419-421, multi-line `pub use` under `cfg(feature = "surround")`) |
| E14 | defines | openplugin-dsp -> openplugin-dsp::crossover | OK (lib.rs:101) |
| E15 | defines | openplugin-dsp::ppm -> openplugin-dsp::ppm::PpmType | OK (own file metering/ppm.rs) |
| E16 | uses | openplugin-dsp::spectrum::SpectrumConfig -> openplugin-dsp::windows::WindowKind | OK (spectrum.rs:149 field; import at line 21) |
| E17 | depends_on | openplugin-dsp::resample -> openplugin-dsp::windows | OK (oversampling/resample.rs:41 `use crate::windows::bessel_i0;`) |
| E18 | reexports | openplugin-dsp -> openplugin-dsp::tape::TapeHysteresis | OK (lib.rs:573) |
| E19 | reexports | openplugin-dsp -> openplugin-dsp::modal::mode_ratios | OK (lib.rs:582-584 multi-line `pub use` under `cfg(feature = "physical")`) |
| E20 | defines | openplugin-dsp::plate -> openplugin-dsp::plate::PlateGeometry | OK (own file reverb/plate.rs) |

## Errors

None in the sample. E04 is correct at type level, but a reader who checks only the struct body would see no reference to `FilterType`.

precision nodes 20/20, edges 20/20, parse ok, dangling endpoints 0
