import glob, re

run = 'run-20261202-020540'
lines = open(glob.glob(f'scripts/logs/{run}/devlog/*.log')[0], encoding='utf-8', errors='replace').read().splitlines()

def f(bytype, key):
    m = re.search(re.escape(key) + r': (\d+) MB committed \((\d+) resident\)', bytype)
    return (int(m.group(1)), int(m.group(2))) if m else (0, 0)

rows = []
for i, l in enumerate(lines):
    if 'rss map (peak' not in l:
        continue
    ws = int(re.search(r'working set (\d+) MB', l).group(1))
    priv = int(re.search(r'private (\d+) MB;', l).group(1))
    commit = int(re.search(r'(\d+) MB committed', l).group(1))
    resid = int(re.search(r'(\d+) MB resident', l).group(1))
    # next line is by-type
    bytype = lines[i + 1]
    pc = f(bytype, 'private, console addresses')[1]
    ph = f(bytype, 'private, host addresses')[1]
    wc = f(bytype, 'write-combined, either half')[1]
    mc = f(bytype, 'mapped, console addresses')[1]
    mh = f(bytype, 'mapped, host addresses')[1]
    im = f(bytype, 'image, host addresses')[1]
    ts = l.split(' ')[0][11:19]
    rows.append((ts, ws, priv, commit, resid, pc, ph, wc, mc, mh, im))

print('time      ws   priv  commit resid | privCons privHost (WC)  mapCons mapHost image   [resident by type]')
for r in rows[-25:]:
    ts, ws, priv, commit, resid, pc, ph, wc, mc, mh, im = r
    print(f'{ts} {ws:5d} {priv:5d} {commit:6d} {resid:5d} | {pc:7d} {ph:7d} ({wc:4d}) {mc:7d} {mh:7d} {im:4d}')
