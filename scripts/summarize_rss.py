import csv, re, glob, os
runs = ['run-20261202-015052', 'run-20261202-015330', 'run-20261202-015547']
for r in runs:
    stamp = r.split('-')[-1]  # 20261202-015052 -> 20261202-015052
    csvp = f'scripts/logs/guard-{stamp}.csv'
    print('=' * 95)
    print(r, ' csv=', csvp, os.path.exists(csvp))
    if os.path.exists(csvp):
        rows = list(csv.DictReader(open(csvp)))
        def mx(k):
            v = [float(x[k]) for x in rows if x[k] not in ('', 'nan')]
            return max(v) if v else 0
        print('  guard: ws峰 %.2fG  priv峰 %.2fG  可用最低 %.2fG' % (
            mx('working_set_gb'), mx('private_gb'),
            min(float(x['available_gb']) for x in rows if x['available_gb'] not in ('', 'nan'))))
    logs = glob.glob(f'scripts/logs/{r}/devlog/*.log')
    lines = open(logs[0], encoding='utf-8', errors='replace').read().splitlines()
    idx = [i for i, l in enumerate(lines) if 'rss map (peak' in l]
    best = None
    bestws = -1
    for i in idx:
        m = re.search(r'peak: working set (\d+) MB, private (\d+) MB', lines[i])
        if m and int(m.group(1)) > bestws:
            bestws = int(m.group(1))
            best = i
    print('  最高 rss map peak ws=%d MB  (共 %d 次 walk)' % (bestws, len(idx)))
    for j in range(best, best + 5):
        if j < len(lines):
            s = lines[j].split('rssmap: ')[-1]
            print('    ' + s)
