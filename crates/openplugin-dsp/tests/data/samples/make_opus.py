"""Writes the opus_*.opus fixtures and what libopus makes of them (made with ffmpeg 9.0 and libopus).

    python3 make_opus.py [output folder]

Each opus_*.pcm holds every 13th frame that libopus decodes, as interleaved 16-bit little-endian samples.
"""
import math
import os
import struct
import subprocess
import sys

RATE = 48000
KEEP = 13
# Name, channels, frames, and the encoder's settings.
FILES = [
    ("silk_mono", 1, 9000, "-application voip -b:a 12k -frame_duration 60"),
    ("silk_stereo", 2, 7000, "-application voip -b:a 20k -cutoff 8000"),
    ("hybrid_mono", 1, 7000, "-application voip -b:a 24k -cutoff 20000"),
    ("hybrid_stereo", 2, 5000, "-application voip -b:a 40k -frame_duration 10"),
    ("celt_mono", 1, 3000, "-application lowdelay -b:a 48k -frame_duration 2.5"),
    ("celt_stereo", 2, 5000, "-application audio -b:a 64k"),
    ("celt_6ch", 6, 2500, "-application audio -b:a 192k"),
]


def signal(channels, frames):
    """A gliding buzz with two formants and some hiss, another pitch in each channel, and a click half way."""
    seed = 1
    out = bytearray()
    phase = [0.0] * channels
    for n in range(frames):
        for c in range(channels):
            pitch = 110 * (1 + 0.31 * c) * (1 + 0.2 * math.sin(n / 6000))
            phase[c] += pitch / RATE
            x = 0
            for h in range(1, 40):
                f = h * pitch
                x += (1 / (1 + ((f - 600) / 200) ** 2) + 0.5 / (1 + ((f - 1900) / 300) ** 2) + 0.03) * math.sin(2 * math.pi * h * phase[c])
            seed = (seed * 1103515245 + 12345) % (1 << 31)
            x += 0.1 * ((seed >> 15) / 32768 - 1)
            if frames // 2 <= n < frames // 2 + 40:
                x += 2 * (-1) ** (n // 3)
            out += struct.pack("<h", max(-32768, min(32767, round(2500 * x))))
    return bytes(out)


def crc(page):
    r = 0
    for byte in page:
        r ^= byte << 24
        for _ in range(8):
            r = (r << 1 ^ (0x04C11DB7 if r >> 31 else 0)) & 0xFFFFFFFF
    return r


def packets(data):
    out, at, part = [], 0, b""
    while at < len(data):
        lacing = data[at + 27:at + 27 + data[at + 26]]
        at += 27 + len(lacing)
        for lace in lacing:
            part += data[at:at + lace]
            at += lace
            if lace < 255:
                out.append(part)
                part = b""
    return out


def ogg(stream, frame):
    """A file with a page for each packet, all of `frame` samples after the two headers."""
    out = b""
    for i, packet in enumerate(stream):
        lacing = bytes([255] * (len(packet) // 255) + [len(packet) % 255])
        flags = (i == 0) * 2 + (i + 1 == len(stream)) * 4
        page = b"OggS\0" + struct.pack("<BqIII", flags, max(0, i - 1) * frame, 1, i, 0) + bytes([len(lacing)]) + lacing + packet
        out += page[:22] + struct.pack("<I", crc(page)) + page[26:]
    return out


def ffmpeg(arguments, data=None):
    return subprocess.run(["ffmpeg", "-v", "error", "-y"] + arguments, input=data, check=True, stdout=subprocess.PIPE).stdout


def reference(path):
    raw = ffmpeg(["-c:a", "libopus", "-i", path + ".opus", "-f", "s16le", "-"])
    size = 2 * packets(open(path + ".opus", "rb").read())[0][9]
    with open(path + ".pcm", "wb") as f:
        f.write(b"".join(raw[i:i + size] for i in range(0, len(raw), size * KEEP)))
    return len(raw) // size


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else os.path.dirname(os.path.abspath(__file__))
    streams = {}
    for name, channels, frames, settings in FILES:
        path = os.path.join(out, "opus_" + name)
        source = ["-f", "s16le", "-ar", str(RATE), "-ac", str(channels), "-i", "-"]
        ffmpeg(source + ["-c:a", "libopus"] + settings.split() + ["-fflags", "+bitexact", "-flags", "+bitexact", path + ".opus"], signal(channels, frames))
        streams[name] = packets(open(path + ".opus", "rb").read())
        print(name, frames, reference(path), "configurations", sorted({p[0] >> 3 for p in streams[name][2:]}))
    # SILK, hybrid and SILK again in one stream.
    silk, hybrid = streams["silk_stereo"], streams["hybrid_stereo"]
    path = os.path.join(out, "opus_switch")
    # Frames of 20 ms from SILK, pairs of 10 ms from hybrid (code 2: two lengths).
    pairs = [bytes([a[0] | 2, len(a) - 1]) + a[1:] + b[1:] for a, b in zip(hybrid[2::2], hybrid[3::2])]
    with open(path + ".opus", "wb") as f:
        f.write(ogg(silk[:5] + pairs[:3] + silk[5:8], 960))
    print("switch", 9 * 960 - 312, reference(path))


main()
