import struct, sys

p = 'E:/BaiduNetdiskDownload/GTA6.Xbox.v1.0.2.1-CYBERLEEK/game_scarlett_master.exe'
d = open(p, 'rb').read()
pe = struct.unpack_from('<I', d, 0x3c)[0]
nsec = struct.unpack_from('<H', d, pe + 6)[0]
optsz = struct.unpack_from('<H', d, pe + 20)[0]
so = pe + 24 + optsz

secs = []
for i in range(nsec):
    o = so + i * 40
    name = d[o:o + 8].rstrip(b'\x00').decode('latin1')
    vsz, va, rsz, ra = struct.unpack_from('<IIII', d, o + 8)
    secs.append((name, va, vsz, ra, rsz))


def to_rva(va, size):
    """file offset for an RVA, given the section table"""
    for name, sva, svsz, sra, srsz in secs:
        if sva <= va < sva + max(svsz, srsz):
            return sra + (va - sva), min(size, sva + max(svsz, srsz) - va)
    return None, 0


# .pdata: RUNTIME_FUNCTION entries (BeginAddress, EndAddress, UnwindInfo) as RVAs
pd = [s for s in secs if s[0] == '.pdata'][0]
off, size = to_rva(pd[1], pd[2])
funcs = []
for i in range(0, size - 11, 12):
    b, e, u = struct.unpack_from('<III', d, off + i)
    if b == 0 or e <= b:
        continue
    funcs.append((b, e))
funcs.sort()
print('function entries in .pdata:', len(funcs))

targets = [0x52ecf93, 0x52ed0ff, 0x5269850, 0x4e335b4, 0x23cf683, 0x2215c35]
import bisect
starts = [f[0] for f in funcs]
for t in targets:
    i = bisect.bisect_right(starts, t) - 1
    if i >= 0 and funcs[i][0] <= t < funcs[i][1]:
        b, e = funcs[i]
        print('  %#010x -> function %#010x .. %#010x  (+%#x into it, size %#x)'
              % (t, b, e, t - b, e - b))
    else:
        print('  %#010x -> no function entry (data or leaf without unwind)' % t)
