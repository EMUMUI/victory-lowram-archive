import glob, re, os

runs = [
    ('run-20261202-020114', 'guard-20261202-020114.csv'),
    ('run-20261202-020343', 'guard-20261202-020343.csv'),
    ('run-20261202-020540', 'guard-20261202-020540.csv'),
]

def peak_block(logdir):
    lines = open(glob.glob(logdir + '/devlog/*.log')[0], encoding='utf-8', errors='replace').read().splitlines()
    idx = [i for i, l in enumerate(lines) if 'rss map (peak' in l]
    best = max(idx, key=lambda i: int(re.search(r'working set (\d+) MB', lines[i]).group(1)))
    return [lines[j].split('rssmap: ')[-1] for j in range(best, best + 5)]

# parse a "TYPE, half: X MB committed (Y resident) ..." field
def field(bytype, key):
    m = re.search(re.escape(key) + r': (\d+) MB committed \((\d+) resident\)', bytype)
    return (int(m.group(1)), int(m.group(2))) if m else (0, 0)

print('%-22s %-8s %-8s %-8s %-8s' % ('run', 'ws峰M', 'privM', 'commitM', 'residM'))
data = []
for r, csvp in runs:
    blk = peak_block('scripts/logs/' + r)
    head = blk[0]
    ws = int(re.search(r'working set (\d+) MB', head).group(1))
    priv = int(re.search(r'private (\d+) MB;', head).group(1))
    commit = int(re.search(r'(\d+) MB committed', head).group(1))
    resid = int(re.search(r'(\d+) MB resident', head).group(1))
    bytype = blk[1]
    data.append((r, ws, priv, commit, resid, bytype, blk))
    print('%-22s %-8d %-8d %-8d %-8d' % (r, ws, priv, commit, resid))

print()
print('=== 峰值 by type (committed / resident, MB) ===')
for r, ws, priv, commit, resid, bytype, blk in data:
    print('-' * 90)
    print(r)
    for key in ['private, console addresses', 'private, host addresses',
                'mapped, console addresses', 'mapped, host addresses',
                'image, host addresses', 'write-combined, either half']:
        c, rr = field(bytype, key)
        if c or rr:
            print('   %-30s %5d committed / %5d resident' % (key, c, rr))
