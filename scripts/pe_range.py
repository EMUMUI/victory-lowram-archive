"""Disassemble a byte range of a PE32+ image.
Usage: python scripts/pe_range.py <exe> <rva> <count> [--str]
Resolves RIP-relative targets to the string there when --str is given.
"""
import struct
import sys

sys.path.insert(0, __file__.rsplit("\\", 1)[0])
from pe_iat_calls import Pe  # noqa: E402
from capstone import Cs, CS_ARCH_X86, CS_MODE_64  # noqa: E402

md = Cs(CS_ARCH_X86, CS_MODE_64)
md.detail = False


def main():
    pe = Pe(sys.argv[1])
    rva = int(sys.argv[2], 0)
    count = int(sys.argv[3])
    strings = "--str" in sys.argv
    off = pe.rva2off(rva)
    blob = pe.d[off:off + 16 * count]
    import re

    for ins in md.disasm(blob, rva):
        note = ""
        m = re.search(r"\[rip\s*([+-])\s*(0x[0-9a-f]+)\]", ins.op_str)
        if m:
            disp = int(m.group(2), 16)
            if m.group(1) == "-":
                disp = -disp
            tgt = ins.address + ins.size + disp
            note = "   ; -> %#x" % tgt
            if strings:
                try:
                    o = pe.rva2off(tgt)
                    s = pe.d[o:o + 72].split(b"\0")[0]
                    if s and all(32 <= c < 127 or c in (9, 10) for c in s):
                        note = "   ; %r" % s.decode("latin1")
                except Exception:
                    pass
        print("  %#010x  %-8s %s%s" % (ins.address, ins.mnemonic, ins.op_str, note))


if __name__ == "__main__":
    main()
