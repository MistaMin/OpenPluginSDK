# Sample fixtures

`flac_*.flac` were written by `flac` 1.5.0 through `python3 make_flac.py`, which
holds the signal; `flac_16_stereo.flac` has every subframe type and stereo mode.

Every WAV and AIFF file has 10 frames at 44100 Hz and was written by ffmpeg 9 from raw signed
little-endian PCM made by a Python script. Sample value for frame `f` and
channel `c` is `k * scale`, where `k = ((f * 37 + c * 101) % 251) - 125`,
`scale = 257` for 16-bit and `65537` for 24-bit.

For example, the 16-bit stereo WAV:

```sh
python3 - <<'PY'
import struct
frames = 10
raw = bytearray()
for f in range(frames):
    for c in range(2):
        k = ((f * 37 + c * 101) % 251) - 125
        raw += struct.pack('<h', k * 257)
open('raw.pcm', 'wb').write(raw)
PY
ffmpeg -y -v error -f s16le -ar 44100 -ac 2 -i raw.pcm -c:a pcm_s16le wav_16_stereo.wav
```

The other WAV files use `-f s16le`/`-f s24le` and `-c:a pcm_s16le`/`pcm_s24le`;
the AIFF files use `-c:a pcm_s16be`/`pcm_s24be` and `.aiff` output. Channels
are 1, 2 and 3.

# Ogg Vorbis fixtures

Each `vorbis_*.ogg` has a reference `vorbis_*.s16`: interleaved signed 16-bit
little-endian samples in the channel order of the SDK, cut to the number of
frames that was encoded. A reference is the `f32` output of the named decoder,
times 32768, rounded.

| File | Rate, channels, frames | Encoder | Reference decoder |
|---|---|---|---|
| `vorbis_mono` | 8000, 1, 1500 | libvorbis 1.3.7, quality 0.3 | ffmpeg 9 |
| `vorbis_stereo` | 8000, 2, 1200 | libvorbis 1.3.7, quality 0.3 | ffmpeg 9 |
| `vorbis_5_1` | 8000, 6, 900 | libvorbis 1.3.7, quality 0.1 | ffmpeg 9 |
| `vorbis_7_1` | 8000, 8, 700 | libvorbis 1.3.7, quality 0.1 | ffmpeg 9 |
| `vorbis_coupling` | 8000, 2, 1216 | ffmpeg 9 (`-c:a vorbis -strict -2`) | libvorbis 1.3.7 |
| `vorbis_floor0_stereo` | 44100, 2, 267 | `vorbis_random.py x.ogg 3167 2 0 0` | libvorbis 1.3.7 |
| `vorbis_floor0_3ch` | 44100, 3, 731 | `vorbis_random.py x.ogg 3114 3 0 2` | libvorbis 1.3.7 |
| `vorbis_random_5ch` | 44100, 5, 379 | `vorbis_random.py x.ogg 3024 5 1 1` | libvorbis 1.3.7 |
| `vorbis_random_7ch` | 44100, 7, 603 | `vorbis_random.py x.ogg 4167 7 - -` | libvorbis 1.3.7 |

The encoder of ffmpeg only takes stereo, so the other files come from libvorbis:
its own example `examples/encoder_example.c`, with the channels, the rate and the
quality of `vorbis_encode_init_vbr` taken from the command line and `f32` input.
The signal, for frame `f` of `frames` and channel `c`, has a click in the middle
so that short blocks occur:

```python
x = 0.3 * sin(2 * pi * (200 + 150 * c) * f / 8000)
if f >= frames // 2:
    x += 0.4 * exp(-(f - frames // 2) / 20) * cos(1.9 * (f - frames // 2) + c)
```

`vorbis_coupling` was given 1200 frames; ffmpeg's encoder fills up the last block
and says so in the file. Its coupled channels hold magnitudes of zero with an
angle that is not zero. The specification (4.3.5) and libvorbis treat these as
"not greater than zero", ffmpeg's decoder does not, so the reference comes from
libvorbis.

`vorbis_random.py` writes valid files with random setups and random audio bits:
floor 0, residue 0, lookup type 2 and cumulative vectors, which neither encoder
above writes, next to the parts they do write. ffmpeg's decoder refuses lookup
type 2.
Other seeds can differ from libvorbis in two places, where this decoder follows
the specification (8.6.2). When a packet ends inside a partition of residue 0,
libvorbis drops the partition; the specification keeps what was read. And when no
class of a residue has a codebook, libvorbis does not read the class words.
A coupled magnitude that rounds to about zero can also change the sign of a line.

The references were made with:

```sh
ffmpeg -i vorbis_mono.ogg -f f32le -c:a pcm_f32le mono.f32
```

and for libvorbis with a loop over `ov_read_float` that writes the same format.

# Opus fixtures

`make_opus.py` makes the `opus_*.opus` files from a computed signal with
libopus, and the `opus_*.pcm` files with every 13th frame that libopus decodes
from them. `opus_switch.opus` joins packets of the two stereo files, so that
SILK turns into hybrid and back.
