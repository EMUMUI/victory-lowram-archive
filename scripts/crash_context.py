"""Line up every crash this machine has a log for, against what the memory was doing just before.

Reads the guarded runner's stderr logs (scripts/logs/guard-*.err) and prints one row per
crash: when it faulted, at which module+offset, at what address, and the last memory and
frame figures logged before the fault. The point is to answer, with the logs already on
disk, whether the title dies at a particular memory state rather than at a particular
instruction - the offsets have been scattered across every sample so far.
"""
import glob
import os
import re
import sys

CRASH = re.compile(r'^VIctory: (\w[\w -]*) (0x[0-9a-f]+) at (\S+?)(?: \(read (0x[0-9a-f]+):| \(write (0x[0-9a-f]+):|$)')
STAMP = re.compile(r'^(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d)\.(\d+)Z')
MEM = re.compile(r'MEMORY: over \d+ frames: private (\d+) -> (\d+) MB, working set (\d+) -> (\d+) MB, free physical (\d+) -> (\d+) MB, card free (\d+)')
JUMP = re.compile(r'MEMORY JUMP: private bytes grew by (\d+) MB in one frame \((\d+) -> (\d+)\) frame=(\d+)')
FRAME = re.compile(r'long frame (\d+) at ([\d.]+) s: (\d+) ms')
DRAWS = re.compile(r'(\d+) draws')
FPS = re.compile(r'(\d+\.\d+) ms/frame')


def scan(path):
    crash_at = None
    sites = []
    last = {}
    with open(path, 'r', encoding='utf-8', errors='replace') as f:
        for n, line in enumerate(f, 1):
            m = CRASH.match(line)
            if m and crash_at is None and m.group(1).startswith('first-chance') is False:
                pass
            if line.startswith('VIctory: ') and 'exception' not in line and 'at ' in line:
                m = CRASH.match(line)
                if m and crash_at is None:
                    crash_at = n
                    sites.append((line.strip(), n))
            if line.startswith('VIctory: first-chance'):
                if crash_at is None:
                    sites.append((line.strip(), n))
            mm = MEM.search(line)
            if mm:
                last['memory'] = (n, line.strip())
            jm = JUMP.search(line)
            if jm:
                last['jump'] = (n, line.strip())
            fm = FRAME.search(line)
            if fm:
                last['long'] = (n, line.strip())
            if 'fps,' in line:
                last['fps'] = (n, line.strip())
    return crash_at, sites, last


def main():
    files = sorted(glob.glob(os.path.join(os.path.dirname(__file__), 'logs', 'guard-*.err')), key=os.path.getmtime)
    print(f'{len(files)} logs')
    for path in files:
        crash_at, sites, last = scan(path)
        if not sites:
            continue
        size = os.path.getsize(path)
        print('=' * 100)
        print(f'{os.path.basename(path)}  ({size / 1e6:.1f} MB)  crash_log_line={crash_at}')
        for s, n in sites[:6]:
            print(f'   site@{n}: {s[:170]}')
        if len(sites) > 6:
            print(f'   ... {len(sites)} sites in all')
        for key in ('memory', 'jump', 'long', 'fps'):
            if key in last:
                n, line = last[key]
                print(f'   last {key}@{n}: {line[:230]}')


if __name__ == '__main__':
    main()