"""Writes the flac_*.flac fixtures with the `flac` program (made with version 1.5.0).

    python3 make_flac.py [output folder]

`tests/flac.rs` computes the same signal and compares every sample.
"""
import os
import subprocess
import sys

BLOCK = 64
SECTIONS = 9


def signal(bits, channels):
    """One block per section; each section makes one subframe type or stereo mode the cheapest."""
    state = 1
    full = 1 << (bits - 1)
    frames = []
    ring = [[0, full // 3] for _ in range(channels)]
    for section in range(SECTIONS):
        for t in range(BLOCK):
            noise = []
            for _ in range(channels):
                state = (state * 1103515245 + 12345) % (1 << 31)
                noise.append((state >> 7) % (2 * full) - full)
            a, b = noise[0] >> 3, noise[-1] >> 3
            row = []
            for c in range(channels):
                old, last = ring[c]
                ring[c] = [last, ((-70 - 20 * c) * last >> 6) - old]
                ring[c][1] = max(-full, min(full - 1, ring[c][1]))
                second = c % 2 == 1
                row.append([
                    7 - 12 * c,                            # constant
                    noise[c],                              # verbatim
                    -full if (t + c) % 2 else full - 1,    # full scale, both ends
                    t - 32 if c % 2 == 0 else 31 - t,      # fixed predictor
                    last,                                  # LPC: a high tone
                    a + b if second else a,                # left-side
                    b if second else a + b,                # side-right
                    a - (b >> 2) if second else a + (b >> 2),  # mid-side
                    noise[c] >> 4 << 3,                    # wasted bits
                ][section])
            frames.append(row)
    return frames


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else os.path.dirname(os.path.abspath(__file__))
    for name, bits, channels in [("8_mono", 8, 1), ("16_stereo", 16, 2), ("24_3ch", 24, 3), ("32_stereo", 32, 2)]:
        raw = b"".join(v.to_bytes(bits // 8, "little", signed=True) for row in signal(bits, channels) for v in row)
        subprocess.run(
            ["flac", "--silent", "--force", "--best", "--lax", "--no-padding", "--no-seektable", f"--blocksize={BLOCK}",
             "--force-raw-format", "--endian=little", "--sign=signed", "--sample-rate=44100", f"--bps={bits}",
             f"--channels={channels}", "-o", os.path.join(out, f"flac_{name}.flac"), "-"],
            input=raw, check=True)


main()
