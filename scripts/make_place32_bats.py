"""Make the A-step run script: a known-bad placement cap, with the accounting on.

Two runs are compared:

    run_place32_off.bat   PLACE_MB=32, VICTORY_PLACE_KEEP_ACCOUNTING unset
                          -> known to fail: frames_in_5s falls to 2-15
    run_place32_on.bat    PLACE_MB=32, VICTORY_PLACE_KEEP_ACCOUNTING=1
                          -> the question: does the step keep the path alive?

A cap of 32 MiB is the pointed choice: 0 holds 148-150 frames for the whole
run and 32 is the SMALLEST cap measured to break it (2026-11-30), so if the
accounting is what the title waits on, the same 32 MiB should now survive. A
cap of 0 would not exercise the new code at all.

Everything else is run_past_burst.bat's set, including the guard, which is not
loosened.
"""
import io
import sys
from pathlib import Path

sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")

REPO = Path(r"E:\victory-fork")
src = REPO / "run_past_burst.bat"
text = src.read_text(encoding="utf-8", errors="replace")

anchor = 'set "VICTORY_CARD_BUFFERS_MIN_KB=64"'
if anchor not in text:
    raise SystemExit("anchor not found")

common = anchor + """
rem ---- THIS RUN: place a known-bad amount, with the accounting switch below ----
rem  One variable against the failing seven-cap sweep: 32 MB broke frames_in_5s
rem  (142 -> 54 -> 21 -> 2). If the upload path's work is what the title waits
rem  on, this cap should now hold.
set "VICTORY_TEXTURE_PLACE=1"
set "VICTORY_TEXTURE_PLACE_MB=32"
set "VICTORY_TEXTURE_PLACE_ONE_LEVEL=1"
set "VICTORY_TEXTURE_PLACE_DOORS=1"
"""

on = common + """
rem ---- THE SWITCH UNDER TEST ----
rem  A placed texture records an empty step in each list that samples it, so the
rem  upload path keeps its work. Nothing is allocated: the closure is empty.
set "VICTORY_PLACE_KEEP_ACCOUNTING=1"
"""

off = common + """
rem ---- the switch under test, OFF: this is the known-failing control ----
"""

for name, body in (("run_place32_on.bat", on), ("run_place32_off.bat", off)):
    out = text.replace(anchor, body, 1)
    (REPO / name).write_text(out, encoding="utf-8")
    print(f"written: {REPO / name}")

for line in (REPO / "run_place32_on.bat").read_text(encoding="utf-8").splitlines():
    if any(k in line for k in ("PLACE_MB", "PLACE_KEEP_ACCOUNTING", "PLACE_ONE_LEVEL", "MaxPrivateGB", "SampleMs", "SECONDS_ARG=")):
        print("  ", line)
