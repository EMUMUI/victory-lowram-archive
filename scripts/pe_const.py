"""Find where a PE image carries a given integer constant, so the code that
sizes memory can be read back.

Usage: python scripts/pe_const.py <exe> <value-in-decimal-or-0x> [more...]

Searches for the value as an imm64 (mov r64, imm64), as an imm32, and as a
16-bit word, which covers how a size gets loaded in x64 code. Prints the RVA
of every hit in an executable section.
"""
import struct
import sys

sys.path.insert(0, __file__.rsplit("\\", 1)[0])
from pe_iat_calls import Pe  # noqa: E402


def main():
    pe = Pe(sys.argv[1])
    wants = [int(a, 0) for a in sys.argv[2:]]
    patterns = []
    for v in wants:
        patterns.append((v, "imm64", struct.pack("<Q", v & 0xFFFFFFFFFFFFFFFF)))
        patterns.append((v, "imm32", struct.pack("<I", v & 0xFFFFFFFF)))
        if v < 0x10000:
            patterns.append((v, "imm16", struct.pack("<H", v & 0xFFFF)))

    for name, va, blob in pe.text():
        for value, kind, pat in patterns:
            at = 0
            hits = []
            while True:
                at = blob.find(pat, at)
                if at < 0:
                    break
                hits.append(at)
                at += 1
            # A four-byte pattern inside an eight-byte one is the same site.
            for off in hits:
                print("%s %#x  %-5s  rva %#010x" % (hex(value), value, kind, va + off))
    print("done")


if __name__ == "__main__":
    main()