import re

for s in ['120951', '121209', '025016', '121209']:
    path = 'scripts/logs/guard-20261202-%s.err' % s
    try:
        t = open(path, encoding='utf-8', errors='replace').read()
    except FileNotFoundError:
        print(s, 'missing')
        continue
    ms = re.findall(r'res census: ([A-Za-z ]+?) = (\d+) MB in (\d+)', t)
    best = {}
    for name, mb, n in ms:
        mb = int(mb)
        n = int(n)
        if name not in best or mb > best[name][0]:
            best[name] = (mb, n)
    print('=== %s ===' % s)
    for name, (mb, n) in sorted(best.items(), key=lambda kv: -kv[1][0])[:10]:
        print('  %-18s %5d MB in %d' % (name, mb, n))
    print()
