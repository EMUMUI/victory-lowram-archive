"""Find code that reaches a data address (the reverse of `pe_range`): every
RIP-relative reference whose target is `target_rva`.

Usage: python scripts/pe_xrefs.py <exe> <target-rva> [more...]
"""
import re
import struct
import sys

sys.path.insert(0, __file__.rsplit("\\", 1)[0])
from pe_iat_calls import Pe  # noqa: E402
from capstone import Cs, CS_ARCH_X86, CS_MODE_64  # noqa: E402


def main():
    pe = Pe(sys.argv[1])
    targets = {int(a, 0) for a in sys.argv[2:]}
    md = Cs(CS_ARCH_X86, CS_MODE_64)
    pat = re.compile(r"\[rip\s*([+-])\s*(0x[0-9a-f]+)\]")
    hits = 0
    for name, va, blob in pe.text():
        for ins in md.disasm(blob, va):
            m = pat.search(ins.op_str)
            if not m:
                continue
            disp = int(m.group(2), 16)
            if m.group(1) == "-":
                disp = -disp
            tgt = ins.address + ins.size + disp
            if tgt in targets:
                print("target %#x <- %#010x  %-7s %s" % (tgt, ins.address, ins.mnemonic, ins.op_str))
                hits += 1
    print("%d reference(s)" % hits)


if __name__ == "__main__":
    main()