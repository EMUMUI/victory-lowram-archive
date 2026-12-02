#!/usr/bin/env python3
"""Run a configuration N times and report the continuous measures, not just faults.

Three runs cannot tell 50% from 0%: faults are a yes/no per run, so 0/3 and 3/3
both happen about one time in eight at a 50% rate. What does not jump around
like that is the frame number the title reached and the private bytes it ended
at - those are continuous, so a handful of runs says something about them.

Reads each run's own guard log: the fault count and where, the heartbeat's
highest frame, the private peak from the csv, and how much was placed.

Usage: python measure.py <label> <count> [seconds]
"""

import csv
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


def peak_private(err: Path) -> float:
    csvp = err.with_suffix(".csv")
    if not csvp.exists():
        return 0.0
    best = 0.0
    with csvp.open(newline="", encoding="utf-8", errors="replace") as f:
        for row in csv.reader(f):
            if len(row) < 6:
                continue
            try:
                best = max(best, float(row[5]))
            except ValueError:
                continue
    return best


def one_run(seconds: int):
    before = newest()
    subprocess.run(
        ["cmd.exe", "/c", str(BAT), str(seconds)],
        cwd=str(REPO),
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    err = newest()
    if err == before:
        return None
    text = err.read_text(encoding="utf-8", errors="replace")
    faults = text.count("first-chance exception")
    at = ""
    m = re.search(r"dll\+(0x[0-9a-f]+)", text)
    if m:
        at = m.group(1)
    placed = text.count("placed in its own memory")
    mb = 0.0
    for found in re.finditer(r"bytes=(\d+) driver_wants", text):
        mb += int(found.group(1))
    mb /= 1048576
    frames = 0
    for found in re.finditer(r"heartbeat:.*?frame=(\d+)", text):
        frames = max(frames, int(found.group(1)))
    return {
        "faults": faults,
        "at": at,
        "placed": placed,
        "mb": mb,
        "frames": frames,
        "priv": peak_private(err),
        "log": err.name,
    }


def main() -> None:
    label = sys.argv[1] if len(sys.argv) > 1 else "run"
    count = int(sys.argv[2]) if len(sys.argv) > 2 else 3
    seconds = int(sys.argv[3]) if len(sys.argv) > 3 else 110

    rows = []
    for i in range(1, count + 1):
        started = time.time()
        r = one_run(seconds)
        if r is None:
            print(f"   {i:>2}  no new log")
            continue
        r["n"] = i
        r["took"] = time.time() - started
        rows.append(r)

    print()
    print(f"== {label} ==")
    for line in BAT.read_text(encoding="utf-8", errors="replace").splitlines():
        t = line.strip()
        if t.startswith('set "VICTORY_TEXTURE_PLACE') or t.startswith('set "VICTORY_HEARTBEAT'):
            print("   " + t)
    print()
    print(f"   {'#':>2}  {'faults':>6} {'at':>10} {'placed':>6} {'MB':>7} {'frames':>7} {'priv':>6}")
    for r in rows:
        print(
            f"   {r['n']:>2}  {r['faults']:>6} {r['at']:>10} {r['placed']:>6} "
            f"{r['mb']:>7.1f} {r['frames']:>7} {r['priv']:>6.2f}"
        )
    if not rows:
        return
    faulted = sum(1 for r in rows if r["faults"])
    frames = sorted(r["frames"] for r in rows)
    priv = sorted(r["priv"] for r in rows)
    placed = sorted(r["placed"] for r in rows)
    mb = sorted(r["mb"] for r in rows)

    def mid(v):
        return v[len(v) // 2]

    print()
    print(f"   faulted {faulted} of {len(rows)}")
    print(f"   frames   min {frames[0]}  median {mid(frames)}  max {frames[-1]}")
    print(f"   private  min {priv[0]:.2f}  median {mid(priv):.2f}  max {priv[-1]:.2f} GB")
    print(f"   placed   min {placed[0]}  median {mid(placed)}  max {placed[-1]}")
    print(f"   placed   min {mb[0]:.1f}  median {mid(mb):.1f}  max {mb[-1]:.1f} MB")


if __name__ == "__main__":
    main()