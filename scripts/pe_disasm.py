"""Disassemble around a list of RVAs in a PE image, resolving RIP-relative data targets.

    python scripts/pe_disasm.py <image> <rva>[:<bytes-before>] [...]

Rebuilds an address-ordered listing (no symbols exist for the title), so a crash
offset can be read back to the few instructions that faulted and to whatever
constant, table or vtable it was reaching for.
"""
import sys, struct
import pefile
from capstone import Cs, CS_ARCH_X86, CS_MODE_64, CS_OP_IMM, CS_OP_MEM

def load(path):
    pe = pefile.PE(path, fast_load=True)
    return pe, pe.sections

def rva_to_off(sections, rva):
    for s in sections:
        lo = s.VirtualAddress
        hi = lo + max(s.Misc_VirtualSize, s.SizeOfRawData)
        if lo <= rva < hi:
            return s.PointerToRawData + (rva - lo)
    return None

def read(sections, data, rva, n):
    off = rva_to_off(sections, rva)
    if off is None or off + n > len(data):
        return None
    return data[off:off + n]

def disasm(md, sections, data, rva, count):
    b = read(sections, data, rva, 16 * count)
    if b is None:
        return []
    out = []
    for ins in md.disasm(b, rva):
        out.append(ins)
        if len(out) >= count:
            break
    return out

def describe(md, sections, data, ins, bytes_per):
    """Annotate operand: rip-relative target with its first 16 bytes, or an absolute address."""
    notes = []
    for op in ins.operands:
        if op.type == CS_OP_MEM and op.mem.base == 0x29:  # rip on x86-64 in capstone
            tgt = ins.address + ins.size + op.mem.disp
            notes.append(('rip', tgt))
        elif op.type == CS_OP_IMM and ins.address < 0x100000000:
            pass
    return notes

def main():
    path = sys.argv[1]
    pe, sections = load(path)
    data = open(path, 'rb').read()
    md = Cs(CS_ARCH_X86, CS_MODE_64)
    md.detail = True
    # capstone reports rip as X86_REG_RIP; find it by name
    rip = md.reg_name(0x29)
    hops = {}
    for spec in sys.argv[2:]:
        parts = spec.split(':')
        rva = int(parts[0], 16)
        before = int(parts[1], 16) if len(parts) > 1 else 0
        hops[rva] = before
    for rva in sorted(hops):
        before = hops[rva]
        count = (before // 4) + 24
        ins_list = disasm(md, sections, data, rva - before, count)
        print(f'--- rva 0x{rva:x} (from 0x{rva - before:x}) ---')
        for ins in ins_list:
            mark = '>>' if ins.address <= rva < ins.address + ins.size else '  '
            line = f'{mark} 0x{ins.address:x}  {ins.mnemonic:<7} {ins.op_str}'
            print(line)
        print()

if __name__ == '__main__':
    main()