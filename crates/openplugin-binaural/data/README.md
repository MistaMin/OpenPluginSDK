# SADIE II HRIR data

The files `ku100.bin`, `kemar.bin`, `ku100_hoa.bin` and `kemar_hoa.bin` are derived
from the SADIE II database, version v2-2, subjects D1 (Neumann KU100, stored in
`ku100*.bin`) and D2 (KEMAR, stored in `kemar*.bin`):

- Source: <https://doi.org/10.5281/zenodo.12092466>, SADIE II v2-2, The Audio
  Lab, University of York, UK (Cal Armstrong, Lewis Thresh, Gavin Kearney),
  as part of the SADIE Project.
- Source files: `D1/D1_HRIR_WAV/48K_24bit` and `D2/D2_HRIR_WAV/48K_24bit`,
  files `azi_<deg>,<tenth>_ele_<deg>,<tenth>.wav`, two channels (left ear,
  right ear), 256 taps, 24-bit PCM, 48 kHz.
- Licence: Apache-2.0, copied in `LICENSE` beside this file. Derived ambisonic
  filters in `*_hoa.bin` are covered by the same Apache-2.0 data licence and
  notice (`NOTICE` in the crate root).

Rebuild all four files deterministically (byte-identical across runs):

```text
cargo run --release -p openplugin-binaural --example build_data -- <SADIE2_ROOT>
```

`<SADIE2_ROOT>` is the directory holding `D1/` and `D2/` (required).

## Speaker files (`ku100.bin`, `kemar.bin`)

36,728 bytes each, little-endian `f32`,
8-byte header (`OPB1`, `taps` u16 = 255, `directions` u16 = 18) followed by
left-ear then right-ear taps for each direction in `src/directions.rs` order.

Changes made by `crates/openplugin-binaural/examples/build_data.rs`:

- Directions chosen: only the 18 directions the SDK speaker layouts use
  (mono/FC, FL/FR, FLW/FRW, SL/SR, BL/BR at 110/250 degrees, BL/BR at
  135/225 degrees, BC, TFL/TFR, TSL/TSR and TBL/TBR). FLC/FRC and the top
  centre directions are left out because no speaker `SpeakerLayout` uses them.
- Cut: the same first sample (1 sample) was removed from every direction,
  both ears and both heads. It is at least 60 dB below the peak of every one
  of these 18 responses.
- Scaled: one gain per head for all its directions, so that white noise on
  FC has the same K-weighted loudness as the same noise sent to both ears at
  -3 dB (KU100 0.95105484, -0.436 dB; KEMAR 1.13864672, +1.128 dB).
  Relative levels between directions are as measured.

The speaker responses are not equalised or otherwise improved.

## Ambisonic files (`ku100_hoa.bin`, `kemar_hoa.bin`)

Each file is 223,416 bytes. Little endian:

- Header (8 bytes): `OPA1` (4 bytes), `taps` u16 (= 255 at 48 kHz),
  `ref_count` u16 (= 8, matching `REF_COUNT` in `src/ambi_dirs.rs`).
- For `order` 1..=7 in ascending order, one section:
  `scale` (`f32`), then for `ch` in `0..(order+1)^2` and `ear` in `0..2`
  (left ear then right ear) `taps` `i16` values. Dequantized sample is
  `i16 as f32 * scale`. Quantization SNR is 79–81 dB. These are **one decoded
  filter per ambisonic channel and ear**, not per virtual speaker: `Binaural`
  runs `(order + 1)^2` filter pairs per ear in `process`.
- After the seven sections, `ref_count` (= 8) measured reference HRIRs in
  `REF_DIRECTIONS` order (`src/ambi_dirs.rs`: `(8,0)`, `(352,15)` front,
  `(94,0)`, `(266,0)` left/right side, `(173,0)`, `(188,15)` back,
  `(12,75)`, `(190,75)` above; none is a virtual speaker). Each has left-ear then
  right-ear `taps` `f32` taps, with the same 1-sample cut and head gain.

### Virtual speakers and measured responses

- 114 directions measured for both heads (`VIRTUAL_MEASURED` in
  `src/ambi_dirs.rs`, azimuth anticlockwise, 90 is left). They are the measured
  directions nearest to the 114 points of the spherical 14-design in
  R. S. Womersley, "Efficient Spherical Designs with Good Geometric
  Properties", Springer, 2018, doi:10.1007/978-3-319-72456-0_57: 2.8° away on
  average, 7.4° at most. The filters use the measured directions only.
- Same cut and gain per head: the 1 sample cut and the head gains computed from
  the 18 speaker directions are applied unchanged to these responses. The
  largest removed first sample on the new directions is -59.27 dB relative to
  that response's peak.

### Decoder, cut-on and level normalisation

Magnitude least squares (MagLS) of **C. Schörkhuber, M. Zaunschirm and
R. Höldrich, "Binaural Rendering of Ambisonic Signals via Magnitude Least
Squares", Proc. DAGA 2018, pp. 339–342** (eq. (9)–(12)), with ACN/SN3D encoding
(`sh_acn` in `src/ambi_math.rs`; Zotter & Frank, *Ambisonics*, Springer 2019).

- Basis matrix `Y` (`Q = 114` rows by `C = (order+1)^2` columns) holds SN3D ACN
  harmonics at the 114 measured integer directions (`VIRTUAL_MEASURED`), and
  `h` holds the measured HRTF spectra at those same directions (`Q` vectors).
  Pseudo-inverse `Y^+` uses a Cholesky factorisation of `Y^T Y`. For order 7
  `D = Y^+` times encoder `Y` has max diagonal error 1.443e-15 and max
  off-diagonal 7.841e-16 (identity to round-off).
- Cost per ear and bin (eq. 12): `lambda ||Y w - h||² + (1 - lambda) || |Y w| - |h| ||²`,
  minimised by alternating least squares on eq. (9)–(10) (`p = r/|r|`,
  `w` from `Y^+ (lambda h + (1-lambda)|h|p)`), 30 synchronous outer iterations
  warm-started from `w_ls = Y^+ h`. At `lambda = 1` bins `w` is exactly `w_ls`.
- **Cut-on: centre 2 kHz** — `lambda = 1` for `f <= 1500 Hz` (so below 1.5 kHz,
  including all of 0–700 Hz, phase and ITD are exact LS) and a smoothstep
  `1 - t^2 (3 - 2 t)` transition to `lambda = 0` at `f >= 2500 Hz`.
- FFT size 2048 at 48 kHz (`lambda` transition computed at bin centre
  frequencies); Hermitian completion and real IFFT; first 255 taps taken with
  a 24-sample raised-cosine tail fade; per-bin global phase rotated to align
  `w` with `w_ls` at the same bin (`w` phase reference keeps group delay from
  drifting across bins and leaves `|Y w|` unchanged). Windowed filters start at sample 0 (natural HRTF onset/delay kept; no time shift added).
- Front level normalisation: per order and head one scalar gain
  `sqrt(E_FC_K / E_front_K)` (K-weighted energy of both ears of the FC measured
  response versus the front-encoded `(0°, 0°)` sum of filters), reference
  loudness normalisation to reference loudness (cf. McKenzie, Murphy & Kearney,
  "Diffuse-Field Equalisation of Binaural Ambisonic Rendering", *Applied
  Sciences* 8(10):1956, 2018) applied at front. MagLS alone measured front
  K-weighted difference from FC of order 1 -0.89 / -0.96 dB (outside 0.5 dB)
  and orders 2–7 within [-0.41, +0.05] dB before normalisation.

### Measured errors

Mean dB per ear of `|G(Ω, f)| / |H(Ω, f)|`, a source encoded at a direction
against the measured response of that direction, over 76 directions (azimuth
every 20° on elevations -30, 0, 30 and 45, plus front, left, back and right).
Every value is `KU100, KEMAR`. The front level against FC is within 0.0001 dB.

| Order | 500 Hz | 2 kHz | 4 kHz | 8 kHz |
|---|---|---|---|---|
| 1 | +0.23, +0.34 | -1.89, -2.36 | +1.59, +1.35 | +3.51, +2.71 |
| 2 | -0.01, -0.40 | -1.77, -2.20 | -0.44, -0.25 | +0.71, +1.55 |
| 3 | -0.46, -0.28 | -1.35, -1.10 | -0.10, -0.11 | +0.19, -0.31 |
| 4 | -0.64, -0.35 | -0.55, -0.11 | -0.42, -0.60 | -0.44, -0.56 |
| 5 | -0.33, -0.42 | +0.06, -0.17 | -0.16, +0.30 | -1.02, -0.82 |
| 6 | -0.03, -0.39 | +0.42, +0.03 | +0.37, +0.17 | -0.44, -0.34 |
| 7 | -0.03, -0.38 | +0.41, +0.02 | +0.13, -0.07 | -0.77, -0.62 |

Below 700 Hz, orders 3 to 7 match the measured responses at the eight
`REF_DIRECTIONS` (both ears, both heads): the worst residual is -18.8 dB of the
response's energy and the worst level difference 0.76 dB.
