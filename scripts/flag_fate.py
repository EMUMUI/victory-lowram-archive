"""Which of this project's switches were set in each guarded run, and whether the title died.

The faults are spread over a dozen offsets and a dozen threads, so they look like the
aftermath of one bad state rather than one bad instruction. Between 2026-11-25 and
2026-11-28 17:17 the title ran to frames 5000-8000 in run after run with no fault at
all; from 17:21 on, almost every run faults. This table puts the switches each run
logged beside the outcome, so the correlation can be read instead of guessed at.

A switch only appears in a log when the code path that reads it runs and prints it, so
absence is not proof it was unset - but presence is proof it was on.
"""
import glob
import os
import re
import sys
from collections import Counter

SWITCH = re.compile(r'(VICTORY_[A-Z_0-9]+)=([0-9a-zA-Z|]+)')
FIRST = re.compile(r'first-chance exception 0xc0000005')


def scan(path):
    flags = {}
    crashes = 0
    frames = 0
    with open(path, 'r', encoding='utf-8', errors='replace') as f:
        for line in f:
            for m in SWITCH.finditer(line):
                flags.setdefault(m.group(1), set()).add(m.group(2))
            if FIRST.search(line):
                crashes += 1
            for fm in re.finditer(r'frame=(\d+)', line):
                frames = max(frames, int(fm.group(1)))
    return flags, crashes, frames


def main():
    root = os.path.join(os.path.dirname(os.path.abspath(__file__)), 'logs')
    files = sorted(glob.glob(os.path.join(root, 'guard-*.err')), key=os.path.getmtime)
    rows = []
    for path in files:
        if os.path.getsize(path) < 200_000:
            continue  # a run that died in the first seconds says nothing about the world
        flags, crashes, frames = scan(path)
        rows.append((os.path.basename(path), flags, crashes, frames))
    keys = sorted({k for _, f, _, _ in rows for k in f})
    died = [r for r in rows if r[2] >= 2]
    lived = [r for r in rows if r[2] < 2 and r[3] >= 1000]
    print(f'{len(rows)} runs of substance: {len(died)} died, {len(lived)} lived past the burst\n')

    def share(group, key, value):
        return sum(1 for r in group if value in r[1].get(key, ()))

    print(f'{"switch=value":46} {"died":>6} {"of":>4} {"lived":>6} {"of":>4}')
    for key in keys:
        values = sorted({v for _, f, _, _ in rows for v in f.get(key, ())})
        for value in values:
            d = share(died, key, value)
            l = share(lived, key, value)
            # Only interesting when it is not simply everything.
            if d in (0, len(died)) and l in (0, len(lived)):
                continue
            tag = f'{key}={value}'
            print(f'{tag:46} {d:>6} {len(died):>4} {l:>6} {len(lived):>4}')
    print('\nruns that died, with their switches:')
    for name, flags, crashes, frames in died:
        tail = ' '.join(f'{k}={"/".join(sorted(v))}' for k, v in sorted(flags.items()))
        print(f'  {name}  crashes={crashes} frame={frames}')
        print(f'      {tail}')
    print('\nruns that lived deepest (frames >= 4000), with their switches:')
    for name, flags, crashes, frames in sorted(lived, key=lambda r: -r[3])[:8]:
        tail = ' '.join(f'{k}={"/".join(sorted(v))}' for k, v in sorted(flags.items()))
        print(f'  {name}  crashes={crashes} frame={frames}')
        print(f'      {tail}')


if __name__ == '__main__':
    main()