#!/usr/bin/env python3
"""Run the guarded run a few times and count what happened.

The fault rate is not 0 or 100: the same configuration (cap 112, all
formats) lived once with frames to 1,303 and faulted the next time with 109
placed and frames to 87. So one run says nothing. This runs the same bat
over and over and reports, per run, whether it faulted and where.

Usage: python runs_n_times.py <label> [count] [seconds]
"""

import re
import subprocess
import sys
import time
from pathlib import Path

REPO = Path(r"E:\victory-fork")
LOGS = REPO / "scripts" / "logs"
BAT = REPO / "run_once.bat"


def newest() -> Path:
    return max(LOGS.glob("guard-*.err"), key=lambda p: p.stat().st_mtime)


def main() -> None:
    label = sys.argv[1] if len(sys.argv) > 1 else "run"
    count = int(sys.argv[2]) if len(sys.argv) > 2 else 3
    seconds = int(sys.argv[3]) if len(sys.argv) > 3 else 110

    rows = []
    for i in range(1, count + 1):
        before = newest()
        started = time.time()
        subprocess.run(
            ["cmd.exe", "/c", str(BAT), str(seconds)],
            cwd=str(REPO),
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        took = time.time() - started
        report = newest()
        if report == before:
            rows.append((i, "no new log", "-", "-", "-", took))
            continue
        text = report.read_text(encoding="utf-8", errors="replace")
        faults = text.count("first-chance exception")
        at = ""
        m = re.search(r"dll\+(0x[0-9a-f]+)", text)
        if m:
            at = m.group(1)
        placed = text.count("placed in its own memory")
        frames = 0
        for found in re.finditer(r"heartbeat:.*?frame=(\d+)", text):
            frames = max(frames, int(found.group(1)))
        rows.append((i, "FAULT" if faults else "clean", f"{faults}", placed, frames, took))

    print()
    print(f"== {label}: {BAT} with these settings ==")
    for line in BAT.read_text(encoding="utf-8", errors="replace").splitlines():
        if line.strip().startswith('set "VICTORY_TEXTURE_PLACE') or line.strip().startswith('set "VICTORY_HEARTBEAT'):
            print("   " + line.strip())
    print()
    print(f"   {'#':>2}  {'result':<7} {'faults':>6} {'placed':>6} {'frames':>6} {'took':>6}")
    faults = 0
    for n, result, f, placed, frames, took in rows:
        if result == "FAULT":
            faults += 1
        print(f"   {n:>2}  {result:<7} {f:>6} {placed:>6} {frames:>6} {took:>5.0f}s")
    print()
    print(f"   faulted {faults} of {count}")
    if rows and all(r[1] == "FAULT" for r in rows):
        print("   (every run faulted)")
    elif faults == 0:
        print("   (no run faulted - the earlier clean runs may still have been luck; more runs say more)")


if __name__ == "__main__":
    main()