"""Find the call sites of one or more imports in a PE32+ image.

Usage: python scripts/pe_iat_calls.py <exe> <module!symbol> [more...]

Prints, for each symbol, the IAT slot RVA and every place in the image that
reaches that slot: `call [rip+d]` (FF 15), `jmp [rip+d]` (FF 25) and
`mov reg,[rip+d]` (48/4C 8B .. 05/0D/15/1D/25/2D/35/3D). Read-only.
"""
import struct
import sys


def u16(b, o):
    return struct.unpack_from("<H", b, o)[0]


def u32(b, o):
    return struct.unpack_from("<I", b, o)[0]


def u64(b, o):
    return struct.unpack_from("<Q", b, o)[0]


class Pe:
    def __init__(self, path):
        with open(path, "rb") as f:
            self.d = f.read()
        d = self.d
        e = u32(d, 0x3C)
        coff = e + 4
        nsect = u16(d, coff + 2)
        opt_size = u16(d, coff + 16)
        opt = coff + 20
        self.pe32plus = u16(d, opt) == 0x20B
        dir_off = opt + (0x70 if self.pe32plus else 0x60)
        self.imp_rva = u32(d, dir_off + 8)
        self.image_base = u64(d, opt + 0x18) if self.pe32plus else u32(d, opt + 0x1C)
        sect = opt + opt_size
        self.sections = []
        for i in range(nsect):
            s = sect + i * 40
            name = d[s:s + 8].rstrip(b"\0").decode("latin1")
            vsize = u32(d, s + 8)
            vaddr = u32(d, s + 12)
            raw_size = u32(d, s + 16)
            raw_ptr = u32(d, s + 20)
            chars = u32(d, s + 36)
            self.sections.append((name, vaddr, vsize, raw_ptr, raw_size, chars))

    def rva2off(self, rva):
        for _n, va, vsz, rp, rs, _c in self.sections:
            if va <= rva < va + max(vsz, rs):
                return rp + (rva - va)
        raise ValueError("rva %#x outside sections" % rva)

    def cstr(self, rva):
        o = self.rva2off(rva)
        return self.d[o:self.d.index(b"\0", o)].decode("latin1")

    def imports(self):
        """Yield (module, symbol, iat_slot_rva)."""
        d = self.d
        o = self.rva2off(self.imp_rva)
        while True:
            ilt, _ts, _fwd, name_rva, iat = struct.unpack_from("<IIIII", d, o)
            if name_rva == 0:
                return
            mod = self.cstr(name_rva)
            t = ilt or iat
            k = 0
            while True:
                if self.pe32plus:
                    ent = u64(d, self.rva2off(t) + k * 8)
                    if ent == 0:
                        break
                    if not (ent >> 63):
                        yield mod, self.cstr((ent & 0x7FFFFFFF) + 2), iat + k * 8
                else:
                    ent = u32(d, self.rva2off(t) + k * 4)
                    if ent == 0:
                        break
                    if not (ent >> 31):
                        yield mod, self.cstr((ent & 0x7FFFFFFF) + 2), iat + k * 4
                k += 1
            o += 20

    def text(self):
        for name, va, vsz, rp, rs, chars in self.sections:
            if chars & 0x20000000:  # IMAGE_SCN_MEM_EXECUTE
                yield name, va, self.d[rp:rp + rs]


def main():
    pe = Pe(sys.argv[1])
    wants = set(sys.argv[2:])
    slots = {}
    for mod, sym, slot in pe.imports():
        for w in wants:
            if "!" in w:
                m, s = w.split("!", 1)
                if mod.lower() == m.lower() and sym == s:
                    slots[sym] = (mod, slot)
            elif sym == w:
                slots[sym] = (mod, slot)
    if not slots:
        print("none of %s is imported" % sorted(wants))
        return
    by_slot = {}
    for sym, (mod, slot) in slots.items():
        by_slot[slot] = sym
        print("%-32s %-16s IAT slot rva %#x" % (sym, mod, slot))

    hits = {s: [] for s in slots}
    for name, va, blob in pe.text():
        for i in range(len(blob) - 6):
            b0 = blob[i]
            # call/jmp qword ptr [rip+disp32]
            if b0 == 0xFF and blob[i + 1] in (0x15, 0x25):
                disp = struct.unpack_from("<i", blob, i + 2)[0]
                target = va + i + 6 + disp
                sym = by_slot.get(target)
                if sym:
                    kind = "call" if blob[i + 1] == 0x15 else "jmp"
                    hits[sym].append((va + i, kind, name))
            # mov r64, qword ptr [rip+disp32]
            elif b0 in (0x48, 0x4C) and blob[i + 1] == 0x8B and (blob[i + 2] & 0xC7) == 0x05:
                disp = struct.unpack_from("<i", blob, i + 3)[0]
                target = va + i + 7 + disp
                sym = by_slot.get(target)
                if sym:
                    hits[sym].append((va + i, "mov", name))

    print()
    for sym in slots:
        hs = hits[sym]
        print("%s: %d site(s)" % (sym, len(hs)))
        for rva, kind, name in hs[:40]:
            print("    %-5s rva %#010x  in %s" % (kind, rva, name))
        if len(hs) > 40:
            print("    ... %d more" % (len(hs) - 40))


if __name__ == "__main__":
    main()
