# SADIE II HRIR data

The files `ku100.bin` and `kemar.bin` are derived from the SADIE II database,
version v2-2, subjects D1 (Neumann KU100, stored as `ku100.bin`) and D2
(KEMAR, stored as `kemar.bin`):

- Source: <https://doi.org/10.5281/zenodo.12092466>, SADIE II v2-2, The Audio
  Lab, University of York, UK (Cal Armstrong, Lewis Thresh, Gavin Kearney),
  as part of the SADIE Project.
- Source files: `D1/D1_HRIR_WAV/48K_24bit` and `D2/D2_HRIR_WAV/48K_24bit`,
  files `azi_<deg>,<tenth>_ele_<deg>,<tenth>.wav`, two channels (left ear,
  right ear), 256 taps, 24-bit PCM, 48 kHz.
- Licence: Apache-2.0, copied in `LICENSE` beside this file.

Changes made by `crates/openplugin-binaural/examples/build_data.rs`:

- Directions chosen: only the 18 directions the SDK speaker layouts use
  (mono/FC, FL/FR, FLW/FRW, SL/SR, BL/BR at 110/250 degrees, BL/BR at
  135/225 degrees, BC, TFL/TFR, TSL/TSR and TBL/TBR). FLC/FRC and the top
  centre directions are left out because no `SpeakerLayout` uses them.
- Cut: the same first sample (1 sample) was removed from every direction,
  both ears and both heads. It is at least 60 dB below the peak of every
  response.
- Scaled: one gain per head for all its directions, so that white noise on
  FC has the same K-weighted loudness as the same noise sent to both ears at
  -3 dB (KU100 0.95105484, -0.436 dB; KEMAR 1.13864672, +1.128 dB).
  Relative levels between directions are as measured.
- Stored in another format: little-endian `f32`, with an 8-byte header
  (`OPB1`, `taps` u16, `directions` u16) followed by left-ear then right-ear
  taps for each direction in the order of `src/directions.rs`.

The responses are not equalised or otherwise improved.
