"""Make the run script that lets the title live past the burst.

Four runs so far all died at 64-91 s on `private>=19GB`, so the **steady state**
after the burst has never been measured - every "20.5 GB" is a peak at the kill
point, not a resident figure.

This raises the private ceiling only, and tightens everything that protects the
machine:

    MaxPrivateGB     19 -> 23    the ceiling that was killing the run
    MinFreePhysGB     5 -> 5     UNCHANGED. This is the floor the machine dies
                                 under (2026-11-29: set to 2 GB, the machine was
                                 dead before the watchdog could act)
    GraceFloorGB    5.0 -> 5.0   unchanged
    MinFreeCommitGB  12 -> 12    unchanged
    SampleMs        500 -> 250   the burst is 4.2 GB/s; at 500 ms a sample can
                                 miss 2 GB, which is how phys reached 3.00 GB on
                                 the 17:36 run. 250 ms halves that.

Python rather than sed: the comment text has parentheses and backticks.
"""
import io
import sys
from pathlib import Path

sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")

REPO = Path(r"E:\victory-fork")
src = REPO / "run_small_min64.bat"
dst = REPO / "run_past_burst.bat"

text = src.read_text(encoding="utf-8", errors="replace")

edits = [
    ('if "%SECONDS_ARG%"=="" set "SECONDS_ARG=200"',
     'if "%SECONDS_ARG%"=="" set "SECONDS_ARG=240"'),
    ("-MinFreePhysGB 5.0 -MinFreeCommitGB 12 -MaxPrivateGB 19 ^",
     "-MinFreePhysGB 5.0 -MinFreeCommitGB 12 -MaxPrivateGB 23 ^"),
    ("-SampleMs 500 ^", "-SampleMs 250 ^"),
]

for old, new in edits:
    if old not in text:
        raise SystemExit(f"anchor not found: {old!r}")
    text = text.replace(old, new, 1)

header = """rem ============================================================================
rem  LET IT LIVE PAST THE BURST - the one thing four runs have not done.
rem
rem  Every run today died at 64-91 s on `private>=19GB`. That ceiling, not the
rem  title, ended them, so the number called "the peak" (19.05 / 20.78 / 20.12 /
rem  20.57 GB) is a figure at the moment of the kill - the resident steady state
rem  after the burst has never been seen.
rem
rem  What changed here, and what deliberately did not:
rem
rem    MaxPrivateGB     19 -> 23   the ceiling that was ending the run
rem    SampleMs        500 -> 250  the burst is 4.2 GB/s; at 500 ms a sample can
rem                                miss 2 GB (run 173633 reached phys 3.00 GB
rem                                against a 5 GB floor - it was missed, not
rem                                respected)
rem    MinFreePhysGB   5.0        UNCHANGED, and it is the floor the machine
rem                               actually dies under: on 2026-11-29 it was put
rem                               at 2 GB and the machine was dead before the
rem                               watchdog could act
rem    GraceFloorGB    5.0        unchanged
rem    MinFreeCommitGB 12         unchanged
rem
rem  So the ceiling that ends runs moves; the floor that keeps the machine
rem  alive does not. If the title still dies, it dies on physical memory, with
rem  the machine intact - which is the failure this file wants.
rem
rem  The switches under test are the same as run_small_min64.bat:
rem    VICTORY_GPU_UPLOAD=1, VICTORY_WINDOW_UPLOAD=1,
rem    VICTORY_WINDOW_UPLOAD_MAX_KB=1024 (keeps big windows off the card),
rem    VICTORY_CARD_BUFFERS_MIN_KB=64 (the 3190 small copies on the card).
rem
rem  What to read afterwards, in scripts\\logs\\run-<stamp>\\:
rem    timeline.txt   the 250 ms curve - is there a plateau after the burst, or
rem                   does it keep climbing until the floor stops it?
rem    devlog         host copies by size, and "stuck=" from the heartbeat
rem ============================================================================
"""

# Put the header after the existing @echo off line.
first = text.index("\n") + 1
text = text[:first] + header + text[first:]
dst.write_text(text, encoding="utf-8")

for line in dst.read_text(encoding="utf-8").splitlines():
    if any(k in line for k in ("SECONDS_ARG=240", "MaxPrivateGB", "SampleMs", "MinFreePhysGB",
                               "CARD_BUFFERS_MIN_KB=", "WINDOW_UPLOAD_MAX_KB=", "KeyCount")):
        print(line)
print(f"\nwritten: {dst}")
