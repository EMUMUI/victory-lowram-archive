"""Measure the "both sides waiting" pipeline stall from a guarded run's own log.

The claim being tested: the memory that piles up is not the cause of anything, it is
what fills the gap while the CPU and the GPU each wait for the other. The CPU is late
to submit (it is compiling pipelines), so the card has nothing to run and idles; the
card then finishes late, so the CPU waits for it in the settlings; nothing retires, so
the host copies and staging the CPU has already made are never released, and private
bytes climb frame after frame.

Reads the per-second frame lines of one run and prints, per sample, the card's own
busy share, the CPU's wait for the card, how much was dropped for want of a pipeline,
and private bytes, so the three can be read against each other in time order.
"""
import re
import sys

FRAME = re.compile(
    r'^(?P<ts>\d{4}-\d\d-\d\dT[\d:.]+Z)\s+INFO victory_gpu::framelog: frame times: '
    r'(?P<n>\d+) frames in [\d.]+ s')
USUAL = re.compile(r'usual frame .*?: (?P<ms>[\d.]+) ms')
CARD = re.compile(r"the card's clock per frame: nothing of ours queued (?P<queued>[\d.]+) ms"
                  r" \(the card about (?P<busy>\d+)% busy by this count\), (?P<ours>[\d.]+) ms of that"
                  r" while the submitting thread was working.*?the submitting thread stood waiting"
                  r" for the card (?P<wait>[\d.]+) ms")
FPS = re.compile(r'(?P<fps>[\d.]+) fps, (?P<ms>[\d.]+) ms/frame.*?, (?P<draws>[\d.]+) draws/frame, '
                 r'dropped (?P<dropped>[\d.]+) without a host pipeline \((?P<making>\d+) being made\)')
MEM = re.compile(r'MEMORY: over \d+ frames: private (?P<p0>\d+) -> (?P<p1>\d+) MB, '
                 r'working set (?P<w0>\d+) -> (?P<w1>\d+) MB, free physical (?P<f0>\d+) -> (?P<f1>\d+) MB')


def main(path):
    rows = []
    last = {}
    with open(path, 'r', encoding='utf-8', errors='replace') as f:
        for line in f:
            if 'framelog' not in line and 'victory_gpu::host' not in line:
                continue
            ts = line[:19]
            m = FPS.search(line)
            if m:
                last['fps'] = m
                last['fps_ts'] = ts
            m = CARD.search(line)
            if m:
                last['card'] = m
            m = MEM.search(line)
            if m:
                rows.append({
                    'ts': ts,
                    'fps_ts': last.get('fps_ts', '?'),
                    'fps': float(last['fps']['fps']) if 'fps' in last else None,
                    'draws': float(last['fps']['draws']) if 'fps' in last else None,
                    'dropped': float(last['fps']['dropped']) if 'fps' in last else None,
                    'making': int(last['fps']['making']) if 'fps' in last else None,
                    'busy': int(last['card']['busy']) if 'card' in last else None,
                    'wait': float(last['card']['wait']) if 'card' in last else None,
                    'ours': float(last['card']['ours']) if 'card' in last else None,
                    'p0': int(m['p0']), 'p1': int(m['p1']),
                    'f1': int(m['f1']),
                })
    print(f'{"t":>9} {"fps":>5} {"draws":>6} {"drop/f":>7} {"making":>7} '
          f'{"card%":>5} {"cpu waits":>9} {"ours":>6} {"private MB":>11} {"free phys":>9}')
    for r in rows:
        def s(v, w, d='-'):
            return f'{v:>{w}}' if v is not None else f'{d:>{w}}'
        print(f'{s(r["ts"][11:],9)} {s(r["fps"],5)} {s(r["draws"],6)} {s(r["dropped"],7)} '
              f'{s(r["making"],7)} {s(r["busy"],5)} {s(r["wait"],9)} {s(r["ours"],6)} '
              f'{r["p0"]:>5} -> {r["p1"]:<5} {r["f1"]:>9}')


if __name__ == '__main__':
    main(sys.argv[1])