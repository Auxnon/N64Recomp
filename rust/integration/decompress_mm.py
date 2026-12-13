#!/usr/bin/env python3
"""Decompress a Majora's Mask (NTSC-U) ROM for Zelda64Recomp's recompiler step.

    decompress_mm.py <input rom (.z64, .v64 or .n64)> <output .z64>

Checks the input against the known SHA-1 of the retail ROM, accepts any of the three
byte orders, unpacks every Yaz0 file listed in the dmadata table to its virtual address,
rewrites the table to match, pads to 64 MiB and recomputes the header checksums (CIC-6105),
as zeldaret/mm's decompress_baserom.py does. Standard library only.
"""

import hashlib
import struct
import sys

RETAIL_SHA1 = "d6133ace5afaa0882cf214cf88daba39e266c078"
DECOMPRESSED_SHA1 = "541f3602a9d599fc5d7cd97e9ceadb7c7a887bc2"
DMADATA = 0x1A500
OUT_SIZE = 64 * 1024 * 1024


def to_z64(rom: bytes) -> bytes:
    magic = rom[:4]
    if magic == b"\x80\x37\x12\x40":
        return rom
    if magic == b"\x37\x80\x40\x12":  # .v64: halfwords swapped
        b = bytearray(rom)
        b[0::2], b[1::2] = rom[1::2], rom[0::2]
        return bytes(b)
    if magic == b"\x40\x12\x37\x80":  # .n64: little-endian words
        b = bytearray(len(rom))
        b[0::4], b[1::4], b[2::4], b[3::4] = rom[3::4], rom[2::4], rom[1::4], rom[0::4]
        return bytes(b)
    sys.exit("not an N64 ROM (unknown header)")


def yaz0(src: bytes) -> bytes:
    if src[:4] != b"Yaz0":
        raise ValueError("not Yaz0 data")
    size = struct.unpack_from(">I", src, 4)[0]
    dst = bytearray(size)
    s, d = 16, 0
    while d < size:
        header = src[s]
        s += 1
        for bit in range(7, -1, -1):
            if d >= size:
                break
            if header >> bit & 1:
                dst[d] = src[s]
                s += 1
                d += 1
            else:
                b1, b2 = src[s], src[s + 1]
                s += 2
                back = ((b1 & 0xF) << 8 | b2) + 1
                n = b1 >> 4
                if n == 0:
                    n = src[s] + 0x12
                    s += 1
                else:
                    n += 2
                start = d - back
                if back >= n:
                    dst[d : d + n] = dst[start : start + n]
                    d += n
                else:  # overlapping copy repeats the last `back` bytes
                    for i in range(n):
                        dst[d] = dst[start + i]
                        d += 1
    return bytes(dst)


def cic6105_checksums(rom: bytes) -> tuple[int, int]:
    """The two header checksums the CIC-6105 boot code computes over 1 MiB from 0x1000."""
    m = 0xFFFFFFFF
    seed = 0xDF26F436
    t1 = t2 = t3 = t4 = t5 = t6 = seed
    words = struct.unpack_from(">262144I", rom, 0x1000)
    ipl = struct.unpack_from(">64I", rom, 0x750)
    for i, d in enumerate(words):
        if (t6 + d) & m < t6:
            t4 = (t4 + 1) & m
        t6 = (t6 + d) & m
        t3 ^= d
        r = ((d << (d & 0x1F)) | (d >> ((32 - (d & 0x1F)) & 0x1F))) & m
        t5 = (t5 + r) & m
        t2 = t2 ^ r if t2 > d else t2 ^ t6 ^ d
        t1 = (t1 + (ipl[i & 0x3F] ^ d)) & m
    return (t6 ^ t4 ^ t3) & m, (t5 ^ t2 ^ t1) & m


def main() -> None:
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    rom = to_z64(open(sys.argv[1], "rb").read())
    sha1 = hashlib.sha1(rom).hexdigest()
    if sha1 != RETAIL_SHA1:
        sys.exit(f"{sys.argv[1]}: SHA-1 {sha1}, expected the NTSC-U Majora's Mask ROM ({RETAIL_SHA1})")

    out = bytearray(OUT_SIZE)
    entries = []
    off = DMADATA
    while True:
        vstart, vend, pstart, pend = struct.unpack_from(">4I", rom, off)
        if vstart == vend == pstart == pend == 0 and entries:
            break
        entries.append((off, vstart, vend, pstart, pend))
        off += 16
    for off, vstart, vend, pstart, pend in entries:
        if pstart == 0xFFFFFFFF:  # a file left out of the ROM
            continue
        if pend == 0:
            data = rom[pstart : pstart + (vend - vstart)]
        else:
            data = yaz0(rom[pstart:pend])[: vend - vstart]
        out[vstart : vstart + len(data)] = data
    for off, vstart, vend, pstart, pend in entries:
        if pstart == 0xFFFFFFFF:
            struct.pack_into(">4I", out, off, vstart, vend, 0xFFFFFFFF, 0xFFFFFFFF)
        else:
            struct.pack_into(">4I", out, off, vstart, vend, vstart, 0)
    struct.pack_into(">2I", out, 0x10, *cic6105_checksums(out))
    sha1 = hashlib.sha1(out).hexdigest()
    if sha1 != DECOMPRESSED_SHA1:
        sys.exit(f"decompressed SHA-1 {sha1}, expected {DECOMPRESSED_SHA1}; nothing written")
    open(sys.argv[2], "wb").write(out)
    print(f"{sys.argv[2]}: decompressed, SHA-1 {sha1}")


if __name__ == "__main__":
    main()
