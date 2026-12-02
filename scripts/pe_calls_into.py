"""Find every `call rel32` whose target falls inside one or more RVA ranges.
Usage: python scripts/pe_calls_into.py <exe> <lo>-<hi> [lo-hi ...]
"""
import struct
import sys

sys.path.insert(0, __file__.rsplit("\\", 1)[0])
from pe_iat_calls import Pe  # noqa: E402


def main():
    pe = Pe(sys.argv[1])
    ranges = []
    for a in sys.argv[2:]:
        lo, hi = a.split("-")
        ranges.append((int(lo, 0), int(hi, 0)))
    hits = []
    for name, va, blob in pe.text():
        for i in range(len(blob) - 5):
            if blob[i] != 0xE8:
                continue
            disp = struct.unpack_from("<i", blob, i + 1)[0]
            tgt = va + i + 5 + disp
            for lo, hi in ranges:
                if lo <= tgt < hi:
                    hits.append((tgt, va + i, name))
                    break
    for tgt, src, name in sorted(hits):
        print("target %#010x  <- called from %#010x (%s)" % (tgt, src, name))
    print("%d call(s) into %s" % (len(hits), sys.argv[2:]))


if __name__ == "__main__":
    main()
