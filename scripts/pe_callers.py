"""Find every `call rel32` (E8) to one or more RVAs in a PE32+ image.
Usage: python scripts/pe_callers.py <exe> <rva> [rva...]   (hex ok)
"""
import struct
import sys

sys.path.insert(0, __file__.rsplit("\\", 1)[0])
from pe_iat_calls import Pe  # noqa: E402


def main():
    pe = Pe(sys.argv[1])
    targets = {int(a, 0) for a in sys.argv[2:]}
    found = {t: [] for t in targets}
    for name, va, blob in pe.text():
        for i in range(len(blob) - 5):
            if blob[i] != 0xE8:
                continue
            disp = struct.unpack_from("<i", blob, i + 1)[0]
            tgt = va + i + 5 + disp
            if tgt in found:
                found[tgt].append((va + i, name))
    for t in sorted(targets):
        hs = found[t]
        print("target %#x: %d caller(s)" % (t, len(hs)))
        for rva, name in hs[:60]:
            print("    rva %#010x  in %s" % (rva, name))
        if len(hs) > 60:
            print("    ... %d more" % (len(hs) - 60))


if __name__ == "__main__":
    main()
