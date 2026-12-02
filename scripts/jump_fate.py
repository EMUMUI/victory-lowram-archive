"""Every MEMORY JUMP this machine has a log for, and whether the title survived it.

The crash offsets differ from sample to sample, so the instruction is probably not the
cause. What every fatal sample shares is a one-frame rise of 5-7 GB of private bytes
(the world-load burst) followed within the same second by a dozen faults on several
threads. This script tests that claim against every log on disk instead of three
samples: for each jump it prints the rise, the frame, the free physical memory after
it, and whether a fault was printed within the next N log lines - plus the runs that
jumped and lived, which is the case that would break the rule.
"""
import glob
import os
import re
import sys

JUMP = re.compile(r'MEMORY JUMP: private bytes grew by (\d+) MB in one frame \((\d+) -> (\d+)\) frame=(\d+) private_mb=(\d+) grew_mb=(\d+) working_set_mb=(\d+) free_phys_mb=(\d+) card_free_mb=(\d+)')
CRASH = re.compile(r'^VIctory: .*exception')
FRAMETIME = re.compile(r'usual frame \(the mean of \d+ not long\): ([\d.]+) ms')
FPS = re.compile(r'([\d.]+) fps, ([\d.]+) ms/frame')


def windows(path, after=40):
    """Yield (jump_match, jump_line_no, following_lines, has_crash_within)."""
    with open(path, 'r', encoding='utf-8', errors='replace') as f:
        lines = f.readlines()
    for i, line in enumerate(lines):
        m = JUMP.search(line)
        if not m:
            continue
        tail = lines[i + 1:i + 1 + after]
        fatal = any(CRASH.match(t) or 'exception' in t and t.startswith('VIctory: ') for t in tail)
        # A ruled-out case: the title kept playing well past the jump.
        continued_frame = None
        for t in lines[i + 1:i + 400]:
            fm = FRAMETIME.search(t)
            if fm:
                continued_frame = float(fm.group(1))
        yield m, i + 1, tail, fatal, continued_frame


def main():
    root = os.path.join(os.path.dirname(os.path.abspath(__file__)), 'logs')
    files = sorted(glob.glob(os.path.join(root, 'guard-*.err')), key=os.path.getmtime)
    rows = []
    for path in files:
        for m, n, tail, fatal, cont in windows(path):
            grew = int(m.group(1))
            rows.append((os.path.basename(path), n, grew, int(m.group(4)),
                         int(m.group(8)), fatal, cont))
    print(f'{"log":38} {"line":>6} {"grew_mb":>8} {"frame":>6} {"free_phys":>9} {"died":>5} {"later frame ms":>14}')
    for r in rows:
        print(f'{r[0]:38} {r[1]:>6} {r[2]:>8} {r[3]:>6} {r[4]:>9} {"YES" if r[5] else "no":>5} '
              f'{r[6] if r[6] is not None else "-":>14}')
    died = [r for r in rows if r[5]]
    lived = [r for r in rows if not r[5]]
    print()
    print(f'jumps: {len(rows)}   fatal within 40 lines: {len(died)}   survived: {len(lived)}')
    if lived:
        print('survived jumps:')
        for r in lived:
            print(f'  {r[0]}:{r[1]} grew {r[2]} MB -> free phys {r[4]} MB, later usual frame {r[6]}')


if __name__ == '__main__':
    main()