import csv, glob, re, sys

def stats(s):
    rows = list(csv.DictReader(open('scripts/logs/guard-20261202-%s.csv' % s)))
    def mx(c):
        v = [float(r[c]) for r in rows if r[c] not in ('', 'nan')]
        return max(v) if v else 0
    priv = mx('private_gb'); ws = mx('working_set_gb')
    availmin = min(float(r['available_gb']) for r in rows if r['available_gb'] not in ('', 'nan'))
    t = open('scripts/logs/guard-20261202-%s.err' % s, encoding='utf-8', errors='replace').read()
    led = re.findall(r'memory ledger: card (\d+) MB.*?host-visible (\d+) MB \(of it imported (\d+) MB.*?(\d+) allocations, (\d+) failed;.*?by D3D12 heap: upload (\d+) MB in (\d+), readback \d+ MB in \d+, default (\d+) MB in (\d+)', t)
    if led:
        card, hv, imp, alloc, fail, up_mb, up_n, def_mb, def_n = map(int, led[-1])
    else:
        card = hv = imp = alloc = fail = up_mb = up_n = def_mb = def_n = -1
    return dict(s=s, priv=priv, ws=ws, availmin=availmin, card=card, hv=hv, imp=imp,
                ours=hv - imp, alloc=alloc, fail=fail, upload=up_mb, up_n=up_n, default=def_mb, def_n=def_n)

runs = sys.argv[1:]
print('%-8s %6s %6s %7s | %5s %6s %6s %6s | %6s %5s %6s' % (
    'run', 'priv', 'ws', 'avail', 'card', 'hostvis', 'imported', 'ours', 'upload', 'n', 'default'))
for s in runs:
    try:
        d = stats(s)
    except FileNotFoundError:
        print(s, 'missing'); continue
    print('%-8s %6.2f %6.2f %7.2f | %5d %6d %6d %6d | %6d %5d %6d' % (
        s, d['priv'], d['ws'], d['availmin'], d['card'], d['hv'], d['imp'], d['ours'], d['upload'], d['up_n'], d['default']))
