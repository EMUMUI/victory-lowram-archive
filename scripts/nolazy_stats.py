import csv, glob, re

runs = ['134048', '134327', '135035', '135236']
print('%-8s %6s %6s %8s %8s %6s %5s %5s' % ('run', 'ws峰', 'priv峰', '可用最低', 'vram用', '最长帧', 'draws', '崩'))
for s in runs:
    try:
        rows = list(csv.DictReader(open('scripts/logs/guard-20261202-%s.csv' % s)))
    except FileNotFoundError:
        print(s, 'missing')
        continue

    def mx(c):
        v = [float(r[c]) for r in rows if r[c] not in ('', 'nan')]
        return max(v) if v else 0
    vramfree = min(float(r['vram_free_mb']) for r in rows if r['vram_free_mb'] not in ('', 'nan'))
    vramused = 7127 - vramfree
    logs = glob.glob('scripts/logs/run-20261202-%s/devlog/*.log' % s)
    L = open(logs[0], encoding='utf-8', errors='replace').read() if logs else ''
    frames = [int(x) for x in re.findall(r'long frame \d+ at [\d.]+ s: (\d+) ms', L)] or [0]
    draws = max([int(x) for x in re.findall(r'(\d+) draws', L)] or [0])
    err = 'scripts/logs/guard-20261202-%s.err' % s
    try:
        crash = len(re.findall(r'unhandled exception', open(err, encoding='utf-8', errors='replace').read()))
    except FileNotFoundError:
        crash = -1
    print('%-8s %6.2f %6.2f %8.2f %8.0f %6d %5d %5d' % (
        s, mx('working_set_gb'), mx('private_gb'),
        min(float(r['available_gb']) for r in rows if r['available_gb'] not in ('', 'nan')),
        vramused, max(frames), draws, crash))
