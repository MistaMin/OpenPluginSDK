# Sample fixtures

Each file has 10 frames at 44100 Hz and was written by ffmpeg 9 from raw signed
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

## Opus

`make_opus.py` makes the `opus_*.opus` files from a computed signal with
libopus, and the `opus_*.pcm` files with every 13th frame that libopus decodes
from them. `opus_switch.opus` joins packets of the two stereo files, so that
SILK turns into hybrid and back.
