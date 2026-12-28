"""Writes Ogg Vorbis files with a random but valid setup and random audio bits.

Usage: python3 vorbis_random.py out.ogg seed channels floor residue

`floor` is 0 or 1, `residue` is 0, 1 or 2, and `-` draws one for each use. The
files use the parts of the specification that no encoder writes any more. All
codebooks are complete, so any bits are a valid packet.
"""

import math
import random
import struct
import sys

BLOCKS = [64, 128, 256, 512, 1024, 2048, 4096, 8192]


class Bits:
    def __init__(self):
        self.value, self.count = 0, 0

    def put(self, value, count):
        assert 0 <= value < 1 << count
        self.value |= value << self.count
        self.count += count

    def bytes(self):
        return self.value.to_bytes((self.count + 7) // 8, "little")


def ilog(value):
    return value.bit_length()


def float32(value):
    sign, value, exponent = value < 0, abs(value), 788
    if value:
        while value < 1 << 20:
            value, exponent = value * 2, exponent - 1
    return sign << 31 | exponent << 21 | int(value)


def codebook(r, bits, entries, dimensions, lookup, low=0.0, high=0.0, cumulative=False, styles=("plain", "sparse", "ordered")):
    """A complete codebook; `low` and `high` bound the numbers of its vectors."""
    style = r.choice(styles)
    lengths = [1] if entries == 1 else [0]
    while len(lengths) < entries:
        at = r.randrange(len(lengths))
        if lengths[at] < 30:
            lengths[at] += 1
            lengths.append(lengths[at])
    r.shuffle(lengths)
    if style == "sparse":
        for _ in range(r.randint(1, entries)):
            lengths.insert(r.randint(0, len(lengths)), None)
    if style == "ordered":
        lengths.sort()
    entries = len(lengths)
    bits.put(0x564342, 24)
    bits.put(dimensions, 16)
    bits.put(entries, 24)
    bits.put(style == "ordered", 1)
    if style == "ordered":
        length, at = lengths[0], 0
        bits.put(length - 1, 5)
        while at < entries:
            count = lengths.count(length)
            bits.put(count, ilog(entries - at))
            at, length = at + count, length + 1
    else:
        bits.put(style == "sparse", 1)
        for length in lengths:
            if style == "sparse":
                bits.put(length is not None, 1)
            if length is not None:
                bits.put(length - 1, 5)
    bits.put(lookup, 4)
    if lookup:
        width = r.randint(2, 7)
        bits.put(float32(low), 32)
        bits.put(float32((high - low) / ((1 << width) - 1)), 32)
        bits.put(width - 1, 4)
        bits.put(cumulative, 1)
        count = entries * dimensions
        if lookup == 1:
            count = 0
            while (count + 1) ** dimensions <= entries:
                count += 1
        for _ in range(count):
            bits.put(r.randrange(1 << width), width)


def setup(r, channels, blocks, floor, residue):
    """The setup header and the block flag of each mode."""
    bits = Bits()
    # Codebooks 0 to 5 are for numbers, 6 and 7 for floor 0, 8 to 13 for residue;
    # the rest name residue classes, `classes` of them in groups of `group`.
    residues = []
    for _ in range(r.randint(1, 4)):
        classes, group = r.randint(1, 6), r.randint(1, 4)
        kind = r.randint(0, 2) if residue == "-" else int(residue)
        residues.append((kind, classes, group))
    bits.put(14 + len(residues) - 1, 8)
    for _ in range(6):
        # At most 64 entries: larger numbers leave the range of floor 1.
        codebook(r, bits, r.choice([1, 2, 5, 16, 32]), r.randint(1, 3), 0)
    for _ in range(2):
        codebook(r, bits, r.choice([4, 20, 64]), r.randint(1, 5), r.randint(1, 2), 0.2, 0.5, True)
    level = 2.0 / 10 ** r.randint(0, 4)
    for _ in range(6):
        codebook(r, bits, r.choice([1, 3, 9, 81, 300]), r.choice([1, 2, 4, 8]), r.randint(1, 2), -level, level, r.random() < 0.2)
    for _, classes, group in residues:
        # Entries that name no group of classes have no meaning, so there are none.
        codebook(r, bits, classes**group, group, 0, styles=("plain", "ordered"))
    bits.put(0, 6)
    bits.put(0, 16)

    floors = r.randint(1, 4)
    bits.put(floors - 1, 6)
    for _ in range(floors):
        kind = r.randint(0, 1) if floor == "-" else int(floor)
        bits.put(kind, 16)
        if kind == 0:
            bits.put(r.randint(1, 10), 8)
            bits.put(r.choice([8000, 22050, 44100]), 16)
            bits.put(r.choice([64, 256, 1000]), 16)
            bits.put(r.randint(3, 9), 6)
            bits.put(r.randint(1, 12), 8)
            count = r.randint(1, 3)
            bits.put(count - 1, 4)
            for _ in range(count):
                bits.put(r.randint(6, 7), 8)
        else:
            partitions = [r.randint(0, 3) for _ in range(r.randint(0, 8))]
            bits.put(len(partitions), 5)
            for part in partitions:
                bits.put(part, 4)
            sizes = []
            for _ in range(max(partitions, default=-1) + 1):
                sizes.append(r.randint(1, 6))
                bits.put(sizes[-1] - 1, 3)
                subclasses = r.randint(0, 3)
                bits.put(subclasses, 2)
                if subclasses:
                    bits.put(r.randint(0, 5), 8)
                for _ in range(1 << subclasses):
                    bits.put(r.randint(0, 6), 8)
            # Not 2, whose range of 86 is less than the 7 bits of the first points.
            bits.put(r.choice([0, 1, 3]), 2)
            width = max(6, ilog(blocks[r.randint(0, 1)] // 2) - 1)
            bits.put(width, 4)
            for x in r.sample(range(1, 1 << width), sum(sizes[part] for part in partitions)):
                bits.put(x, width)

    bits.put(len(residues) - 1, 6)
    for number, (kind, classes, _) in enumerate(residues):
        bits.put(kind, 16)
        size = blocks[1] // 2 * (channels if kind == 2 else 1)
        # A whole number of vectors, and for format 2 of channels, or libvorbis
        # and the specification part.
        unit = math.lcm(8, *range(1, channels + 1)) if kind == 2 else 8
        bits.put(r.randint(0, size // 4 // unit) * unit, 24)
        bits.put(r.randint(size // 2, size + size // 4), 24)
        bits.put(unit * r.randint(1, 3 if kind == 2 else 6) - 1, 24)
        bits.put(classes - 1, 6)
        bits.put(14 + number, 8)
        cascades = [r.choice([0, 1, 3, 5, 0x81, 0x12]) for _ in range(classes)]
        for cascade in cascades:
            bits.put(cascade & 7, 3)
            bits.put(cascade > 7, 1)
            if cascade > 7:
                bits.put(cascade >> 3, 5)
        for cascade in cascades:
            for _ in range(bin(cascade).count("1")):
                bits.put(r.randint(8, 13), 8)

    mappings = r.randint(1, 3)
    bits.put(mappings - 1, 6)
    for _ in range(mappings):
        bits.put(0, 16)
        submaps = r.randint(1, 4)
        bits.put(submaps > 1, 1)
        if submaps > 1:
            bits.put(submaps - 1, 4)
        steps = r.randint(0, 3) if channels > 1 else 0
        bits.put(steps > 0, 1)
        if steps:
            bits.put(steps - 1, 8)
            for _ in range(steps):
                for channel in r.sample(range(channels), 2):
                    bits.put(channel, ilog(channels - 1))
        bits.put(0, 2)
        if submaps > 1:
            for _ in range(channels):
                bits.put(r.randrange(submaps), 4)
        for _ in range(submaps):
            bits.put(0, 8)
            bits.put(r.randrange(floors), 8)
            bits.put(r.randrange(len(residues)), 8)

    modes = [False, True] + [r.random() < 0.5 for _ in range(r.randint(0, 2))]
    bits.put(len(modes) - 1, 6)
    for long in modes:
        bits.put(long, 1)
        bits.put(0, 32)
        bits.put(r.randrange(mappings), 8)
    bits.put(1, 1)
    return b"\x05vorbis" + bits.bytes(), modes


def crc_step(value):
    for _ in range(8):
        value = (value << 1 ^ (0x04C11DB7 if value >> 31 else 0)) & 0xFFFFFFFF
    return value


CRC = [crc_step(byte << 24) for byte in range(256)]


def crc(data):
    value = 0
    for byte in data:
        value = value << 8 & 0xFFFFFFFF ^ CRC[value >> 24 ^ byte]
    return value


def page(flags, granule, sequence, packets):
    lacing = b"".join(b"\xff" * (len(p) // 255) + bytes([len(p) % 255]) for p in packets)
    assert len(lacing) < 256
    head = b"OggS\0" + struct.pack("<BqII", flags, granule, 1, sequence)
    tail = bytes([len(lacing)]) + lacing + b"".join(packets)
    return head + struct.pack("<I", crc(head + bytes(4) + tail)) + tail


def stream(seed, channels, floor="-", residue="-", count=8):
    """The bytes of a file and its number of frames."""
    r = random.Random(seed)
    small, large = sorted(r.sample(BLOCKS[:6], 2)) if seed % 5 else [BLOCKS[seed % 8]] * 2
    head = b"\x01vorbis" + struct.pack("<IBIiii", 0, channels, 44100, 0, 0, 0)
    head += bytes([ilog(small) - 1 | (ilog(large) - 1) << 4, 1])
    body, modes = setup(r, channels, [small, large], floor, residue)
    chosen = [r.randrange(len(modes)) for _ in range(count)]
    pages = [page(2, 0, 0, [head]), page(0, 0, 1, [b"\x03vorbis" + bytes(8) + b"\x01", body])]
    position = 0
    for at, mode in enumerate(chosen):
        bits = Bits()
        bits.put(0, 1)
        bits.put(mode, ilog(len(modes) - 1))
        if modes[mode]:
            bits.put(at == 0 or modes[chosen[at - 1]], 1)
            bits.put(at + 1 == count or modes[chosen[at + 1]], 1)
        size = r.choice([0, 30, 1000, 4000])
        bits.put(int.from_bytes(r.randbytes(size), "little"), 8 * size)
        if at:
            position += sum([small, large][modes[chosen[near]]] for near in (at - 1, at)) // 4
        last = at + 1 == count
        if last:
            position -= 5
        pages.append(page(4 if last else 0, position, at + 2, [bits.bytes()]))
    return b"".join(pages), position


if __name__ == "__main__":
    name, seed, channels, floor, residue = sys.argv[1:]
    data, frames = stream(int(seed), int(channels), floor, residue)
    with open(name, "wb") as file:
        file.write(data)
    print(frames, "frames")
