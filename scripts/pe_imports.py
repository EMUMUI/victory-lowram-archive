"""Print the import table of a PE32+ image, grouped by module.

Usage: python scripts/pe_imports.py <exe> [name-filter ...]

Reads only: no writes, no execution of the image.
"""
import struct
import sys


def u16(b, o):
    return struct.unpack_from("<H", b, o)[0]


def u32(b, o):
    return struct.unpack_from("<I", b, o)[0]


def u64(b, o):
    return struct.unpack_from("<Q", b, o)[0]


def main():
    path = sys.argv[1]
    filters = [s.lower() for s in sys.argv[2:]]
    with open(path, "rb") as f:
        data = f.read()

    e_lfanew = u32(data, 0x3C)
    assert data[e_lfanew:e_lfanew + 4] == b"PE\0\0", "not a PE"
    coff = e_lfanew + 4
    nsect = u16(data, coff + 2)
    opt_size = u16(data, coff + 16)
    opt = coff + 20
    magic = u16(data, opt)
    pe32plus = magic == 0x20B
    dir_off = opt + (0x70 if pe32plus else 0x60)
    imp_rva = u32(data, dir_off + 8)      # import directory
    imp_size = u32(data, dir_off + 12)

    sect = opt + opt_size
    sections = []
    for i in range(nsect):
        s = sect + i * 40
        name = data[s:s + 8].rstrip(b"\0").decode("latin1")
        vsize = u32(data, s + 8)
        vaddr = u32(data, s + 12)
        raw_size = u32(data, s + 16)
        raw_ptr = u32(data, s + 20)
        sections.append((name, vaddr, vsize, raw_ptr, raw_size))

    def rva2off(rva):
        for _n, va, vsz, rp, rs in sections:
            if va <= rva < va + max(vsz, rs):
                return rp + (rva - va)
        raise ValueError("rva %#x not in any section" % rva)

    def cstr(rva):
        o = rva2off(rva)
        end = data.index(b"\0", o)
        return data[o:end].decode("latin1")

    total = 0
    o = rva2off(imp_rva)
    while True:
        ilt, _ts, _fwd, name_rva, iat = struct.unpack_from("<IIIII", data, o)
        if name_rva == 0:
            break
        mod = cstr(name_rva)
        names = []
        t = ilt or iat
        k = 0
        while True:
            if pe32plus:
                ent = u64(data, rva2off(t) + k * 8)
                if ent == 0:
                    break
                if not (ent >> 63):
                    names.append(cstr((ent & 0x7FFFFFFF) + 2))
            else:
                ent = u32(data, rva2off(t) + k * 4)
                if ent == 0:
                    break
                if not (ent >> 31):
                    names.append(cstr((ent & 0x7FFFFFFF) + 2))
            k += 1
        hit = [n for n in names if not filters or any(f in n.lower() for f in filters)]
        if hit:
            print("=== %s  (%d imports, %d shown)" % (mod, len(names), len(hit)))
            for n in hit:
                print("   ", n)
        total += len(names)
        o += 20
    print("total imports:", total)


if __name__ == "__main__":
    main()
